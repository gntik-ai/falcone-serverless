// Package oci observes OCI prerequisites and revisions without any write API.
// Callers supply authenticated tenant identity and operator-owned values/bindings.
// There is deliberately no default enforcement provider or runtime wiring.
package oci

import (
	"context"

	"github.com/gntik-ai/falcone-serverless/controller/internal/bindings"
	"github.com/gntik-ai/falcone-serverless/controller/internal/preflight"
	"github.com/gntik-ai/falcone-serverless/controller/internal/status/poolstatus"
)

type Confirmation struct {
	Namespace string
	Enforced  bool
}
type EnforcementChecker interface {
	Check(context.Context, string) (Confirmation, error)
}
type SecretReader interface {
	SecretExists(context.Context, string, string) (bool, error)
}

// Check skips every dependency when disabled. Missing namespace prevents scoped
// reads, but never suppresses independent missing-reference/enforcement reasons.
func Check(ctx context.Context, tenant string, b *bindings.Set, v preflight.Values, secrets SecretReader, checker EnforcementChecker) poolstatus.OCIStatus {
	s := poolstatus.OCIStatus{TenantID: tenant, Mode: "disabled", Reasons: []string{}}
	if !v.OCIEnabled {
		return s
	}
	s.Mode = "enabled"
	s.PullSecretName = v.PlatformRegistryPullSecretName
	ns := b.OCINamespace(tenant)
	add := func(reason string) { s.Mode = "blocked"; s.Reasons = append(s.Reasons, reason) }
	if ns == "" {
		add("oci_namespace_missing")
	}
	if s.PullSecretName == "" {
		add("pull_secret_reference_missing")
	} else if ns != "" {
		if secrets == nil {
			add("pull_secret_unverified")
		} else {
			exists, err := secrets.SecretExists(ctx, ns, s.PullSecretName)
			if err != nil {
				add("pull_secret_unverified")
			} else if !exists {
				add("pull_secret_absent")
			}
		}
	}
	confirmed := false
	if ns != "" && checker != nil {
		c, err := checker.Check(ctx, ns)
		confirmed = err == nil && c.Enforced && c.Namespace == ns
	}
	if !confirmed {
		add("network_policy_enforcement_unconfirmed")
	}
	return s
}

// RevisionRef contains trusted resource names for a single revision. Namespace
// always comes from the authenticated tenant's binding, never this reference.
type RevisionRef struct{ Revision, Deployment, Service string }
type RevisionReader interface {
	Deployment(context.Context, string, string) (exists, ready bool, err error)
	HeadlessService(context.Context, string, string) (bool, error)
}

// ObserveRevision is independent of Check and remains usable for blocked tenants.
// Errors are returned, never translated into a successful observation.
func ObserveRevision(ctx context.Context, tenant string, b *bindings.Set, ref RevisionRef, reader RevisionReader) (poolstatus.Revision, error) {
	materialized := false
	r := poolstatus.Revision{Revision: ref.Revision, Materialized: &materialized}
	ns := b.OCINamespace(tenant)
	if ns == "" || reader == nil {
		return r, bindings.ErrUnavailable
	}
	exists, ready, err := reader.Deployment(ctx, ns, ref.Deployment)
	if err != nil {
		return r, err
	}
	service, err := reader.HeadlessService(ctx, ns, ref.Service)
	if err != nil {
		return r, err
	}
	materialized = exists && service
	r.Ready = exists && ready
	return r, nil
}
