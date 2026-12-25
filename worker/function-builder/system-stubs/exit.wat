;; Process exit cannot terminate the worker.
(module (func (export "exit") (param i32) unreachable))
