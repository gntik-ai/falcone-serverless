;; No host I/O. Trusted TinyGo hooks route printed text to the bounded WIT log sink.
(module
  (import "main" "memory" (memory 1))
  (func (export "[method]input-stream.blocking-read") (param i32 i64 i32)
    ;; err(closed)
    (i32.store8 (local.get 2) (i32.const 1))
    (i32.store8 offset=4 (local.get 2) (i32.const 1)))
  (func (export "[method]output-stream.blocking-write-and-flush") (param i32 i32 i32 i32)
    (i32.store8 (local.get 3) (i32.const 0)))
  (func (export "[method]output-stream.blocking-flush") (param i32 i32)
    (i32.store8 (local.get 1) (i32.const 0)))
  (func (export "[resource-drop]input-stream") (param i32))
  (func (export "[resource-drop]output-stream") (param i32)))
