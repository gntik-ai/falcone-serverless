//! Catalogue loader: strict parsing plus closed-domain and series-budget validation.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: u32 = 1;
pub const BUCKETS: [f64; 12] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];
/// Series per histogram: every bucket, `+Inf`, `_sum` and `_count`.
pub const HISTOGRAM_SERIES: u64 = BUCKETS.len() as u64 + 3;
pub const RUNTIME_MODE: &str = "runtime_mode";
pub const PROFILE: &str = "profile";
pub const POOL: &str = "pool";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueError {
    Malformed,
    Version,
    Buckets,
    DuplicateMetric,
    MissingRuntimeMode,
    UnknownDomain,
    InvalidDomain,
    InvalidPoolLabel,
    BudgetExceeded,
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Component {
    Worker,
    Controller,
    Falcone,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: MetricKind,
    pub component: Component,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Budgets {
    worker: u64,
    controller: u64,
    falcone: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    version: u32,
    max_pools: u64,
    histogram_buckets: Vec<f64>,
    series_budgets: Budgets,
    operator_domains: Vec<String>,
    label_domains: BTreeMap<String, Vec<String>>,
    metrics: Vec<MetricSpec>,
}

/// A validated catalogue. Fields are private and there are no mutators, so a registry built
/// from it can rely on what was checked at load time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    max_pools: u64,
    budgets: Budgets,
    operator_domains: BTreeSet<String>,
    domains: BTreeMap<String, Vec<String>>,
    metrics: Vec<MetricSpec>,
}

impl Catalogue {
    pub fn parse(text: &str) -> Result<Self, CatalogueError> {
        let raw: Raw = serde_json::from_str(text).map_err(|_| CatalogueError::Malformed)?;
        if raw.version != VERSION {
            return Err(CatalogueError::Version);
        }
        if raw.histogram_buckets != BUCKETS {
            return Err(CatalogueError::Buckets);
        }
        let catalogue = Self {
            max_pools: raw.max_pools,
            budgets: raw.series_budgets,
            operator_domains: raw.operator_domains.into_iter().collect(),
            domains: raw.label_domains,
            metrics: raw.metrics,
        };
        catalogue.validate()?;
        Ok(catalogue)
    }

    fn validate(&self) -> Result<(), CatalogueError> {
        for values in self.domains.values() {
            let unique: BTreeSet<_> = values.iter().collect();
            if values.is_empty() || unique.len() != values.len() {
                return Err(CatalogueError::InvalidDomain);
            }
        }
        if self.max_pools == 0 || self.operator_domains.iter().any(|d| d != POOL) {
            return Err(CatalogueError::InvalidPoolLabel);
        }
        let mut names = BTreeSet::new();
        for metric in &self.metrics {
            if !names.insert(metric.name.as_str()) {
                return Err(CatalogueError::DuplicateMetric);
            }
            let unique: BTreeSet<_> = metric.labels.iter().collect();
            if unique.len() != metric.labels.len() {
                return Err(CatalogueError::InvalidDomain);
            }
            if !metric.labels.iter().any(|l| l == RUNTIME_MODE) {
                return Err(CatalogueError::MissingRuntimeMode);
            }
            for label in &metric.labels {
                if !self.domains.contains_key(label) && !self.operator_domains.contains(label) {
                    return Err(CatalogueError::UnknownDomain);
                }
            }
            let has = |l: &str| metric.labels.iter().any(|x| x == l);
            if has(POOL)
                && !(has(RUNTIME_MODE) && has(PROFILE) && metric.component == Component::Controller)
            {
                return Err(CatalogueError::InvalidPoolLabel);
            }
        }
        for component in [Component::Worker, Component::Controller, Component::Falcone] {
            if self.worst_case_series(component)? > self.budget(component) {
                return Err(CatalogueError::BudgetExceeded);
            }
        }
        Ok(())
    }

    pub fn max_pools(&self) -> u64 {
        self.max_pools
    }

    pub fn budget(&self, component: Component) -> u64 {
        match component {
            Component::Worker => self.budgets.worker,
            Component::Controller => self.budgets.controller,
            Component::Falcone => self.budgets.falcone,
        }
    }

    pub fn metrics(&self) -> &[MetricSpec] {
        &self.metrics
    }

    pub fn metric(&self, name: &str) -> Option<&MetricSpec> {
        self.metrics.iter().find(|m| m.name == name)
    }

    /// Closed domain of a label; `None` for operator-bound labels such as `pool`.
    pub fn domain(&self, label: &str) -> Option<&[String]> {
        self.domains.get(label).map(Vec::as_slice)
    }

    pub fn domains(&self) -> &BTreeMap<String, Vec<String>> {
        &self.domains
    }

    /// Worst-case series of one metric: the product of its label domain sizes, where the
    /// `(runtime_mode, profile, pool)` tuple counts as `max_pools`, times 15 for a histogram.
    pub fn metric_series(&self, metric: &MetricSpec) -> Result<u64, CatalogueError> {
        let tuple = metric.labels.iter().any(|l| l == POOL);
        let mut product: u64 = if tuple { self.max_pools } else { 1 };
        for label in &metric.labels {
            if tuple && [RUNTIME_MODE, PROFILE, POOL].contains(&label.as_str()) {
                continue;
            }
            let size = self.domains.get(label).map_or(0, Vec::len) as u64;
            product = product.checked_mul(size).ok_or(CatalogueError::Overflow)?;
        }
        if metric.kind == MetricKind::Histogram {
            product = product
                .checked_mul(HISTOGRAM_SERIES)
                .ok_or(CatalogueError::Overflow)?;
        }
        Ok(product)
    }

    pub fn worst_case_series(&self, component: Component) -> Result<u64, CatalogueError> {
        self.metrics
            .iter()
            .filter(|m| m.component == component)
            .try_fold(0u64, |total, m| {
                total
                    .checked_add(self.metric_series(m)?)
                    .ok_or(CatalogueError::Overflow)
            })
    }
}
