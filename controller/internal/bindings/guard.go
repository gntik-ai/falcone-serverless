package bindings

import (
	"context"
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
