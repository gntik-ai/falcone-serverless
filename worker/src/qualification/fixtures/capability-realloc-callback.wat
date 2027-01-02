(component
  (import "falcone:host/events@0.2.0" (instance $events
    (type $error-type (variant (case "denied") (case "limit-exceeded") (case "timeout") (case "cancelled")))
    (export "host-error" (type $error (eq $error-type)))
    (export "publish" (func (param "destination" string) (param "payload" (list u8)) (result (result (error $error)))))))
  (core module $memory
    (memory (export "memory") 1 1)
    (data (i32.const 64) "\ff")
    (data (i32.const 1024) "orders")
    (data (i32.const 65530) "orders"))
  (core instance $memory (instantiate $memory))
  (alias core export $memory "memory" (core memory $memory))
  (alias export $events "publish" (func $publish))
  (core func $publish (canon lower (func $publish) (memory $memory)))
  (core module $guest
    (import "host" "memory" (memory 1 1))
    (import "host" "publish" (func $publish (param i32 i32 i32 i32 i32)))
    ;; Canonical lowering invokes realloc before entering consume. Calling a
    ;; component import here must trap before the capability binding is entered.
    (func (export "realloc") (param i32 i32 i32 i32) (result i32)
      (call $publish (i32.const 1024) (i32.const 6)
        (i32.const 0) (i32.const 0) (i32.const 0))
      (i32.const 2048))
    (func (export "consume") (param i32 i32)))
  (core instance $host (export "memory" (memory $memory)) (export "publish" (func $publish)))
  (core instance $guest (instantiate $guest (with "host" (instance $host))))
  (func (export "consume") (param "input" string)
    (canon lift (core func $guest "consume") (memory $memory)
      (realloc (func $guest "realloc")))))
