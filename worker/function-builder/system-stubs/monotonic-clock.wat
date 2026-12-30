;; Elapsed time from falcone:host/clock. Subscriptions never wait: waiting is unchanged.
(module
  (import "falcone:host/clock@0.2.0" "now" (func $now (param i32) (result i64)))
  ;; Guest-local always-ready pollables, shared with the poll stand-in.
  (func (export "subscribe-duration") (param i64) (result i32) (i32.const 1))
  (func (export "subscribe-instant") (param i64) (result i32) (i32.const 1))
  (func (export "now") (result i64) ;; nanoseconds; clock-kind steady is 1
    (i64.mul (call $now (i32.const 1)) (i64.const 1000000))))
