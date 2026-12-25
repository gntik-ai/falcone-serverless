;; Guest-local stream handle; no host stdio access.
(module (func (export "get-stdin") (result i32) (i32.const 1)))
