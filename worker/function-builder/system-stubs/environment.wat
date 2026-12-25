;; Empty environment/arguments and no working directory. Share the guest memory.
(module
  (import "main" "memory" (memory 1))
  (func $empty (param i32)
    (i32.store (local.get 0) (i32.const 0))
    (i32.store offset=4 (local.get 0) (i32.const 0)))
  (export "get-environment" (func $empty))
  (export "get-arguments" (func $empty))
  (func (export "initial-cwd") (param i32)
    (i32.store8 (local.get 0) (i32.const 0))))
