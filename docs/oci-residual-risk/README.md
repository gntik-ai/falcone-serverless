# OCI residual-risk publication contract

`index.txt` is the `ctr-residual-risk-register` interface. It is UTF-8 text,
with one publication per nonempty line, no header or comments, and four
ASCII-whitespace-separated fields:

```
<positive decimal version> <vN.md> <64 lowercase hex SHA-256> <YYYY-MM-DD>
```

The SHA-256 covers the exact file bytes, including final newline. File names
are relative to this directory and must match the version (`1` maps to `v1.md`).
Dates are Gregorian calendar dates. Versions are unique and strictly increasing;
the highest version is current. Consumers store the version acknowledged by the
superadmin in the authorization audit record, rather than silently replacing it
with the current version.

Published versions are immutable. Never edit or delete a published register or
its index line: audit records may reference it. Wording corrections and new
evidence go in a new `vN.md` and an appended index line, with a recomputed hash
and publication date. Merge requires R3 second review and explicit operator approval.

Each register uses the six level-two headings established by v1. The Optional
hardening evidence section contains exactly one table entry each for
`hostUsers: false` and `AppArmor runtime/default`, with the columns Hardening,
Status, Probe date, Evidence artifact ID, SHA256 in that order. Fields cannot
contain whitespace or pipes except the fixed hardening labels.

- `unverified`: no verified probe evidence; date, artifact and hash are `-`.
- `available`: the probe demonstrated availability in the tested environment.
- `unavailable`: the probe demonstrated lack of availability in that environment.

Both verified statuses require a valid probe date, a nonempty artifact ID other
than `-`, and a 64-hex SHA256 of the referenced evidence artifact. The register
records references only; probes and artifact verification are separate work.
Optional hardening must never appear in Controls in force, regardless of status.
