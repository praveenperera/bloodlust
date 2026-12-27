import Scratch.Model

/-!
# What holds after any number of steps

`Reachable.inv` is the invariant for any number of blocks, children, levels and steps. The
theorems at the end of the file state what it means for the memory.
-/

namespace Scope

/-- Blocks, newest first, that lie behind each other between `lo` and `hi` -/
def BlocksIn (lo : Nat) : Nat → List Block → Prop
  | hi, [] => lo ≤ hi
  | hi, b :: t => b.stop ≤ hi ∧ 0 < b.size ∧ 0 < b.align ∧ b.start % b.align = 0 ∧ BlocksIn lo b.start t

/-- Children, lowest first, that lie behind each other between `lo` and `hi` -/
def KidsIn (hi : Nat) : Nat → List Scope → Prop
  | lo, [] => lo ≤ hi
  | lo, k :: t => lo ≤ k.base ∧ k.base < k.stop ∧ KidsIn hi k.stop t

def usedBy : List Scope → Nat
  | [] => 0
  | k :: t => k.used + usedBy t

/-- While padding is tracked, it lies directly in front of the last block, which ends at the
cursor -/
def Padded (base cursor padding : Nat) : List Block → Prop
  | [] => padding = 0
  | b :: t => 0 < padding → b.stop = cursor ∧ base + padding ≤ b.start ∧ BlocksIn base (b.start - padding) t

inductive Inv : Scope → Prop
  | intro {s : Scope}
      (blocks : BlocksIn s.base s.cursor s.blocks)
      (kids : KidsIn s.stop s.cursor s.kids)
      (padded : Padded s.base s.cursor s.padding s.blocks)
      (live : s.live = s.blocks.length)
      (empty : s.blocks = [] → s.cursor = s.base)
      (used : s.used + s.base = s.cursor + usedBy s.kids)
      (peak : s.used ≤ s.peak)
      (room : s.peak ≤ s.stop - s.base)
      (deep : ∀ k ∈ s.kids, Inv k) : Inv s

/-! ## Lists of blocks -/

theorem BlocksIn.le {lo hi l} (h : BlocksIn lo hi l) : lo ≤ hi := by
  induction l generalizing hi with
  | nil => exact h
  | cons b t ih => have := ih h.2.2.2.2; have := h.1; simp only [Block.stop] at *; omega

theorem BlocksIn.mono {lo hi hi' l} (h : BlocksIn lo hi l) (le : hi ≤ hi') : BlocksIn lo hi' l := by
  cases l with
  | nil => simp only [BlocksIn] at *; omega
  | cons b t => exact ⟨by have := h.1; omega, h.2⟩

theorem BlocksIn.mem {lo hi l b} (h : BlocksIn lo hi l) (m : b ∈ l) :
    lo ≤ b.start ∧ b.stop ≤ hi ∧ 0 < b.size ∧ 0 < b.align ∧ b.start % b.align = 0 := by
  induction l generalizing hi with
  | nil => cases m
  | cons a t ih =>
    obtain ⟨h1, h2, h3, h4, h5⟩ := h
    cases m with
    | head => exact ⟨h5.le, h1, h2, h3, h4⟩
    | tail _ m => have := ih h5 m; simp only [Block.stop] at *; omega

theorem BlocksIn.erase {lo hi l} (b : Block) (h : BlocksIn lo hi l) : BlocksIn lo hi (l.erase b) := by
  induction l generalizing hi with
  | nil => exact h
  | cons a t ih =>
    obtain ⟨h1, h2, h3, h4, h5⟩ := h
    rw [List.erase_cons]
    split
    · exact h5.mono (by simp only [Block.stop] at *; omega)
    · exact ⟨h1, h2, h3, h4, ih h5⟩

/-- Without its last block, a list ends in front of that block -/
theorem BlocksIn.erase_last {lo hi l b} (h : BlocksIn lo hi l) (m : b ∈ l) (last : b.stop = hi) :
    ∃ t, l = b :: t := by
  cases l with
  | nil => cases m
  | cons a t =>
    cases m with
    | head => exact ⟨t, rfl⟩
    | tail _ m =>
      have := h.2.2.2.2.mem m
      have := h.1; have := h.2.1
      simp only [Block.stop] at *; omega

theorem BlocksIn.replace {lo hi l b b'} (h : BlocksIn lo hi l) (m : b ∈ l)
    (start : b'.start = b.start) (size : b'.size ≤ b.size) (pos : 0 < b'.size) (al : 0 < b'.align)
    (aligned : b'.start % b'.align = 0) : BlocksIn lo hi (l.replace b b') := by
  induction l generalizing hi with
  | nil => cases m
  | cons a t ih =>
    obtain ⟨h1, h2, h3, h4, h5⟩ := h
    rw [List.replace_cons]
    split
    · next e =>
      have e : b = a := by simpa using e
      subst e
      exact ⟨by simp only [Block.stop] at *; omega, pos, al, aligned, by rw [start]; exact h5⟩
    · next e =>
      have : b ∈ t := by
        cases m with
        | head => simp at e
        | tail _ m => exact m
      exact ⟨h1, h2, h3, h4, ih h5 this⟩

/-- The live count is at most the number of consumed bytes, which the Kani harnesses assume -/
theorem BlocksIn.length_le {lo hi l} (h : BlocksIn lo hi l) : l.length + lo ≤ hi := by
  induction l generalizing hi with
  | nil => simpa [BlocksIn] using h
  | cons b t ih =>
    have := ih h.2.2.2.2; have := h.1; have := h.2.1
    simp only [Block.stop, List.length_cons] at *; omega

/-! ## Lists of children -/

theorem KidsIn.le {lo hi l} (h : KidsIn hi lo l) : lo ≤ hi := by
  induction l generalizing lo with
  | nil => exact h
  | cons k t ih => have := ih h.2.2; have := h.1; have := h.2.1; omega

theorem KidsIn.mono {lo lo' hi l} (h : KidsIn hi lo l) (le : lo' ≤ lo) : KidsIn hi lo' l := by
  cases l with
  | nil => simp only [KidsIn] at *; omega
  | cons b t => exact ⟨by have := h.1; omega, h.2⟩

theorem KidsIn.mem {lo hi l k} (h : KidsIn hi lo l) (m : k ∈ l) :
    lo ≤ k.base ∧ k.base < k.stop ∧ k.stop ≤ hi := by
  induction l generalizing lo with
  | nil => cases m
  | cons a t ih =>
    obtain ⟨h1, h2, h3⟩ := h
    cases m with
    | head => exact ⟨h1, h2, h3.le⟩
    | tail _ m => have := ih h3 m; omega

theorem KidsIn.eraseIdx {lo hi l} (i : Nat) (h : KidsIn hi lo l) : KidsIn hi lo (l.eraseIdx i) := by
  induction l generalizing lo i with
  | nil => simpa using h
  | cons a t ih =>
    obtain ⟨h1, h2, h3⟩ := h
    cases i with
    | zero => exact h3.mono (by omega)
    | succ i => exact ⟨h1, h2, ih i h3⟩

theorem KidsIn.set {lo hi l k k'} {i : Nat} (h : KidsIn hi lo l) (at_i : l[i]? = some k)
    (base : k'.base = k.base) (stop : k'.stop = k.stop) : KidsIn hi lo (l.set i k') := by
  induction l generalizing lo i with
  | nil => simp at at_i
  | cons a t ih =>
    obtain ⟨h1, h2, h3⟩ := h
    cases i with
    | zero =>
      simp at at_i; subst at_i
      exact ⟨by omega, by omega, by rw [stop]; exact h3⟩
    | succ i => exact ⟨h1, h2, ih h3 (by simpa using at_i)⟩

theorem KidsIn.insert {lo hi l k} (h : KidsIn hi lo l) (l1 : lo ≤ k.base) (l2 : k.base < k.stop)
    (l3 : k.stop ≤ hi) (free : ∀ a ∈ l, a.stop ≤ k.base ∨ k.stop ≤ a.base) :
    KidsIn hi lo (insert k l) := by
  induction l generalizing lo with
  | nil => exact ⟨l1, l2, l3⟩
  | cons a t ih =>
    obtain ⟨h1, h2, h3⟩ := h
    have fa := free a (by simp)
    unfold Scope.insert
    split
    · exact ⟨l1, l2, by omega, h2, h3⟩
    · exact ⟨h1, h2, ih h3 (by omega) (fun b m => free b (by simp [m]))⟩

theorem mem_insert {k a l} (m : a ∈ insert k l) : a = k ∨ a ∈ l := by
  induction l with
  | nil => simpa [insert] using m
  | cons h t ih =>
    unfold insert at m
    split at m
    · simpa using m
    · rcases List.mem_cons.mp m with e | m
      · simp [e]
      · rcases ih m with e | m <;> simp [*]

theorem usedBy_insert {k l} : usedBy (insert k l) = k.used + usedBy l := by
  induction l with
  | nil => rfl
  | cons h t ih => unfold insert; split <;> simp only [usedBy, ih] <;> omega

theorem usedBy_eraseIdx {l k} {i : Nat} (h : l[i]? = some k) :
    usedBy (l.eraseIdx i) + k.used = usedBy l := by
  induction l generalizing i with
  | nil => simp at h
  | cons a t ih =>
    cases i with
    | zero => simp at h; subst h; simp only [List.eraseIdx, usedBy]; omega
    | succ i => have := ih (i := i) (by simpa using h); simp only [List.eraseIdx, usedBy]; omega

theorem usedBy_set {l k k'} {i : Nat} (h : l[i]? = some k) :
    usedBy (l.set i k') + k.used = usedBy l + k'.used := by
  induction l generalizing i with
  | nil => simp at h
  | cons a t ih =>
    cases i with
    | zero => simp at h; subst h; simp only [List.set, usedBy]; omega
    | succ i => have := ih (i := i) (by simpa using h); simp only [List.set, usedBy]; omega

/-- Children never use more than the bytes above the ceiling, which the Kani harnesses assume -/
theorem KidsIn.used_le {lo hi l} (h : KidsIn hi lo l) (fit : ∀ k ∈ l, k.used ≤ k.stop - k.base) :
    usedBy l + lo ≤ hi := by
  induction l generalizing lo with
  | nil => simpa [usedBy, KidsIn] using h
  | cons a t ih =>
    obtain ⟨h1, h2, h3⟩ := h
    have := ih h3 (fun k m => fit k (by simp [m]))
    have := fit a (by simp)
    simp only [usedBy]; omega

/-! ## The invariant -/

theorem Inv.fits {s} (h : Inv s) : s.used ≤ s.stop - s.base := by
  cases h; omega

theorem Inv.ceiling {s} (h : Inv s) : s.base ≤ s.cursor ∧ s.cursor ≤ s.ceiling ∧ s.ceiling ≤ s.stop := by
  cases h with
  | intro blocks kids =>
    refine ⟨blocks.le, ?_⟩
    unfold Scope.ceiling
    split
    · next e => rw [e] at kids; exact ⟨kids, Nat.le_refl _⟩
    · next e => rw [e] at kids; have := kids.2.2.le; have := kids.1; have := kids.2.1; omega

/-- Moves the cursor without touching the children -/
theorem KidsIn.recursor {s : Scope} {cursor} (h : KidsIn s.stop s.cursor s.kids)
    (le : cursor ≤ s.ceiling) : KidsIn s.stop cursor s.kids := by
  unfold Scope.ceiling at le
  split at le
  · next e => rw [e]; exact le
  · next e => rw [e] at h ⊢; exact ⟨le, h.2⟩

/-- Establishes the invariant for a state that `count` returns -/
theorem Inv.counted {s : Scope} {used} (peak : s.peak ≤ s.stop - s.base)
    (blocks : BlocksIn s.base s.cursor s.blocks) (kids : KidsIn s.stop s.cursor s.kids)
    (padded : Padded s.base s.cursor s.padding s.blocks) (live : s.live = s.blocks.length)
    (empty : s.blocks = [] → s.cursor = s.base)
    (total : used + s.base = s.cursor + usedBy s.kids)
    (deep : ∀ k ∈ s.kids, Inv k) : Inv (count s used) := by
  have := kids.used_le (fun k m => (deep k m).fits)
  have := blocks.le
  exact .intro blocks kids padded live empty total (Nat.le_max_right ..)
    (Nat.max_le.mpr ⟨peak, by simp only [count]; omega⟩) deep

theorem Inv.new {base stop} (h : base ≤ stop) : Inv (new base stop) :=
  .intro (Nat.le_refl _) h rfl rfl (fun _ => rfl) (by simp [Scope.new, usedBy])
    (Nat.le_refl _) (Nat.zero_le _) (by simp [Scope.new])

theorem gapTo_aligns {a n : Nat} (h : 0 < n) : (a + gapTo a n) % n = 0 := by
  unfold gapTo
  have lt := Nat.mod_lt a h
  by_cases z : a % n = 0
  · simp [z]
  · rw [Nat.mod_eq_of_lt (show n - a % n < n by omega)]
    have := Nat.div_add_mod a n
    rw [show a + (n - a % n) = n * (a / n + 1) by rw [Nat.mul_add]; omega]
    exact Nat.mul_mod_right ..

theorem Inv.alloc {s s' size align} (h : Inv s) (pos : 0 < size) (al : 0 < align)
    (e : alloc size align s = some s') : Inv s' := by
  have hc := h.ceiling
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  simp only [Scope.alloc] at e
  split at e
  · next fit =>
    cases e
    refine .counted room ⟨Nat.le_refl _, pos, al, gapTo_aligns al, blocks.mono (Nat.le_add_right ..)⟩
      (kids.recursor fit) ?_ (by simp [live]) (by simp) (by dsimp only; omega) deep
    intro _
    exact ⟨rfl, by dsimp only; omega, by simpa using blocks⟩
  · cases e

theorem Inv.free {s s' b} (h : Inv s) (e : free b s = some s') : Inv s' := by
  have hc := h.ceiling
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  simp only [Scope.free] at e
  split at e
  case isFalse => cases e
  case isTrue m =>
  cases e
  have len := List.length_erase_of_mem m
  have rest := blocks.erase b
  have inside := blocks.mem m
  by_cases z : s.live - 1 = 0
  · have nil : s.blocks.erase b = [] := List.eq_nil_of_length_eq_zero (by omega)
    simp only [z, ite_true]
    refine .counted room ?_ (kids.mono hc.1) ?_ ?_ (fun _ => rfl) ?_ deep <;> dsimp only
    · rw [nil]; exact Nat.le_refl _
    · rw [nil]; rfl
    · rw [nil]; rfl
    · omega
  · simp only [z, ite_false]
    have some_left : s.blocks.erase b ≠ [] := by
      intro nil; rw [nil] at len; simp at len; omega
    by_cases last : b.stop = s.cursor
    · simp only [last, ite_true]
      obtain ⟨t, split⟩ := blocks.erase_last m last
      have tail : s.blocks.erase b = t := by rw [split]; simp
      rw [split] at padded blocks
      have below : BlocksIn s.base (b.start - s.padding) t := by
        by_cases p : 0 < s.padding
        · exact (padded p).2.2
        · rw [show s.padding = 0 by omega]; exact blocks.2.2.2.2
      have := below.le
      have : s.padding ≤ b.start := by
        by_cases p : 0 < s.padding
        · have := (padded p).2.1; omega
        · omega
      simp only [Block.stop] at last
      refine .counted room ?_ (kids.mono ?_) ?_ (by dsimp only; omega) (fun n => absurd n some_left) ?_ deep
        <;> dsimp only
      · rw [tail]; exact below
      · omega
      · rw [tail]; cases t <;> simp [Padded]
      · omega
    · simp only [last, ite_false]
      refine .counted room rest kids ?_ (by dsimp only; omega) (fun n => absurd n some_left) (by dsimp only; omega) deep
      dsimp only
      cases eq : s.blocks with
      | nil => rw [eq] at m; cases m
      | cons a t =>
        rw [eq] at padded
        by_cases ab : a = b
        · subst ab
          simp only [List.erase_cons_head]
          have none : s.padding = 0 := by
            apply Classical.byContradiction; intro p
            exact last (padded (by omega)).1
          rw [none]; cases t <;> simp [Padded]
        · rw [List.erase_cons_tail (by simpa using ab)]
          intro p
          obtain ⟨p1, p2, p3⟩ := padded p
          exact ⟨p1, p2, p3.erase b⟩

theorem Inv.resizeInPlace {s s' b size align} (h : Inv s) (pos : 0 < size) (al : 0 < align)
    (e : resizeInPlace b size align s = some s') : Inv s' := by
  have hc := h.ceiling
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  simp only [Scope.resizeInPlace] at e
  split at e
  case isFalse => cases e
  case isTrue ok =>
  obtain ⟨m, st⟩ := ok
  simp only [stays, Bool.decide_and, Bool.and_eq_true, decide_eq_true_eq, Bool.decide_or, Bool.or_eq_true] at st
  split at e
  · next last =>
    split at e
    case isFalse => cases e
    case isTrue fit =>
    cases e
    obtain ⟨t, split⟩ := blocks.erase_last m last
    have inside := blocks.mem m
    have eq : s.blocks.replace b ⟨b.start, size, align⟩ = ⟨b.start, size, align⟩ :: t := by
      rw [split]; simp
    rw [split] at blocks padded live
    simp only [Block.stop] at last
    refine .counted room ?_ (kids.recursor fit) ?_ ?_ ?_ ?_ deep <;> dsimp only
    · rw [eq]; exact ⟨Nat.le_refl _, pos, al, st.1, blocks.2.2.2.2⟩
    · rw [eq]; intro p; exact ⟨rfl, (padded p).2⟩
    · rw [eq]; simpa using live
    · rw [eq]; simp
    · omega
  · next last =>
    cases e
    have small : size ≤ b.size := by
      rcases st.2 with l | l
      · exact absurd l last
      · exact l
    refine .intro (blocks.replace m rfl small pos al st.1) kids ?_ (by simp [live]) ?_ used peak room deep
    · dsimp only
      cases eq : s.blocks with
      | nil => rw [eq] at m; cases m
      | cons a t =>
        rw [eq] at padded m blocks
        rw [List.replace_cons]
        split
        · next ab =>
          have ab : b = a := by simpa using ab
          subst ab
          intro p; exact absurd (padded p).1 last
        · next ab =>
          have : b ∈ t := by
            cases m with
            | head => simp at ab
            | tail _ m => exact m
          intro p
          obtain ⟨p1, p2, p3⟩ := padded p
          exact ⟨p1, p2, p3.replace this rfl small pos al st.1⟩
    · dsimp only; intro nil
      have := congrArg List.length nil
      simp at this
      exact empty this

/-! ## Choosing the range of a child -/

/-- A range between the cursor and the end of the buffer that no child has -/
def Open (s : Scope) (r : Nat × Nat) : Prop :=
  r.1 ≤ r.2 ∧ s.cursor ≤ r.1 ∧ r.2 ≤ s.stop ∧ ∀ k ∈ s.kids, k.stop ≤ r.1 ∨ r.2 ≤ k.base

/-- `KidsIn` read from the other end, as `gap` walks over it -/
def Down (lo : Nat) : Nat → List (Nat × Nat) → Prop
  | hi, [] => lo ≤ hi
  | hi, r :: t => r.2 ≤ hi ∧ r.1 < r.2 ∧ Down lo r.1 t

theorem Down.le {lo hi l} (h : Down lo hi l) : lo ≤ hi := by
  induction l generalizing hi with
  | nil => exact h
  | cons r t ih => have := ih h.2.2; have := h.1; have := h.2.1; omega

theorem Down.append {lo mid hi l} {r : Nat × Nat} (h : Down mid hi l) (h1 : lo ≤ r.1) (h2 : r.1 < r.2)
    (h3 : r.2 ≤ mid) : Down lo hi (l ++ [r]) := by
  induction l generalizing hi with
  | nil => exact ⟨by simp only [Down] at h; omega, h2, h1⟩
  | cons a t ih => exact ⟨h.1, h.2.1, ih h.2.2⟩

theorem KidsIn.down {lo hi l} (h : KidsIn hi lo l) :
    Down lo hi (l.map fun k => (k.base, k.stop)).reverse := by
  induction l generalizing lo with
  | nil => exact h
  | cons k t ih =>
    simp only [List.map_cons, List.reverse_cons]
    exact (ih h.2.2).append h.1 h.2.1 (Nat.le_refl _)

theorem gap_open {s : Scope} {request l hi best} (down : Down s.cursor hi l) (le : hi ≤ s.stop)
    (seen : ∀ k ∈ s.kids, (k.base, k.stop) ∈ l ∨ hi ≤ k.base) (known : best.1 = best.2 ∨ Open s best) :
    (gap s.cursor request l hi best).1 = (gap s.cursor request l hi best).2 ∨
      Open s (gap s.cursor request l hi best) := by
  induction l generalizing hi best with
  | nil =>
    unfold gap
    split
    · refine .inr ⟨down, Nat.le_refl _, le, fun k m => ?_⟩
      rcases seen k m with i | i
      · cases i
      · exact .inr i
    · exact known
  | cons r t ih =>
    obtain ⟨lo, up⟩ := r
    obtain ⟨d1, d2, d3⟩ := down
    have low := d3.le
    dsimp only at d1 d2 low
    have here : Open s (up, hi) := by
      refine ⟨d1, by dsimp only; omega, le, fun k m => ?_⟩
      dsimp only
      rcases seen k m with i | i
      · rcases List.mem_cons.mp i with i | i
        · simp only [Prod.mk.injEq] at i; omega
        · left
          have : ∀ {hi l}, Down s.cursor hi l → (k.base, k.stop) ∈ l → k.stop ≤ hi := by
            intro hi l d i
            induction l generalizing hi with
            | nil => cases i
            | cons r t ih =>
              rcases List.mem_cons.mp i with i | i
              · subst i; exact d.1
              · have := ih d.2.2 i; have := d.1; have := d.2.1; omega
          have := this d3 i; omega
      · exact .inr i
    unfold gap
    split
    · exact .inr here
    · refine ih d3 (by omega) (fun k m => ?_) ?_
      · rcases seen k m with i | i
        · rcases List.mem_cons.mp i with i | i
          · simp only [Prod.mk.injEq] at i; right; omega
          · exact .inl i
        · right; omega
      · split
        · exact .inr here
        · exact known

theorem Inv.reserve {s s' slots request} (h : Inv s) (e : reserve slots request s = some s') : Inv s' := by
  have h0 := h
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  have chosen := gap_open (s := s) (request := request) (best := (s.cursor, s.cursor)) kids.down
    (Nat.le_refl _) (fun k m => .inl (by simp; exact ⟨k, m, rfl, rfl⟩)) (.inl rfl)
  unfold Scope.reserve spans at e
  generalize gap s.cursor request (s.kids.map fun k => (k.base, k.stop)).reverse s.stop
    (s.cursor, s.cursor) = r at e chosen
  obtain ⟨lo, hi⟩ := r
  unfold reserveIn at e
  dsimp only at e chosen
  split at e
  · cases e; exact h0
  · next z =>
    split at e
    case isFalse => cases e
    case isTrue fit =>
    cases e
    generalize request.getD (hi - lo) = size at *
    rcases chosen with c | ⟨c1, c2, c3, c4⟩
    · omega
    dsimp only at c1 c2 c3 c4
    refine .intro blocks (kids.insert ?_ ?_ ?_ ?_) padded live empty ?_ peak room ?_
    · simp only [Scope.new]; omega
    · simp only [Scope.new]; omega
    · simp only [Scope.new]; omega
    · intro a m; have := c4 a m; simp only [Scope.new]; omega
    · dsimp only; rw [usedBy_insert]; simp only [Scope.new]; omega
    · intro k m
      rcases mem_insert m with i | i
      · rw [i]; exact .new (by omega)
      · exact deep k i

theorem Inv.release {s s'} {i : Nat} (h : Inv s) (e : release i s = some s') : Inv s' := by
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  simp only [Scope.release] at e
  split at e
  · cases e
  · next k at_i =>
    cases e
    have := usedBy_eraseIdx at_i
    exact .counted room blocks (kids.eraseIdx i) padded live empty (by dsimp only; have := blocks.le; omega)
      (fun k m => deep k (List.mem_of_mem_eraseIdx m))

theorem Inv.act {s s' a} (h : Inv s) (v : a.Valid) (e : act a s = some s') : Inv s' := by
  cases a with
  | alloc => exact h.alloc v.1 v.2 e
  | free => exact h.free e
  | resizeInPlace => exact h.resizeInPlace v.1 v.2 e
  | reserve => exact h.reserve e
  | release => exact h.release e
  | reset =>
    cases e
    have := h.ceiling
    exact .new (by omega)

/-- No step moves the buffer of a scope -/
theorem act_range {a s s'} (e : act a s = some s') : s'.base = s.base ∧ s'.stop = s.stop := by
  cases a <;>
    simp only [act, Scope.alloc, Scope.free, Scope.resizeInPlace, Scope.reserve, Scope.release, reset, reserveIn] at e <;>
    (repeat' split at e) <;> cases e <;> exact ⟨rfl, rfl⟩

theorem step_range {a path s s'} (e : step a path s = some s') : s'.base = s.base ∧ s'.stop = s.stop := by
  cases path with
  | nil => exact act_range e
  | cons i path =>
    simp only [step] at e
    (repeat' split at e) <;> cases e <;> exact ⟨rfl, rfl⟩

theorem Inv.step {a path s s'} (h : Inv s) (v : a.Valid) (e : step a path s = some s') : Inv s' := by
  induction path generalizing s s' with
  | nil => exact h.act v e
  | cons i path ih =>
    obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
    simp only [Scope.step] at e
    split at e
    case h_1 => cases e
    case h_2 k at_i =>
    split at e
    case h_1 => cases e
    case h_2 k' stepped =>
    cases e
    have same := step_range stepped
    have := usedBy_set (k' := k') at_i
    have := blocks.le
    refine .counted room blocks (kids.set at_i same.1 same.2) padded live empty (by dsimp only; omega)
      fun j m => ?_
    rcases List.mem_or_eq_of_mem_set m with m | m
    · exact deep j m
    · rw [m]; exact ih (deep k (List.mem_of_getElem? at_i)) stepped

/-- The invariant holds after any number of steps, on any number of blocks, children and levels -/
theorem Reachable.inv {base stop s} (le : base ≤ stop) (h : Reachable base stop s) : Inv s := by
  induction h with
  | new => exact .new le
  | step _ v e ih => exact ih.step v e

/-- Every way to resize a block consists of steps, so that it keeps the invariant as well -/
theorem Reachable.resize {base stop s s' b size align path stay} (h : Reachable base stop s)
    (al : 0 < align) (e : resize b size align path s stay = some s') : Reachable base stop s' := by
  unfold Scope.resize at e
  split at e
  · split at e
    · cases e; exact h
    · exact h.step (a := .alloc size align) ⟨by omega, al⟩ e
  · split at e
    · exact h.step (a := .free b) trivial e
    · split at e
      · exact h.step (a := .resizeInPlace b size align) ⟨by omega, al⟩ e
      · obtain ⟨mid, first, second⟩ := Option.bind_eq_some_iff.mp e
        exact (h.step (a := .alloc size align) ⟨by omega, al⟩ first).step (a := .free b) trivial second

/-! ## What this means for the memory -/

def Block.Disjoint (a b : Block) : Prop := a.stop ≤ b.start ∨ b.stop ≤ a.start

theorem BlocksIn.disjoint {lo hi l} (h : BlocksIn lo hi l) : l.Pairwise Block.Disjoint := by
  induction l generalizing hi with
  | nil => exact .nil
  | cons b t ih => exact .cons (fun c m => .inr (h.2.2.2.2.mem m).2.1) (ih h.2.2.2.2)

theorem allOf_in {lo hi l} (h : KidsIn hi lo l)
    (each : ∀ k ∈ l, (all k).Pairwise Block.Disjoint ∧ ∀ b ∈ all k, k.base ≤ b.start ∧ b.stop ≤ k.stop) :
    (allOf l).Pairwise Block.Disjoint ∧ ∀ b ∈ allOf l, lo ≤ b.start ∧ b.stop ≤ hi := by
  induction l generalizing lo with
  | nil => simp [allOf]
  | cons k t ih =>
    obtain ⟨h1, h2, h3⟩ := h
    obtain ⟨p, i⟩ := each k (by simp)
    obtain ⟨p', i'⟩ := ih h3 (fun k m => each k (by simp [m]))
    have := h3.le
    simp only [allOf, List.pairwise_append, List.mem_append]
    refine ⟨⟨p, p', fun a ma b mb => .inl ?_⟩, fun b m => ?_⟩
    · have := i a ma; have := i' b mb; omega
    · rcases m with m | m
      · have := i b m; omega
      · have := i' b m; omega

theorem all_eq (s : Scope) : all s = s.blocks ++ allOf s.kids := by cases s; rfl

theorem Inv.memory {s} (h : Inv s) : (all s).Pairwise Block.Disjoint ∧
    ∀ b ∈ all s, s.base ≤ b.start ∧ b.stop ≤ s.stop := by
  induction h with
  | @intro s blocks kids padded live empty used peak room deep ih =>
    obtain ⟨p, i⟩ := allOf_in kids ih
    have := kids.le; have := blocks.le
    rw [all_eq]
    simp only [List.pairwise_append, List.mem_append]
    refine ⟨⟨blocks.disjoint, p, fun a ma b mb => .inl ?_⟩, fun b m => ?_⟩
    · have := blocks.mem ma; have := i b mb; omega
    · rcases m with m | m
      · have := blocks.mem m; omega
      · have := i b m; omega

theorem mem_allOf {b l} (m : b ∈ allOf l) : ∃ k ∈ l, b ∈ all k := by
  induction l with
  | nil => simp [allOf] at m
  | cons k t ih =>
    simp only [allOf, List.mem_append] at m
    rcases m with m | m
    · exact ⟨k, by simp, m⟩
    · obtain ⟨k, i, m⟩ := ih m; exact ⟨k, by simp [i], m⟩

theorem Inv.aligned {s} (h : Inv s) : ∀ b ∈ all s, 0 < b.size ∧ b.start % b.align = 0 := by
  induction h with
  | @intro s blocks kids padded live empty used peak room deep ih =>
    intro b m
    rw [all_eq] at m
    simp only [List.mem_append] at m
    rcases m with m | m
    · have := blocks.mem m; exact ⟨this.2.2.1, this.2.2.2.2⟩
    · obtain ⟨k, i, m⟩ := mem_allOf m; exact ih k i b m

/-- `s'` has the live blocks of `s` without `gone` and with `came` -/
def Changes (gone came : List Block) (s s' : Scope) : Prop :=
  ∃ rest, (all s).Perm (gone ++ rest) ∧ (all s').Perm (came ++ rest)

/-- The blocks that a step frees, and the blocks that it returns -/
def effect (a : Act) (path : List Nat) (s : Scope) (gone came : List Block) : Prop :=
  match path with
  | i :: path => ∃ k, s.kids[i]? = some k ∧ effect a path k gone came
  | [] => match a with
    | .alloc size align => gone = [] ∧ ∃ start, came = [⟨start, size, align⟩]
    | .free b => gone = [b] ∧ came = []
    | .resizeInPlace b size align => gone = [b] ∧ came = [⟨b.start, size, align⟩]
    | .reserve _ _ => gone = [] ∧ came = []
    | .release i => came = [] ∧ ∃ k, s.kids[i]? = some k ∧ gone = all k
    | .reset => came = [] ∧ gone = all s

theorem allOf_insert {k l} (none : all k = []) : (allOf (insert k l)).Perm (allOf l) := by
  induction l with
  | nil => simp [insert, allOf, none]
  | cons h t ih =>
    unfold insert
    split
    · simp [allOf, none]
    · simpa only [allOf] using ih.append_left _

theorem allOf_eraseIdx {l k} {i : Nat} (h : l[i]? = some k) :
    (allOf l).Perm (all k ++ allOf (l.eraseIdx i)) := by
  induction l generalizing i with
  | nil => simp at h
  | cons a t ih =>
    cases i with
    | zero => simp at h; subst h; exact .refl _
    | succ i =>
      simp only [allOf, List.eraseIdx]
      refine ((ih (i := i) (by simpa using h)).append_left _).trans ?_
      rw [← List.append_assoc, ← List.append_assoc]
      exact List.perm_append_comm.append_right _

theorem allOf_set {l : List Scope} {k k'} {i : Nat} (h : l[i]? = some k) :
    (allOf (l.set i k')).Perm (all k' ++ allOf (l.eraseIdx i)) := by
  have := allOf_eraseIdx (l := l.set i k') (k := k') (i := i)
    (by have := (List.getElem?_eq_some_iff.mp h).1; simp [this])
  simpa [List.eraseIdx_set_eq] using this

theorem perm_middle {a b c : List Block} : (a ++ (b ++ c)).Perm (b ++ (a ++ c)) := by
  rw [← List.append_assoc, ← List.append_assoc]
  exact List.perm_append_comm.append_right _

theorem replace_perm {l : List Block} {b b'} (m : b ∈ l) : (l.replace b b').Perm (b' :: l.erase b) := by
  induction l with
  | nil => cases m
  | cons a t ih =>
    rw [List.replace_cons]
    split
    · next e => have e : b = a := by simpa using e
                subst e; simp
    · next e =>
      have ne : ¬ a = b := by intro h; subst h; simp at e
      have : b ∈ t := by cases m with
        | head => simp at e
        | tail _ m => exact m
      rw [List.erase_cons_tail (by simpa using ne)]
      exact ((ih this).cons a).trans (.swap ..)

/-- A step changes only the blocks that it names. Every other live block in the whole tree stays,
also when a scope ends or is reset next to it -/
theorem step_changes {a path s s'} (e : step a path s = some s') :
    ∃ gone came, effect a path s gone came ∧ Changes gone came s s' := by
  induction path generalizing s s' with
  | nil =>
    simp only [step] at e
    cases a with
    | alloc size align =>
      simp only [act, Scope.alloc] at e
      split at e <;> cases e
      refine ⟨[], [⟨s.cursor + gapTo s.cursor align, size, align⟩], ⟨rfl, _, rfl⟩, all s, .refl _, ?_⟩
      simp only [all_eq, count]; exact .refl _
    | free b =>
      simp only [act, Scope.free] at e
      split at e
      case isFalse => cases e
      case isTrue m =>
      cases e
      refine ⟨[b], [], ⟨rfl, rfl⟩, s.blocks.erase b ++ allOf s.kids, ?_, by simp [all_eq, count]⟩
      rw [all_eq]
      exact (List.perm_cons_erase m).append_right _
    | resizeInPlace b size align =>
      simp only [act, Scope.resizeInPlace] at e
      split at e
      case isFalse => cases e
      case isTrue m =>
      refine ⟨[b], [⟨b.start, size, align⟩], ⟨rfl, rfl⟩, s.blocks.erase b ++ allOf s.kids, ?_, ?_⟩
      · rw [all_eq]; exact (List.perm_cons_erase m.1).append_right _
      · have := (replace_perm (b' := ⟨b.start, size, align⟩) m.1).append_right (allOf s.kids)
        (repeat' split at e) <;> cases e <;> simp only [all_eq, count] <;> simpa using this
    | reserve slots request =>
      refine ⟨[], [], ⟨rfl, rfl⟩, all s, .refl _, ?_⟩
      simp only [act, Scope.reserve, reserveIn] at e
      (repeat' split at e) <;> cases e
      · exact .refl _
      · simp only [all_eq, List.nil_append]
        exact (allOf_insert rfl).append_left _
    | release i =>
      simp only [act, Scope.release] at e
      split at e
      · cases e
      · next k at_i =>
        cases e
        refine ⟨all k, [], ⟨rfl, k, at_i, rfl⟩, s.blocks ++ allOf (s.kids.eraseIdx i), ?_, by simp [all_eq, count]⟩
        rw [all_eq]
        exact ((allOf_eraseIdx at_i).append_left _).trans perm_middle
    | reset =>
      cases e
      exact ⟨all s, [], ⟨rfl, rfl⟩, [], by simp, by simp [reset, Scope.new, all_eq, allOf]⟩
  | cons i path ih =>
    simp only [step] at e
    split at e
    case h_1 => cases e
    case h_2 k at_i =>
    split at e
    case h_1 => cases e
    case h_2 k' stepped =>
    cases e
    obtain ⟨gone, came, eff, rest, p, p'⟩ := ih stepped
    refine ⟨gone, came, ⟨k, at_i, eff⟩, s.blocks ++ (rest ++ allOf (s.kids.eraseIdx i)), ?_, ?_⟩
    · rw [all_eq]
      refine (((allOf_eraseIdx at_i).trans (p.append_right _)).append_left _).trans ?_
      rw [List.append_assoc]; exact perm_middle
    · simp only [all_eq, count]
      refine (((allOf_set at_i).trans (p'.append_right _)).append_left _).trans ?_
      rw [List.append_assoc]; exact perm_middle

/-! ## Results, for every buffer and every history -/

/-- Every live block is nonempty, aligned and inside the buffer, and no two of them overlap -/
theorem live_blocks_are_safe {base stop s} (le : base ≤ stop) (h : Reachable base stop s) :
    (all s).Pairwise Block.Disjoint ∧
    ∀ b ∈ all s, 0 < b.size ∧ b.start % b.align = 0 ∧ base ≤ b.start ∧ b.stop ≤ stop := by
  have range : s.base = base ∧ s.stop = stop := by
    clear le
    induction h with
    | new => exact ⟨rfl, rfl⟩
    | step _ _ e ih => have := step_range e; omega
  have inv := h.inv le
  refine ⟨inv.memory.1, fun b m => ?_⟩
  have := inv.memory.2 b m; have := inv.aligned b m; omega

/-- A live block of a scope never reaches into the range of one of its children, whether that child
is in use, forgotten or empty -/
theorem blocks_avoid_children {s b k} (h : Inv s) (mb : b ∈ s.blocks) (mk : k ∈ s.kids) :
    b.stop ≤ k.base := by
  cases h with
  | intro blocks kids => have := blocks.mem mb; have := kids.mem mk; omega

/-- `used` is the consumed part of a scope and of every scope below it, `used`, `peak` and the live
count fit into the buffer, and everything between the cursor and the ceiling is free -/
theorem counters_are_exact {s} (h : Inv s) :
    s.used = (s.cursor - s.base) + usedBy s.kids ∧
    s.used ≤ s.peak ∧ s.peak ≤ s.stop - s.base ∧
    s.live = s.blocks.length ∧ s.live ≤ s.cursor - s.base ∧
    s.used - (s.cursor - s.base) ≤ s.stop - s.ceiling ∧
    s.cursor + s.remaining = s.ceiling ∧
    (∀ b ∈ s.blocks, b.stop ≤ s.cursor) ∧ (∀ k ∈ s.kids, s.ceiling ≤ k.base) := by
  have hc := h.ceiling
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  have := blocks.length_le
  have fit : KidsIn s.stop s.ceiling s.kids := kids.recursor (Nat.le_refl _)
  have := fit.used_le (fun k m => (deep k m).fits)
  exact ⟨by omega, peak, room, live, by omega, by omega, by simp only [remaining]; omega,
    fun b m => (blocks.mem m).2.1, fun k m => (fit.mem m).1⟩

/-- With no live blocks and no children, the whole buffer is free again -/
theorem empty_is_free {s} (h : Inv s) (none : s.blocks = []) (alone : s.kids = []) :
    s.used = 0 ∧ s.remaining = s.stop - s.base := by
  obtain ⟨blocks, kids, padded, live, empty, used, peak, room, deep⟩ := h
  have := empty none
  simp only [remaining, ceiling, alone, usedBy] at *; omega

/-- The peak is the largest use since construction or the last reset of the same scope -/
theorem peak_is_highest {a path s s'} (e : step a path s = some s') (h : Inv s) :
    (path = [] ∧ a = .reset ∧ s'.peak = 0) ∨ s'.peak = max s.peak s'.used := by
  cases path with
  | cons i path => right; simp only [step] at e; (repeat' split at e) <;> cases e <;> simp [count]
  | nil =>
    have : s.used ≤ s.peak := by cases h; assumption
    have : max s.peak s.used = s.peak := Nat.max_eq_left this
    cases a
    case reset => cases e; exact .inl ⟨rfl, rfl, rfl⟩
    all_goals
      right
      simp only [step, act, Scope.alloc, Scope.free, Scope.resizeInPlace, Scope.reserve, Scope.release, reserveIn] at e
      (repeat' split at e) <;> cases e <;> simp [count, this]

/-- The definitions are not vacuous, a child can hold a block next to a block of its parent -/
theorem reachable_example :
    ∃ s, Reachable 1 17 s ∧ all s = [⟨4, 4, 4⟩, ⟨1, 2, 1⟩, ⟨13, 2, 1⟩] ∧ s.used = 9 := by
  refine ⟨_, .step (a := .alloc 2 1) (path := [0]) (.step (a := .alloc 4 4) (path := [])
    (.step (a := .reserve 4 (some 4)) (path := []) (.step (a := .alloc 2 1) (path := []) .new
      ⟨by decide, by decide⟩ rfl) trivial rfl) ⟨by decide, by decide⟩ rfl) ⟨by decide, by decide⟩ rfl, ?_, ?_⟩ <;> rfl

end Scope
