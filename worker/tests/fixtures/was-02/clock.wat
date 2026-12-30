;; Calls falcone:host/clock.now `calls` times, or without end for 0.
(component
  (import "falcone:host/clock@0.2.0" (instance $clock
    (type $kind-type (enum "utc" "steady"))
    (export "clock-kind" (type $kind (eq $kind-type)))
    (export "now" (func (param "kind" $kind) (result u64)))))
  (alias export $clock "now" (func $now))
  (core func $now (canon lower (func $now)))
  (core module $guest
    (import "host" "now" (func $now (param i32) (result i64)))
    (func (export "run") (param $calls i32) (result i32) (local $done i32)
      (loop $next
        (drop (call $now (i32.const 1)))
        (local.set $done (i32.add (local.get $done) (i32.const 1)))
        (br_if $next (i32.ne (local.get $done) (local.get $calls))))
      (local.get $done)))
  (core instance $host (export "now" (func $now)))
  (core instance $guest (instantiate $guest (with "host" (instance $host))))
  (func (export "run") (param "calls" u32) (result u32)
    (canon lift (core func $guest "run"))))
