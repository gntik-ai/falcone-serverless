# Local worker runner

Run a qualified raw Wasm component with the trusted worker binary and its matching
`artifact-compile-child` binary installed in the same directory:

```sh
falcone-serverless-worker local-run component.wasm params.json local-manifest.json
```

The params file is a JSON object passed unchanged to the handler. The command
prints the legacy `{status, result, logs}` JSON envelope. Invalid inputs and
ungranted imports produce a diagnostic on stderr and a nonzero exit code.
Handler failures produce a failure envelope. Precompiled Wasmtime artifacts and
native executables are refused. Core modules need their qualified component
adapter before they can run, just as on the hosted worker.

The local manifest is a closed JSON object. `grants` is required and uses the
hosted revision manifest's versioned grant records and parser. `imports` explicitly
permits otherwise ambient interfaces (logging, invocation context, progress,
cancellation and supported WASI imports). For a component without imports:

```json
{"grants": []}
```

For a component importing storage and logging:

```json
{
  "grants": [
    {"family":"storage", "interface":"falcone:host/storage@0.2.0",
     "scope":{"prefixes":["example/"]}}
  ],
  "imports": ["falcone:host/logging@0.2.0"]
}
```

The hosted WIT bindings enforce resource scopes. Local storage starts empty and
is discarded after each invocation; event publishing and workflow signaling are
no-ops; workflow start returns `local-execution`. Logging is captured in the
response. Progress operations are denied. HTTP is a denied stub even when a host
grant is present: the runner never opens network connections. No secrets,
platform credentials, filesystem access or environment access are exposed.

Compilation uses the hosted validation, trusted compiler, engine configuration
and invocation limits. The private compilation cache is removed on exit. This
command does not alter hosted pool execution or enable a language profile.
