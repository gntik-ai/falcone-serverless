//! Worker registry: records only catalogue-declared worker metrics, with `runtime_mode` and
//! `profile` taken from the configured pool binding and every other label checked against its
//! closed domain. Refusals count in `label_rejections_total` and never create a series.

use super::catalogue::{
    BUCKETS, Catalogue, CatalogueError, Component, MetricKind, PROFILE, RUNTIME_MODE,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

const REJECTIONS: &str = "label_rejections_total";
const MAX_POOL_ID: usize = 63;

/// Where a label value came from. A function-provenance value is never accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    Worker,
    Function,
}

#[derive(Debug, Clone, Copy)]
pub struct Label<'a> {
    pub key: &'a str,
    pub value: &'a str,
    pub provenance: Provenance,
}

impl<'a> Label<'a> {
    /// A value the worker itself decided, e.g. an outcome it observed.
    pub fn worker(key: &'a str, value: &'a str) -> Self {
        Self {
            key,
            value,
            provenance: Provenance::Worker,
        }
    }

    /// A value that originates from guest or caller input.
    pub fn function(key: &'a str, value: &'a str) -> Self {
        Self {
            key,
            value,
            provenance: Provenance::Function,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoolEntry {
    pub id: String,
    pub runtime_mode: String,
    pub profile: String,
}

/// Operator-provisioned pool list and the pool this worker is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoolConfig {
    pub pools: Vec<PoolEntry>,
    pub bound_pool: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolBinding {
    pub runtime_mode: String,
    pub profile: String,
}

impl PoolConfig {
    /// Validates the list against the catalogue and resolves the binding.
    pub fn validate(&self, catalogue: &Catalogue) -> Result<PoolBinding, &'static str> {
        if self.pools.len() as u64 > catalogue.max_pools() {
            return Err("pool list exceeds max_pools");
        }
        let mut ids = BTreeSet::new();
        for pool in &self.pools {
            let opaque = !pool.id.is_empty()
                && pool.id.len() <= MAX_POOL_ID
                && pool
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !opaque {
                return Err("pool id is not an opaque identifier");
            }
            if !ids.insert(pool.id.as_str()) {
                return Err("duplicate pool id");
            }
            let known = |label: &str, value: &str| {
                catalogue
                    .domain(label)
                    .is_some_and(|d| d.iter().any(|v| v == value))
            };
            if !known(RUNTIME_MODE, &pool.runtime_mode) || !known(PROFILE, &pool.profile) {
                return Err("pool binds a runtime_mode or profile outside its domain");
            }
        }
        let bound = self
            .pools
            .iter()
            .find(|p| p.id == self.bound_pool)
            .ok_or("bound pool is not in the pool list")?;
        Ok(PoolBinding {
            runtime_mode: bound.runtime_mode.clone(),
            profile: bound.profile.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// Refused and counted in `label_rejections_total{reason}`.
    Rejected(&'static str),
    /// A required label was not supplied, or the value is unusable. Nothing is recorded.
    Invalid,
    /// Catalogue has no usable worker metrics, or the pool config failed validation.
    Config(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Counter(u64),
    Gauge(f64),
    /// Cumulative `(le, count)` for each finite bucket; `count` is the `+Inf` bucket.
    Histogram {
        count: u64,
        sum: f64,
        buckets: Vec<(f64, u64)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub name: String,
    /// Sorted by key.
    pub labels: Vec<(String, String)>,
    pub value: Value,
}

impl Sample {
    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// An immutable copy of every series at one moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub samples: Vec<Sample>,
}

impl Snapshot {
    pub fn series_count(&self) -> usize {
        self.samples.len()
    }

    /// The sample of `name` whose labels equal `labels` exactly.
    pub fn find(&self, name: &str, labels: &[(&str, &str)]) -> Option<&Sample> {
        self.samples.iter().find(|s| {
            s.name == name
                && s.labels.len() == labels.len()
                && labels.iter().all(|(k, v)| s.label(k) == Some(v))
        })
    }
}

type Key = (String, Vec<(String, String)>);

pub struct Registry {
    catalogue: Catalogue,
    binding: PoolBinding,
    series: Mutex<BTreeMap<Key, Value>>,
}

impl Registry {
    pub fn new(catalogue: Catalogue, config: &PoolConfig) -> Result<Self, RecordError> {
        let binding = config
            .validate(&catalogue)
            .map_err(|e| RecordError::Config(e.into()))?;
        let mut series = BTreeMap::new();
        // Pre-create the rejection series so a refusal never adds a series.
        let rejection = catalogue
            .metric(REJECTIONS)
            .filter(|m| m.component == Component::Worker)
            .ok_or_else(|| RecordError::Config(format!("{REJECTIONS} missing")))?;
        debug_assert_eq!(rejection.kind, MetricKind::Counter);
        for reason in catalogue.domain("reason").unwrap_or_default() {
            let labels = sorted(vec![
                (RUNTIME_MODE.into(), binding.runtime_mode.clone()),
                ("reason".into(), reason.clone()),
            ]);
            series.insert((REJECTIONS.to_owned(), labels), Value::Counter(0));
        }
        Ok(Self {
            catalogue,
            binding,
            series: Mutex::new(series),
        })
    }

    pub fn from_embedded(config: &PoolConfig) -> Result<Self, RecordError> {
        let catalogue = super::embedded_catalogue()
            .map_err(|e: CatalogueError| RecordError::Config(format!("{e:?}")))?;
        Self::new(catalogue, config)
    }

    pub fn binding(&self) -> &PoolBinding {
        &self.binding
    }

    pub fn counter_add(
        &self,
        name: &str,
        labels: &[Label<'_>],
        delta: u64,
    ) -> Result<(), RecordError> {
        let key = self.resolve(name, MetricKind::Counter, labels)?;
        let mut series = self.lock();
        if let Value::Counter(n) = series.entry(key).or_insert(Value::Counter(0)) {
            *n = n.saturating_add(delta);
        }
        Ok(())
    }

    pub fn gauge_set(
        &self,
        name: &str,
        labels: &[Label<'_>],
        value: f64,
    ) -> Result<(), RecordError> {
        if !value.is_finite() {
            return Err(RecordError::Invalid);
        }
        let key = self.resolve(name, MetricKind::Gauge, labels)?;
        self.lock().insert(key, Value::Gauge(value));
        Ok(())
    }

    pub fn histogram_observe(
        &self,
        name: &str,
        labels: &[Label<'_>],
        value: f64,
    ) -> Result<(), RecordError> {
        if !value.is_finite() || value < 0.0 {
            return Err(RecordError::Invalid);
        }
        let key = self.resolve(name, MetricKind::Histogram, labels)?;
        let mut series = self.lock();
        let entry = series.entry(key).or_insert_with(|| Value::Histogram {
            count: 0,
            sum: 0.0,
            buckets: BUCKETS.iter().map(|le| (*le, 0)).collect(),
        });
        if let Value::Histogram {
            count,
            sum,
            buckets,
        } = entry
        {
            *count += 1;
            *sum += value;
            for (le, n) in buckets.iter_mut().filter(|(le, _)| value <= *le) {
                let _ = le;
                *n += 1;
            }
        }
        Ok(())
    }

    pub fn snapshot(&self) -> Snapshot {
        let samples = self
            .lock()
            .iter()
            .map(|((name, labels), value)| Sample {
                name: name.clone(),
                labels: labels.clone(),
                value: value.clone(),
            })
            .collect();
        Snapshot { samples }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<Key, Value>> {
        self.series
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn reject(&self, reason: &'static str) -> RecordError {
        let labels = sorted(vec![
            (RUNTIME_MODE.into(), self.binding.runtime_mode.clone()),
            ("reason".into(), reason.into()),
        ]);
        if let Value::Counter(n) = self
            .lock()
            .entry((REJECTIONS.to_owned(), labels))
            .or_insert(Value::Counter(0))
        {
            *n = n.saturating_add(1);
        }
        RecordError::Rejected(reason)
    }

    /// Checks a call against the catalogue and builds its series key. Nothing is stored here.
    fn resolve(
        &self,
        name: &str,
        kind: MetricKind,
        labels: &[Label<'_>],
    ) -> Result<Key, RecordError> {
        let spec = match self.catalogue.metric(name) {
            Some(m) if m.component == Component::Worker && name != REJECTIONS => m,
            Some(m) if m.component == Component::Worker => return Err(RecordError::Invalid),
            _ => return Err(self.reject("unknown_metric")),
        };
        if spec.kind != kind {
            return Err(RecordError::Invalid);
        }
        let mut chosen: BTreeMap<&str, &str> = BTreeMap::new();
        for label in labels {
            if label.provenance == Provenance::Function {
                return Err(self.reject("function_supplied"));
            }
            // runtime_mode and profile come only from the pool binding, never from a caller.
            let callable = label.key != RUNTIME_MODE
                && label.key != PROFILE
                && spec.labels.iter().any(|l| l == label.key);
            if !callable || chosen.contains_key(label.key) {
                return Err(self.reject("unknown_key"));
            }
            let allowed = self
                .catalogue
                .domain(label.key)
                .is_some_and(|d| d.iter().any(|v| v == label.value));
            if !allowed {
                return Err(self.reject("unknown_value"));
            }
            chosen.insert(label.key, label.value);
        }
        let mut key_labels = Vec::with_capacity(spec.labels.len());
        for label in &spec.labels {
            let value = match label.as_str() {
                RUNTIME_MODE => self.binding.runtime_mode.as_str(),
                PROFILE => self.binding.profile.as_str(),
                other => *chosen.get(other).ok_or(RecordError::Invalid)?,
            };
            key_labels.push((label.clone(), value.to_owned()));
        }
        Ok((name.to_owned(), sorted(key_labels)))
    }
}

fn sorted(mut labels: Vec<(String, String)>) -> Vec<(String, String)> {
    labels.sort();
    labels
}
