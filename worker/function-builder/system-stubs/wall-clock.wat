;; Synthetic 2000-01-01 only; no real clock is available in this beta.
(module
  (import "main" "memory" (memory 1))
  (func (export "now") (param i32)
    (i64.store (local.get 0) (i64.const 946684800))
    (i32.store offset=8 (local.get 0) (i32.const 0))))
