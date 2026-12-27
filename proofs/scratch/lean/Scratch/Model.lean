/-!
# A model of `Scratch`

This mirrors `src/scratch.rs` and `src/scratch/scopes.rs` with natural numbers instead of machine
words, and with complete lists of the live blocks and of the children. The program does not store
the list of live blocks, it only counts them. All positions are absolute addresses.

`Replay.lean` runs operation sequences recorded from the real allocator through these definitions.
-/

/-- A live block that some collection owns -/
structure Block where
  start : Nat
  size : Nat
  align : Nat
deriving DecidableEq, Repr

namespace Block

/-- The first address after the block -/
def stop (b : Block) : Nat := b.start + b.size

end Block

/-- A scope over the addresses from `base` to `stop`, and the scopes that borrow from it -/
structure Scope where
  base : Nat
  stop : Nat
  /-- First address after the consumed part -/
  cursor : Nat
  /-- Padding in front of the last block, zero when it is no longer tracked -/
  padding : Nat
  live : Nat
  used : Nat
  peak : Nat
  /-- Live blocks of this scope, newest first -/
  blocks : List Block
  /-- Nonempty children, lowest address first. A forgotten child stays here -/
  kids : List Scope

namespace Scope

/-- A new scope, which is empty -/
def new (base stop : Nat) : Scope :=
  { base, stop, cursor := base, padding := 0, live := 0, used := 0, peak := 0, blocks := [], kids := [] }

def ceiling (s : Scope) : Nat :=
  match s.kids with
  | [] => s.stop
  | k :: _ => k.base

/-- What `Scratch::remaining` returns -/
def remaining (s : Scope) : Nat := s.ceiling - s.cursor

/-- Bytes from an address to the next multiple of `align` -/
def gapTo (address align : Nat) : Nat := (align - address % align) % align

/-- Counts a new total, as `commit` and `release_usage` do on every level -/
def count (s : Scope) (used : Nat) : Scope := { s with used, peak := max s.peak used }

/-- `allocate_block` for a nonempty layout -/
def alloc (size align : Nat) (s : Scope) : Option Scope :=
  let padding := gapTo s.cursor align
  let start := s.cursor + padding
  let cursor := start + size
  if cursor ≤ s.ceiling then
    some (count
      { s with cursor, padding, live := s.live + 1, blocks := ⟨start, size, align⟩ :: s.blocks }
      (s.used + (cursor - s.cursor)))
  else none

/-- `release_block` for a live block -/
def free (b : Block) (s : Scope) : Option Scope :=
  if b ∈ s.blocks then
    let live := s.live - 1
    let blocks := s.blocks.erase b
    let (cursor, padding) :=
      if live = 0 then (s.base, 0)
      else if b.stop = s.cursor then (b.start - s.padding, 0)
      else (s.cursor, s.padding)
    some (count { s with cursor, padding, live, blocks } (s.used - (s.cursor - cursor)))
  else none

/-- Whether `resize` may leave the block where it is -/
def stays (b : Block) (size align : Nat) (s : Scope) : Bool :=
  b.start % align = 0 ∧ (b.stop = s.cursor ∨ size ≤ b.size)

/-- `resize` for a block that stays where it is -/
def resizeInPlace (b : Block) (size align : Nat) (s : Scope) : Option Scope :=
  if b ∈ s.blocks ∧ s.stays b size align then
    let blocks := s.blocks.replace b ⟨b.start, size, align⟩
    if b.stop = s.cursor then
      let cursor := b.start + size
      if cursor ≤ s.ceiling then
        some (count { s with cursor, blocks } (s.used + cursor - s.cursor))
      else none
    else some { s with blocks }
  else none

/-- The free range that `Scopes::gap` chooses, from the highest child to the lowest -/
def gap (cursor : Nat) (request : Option Nat) : List (Nat × Nat) → Nat → Nat × Nat → Nat × Nat
  | [], hi, best => if hi - cursor > best.2 - best.1 then (cursor, hi) else best
  | (lo, up) :: rest, hi, best =>
    if request.any (· ≤ hi - up) then (up, hi)
    else gap cursor request rest lo (if hi - up > best.2 - best.1 then (up, hi) else best)

def spans (s : Scope) : List (Nat × Nat) := s.kids.map fun k => (k.base, k.stop)

/-- Adds a child in address order -/
def insert (k : Scope) : List Scope → List Scope
  | [] => [k]
  | h :: t => if k.base < h.base then k :: h :: t else h :: insert k t

/-- Takes the high end of a free range for a child -/
def reserveIn (slots : Nat) (request : Option Nat) (range : Nat × Nat) (s : Scope) : Option Scope :=
  let size := request.getD (range.2 - range.1)
  if size = 0 then some s
  else if size ≤ range.2 - range.1 ∧ s.kids.length < slots then
    some { s with kids := insert (new (range.2 - size) range.2) s.kids }
  else none

/-- `Scopes::reserve` with `slots` slots. An empty child holds no bytes and is not recorded -/
def reserve (slots : Nat) (request : Option Nat) (s : Scope) : Option Scope :=
  reserveIn slots request (gap s.cursor request s.spans.reverse s.stop (s.cursor, s.cursor)) s

/-- Dropping the child with index `i`, which `Scopes::release` finds by its address -/
def release (i : Nat) (s : Scope) : Option Scope :=
  match s.kids[i]? with
  | none => none
  | some k => some (count { s with kids := s.kids.eraseIdx i } (s.used - k.used))

/-- `Scratch::reset` -/
def reset (s : Scope) : Scope := new s.base s.stop

/-- What a step does to the scope that it names -/
inductive Act where
  | alloc (size align : Nat)
  | free (b : Block)
  | resizeInPlace (b : Block) (size align : Nat)
  | reserve (slots : Nat) (request : Option Nat)
  | release (i : Nat)
  | reset

/-- The caller's part of the contract. The rest is checked by the step itself -/
def Act.Valid : Act → Prop
  | .alloc size align => 0 < size ∧ 0 < align
  | .resizeInPlace _ size align => 0 < size ∧ 0 < align
  | _ => True

def act : Act → Scope → Option Scope
  | .alloc size align => alloc size align
  | .free b => free b
  | .resizeInPlace b size align => resizeInPlace b size align
  | .reserve slots request => reserve slots request
  | .release i => release i
  | .reset => fun s => some s.reset

/-- Acts on the scope that the child indices in `path` lead to, and adjusts every ancestor

A block that moves takes two steps, `alloc` and then `free`, as in `resize` -/
def step (a : Act) : List Nat → Scope → Option Scope
  | [], s => act a s
  | i :: path, s =>
    match s.kids[i]? with
    | none => none
    | some k =>
      match step a path k with
      | none => none
      | some k' => some (count { s with kids := s.kids.set i k' } (s.used + k'.used - k.used))

/-- `resize` with all its cases, for the scope that `path` leads to -/
def resize (b : Block) (size align : Nat) (path : List Nat) (s : Scope) (stay : Bool) : Option Scope :=
  if b.size = 0 then
    if size = 0 then some s else step (.alloc size align) path s
  else if size = 0 then step (.free b) path s
  else if stay then step (.resizeInPlace b size align) path s
  else (step (.alloc size align) path s).bind (step (.free b) path)

/-- States that some sequence of valid steps reaches from an empty buffer -/
inductive Reachable (base stop : Nat) : Scope → Prop
  | new : Reachable base stop (new base stop)
  | step {s s' a path} : Reachable base stop s → a.Valid → step a path s = some s' →
      Reachable base stop s'

mutual
/-- All live blocks of a scope and of the scopes below it -/
def all : Scope → List Block
  | { blocks, kids, .. } => blocks ++ allOf kids

def allOf : List Scope → List Block
  | [] => []
  | k :: t => all k ++ allOf t
end

end Scope
