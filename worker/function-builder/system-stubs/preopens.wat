;; No directories or files exist in a Function.
(module
  (import "main" "memory" (memory 1))
  (func (export "get-directories") (param i32)
    (i32.store (local.get 0) (i32.const 0))
    (i32.store offset=4 (local.get 0) (i32.const 0))))
