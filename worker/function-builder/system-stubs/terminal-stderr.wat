;; No terminal authority.
(module
  (import "main" "memory" (memory 1))
  (func (export "get-terminal-stderr") (param i32)
    (i32.store8 (local.get 0) (i32.const 0))))
