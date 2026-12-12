package bindings

import (
	"context"
	"encoding/json"
	"errors"
)

type Operation string

const (
	Create Operation = "create"
	Update Operation = "update"
	Delete Operation = "delete"
)

// Write is a verified pool write target. The concrete Kubernetes writer must use
// this target, never copy namespace, name or ownership from an untrusted payload.
// It remains responsible for fresh ownership reads and concurrency preconditions.
type Write struct {
	Operation Operation
	Kind      string
	Identity  Identity
}

// Writer is the boundary implemented by TEN-01.t5's Kubernetes writer.
type Writer interface {
	Write(context.Context, Write) error
}

// Guard validates placement for each call before invoking the writer. It does not
// authorize adoption/deletion of existing resources; owner checks are also needed.
// Leases are controller singleton resources with fixed names under
// ctr-resource-ownership, and are not tenant pool resources.
func (s *Set) Guard(ctx context.Context, w Writer, op Operation, kind string, p DesiredPool) error {
	id, err := s.Verify(p)
	if err != nil {
		return err
	}
	return guardWrite(ctx, w, op, kind, id)
}

func guardWrite(ctx context.Context, w Writer, op Operation, kind string, id Identity) error {
	if op != Create && op != Update && op != Delete {
		return errors.New("unsupported write operation")
	}
	if kind != "Deployment" && kind != "Service" {
		return errors.New("unsupported pool resource kind")
	}
	if w == nil {
		return errors.New("missing pool writer")
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	return w.Write(ctx, Write{Operation: op, Kind: kind, Identity: id})
}

// DesiredOCI identifies a single immutable OCI revision materialization.
type DesiredOCI struct {
	TenantID, Profile, Namespace, Revision string
	Generation                             int64
}

// GuardOCI checks OCI placement before any writer call. Authorization, restricted
// posture and fresh ownership checks remain the concrete writer's responsibility.
func (s *Set) GuardOCI(ctx context.Context, w Writer, op Operation, kind string, p DesiredOCI) error {
	ns := s.OCINamespace(p.TenantID)
	if ns == "" || ns != p.Namespace || p.Profile == "" || p.Revision == "" || p.Generation < 0 {
		return ErrUnavailable
	}
	id := identity(DesiredPool{TenantID: p.TenantID, Profile: p.Profile, Namespace: ns, Generation: p.Generation})
	id.PoolID = digest(p.TenantID, p.Profile, p.Revision)
	id.Name = "falcone-oci-" + id.PoolID
	owner, _ := json.Marshal([]string{p.TenantID, p.Profile, p.Revision})
	id.Owner = string(owner)
	id.revision = p.Revision
	return guardWrite(ctx, w, op, kind, id)
}
