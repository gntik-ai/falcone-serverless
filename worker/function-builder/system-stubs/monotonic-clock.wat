;; Synthetic progress only, unrelated to elapsed host time.
(module
  ;; Guest-local always-ready pollables, shared with the poll stand-in.
  (func (export "subscribe-duration") (param i64) (result i32) (i32.const 1))
  (func (export "subscribe-instant") (param i64) (result i32) (i32.const 1))
  (global $t (mut i64) (i64.const 1000))
  (func (export "now") (result i64)
    (global.set $t (i64.add (global.get $t) (i64.const 1000)))
    (global.get $t)))
