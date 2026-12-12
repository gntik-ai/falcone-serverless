# Platform service identity v1

Normative SEC-01 acceptance criterion 4 contract, under
[ADR 0010](../../../adr/0010-oci-execution-mode-and-base-catalog.md) and
[FR-SEC-01 / SEC-01](../../../falcone-serverless-design.md).
`identity.schema.json` validates a deployment's public identity metadata; fixtures
are synthetic and contain no certificates or credentials. The worker integration
test `platform_service_identity_contract` runs in the existing cargo/CI suite.
This contract defines requirements, not an implemented TLS listener or issuer.

The callee audience registry is closed: exactly one reservation each for
`oci-shim`, `image-intake`, and `image-assembler`. Dispatcher is a caller identity,
not another callee audience. An audience is not a permission grant. Falcone owns
realm and trust policy: use its explicit issuer/realm allow-list, signature and
algorithm checks, lifetime bounds, and bounded JWKS caching/rotation (FR-SEC-01).
No realm, issuer, CA or authorization is learned from an incoming request. This
contract does not invent a separate Keycloak realm or relax Falcone authorization.

Each caller/callee identity has a required mutual-TLS binding. `peer_san` is an
exact URI SAN, with format
`spiffe://<trust-domain>/ns/<namespace>/sa/<service-account>/pod/<pod-uid>`.
The deployment resolves all segments from operator-approved placement and workload
identity, never tenant input. The trust domain is operator configured; the example
is not a production default. Names and UID must match the intended peer exactly;
no wildcard, CN, DNS-name or unverified-header fallback is allowed. A SPIFFE-shaped
URI does not require a SPIRE installation.

For dispatcher → shim, both peers validate the certificate chain, validity,
appropriate client/server EKU and exact expected URI SAN. Dispatcher checks the
specific revision's target shim pod identity before sending any request or
execution credential; shim accepts only the configured dispatcher identities.
The shim certificate/private key is mounted only into the shim container. The
localhost tenant hop uses a separate port, an opaque per-attempt handle, and never
the execution credential. Intake and assembler likewise require authenticated,
policy-authorized callers bound to their reserved callee audience.

`operator-openbao-pki` means the operator-approved OpenBao PKI trust bundle,
delivered through the existing External Secrets configuration into a read-only
mount. It is separate from Keycloak JWKS. Peers must not use system/public roots
or trust bundles supplied by tenants. Missing or invalid bundles block service.
`overlap-reload-fail-closed` requires renewal before expiry, atomic reload of
validated certificates and bundles, and overlap of old/new roots for at least the
maximum issued leaf lifetime plus the configured clock-skew allowance. Remove the
old root after that bound; bound connection lifetime and reauthenticate on renewal.
Expired, revoked or untrusted identities fail closed, including during outages;
never disable peer verification to survive rotation. Operators configure lifetimes,
skew and revocation distribution under Falcone trust policy before enablement.

Consumers: OCI-04 shim, OCI-03 image intake, and CAT-03 image assembler must use
this v1 identity contract when their service entry points are implemented. Their
runtime implementations are not present in this checkout; the OCI container
contract's localhost protocol must not be mistaken for this authenticated platform
channel. Runtime enforcement requires separate qualification and Hermes R3 second
review and explicit operator approval before enablement.
