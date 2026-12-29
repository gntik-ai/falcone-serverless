use super::*;
use serde_json::{Value as Json, json};

fn raw() -> Json {
    serde_json::from_str(CATALOGUE_JSON).unwrap()
}

fn load(v: &Json) -> Result<Catalogue, CatalogueError> {
    Catalogue::parse(&v.to_string())
}

fn names(c: &Catalogue, component: Component) -> Vec<&str> {
    c.metrics()
        .iter()
        .filter(|m| m.component == component)
        .map(|m| m.name.as_str())
        .collect()
}

#[test]
fn catalogue_has_exactly_the_listed_metrics() {
    let c = embedded_catalogue().unwrap();
    assert_eq!(raw()["version"], 1);
    let rp = ["runtime_mode", "profile"];
    let expected: Vec<(&str, MetricKind, Vec<&str>)> = {
        use MetricKind::*;
        let mut v = vec![];
        for n in [
            "warm_start_seconds",
            "cold_start_seconds",
            "queue_wait_seconds",
            "execution_seconds",
        ] {
            v.push((n, Histogram, rp.to_vec()));
        }
        for n in ["guest_memory_bytes", "host_memory_bytes"] {
            v.push((n, Gauge, rp.to_vec()));
        }
        v.push((
            "invocation_outcomes_total",
            Counter,
            vec!["runtime_mode", "profile", "outcome"],
        ));
        v.push((
            "security_denials_total",
            Counter,
            vec!["runtime_mode", "profile", "denial_kind"],
        ));
        v.push(("cleanup_failures_total", Counter, rp.to_vec()));
        v.push(("last_update_timestamp_seconds", Gauge, vec!["runtime_mode"]));
        v.push((
            "label_rejections_total",
            Counter,
            vec!["runtime_mode", "reason"],
        ));
        let pool = vec!["runtime_mode", "profile", "pool"];
        v.push(("pool_capacity", Gauge, pool.clone()));
        v.push(("pool_replicas", Gauge, pool.clone()));
        v.push(("activation_seconds", Histogram, pool));
        v.push((
            "last_reconcile_timestamp_seconds",
            Gauge,
            vec!["runtime_mode"],
        ));
        v.push((
            "oci_cold_start_phase_seconds",
            Histogram,
            vec!["runtime_mode", "phase"],
        ));
        for n in [
            "deployed_functions",
            "websocket_connections",
            "broker_lag_messages",
        ] {
            v.push((n, Gauge, vec!["runtime_mode"]));
        }
        v.push(("oldest_queued_age_seconds", Gauge, rp.to_vec()));
        v.push(("dlq_depth", Gauge, vec!["runtime_mode", "trigger_kind"]));
        v.push(("messages_total", Counter, vec!["runtime_mode", "direction"]));
        v.push((
            "triggered_invocations_total",
            Counter,
            vec!["runtime_mode", "trigger_kind"],
        ));
        v.push((
            "retries_total",
            Counter,
            vec!["runtime_mode", "trigger_kind"],
        ));
        v.push(("admission_queue_wait_seconds", Histogram, rp.to_vec()));
        v
    };
    assert_eq!(expected.len(), 25);
    assert_eq!(c.metrics().len(), 25);
    for (name, kind, labels) in expected {
        let m = c.metric(name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(m.kind, kind, "{name}");
        assert_eq!(m.labels, labels, "{name}");
    }
    assert_eq!(names(&c, Component::Worker).len(), 11);
    assert_eq!(names(&c, Component::Controller).len(), 5);
    assert_eq!(names(&c, Component::Falcone).len(), 9);
}

#[test]
fn label_domains_are_closed_and_runtime_mode_is_universal() {
    let c = embedded_catalogue().unwrap();
    let want: [(&str, &[&str]); 8] = [
        ("runtime_mode", &["wasm", "oci"]),
        ("profile", &["interactive", "analysis"]),
        (
            "phase",
            &["image_pull", "pod_start", "init", "contract_probe"],
        ),
        (
            "outcome",
            &["success", "error", "timeout", "interrupted", "cancelled"],
        ),
        (
            "denial_kind",
            &[
                "undeclared_import",
                "egress",
                "capability",
                "resource_limit",
            ],
        ),
        ("direction", &["ingress", "egress"]),
        (
            "trigger_kind",
            &[
                "http", "kafka", "storage", "webhook", "schedule", "workflow",
            ],
        ),
        (
            "reason",
            &[
                "unknown_metric",
                "unknown_key",
                "unknown_value",
                "function_supplied",
            ],
        ),
    ];
    assert_eq!(c.domains().len(), want.len());
    for (label, values) in want {
        assert_eq!(c.domain(label).unwrap(), values, "{label}");
    }
    assert!(
        c.metrics()
            .iter()
            .all(|m| m.labels.iter().any(|l| l == "runtime_mode"))
    );

    let mut extra = raw();
    extra["metrics"][0]["function_id"] = json!("x");
    assert_eq!(load(&extra), Err(CatalogueError::Malformed));

    let mut open = raw();
    open["metrics"][0]["labels"]
        .as_array_mut()
        .unwrap()
        .push(json!("function_id"));
    assert_eq!(load(&open), Err(CatalogueError::UnknownDomain));

    let mut no_mode = raw();
    no_mode["metrics"][0]["labels"] = json!(["profile"]);
    assert_eq!(load(&no_mode), Err(CatalogueError::MissingRuntimeMode));
}

#[test]
fn histogram_buckets_are_the_twelve_listed() {
    let v = raw();
    let buckets: Vec<f64> = serde_json::from_value(v["histogram_buckets"].clone()).unwrap();
    assert_eq!(
        buckets,
        [
            0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0
        ]
    );
    assert!(buckets.windows(2).all(|w| w[0] < w[1]));
    let mut thirteen = raw();
    thirteen["histogram_buckets"]
        .as_array_mut()
        .unwrap()
        .push(json!(60));
    assert_eq!(load(&thirteen), Err(CatalogueError::Buckets));
}

#[test]
fn worst_case_series_fit_their_budgets() {
    let c = embedded_catalogue().unwrap();
    assert_eq!(c.max_pools(), 200);
    for (component, series, budget) in [
        (Component::Worker, 298, 500),
        (Component::Controller, 3522, 4000),
        (Component::Falcone, 110, 200),
    ] {
        assert_eq!(c.worst_case_series(component), Ok(series));
        assert_eq!(c.budget(component), budget);
        assert!(series <= budget);
    }
    let mut tight = raw();
    tight["series_budgets"]["worker"] = json!(297);
    assert_eq!(load(&tight), Err(CatalogueError::BudgetExceeded));
    let mut huge = raw();
    huge["max_pools"] = json!(u64::MAX);
    assert_eq!(load(&huge), Err(CatalogueError::Overflow));
}

fn pools(n: usize) -> PoolConfig {
    let mut pools: Vec<PoolEntry> = (0..n)
        .map(|i| PoolEntry {
            id: format!("p{i}"),
            runtime_mode: "oci".into(),
            profile: "interactive".into(),
        })
        .collect();
    if n >= 2 {
        pools[0] = PoolEntry {
            id: "p0".into(),
            runtime_mode: "wasm".into(),
            profile: "interactive".into(),
        };
    }
    PoolConfig {
        pools,
        bound_pool: "p0".into(),
    }
}

fn registry(config: &PoolConfig) -> Registry {
    Registry::from_embedded(config).unwrap()
}

fn ok(name: &'static str, v: &'static str) -> Label<'static> {
    Label::worker(name, v)
}

#[test]
fn records_with_runtime_mode_from_the_binding() {
    let r = registry(&pools(2));
    let success = [ok("outcome", "success")];
    r.counter_add("invocation_outcomes_total", &success, 1)
        .unwrap();
    r.counter_add("invocation_outcomes_total", &success, 1)
        .unwrap();
    r.gauge_set("host_memory_bytes", &[], 1024.0).unwrap();
    r.histogram_observe("execution_seconds", &[], 0.2).unwrap();
    let s = r.snapshot();
    let base = [("runtime_mode", "wasm"), ("profile", "interactive")];
    let with_outcome = [base[0], base[1], ("outcome", "success")];
    assert_eq!(
        s.find("invocation_outcomes_total", &with_outcome)
            .unwrap()
            .value,
        Value::Counter(2)
    );
    assert_eq!(
        s.find("host_memory_bytes", &base).unwrap().value,
        Value::Gauge(1024.0)
    );
    match &s.find("execution_seconds", &base).unwrap().value {
        Value::Histogram {
            count,
            sum,
            buckets,
        } => {
            assert_eq!((*count, *sum), (1, 0.2));
            assert_eq!(buckets.len(), 12);
            assert_eq!(buckets.iter().find(|(le, _)| *le == 0.25).unwrap().1, 1);
            assert_eq!(buckets.iter().find(|(le, _)| *le == 0.1).unwrap().1, 0);
        }
        other => panic!("{other:?}"),
    }
    assert!(
        s.samples
            .iter()
            .all(|x| x.label("runtime_mode") == Some("wasm"))
    );
}

#[test]
fn registries_are_isolated_per_binding() {
    let wasm = registry(&pools(2));
    let mut config = pools(2);
    config.bound_pool = "p1".into();
    let oci = registry(&config);
    wasm.histogram_observe("execution_seconds", &[], 0.1)
        .unwrap();
    let before = wasm.snapshot();
    oci.histogram_observe("execution_seconds", &[], 0.2)
        .unwrap();
    assert_eq!(wasm.snapshot(), before);
    let s = oci.snapshot();
    let sample = s
        .find(
            "execution_seconds",
            &[("runtime_mode", "oci"), ("profile", "interactive")],
        )
        .unwrap();
    assert_eq!(sample.label("runtime_mode"), Some("oci"));
}

fn rejections(r: &Registry, reason: &str) -> Value {
    let mode = r.binding().runtime_mode.clone();
    r.snapshot()
        .find(
            "label_rejections_total",
            &[("runtime_mode", &mode), ("reason", reason)],
        )
        .unwrap()
        .value
        .clone()
}

#[test]
fn function_supplied_labels_are_refused() {
    let r = registry(&pools(2));
    let before = r.snapshot().series_count();
    for label in [
        Label::function("outcome", "success"),
        Label::function("runtime_mode", "wasm"),
    ] {
        let err = r
            .counter_add("invocation_outcomes_total", &[label], 1)
            .unwrap_err();
        assert_eq!(err, RecordError::Rejected("function_supplied"));
    }
    assert_eq!(rejections(&r, "function_supplied"), Value::Counter(2));
    assert_eq!(r.snapshot().series_count(), before);
}

#[test]
fn unknown_keys_values_and_metrics_are_refused() {
    let r = registry(&pools(2));
    let before = r.snapshot().series_count();
    let cases: [(&str, Vec<Label<'static>>, &str); 5] = [
        (
            "invocation_outcomes_total",
            vec![ok("function_id", "f1")],
            "unknown_key",
        ),
        (
            "invocation_outcomes_total",
            vec![ok("runtime_mode", "oci"), ok("outcome", "success")],
            "unknown_key",
        ),
        (
            "invocation_outcomes_total",
            vec![ok("outcome", "crashed")],
            "unknown_value",
        ),
        ("no_such_metric", vec![], "unknown_metric"),
        ("pool_capacity", vec![], "unknown_metric"),
    ];
    for (name, labels, reason) in cases {
        let err = r.counter_add(name, &labels, 1).unwrap_err();
        assert_eq!(
            err,
            RecordError::Rejected(match reason {
                "unknown_key" => "unknown_key",
                "unknown_value" => "unknown_value",
                _ => "unknown_metric",
            })
        );
    }
    assert_eq!(rejections(&r, "unknown_key"), Value::Counter(2));
    assert_eq!(rejections(&r, "unknown_value"), Value::Counter(1));
    assert_eq!(rejections(&r, "unknown_metric"), Value::Counter(2));
    assert_eq!(r.snapshot().series_count(), before);
    assert!(
        r.snapshot()
            .find("invocation_outcomes_total", &[])
            .is_none()
    );
}

#[test]
fn pool_config_is_validated() {
    let c = embedded_catalogue().unwrap();
    assert!(pools(200).validate(&c).is_ok());
    assert!(pools(201).validate(&c).is_err());
    let mut unlisted = pools(3);
    unlisted.bound_pool = "other".into();
    assert!(unlisted.validate(&c).is_err());
    let mut bad_mode = pools(3);
    bad_mode.pools[1].runtime_mode = "docker".into();
    assert!(bad_mode.validate(&c).is_err());
    let mut dup = pools(3);
    dup.pools[1].id = "p0".into();
    assert!(dup.validate(&c).is_err());
    assert!(Registry::from_embedded(&pools(201)).is_err());
}

fn controller_revision() -> Catalogue {
    Catalogue::parse(include_str!(
        "../../../docs/contracts/runtime-metrics/v1.1/catalogue.json"
    ))
    .unwrap()
}

#[test]
fn controller_revision_preserves_v1_and_bounds_new_families() {
    let old = embedded_catalogue().unwrap();
    let new = controller_revision();
    for spec in old.metrics() {
        assert_eq!(new.metric(&spec.name), Some(spec));
    }
    assert_eq!(new.domains(), old.domains());
    assert_eq!(new.max_pools(), 200);
    assert_eq!(new.metrics().len(), old.metrics().len() + 5);
    for (name, kind) in [
        ("pool_runtime_unavailable", MetricKind::Gauge),
        ("pool_cleanup_failures_total", MetricKind::Counter),
        ("pool_observation_failures_total", MetricKind::Counter),
        (
            "pool_last_successful_observation_timestamp_seconds",
            MetricKind::Gauge,
        ),
        ("controller_refused_records_total", MetricKind::Counter),
    ] {
        let spec = new.metric(name).unwrap();
        assert_eq!(spec.component, Component::Controller);
        assert_eq!(spec.kind, kind);
        if name == "controller_refused_records_total" {
            assert_eq!(spec.labels, ["runtime_mode", "reason"]);
            assert_eq!(new.metric_series(spec), Ok(8));
        } else {
            assert_eq!(spec.labels, ["runtime_mode", "profile", "pool"]);
            assert_eq!(new.metric_series(spec), Ok(200));
        }
    }
    for (component, total, budget) in [
        (Component::Worker, 298, 500),
        (Component::Controller, 4330, 5000),
        (Component::Falcone, 110, 200),
    ] {
        assert_eq!(new.worst_case_series(component), Ok(total));
        assert_eq!(new.budget(component), budget);
    }
    assert!(pools(200).validate(&new).is_ok());
    assert!(pools(201).validate(&new).is_err());
}

// Contract conformance oracle, not a controller emitter. Validate before allocating
// a series; in particular a record cannot provision its own pool binding.
fn controller_record_valid(c: &Catalogue, config: &PoolConfig, record: &Json) -> bool {
    if record["provenance"] != "trusted" {
        return false;
    }
    let Some(spec) = record["name"].as_str().and_then(|n| c.metric(n)) else {
        return false;
    };
    let Some(labels) = record["labels"].as_object() else {
        return false;
    };
    if spec.component != Component::Controller || labels.len() != spec.labels.len() {
        return false;
    }
    for key in &spec.labels {
        let Some(value) = labels.get(key).and_then(Json::as_str) else {
            return false;
        };
        if key != "pool" && !c.domain(key).is_some_and(|d| d.iter().any(|v| v == value)) {
            return false;
        }
    }
    if spec.labels.iter().any(|k| k == "pool") {
        return config.pools.iter().any(|p| {
            labels["pool"] == p.id
                && labels["runtime_mode"] == p.runtime_mode
                && labels["profile"] == p.profile
        });
    }
    true
}

#[test]
fn controller_revision_negative_records_and_unknown_pools_are_bounded() {
    let c = controller_revision();
    let config = pools(200);
    config.validate(&c).unwrap();
    let valid = json!({"name":"pool_runtime_unavailable", "provenance":"trusted", "labels":{
        "runtime_mode":"wasm", "profile":"interactive", "pool":"p0"
    }});
    assert!(controller_record_valid(&c, &config, &valid));
    let fixtures: Vec<Json> = serde_json::from_str(include_str!(
        "../../../docs/contracts/runtime-metrics/v1.1/conformance.json"
    ))
    .unwrap();
    for fixture in fixtures {
        assert_eq!(
            controller_record_valid(&c, &config, &fixture["record"]),
            fixture["valid"].as_bool().unwrap(),
            "{fixture}"
        );
    }

    let mut series = std::collections::BTreeSet::new();
    for i in 0..10_000 {
        let mut record = valid.clone();
        record["labels"]["pool"] = json!(format!("unknown-{i}"));
        assert!(!controller_record_valid(&c, &config, &record));
        let refusal = json!({"name":"controller_refused_records_total", "provenance":"trusted", "labels":{
            "runtime_mode":"wasm", "reason":"unknown_value"
        }});
        assert!(controller_record_valid(&c, &config, &refusal));
        series.insert(refusal.to_string());
    }
    assert_eq!(series.len(), 1);
    let mut tight: Json = serde_json::from_str(include_str!(
        "../../../docs/contracts/runtime-metrics/v1.1/catalogue.json"
    ))
    .unwrap();
    tight["series_budgets"]["controller"] = json!(4329);
    assert_eq!(load(&tight), Err(CatalogueError::BudgetExceeded));
}

fn cache_revision() -> Catalogue {
    Catalogue::parse(include_str!(
        "../../../docs/contracts/runtime-metrics/v1.2/catalogue.json"
    ))
    .unwrap()
}

#[test]
fn cache_revision_preserves_v1_1_and_bounds_the_new_worker_families() {
    let old = controller_revision();
    let new = cache_revision();
    for spec in old.metrics() {
        assert_eq!(new.metric(&spec.name), Some(spec));
    }
    assert_eq!(new.domains(), old.domains());
    assert_eq!(new.max_pools(), old.max_pools());
    assert_eq!(new.metrics().len(), old.metrics().len() + 2);
    for (name, kind) in [
        ("code_cache_size_bytes", MetricKind::Gauge),
        ("code_cache_removals_total", MetricKind::Counter),
    ] {
        let spec = new.metric(name).unwrap();
        assert_eq!(spec.component, Component::Worker);
        assert_eq!(spec.kind, kind);
        assert_eq!(spec.labels, ["runtime_mode"]);
        assert_eq!(new.metric_series(spec), Ok(2));
    }
    for (component, total) in [
        (Component::Worker, 302),
        (Component::Controller, 4330),
        (Component::Falcone, 110),
    ] {
        assert_eq!(new.worst_case_series(component), Ok(total));
        assert_eq!(new.budget(component), old.budget(component));
    }
}
