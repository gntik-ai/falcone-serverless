;; UTC from falcone:host/clock, the one host interface behind the WASI clocks.
(module
  (import "main" "memory" (memory 1))
  (import "falcone:host/clock@0.2.0" "now" (func $now (param i32) (result i64)))
  (func (export "now") (param i32) (local i64)
    (local.set 1 (call $now (i32.const 0))) ;; clock-kind utc, in milliseconds
    (i64.store (local.get 0) (i64.div_u (local.get 1) (i64.const 1000)))
    (i32.store offset=8 (local.get 0)
      (i32.mul (i32.wrap_i64 (i64.rem_u (local.get 1) (i64.const 1000))) (i32.const 1000000)))))
