(component
  ;; IMPORTS
  (type $bytes (list u8))
  (type $error (variant (case "invalid-input" string) (case "failed" string)))
  (type $result (result $bytes (error $error)))
  (type $handle (func (param "params" $bytes) (result $result)))
  (core module $guest
    ;; CORE_IMPORTS
    (memory (export "memory") 64)
    (global $heap (mut i32) (i32.const 64))
    (func (export "realloc") (param i32 i32 i32) (param $size i32) (result i32)
      (local $ptr i32)
      global.get $heap local.tee $ptr local.get $size i32.add global.set $heap
      local.get $ptr)
    (func (export "handle") (param $ptr i32) (param $len i32) (result i32)
      global.get $heap i32.const 1 i32.add global.set $heap
         i32.const 32 i32.const 32 i32.load8_u i32.const 1 i32.add i32.store8
         i32.const 33 global.get $heap i32.const 65 i32.sub i32.store8
         i32.const 4 i32.const 32 i32.store
         i32.const 8 i32.const 2 i32.store
         i32.const 0 return
      i32.const 4 local.get $ptr i32.store
      i32.const 8 local.get $len i32.store
      i32.const 0)
  )
  (core instance $guest (instantiate $guest ;; CORE_ARGS
  ))
  (func $handle (type $handle) (canon lift (core func $guest "handle")
    (memory $guest "memory") (realloc (func $guest "realloc")) string-encoding=utf8))
  (instance $handler
    (export "handler-error" (type $error))
    (export "handle" (func $handle)))
  (export "falcone:host/handler@0.2.0" (instance $handler))
)
