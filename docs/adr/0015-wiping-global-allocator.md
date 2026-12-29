# ADR 0015: Wiping global allocator in the worker binary

## Status

Accepted boundary — decision SECRETS-R4 of 2026-12-29 for workspace secrets
(#550). R3: independent second review and explicit operator approval remain
required before merge.

## Context

A secret value is to be held for one attempt only and overwritten afterwards, as
far as the language allows. The transport, parsers, canonical lowering and
redaction make copies on the heap, several of them inside libraries. Guarding
single variables cannot reach them all. Rust offers one place every heap block
passes on release: the global allocator, which needs `unsafe impl GlobalAlloc`.

## Decision

Amend ADRs 0012, 0013 and 0014 without changing their boundaries. Permit one
fourth audited Rust module, `worker/src/wiping_alloc.rs`, to use unsafe code
solely to implement `GlobalAlloc` around `System`, installed by the worker
binary (`worker/src/main.rs`) and by nothing else.

The allocator is authorized only while these invariants hold:

1. `dealloc` overwrites the whole block with zeros, with volatile writes, before
   the inner allocator frees it.
2. `realloc` never calls the inner `realloc`: it allocates, copies, wipes the old
   block and frees it. A failed allocation leaves the old block unchanged.
3. `alloc` and `alloc_zeroed` pass through unchanged.
4. The allocator keeps no state, and does not allocate on its own account, lock,
   log or unwind.

No dependency is added.

Measured on 2026-12-29: release worker on two processors, a warm hello call over loopback,
median of two runs (300 calls each for the small component, 40 for the large one).

| Component, secrets named | With the allocator | With the system allocator |
|---|---|---|
| under 4 KiB, none | 1.3–1.4 ms | 1.3–1.4 ms |
| under 4 KiB, one | 2.1–2.3 ms | 2.2 ms |
| padded by 18 MiB, none | 254–258 ms | 243–246 ms |
| padded by 18 MiB, one | 256–258 ms | 244–248 ms |

The large component is the small one with an 18 MiB custom section, not a real language runtime.

## Consequences and evidence

Unit tests in the module wrap an inner allocator that inspects every block before
it is freed. `compiler/tests/isolation/boundary.rs` lists the four audited paths.

Every release of heap memory in the worker process costs a write of the block's
size, and a growing reallocation can no longer happen in place. The compile child
and other binaries never hold secret values and keep the system allocator.

What is not covered is listed in the
[README](../../README.md#workspace-secrets-in-worker-memory): stacks and
registers, kernel and TLS buffers, guest memory, and a killed process.
