;; No waiting or host scheduling. poll itself is unavailable.
(module
  (func (export "[method]pollable.block") (param i32))
  (func (export "[method]pollable.ready") (param i32) (result i32) (i32.const 1))
  (func (export "[resource-drop]pollable") (param i32))
  (func (export "poll") (param i32 i32 i32) unreachable))
