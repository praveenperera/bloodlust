import Scratch.Model

/-!
Replays a trace of the real allocator, which `tests/scratch_trace.rs` writes, through the model.
Every result, address and counter has to be the same.
-/

open Scope

structure Replay where
  slots : Nat := 0
  root : Scope := new 0 0
  /-- The parent and the first address of every nonempty child, by the number in the trace -/
  known : List (Nat × Nat × Nat) := []
  steps : Nat := 0
  moves : Nat := 0
  refused : Nat := 0
  ended : Nat := 0
  forgotten : Nat := 0
  states : Nat := 0
  deepest : Nat := 0
  complete : Bool := false

/-- Why a trace is rejected. Only `differs` says something about the allocator -/
inductive Problem where
  | differs (what : String)
  | malformed (what : String)

abbrev Check := ExceptT Problem (StateM Replay)

def scopeAt : List Nat → Scope → Option Scope
  | [], s => some s
  | i :: path, s => (s.kids[i]?).bind (scopeAt path)

partial def bases (r : Replay) (id : Nat) (below : List Nat) : Option (List Nat) :=
  if id = 0 then some below
  else (r.known.lookup id).bind fun (parent, base) => bases r parent (base :: below)

def indices : List Nat → Scope → Option (List Nat)
  | [], _ => some []
  | base :: rest, s => do
    let i ← s.kids.findIdx? (·.base == base)
    let k ← s.kids[i]?
    return i :: (← indices rest k)

def need (o : Option α) (problem : Problem) : Check α :=
  match o with
  | some a => pure a
  | none => throw problem

def find (id : Nat) : Check (List Nat × Scope) := do
  let r ← get
  let path ← need (bases r id [] >>= (indices · r.root)) (.malformed s!"the model has no scope {id}")
  modify fun r => { r with deepest := max r.deepest path.length }
  return (path, ← need (scopeAt path r.root) (.malformed "no scope"))

def same [BEq α] [ToString α] (what : String) (model code : α) : Check Unit :=
  unless model == code do
    throw (.differs s!"{what}: the model has {model}, the code has {code}")

/-- Compares a refusal, or takes over the next state and the address of the newest block -/
def settle (path : List Nat) (next : Option Scope) (size : Nat) (newest : Scope → Option Nat) :
    List String → Check Unit
  | ["full"] => do
    same "refused" next.isNone true
    modify fun r => { r with refused := r.refused + 1 }
  | ["ok", start] => do
    let next ← need next (.differs "the model refuses, the code does not")
    modify fun r => { r with root := next }
    if size > 0 then
      let start ← need start.toNat? (.malformed "address")
      same "address" (← need (scopeAt path next >>= newest) (.differs "no block")) start
  | _ => throw (.malformed "unknown result")

def run (words : List String) : Check Unit := do
  let r ← get
  let numbers := words.filterMap String.toNat?
  modify fun r => { r with steps := r.steps + 1 }
  match words.head?.getD "", numbers with
  | "new", [base, capacity, slots] =>
    modify fun r => { r with root := new base (base + capacity), slots, known := [] }
  | "state", [id, capacity, used, peak, left] =>
    let (_, s) ← find id
    same "capacity" (s.stop - s.base) capacity
    same "used" s.used used
    same "peak" s.peak peak
    same "remaining" s.remaining left
    modify fun r => { r with states := r.states + 1, steps := r.steps - 1 }
  | "alloc", id :: size :: align :: _ =>
    let (path, _) ← find id
    let next := if size = 0 then some r.root else step (.alloc size align) path r.root
    settle path next size (·.blocks.head?.map (·.start)) (words.drop 4)
  | "free", [id, start, size, align] =>
    let (path, _) ← find id
    unless size = 0 do
      let root ← need (step (.free ⟨start, size, align⟩) path r.root) (.differs "the block is not live")
      set { ← get with root }
  | "resize", id :: start :: oldSize :: oldAlign :: size :: align :: _ =>
    let (path, s) ← find id
    let old : Block := ⟨start, oldSize, oldAlign⟩
    let stay := s.stays old size align
    let next := resize old size align path r.root stay
    let newest := fun (s : Scope) =>
      if stay ∧ oldSize > 0 then (s.blocks.find? (· == ⟨start, size, align⟩)).map (·.start)
      else s.blocks.head?.map (·.start)
    settle path next size newest (words.drop 7)
    unless stay ∨ oldSize = 0 ∨ size = 0 ∨ next.isNone do
      modify fun r => { r with moves := r.moves + 1 }
  | "scope", _ =>
    let id ← need (numbers.head?) (.malformed "scope")
    let (path, s) ← find id
    let request := (words[2]?).bind String.toNat?
    let next := step (.reserve r.slots request) path r.root
    match words.drop 3 with
    | ["full"] =>
      same "refused" next.isNone true
      modify fun r => { r with refused := r.refused + 1 }
    | ["ok", child, capacity] =>
      let root ← need next (.differs "the model refuses the scope, the code does not")
      let child ← need child.toNat? (.malformed "number")
      let after ← need (scopeAt path root) (.malformed "no scope")
      let old := s.kids.map (·.base)
      let added := after.kids.filter (!old.contains ·.base)
      same "capacity" (added.map fun k => k.stop - k.base).sum (capacity.toNat?.getD 0)
      let known := added.map (child, id, ·.base) ++ r.known
      modify fun r => { r with root, known }
    | _ => throw (.malformed "unknown result")
  | "drop", [id] =>
    let (path, _) ← find id
    let root ← need (step (.release (path.getLast?.getD 0)) path.dropLast r.root) (.malformed "no child")
    modify fun r => { r with root, ended := r.ended + 1 }
  | "forget", [_] => modify fun r => { r with forgotten := r.forgotten + 1 }
  | "reset", [id] =>
    let (path, _) ← find id
    let root ← need (step .reset path r.root) (.malformed "no scope")
    modify fun r => { r with root }
  | "end", [] => modify fun r => { r with complete := true, steps := r.steps - 1 }
  | _, _ => throw (.malformed "unknown line")

/-- The status when the code and the model differ. A crash of this program has another one -/
def differs : UInt32 := 3

def main (args : List String) : IO UInt32 := do
  let [path] := args | do
    IO.eprintln "usage: replay <trace>"
    return 2
  let mut state : Replay := {}
  let mut number := 0
  for line in ← IO.FS.lines path do
    number := number + 1
    let (result, next) := (run (line.splitOn " ")).run.run state
    match result with
    | .error (.differs what) =>
      IO.eprintln s!"line {number}: {line}: {what}"
      return differs
    | .error (.malformed what) =>
      IO.eprintln s!"line {number}: {line}: cannot be replayed: {what}"
      return 2
    | .ok _ => pure ()
    state := next
  let r := state
  -- a trace that leaves out a kind of step shows nothing about it
  if !r.complete || r.moves == 0 || r.refused == 0 || r.ended == 0 || r.forgotten == 0 || r.deepest < 3 then
    IO.eprintln "the trace is not complete"
    return 2
  IO.println s!"replayed {r.steps} steps and {r.states} states: {r.moves} moves, {r.refused} refusals, {r.ended} ended and {r.forgotten} forgotten scopes, {r.deepest} levels deep"
  return 0
