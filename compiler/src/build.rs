//! Pinned catalog composition boundary for the trusted source-build path.
//!
//! Catalog resolution belongs to the caller. It must resolve the revision's exact
//! catalog id/version and supply immutable digest/profile metadata from the trusted
//! catalog, never tenant claims. This boundary cannot resolve aliases or retry with
//! another base. Source builds remain disabled pending DEP-01 qualification.

/// The immutable base identity pinned on a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BasePin<'a> {
    pub digest: &'a str,
    pub profile: &'a str,
}

/// A catalog-resolved base and the composition input identified by its metadata.
pub struct CatalogBase<'a, T> {
    pub identity: BasePin<'a>,
    pub input: T,
}

#[derive(Debug, PartialEq, Eq)]
pub struct BaseMismatch;

impl BaseMismatch {
    pub const fn code(&self) -> &'static str {
        "base_mismatch"
    }
}

/// A successful composition records the exact base used, for the build response
/// and provenance. Composer failures remain failures and never trigger a rebase.
#[derive(Debug, PartialEq, Eq)]
pub struct Composed<'a, T> {
    pub base_digest: &'a str,
    pub output: T,
}

/// Gate composition before any composer side effect. Missing catalog entries,
/// digest differences and profile differences all fail closed with base_mismatch.
/// The composer receives the very input whose trusted identity was checked.
pub fn compose_on_pinned_base<'a, B, T, E>(
    pinned: BasePin<'_>,
    resolved: Option<CatalogBase<'a, B>>,
    compose: impl FnOnce(B) -> Result<T, E>,
) -> Result<Result<Composed<'a, T>, E>, BaseMismatch> {
    let base = resolved.ok_or(BaseMismatch)?;
    if base.identity != pinned {
        return Err(BaseMismatch);
    }
    Ok(compose(base.input).map(|output| Composed {
        base_digest: base.identity.digest,
        output,
    }))
}
