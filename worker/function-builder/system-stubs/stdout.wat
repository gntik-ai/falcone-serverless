;; Guest-local stream handle; no host stdio access.
(module (func (export "get-stdout") (result i32) (i32.const 1)))
