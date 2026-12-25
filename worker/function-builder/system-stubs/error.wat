;; Guest-local WASI I/O error handles only.
(module
  (func (export "[resource-drop]error") (param i32))
  (func (export "[method]error.to-debug-string") (param i32 i32) unreachable))
