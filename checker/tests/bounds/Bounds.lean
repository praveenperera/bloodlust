-- Local certificates for the productive grammar and the projected control graph
-- A value at or above the cutoff carries no numeric claim
def cutoff : Nat := 2^64

def covers (parent cost left right cap : Nat) : Bool :=
  decide (parent ≥ cutoff ∨ cost + min left cap + right ≤ parent)

-- Zero is an empty child. A production has up to two children
-- Only a completed guarded call carries a cap below cutoff
inductive Trace (rule : Nat → Nat → Nat → Nat → Nat → Prop) : Nat → Nat → Prop where
  | empty : Trace rule 0 0
  | step {p c l r cap x y} : rule p c l r cap → Trace rule l x → Trace rule r y →
    (cap < cutoff → x ≤ cap) →
    Trace rule p (c + x + y)

theorem upperBound {rule : Nat → Nat → Nat → Nat → Nat → Prop} (value : Nat → Nat)
    (localBound : ∀ p c l r cap, rule p c l r cap → covers (value p) c (value l) (value r) cap = true)
    {p n} (path : Trace rule p n) (finite : value p < cutoff) : n ≤ value p := by
  induction path with
  | empty => exact Nat.zero_le _
  | @step p c l r cap x y prod _ _ guard left right =>
    have h := localBound p c l r cap prod
    simp only [covers, decide_eq_true_eq] at h
    have lhs : x ≤ min (value l) cap := by
      by_cases smaller : value l ≤ cap
      · specialize left (by omega)
        omega
      · specialize guard (by omega)
        omega
    have rfin : value r < cutoff := by omega
    specialize right rfin
    omega

inductive Walk (edge : Nat → Nat → Prop) : Nat → Nat → Prop where
  | stay (v) : Walk edge v v
  | more {u v w} : edge u v → Walk edge v w → Walk edge u w

-- Missing information uses the full graph and a bit set at each affected site
def keeps (source target : Nat) : Bool := decide (target ≤ source)

theorem propagates {edge : Nat → Nat → Prop} (flag : Nat → Nat)
    (localFlag : ∀ a b, edge a b → keeps (flag a) (flag b) = true)
    {u v} (path : Walk edge u v) : flag v ≤ flag u := by
  induction path with
  | stay => exact Nat.le_refl _
  | more link _ ih => exact Nat.le_trans ih (of_decide_eq_true (localFlag _ _ link))

-- For a tick-free transfer, equality of ranks requires a reported edge
def ranked (source target reported : Nat) : Bool :=
  decide (target ≤ source ∧ (target = source → reported = 1))

theorem cycleReported {free : Nat → Nat → Prop} (rank : Nat → Nat) (reported : Nat → Nat → Nat)
    (localRank : ∀ a b, free a b → ranked (rank a) (rank b) (reported a b) = true)
    {u v} (link : free u v) (back : Walk free v u) : reported u v = 1 := by
  have down : ∀ a b, free a b → keeps (rank a) (rank b) = true := by
    intro a b e
    have h := localRank a b e
    simp only [ranked, decide_eq_true_eq] at h
    exact decide_eq_true h.1
  have h := localRank u v link
  simp only [ranked, decide_eq_true_eq] at h
  exact h.2 (Nat.le_antisymm h.1 (propagates rank down back))

-- Replay obligations from the Rust implementation through the predicates above
def main : IO Unit := do
  let input ← IO.getStdin
  let mut counts := 0
  let mut flags := 0
  let mut edges := 0
  repeat
    let line ← input.getLine
    if line.isEmpty then break
    let row ← (line.trimAscii.toString.splitOn " ").mapM fun token => do
      let some n := token.toNat? | throw (IO.userError "invalid number")
      pure n
    match row with
    | [0, p, c, l, r, cap] =>
      unless covers p c l r cap do throw (IO.userError s!"bound failed {row}")
      counts := counts + 1
    | [1, a, b] =>
      unless keeps a b do throw (IO.userError s!"unknown lost {row}")
      flags := flags + 1
    | [2, a, b, m] =>
      unless ranked a b m do throw (IO.userError s!"cycle missed {row}")
      edges := edges + 1
    | _ => throw (IO.userError "invalid obligation")
  unless counts > 0 && flags > 0 && edges > 0 do throw (IO.userError "incomplete replay")
  IO.println s!"Lean replay passed for {counts} rules, {flags} flags and {edges} free edges"
