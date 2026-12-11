//! Runtime metric catalogue v1 (`ctr-runtime-metrics`) and the worker's label-bounded registry.
//!
//! Nothing here is wired into the running worker yet: emission and exposition belong to later
//! tasks. The registry only decides which values may become metric labels.

mod catalogue;
mod registry;

#[allow(unused_imports)]
pub use catalogue::{Catalogue, CatalogueError, Component, MetricKind, MetricSpec};
#[allow(unused_imports)]
pub use registry::{
    Label, PoolBinding, PoolConfig, PoolEntry, Provenance, RecordError, Registry, Sample, Snapshot,
    Value,
};

/// The published catalogue, pinned at build time.
const CATALOGUE_JSON: &str =
    include_str!("../../../docs/contracts/runtime-metrics/v1/catalogue.json");

/// Loads and validates the embedded catalogue.
pub fn embedded_catalogue() -> Result<Catalogue, CatalogueError> {
    Catalogue::parse(CATALOGUE_JSON)
}

#[cfg(test)]
mod tests;
