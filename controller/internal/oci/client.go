package oci

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"
)

const metadataAccept = "application/json;as=PartialObjectMetadata;g=meta.k8s.io;v=v1"

var resourceName = regexp.MustCompile(`^[a-z0-9]([-a-z0-9.]*[a-z0-9])?$`)

// Client exposes GET only. HTTP must use the trusted Kubernetes CA and must not
// follow redirects. Token reloads the projected credential for every request.
// Response bodies and API diagnostic text are never exposed to status callers.
type Client struct {
	APIBase string
	HTTP    *http.Client
	Token   func() (string, error)
	Timeout time.Duration
}

func (c Client) get(ctx context.Context, namespace, apiPrefix, resource, name, accept string, out any) (bool, error) {
	if len(namespace) > 63 || !resourceName.MatchString(namespace) || strings.Contains(namespace, ".") || len(name) > 253 || !resourceName.MatchString(name) {
		return false, errors.New("invalid object scope")
	}
	base, err := url.Parse(c.APIBase)
	if err != nil || base.Host == "" || (base.Scheme != "https" && base.Scheme != "http") || base.User != nil || base.RawQuery != "" || base.Fragment != "" || (base.Path != "" && base.Path != "/") {
		return false, errors.New("invalid Kubernetes endpoint")
	}
	timeout := c.Timeout
	if timeout <= 0 {
		timeout = 10 * time.Second
	}
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, strings.TrimRight(c.APIBase, "/")+apiPrefix+"/namespaces/"+namespace+"/"+resource+"/"+name, nil)
	if err != nil {
		return false, errors.New("object request failed")
	}
	req.Header.Set("Accept", accept)
	if c.Token != nil {
		token, err := c.Token()
		if err != nil {
			return false, errors.New("credential unavailable")
		}
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if c.HTTP == nil {
		return false, errors.New("Kubernetes client unavailable")
	}
	client := *c.HTTP
	client.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	resp, err := client.Do(req)
	if err != nil {
		return false, errors.New("object lookup unverified")
	}
	defer resp.Body.Close()
	if resp.StatusCode == http.StatusNotFound {
		return false, nil
	}
	if resp.StatusCode != http.StatusOK {
		return false, errors.New("object lookup unverified")
	}
	if out != nil {
		if err := json.NewDecoder(io.LimitReader(resp.Body, 1<<20)).Decode(out); err != nil {
			return false, errors.New("object observation invalid")
		}
	}
	return true, nil
}

// SecretExists sends exactly one metadata-only GET and discards the entire body,
// including any data a misconfigured API might return. It yields existence only.
func (c Client) SecretExists(ctx context.Context, ns, name string) (bool, error) {
	return c.get(ctx, ns, "/api/v1", "secrets", name, metadataAccept, nil)
}
func (c Client) Deployment(ctx context.Context, ns, name string) (bool, bool, error) {
	var d struct {
		Metadata struct {
			Generation int64 `json:"generation"`
		} `json:"metadata"`
		Spec struct {
			Replicas *int64 `json:"replicas"`
		} `json:"spec"`
		Status struct {
			ObservedGeneration int64 `json:"observedGeneration"`
			ReadyReplicas      int64 `json:"readyReplicas"`
		} `json:"status"`
	}
	exists, err := c.get(ctx, ns, "/apis/apps/v1", "deployments", name, "application/json", &d)
	desired := int64(1)
	if d.Spec.Replicas != nil {
		desired = *d.Spec.Replicas
	}
	return exists, exists && err == nil && desired > 0 && d.Status.ObservedGeneration >= d.Metadata.Generation && d.Status.ReadyReplicas >= desired, err
}
func (c Client) HeadlessService(ctx context.Context, ns, name string) (bool, error) {
	var s struct {
		Spec struct {
			ClusterIP string `json:"clusterIP"`
		} `json:"spec"`
	}
	exists, err := c.get(ctx, ns, "/api/v1", "services", name, "application/json", &s)
	return exists && s.Spec.ClusterIP == "None", err
}
