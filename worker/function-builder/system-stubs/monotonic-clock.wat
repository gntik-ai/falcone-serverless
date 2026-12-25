;; Synthetic progress only, unrelated to elapsed host time.
(module
  (global $t (mut i64) (i64.const 1000))
  (func (export "now") (result i64)
    (global.set $t (i64.add (global.get $t) (i64.const 1000)))
    (global.get $t)))
