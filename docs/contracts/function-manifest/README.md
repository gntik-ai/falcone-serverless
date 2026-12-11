# Declarative function manifest

[v1 schema](v1/function-manifest.schema.json) is JSON Schema 2020-12. This is
user deployment intent, separate from the immutable
[revision runtime manifest](../revision-runtime-manifest.md) and worker API.

## Versions and defaults

Only `manifestVersion: "1"` is supported. The version is required, with no
implicit version or coercion of numeric versions. Unknown versions and fields
are rejected; producers must select a supported version explicitly. There is no
published v0 compatibility format. Future incompatible shapes require a new
version; readers must reject versions they do not support, never reinterpret
them as v1. Existing revision-manifest v1 records keep their separate contract.

The following table is checked against every schema `default` annotation by the
drift test. JSON Schema defaults are annotations, not mutations: producers apply
these defaults before making a revision, and persist the resolved mode.

| Path | Default (JSON) |
| --- | --- |
| runtime | {"mode":"wasm"} |
| runtime.mode | "wasm" |

Omitting `runtime`, or providing `{}`, therefore selects Wasm. Explicit `oci`
never defaults or falls back to Wasm. No other field has a static default.
Omitted `base` in Wasm intent requests platform default catalog resolution;
Falcone must resolve and pin it before creating a revision. The schema contains
no environment-dependent catalog alias or resource defaults.

## Fields

All objects are closed. `runtime.mode` accepts `wasm` or `oci`. Optional `base`
is a tagged union using the worker API's field vocabulary:

- Catalog: `kind: catalog`, `id`, `version`, `digest`. `id` and `version` together
  express id@version; versions are exact three-part numeric pins, never aliases.
- BYO: `kind: byo`, `image_digest`, `signer_identity`, `attestation_ref`.
  Signer and attestation strings must be nonempty; all digests use `sha256:`
  and 64 lowercase hexadecimal digits. Fields cannot cross union branches.

OCI requires `base`, `image` and `resources.oci`. `image` is a repository reference
pinned with `@sha256:…`, not a tag. It identifies the function image; a catalog
base digest identifies its base, and is not necessarily the same digest.
`resources.oci` requires positive integer `cpu_millis` (millicores),
`memory_bytes`, `ephemeral_storage_bytes` and `tmp_bytes` (bytes). These declare
limits, not pod specifications; no security-context overrides are accepted.
The platform must enforce quota maxima and ensure tmp fits ephemeral storage.
Wasm intent rejects `image` and `resources`; Wasm resource budgets belong to
its selected profile and immutable revision record.

Schema validation checks shape only. Falcone owns OCI project authorization,
BYO permission, catalog visibility and lifecycle, image ancestry, signature and
attestation verification, mirroring, quotas and admission before any write.
Passing this schema never authorizes execution or supplies secrets. OCI retains
ADR 0010's restricted pods, shim and mandatory network enforcement. No tenant
Dockerfiles or build hooks are part of this format. This publication changes no
runtime or admission implementation. R3 integration still requires independent
review and explicit operator approval before merge.

`worker/tests/function_manifest_contract.rs` validates the compatibility fixtures
and checks the complete documented default table against schema annotations.
