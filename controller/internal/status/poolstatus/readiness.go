package poolstatus

// RevisionReadiness binds fresh pool probe evidence to the desired immutable
// artifact. Observers must resolve both pins from trusted desired/observed state
// in the authoritative pool scope. Empty pins and duplicate observations fail
// closed. A probe passes only when its result is "Passed".
type RevisionReadiness struct {
	Revision         string
	Artifact         string
	ObservedArtifact string
	StartupProbe     string
	ReadinessProbe   string
}

func gateRevisions(revisions []Revision, observations []RevisionReadiness) []Revision {
	out := make([]Revision, len(revisions))
	for i, revision := range revisions {
		condition := "StartupProbePending"
		var evidence RevisionReadiness
		count := 0
		for _, observation := range observations {
			if observation.Revision == revision.Revision {
				evidence = observation
				count++
			}
		}
		if count == 1 {
			switch {
			case evidence.Artifact == "" || evidence.Artifact != evidence.ObservedArtifact:
				condition = "ArtifactMismatch"
			case evidence.StartupProbe == "Failed":
				condition = "StartupProbeFailed"
			case evidence.StartupProbe != "Passed":
			case evidence.ReadinessProbe == "Failed":
				condition = "ReadinessProbeFailed"
			case evidence.ReadinessProbe != "Passed":
				condition = "ReadinessProbePending"
			default:
				condition = ""
			}
		}
		routable := revision.Ready && condition == "" && (revision.Materialized == nil || *revision.Materialized)
		revision.Ready = routable
		revision.Routable = &routable
		revision.ProbeCondition = condition
		out[i] = revision
	}
	return out
}
