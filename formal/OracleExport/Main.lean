/-
# `lake exe oracle` (placeholder)

Writes one differential-oracle vector file per model to `formal/oracle/`
(or to the directory given as the only argument). The vector generator
arrives in T1.10; this placeholder keeps the executable target resolvable
from the T1.1 skeleton.
-/
def main (_args : List String) : IO UInt32 := do
  IO.println "nasca oracle export placeholder: vectors arrive in T1.10"
  return 0
