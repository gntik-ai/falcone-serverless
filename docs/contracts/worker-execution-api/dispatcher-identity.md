# Worker dispatcher verification (#508)

The [execution API](execution-api-v1.md) consumes Falcone's pinned
platform-service-identity v2, including its permissions table. The service token
identifies the dispatcher; it does not establish an end-user persona or carry
trusted tenant/workspace scope.

Every `POST /v1/execute`, `POST /v1/components` and `POST /v1/cancel` requires a single
`Authorization: Bearer <JWS>` header. Verification precedes reading the request
body, execution admission, artifact loading, compilation, cache access and host
binding. Refusals return HTTP 401 with `code: unauthorized` and
`reason: service_identity_denied`, without echoing any token or claim. Duplicate
Authorization headers are malformed HTTP (400). Connection-capacity and HTTP
framing rejections can occur earlier, and never execute anything.

Only dispatcher → worker execute/cancel grants are implemented; the read-only
[component status](execution-api-v1.md#component-status) request uses the execute grant. `POST /v1/update`
is denied with 401 even for an authenticated dispatcher; the v2 table grants no
update operation. Unknown routes retain 404. No credential is sent to guests.

## Trusted configuration

`service_identity` is available in runtime configuration versions 2 and 3.
`serve` refuses to start without it. The library's absent policy denies all calls;
there is no unsigned, disabled, environment-controlled, or test bypass mode.
Unknown policy keys, including authentication switches, are rejected.

The following identifiers are illustrative public policy, not deployment values.
The operator must bind all audiences distinctly, the dispatcher client id, exact
realm issuers, JWKS endpoints, execution namespace set and tenant/workspace pool
scope from trusted Falcone policy. Do not copy placeholder identifiers to staging.

```toml
[service_identity]
dispatcher_client_id = "configured-dispatcher-client"
namespace = "configured-execution-namespace"
execution_namespaces = ["configured-execution-namespace"]
tenant = "configured-tenant"
workspace = "configured-workspace"

[service_identity.audiences]
worker = "configured-worker-audience"
compiler = "configured-compiler-audience"
falcone-internal = "configured-internal-audience"
oci-shim = "configured-shim-audience"
image-intake = "configured-intake-audience"
image-assembler = "configured-assembler-audience"
admission = "configured-admission-audience"

[[service_identity.issuers]]
issuer = "https://identity.example.invalid/realms/configured-realm"
jwks_endpoint = "https://identity.example.invalid/realms/configured-realm/protocol/openid-connect/certs"
ca_certificate_path = "/etc/falcone/identity-ca.der"
```

HTTPS uses hostname and certificate verification with the mounted DER CA
certificate. Redirects and token-supplied key URLs never establish trust. A trusted
pod-local JWKS agent may instead be configured at `http://127.0.0.1:<port>/<path>`;
HTTP to any other host, including DNS names, is rejected. This loopback transport
is also used by the hermetic tests; it still verifies every JWS. The local agent
is part of the trusted pod, never a tenant guest.

Every audience in the v2 registry must be explicitly configured and pairwise
distinct, so reserved OCI audiences cannot also be worker audiences. Tokens must
have a single string worker audience, an allow-listed issuer, dispatcher `azp`,
and integer `iat`/`exp`: `exp > iat`, lifetime ≤300 seconds, future skew ≤30
seconds and `exp > now - 30`. Only RS256 and ES256 are accepted. Missing or
duplicate claims, invalid signatures, unsupported critical headers, and unknown
keys fail closed. No token claim selects a JWKS endpoint or namespace.

The configured worker namespace must belong to the explicit, nonempty dispatcher
execution namespace set. Request credential tenant/workspace fields must match
the trusted pool scope before any host binding or artifact access. Parameters
cannot override workspace; additional service-token tenant/workspace claims are
ignored. Authentication does not change the execution-credential schema or mint
an end-user identity.

## Cache and qualification

Each allow-listed issuer has a synchronized public-key cache. Entries expire
within 600 seconds. Fetches, including unknown-kid refetches and failed attempts,
are limited to one per issuer per 30 seconds. A new key id is accepted after that
interval and never later than the cache bound when the endpoint is healthy.
An expired or empty cache never authorizes during an outage. An unexpired,
already cached key remains usable until expiry. Failed refreshes never extend
cache lifetime. Key sets, response sizes, queues and network deadlines are bounded.

The hermetic cases in `execute_api_local` exercise valid execute/cancel,
wrong audiences (including all OCI audiences), callers, issuers, signatures,
lifetimes, missing/duplicate claims, empty-cache outage, one real-interval key
rotation, default-denied update, absent policy and tenant/workspace mismatch.
The existing `cluster_execute_api` harness runs this same suite in its restricted
fs-test pod, gated by `FS_TEST_CLUSTER`; production-image qualification remains
separate evidence and requires a digest-pinned image built from this commit.

Deployment requires Falcone to send its dispatcher bearer and falcone-charts to
mount/bind this trusted policy and CA. This repository does not provision realm
clients or change staging. Security-sensitive identity/tenant isolation changes
require the second reviewer and explicit operator approval under Hermes R3.
