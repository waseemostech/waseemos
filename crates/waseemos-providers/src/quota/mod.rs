//! Free-tier quota visibility and health-aware provider routing.
//!
//! Users bring their own legitimate free-tier API keys; keys are encrypted at
//! rest in a local vault, quota is read from official provider endpoints, and
//! `auto` routing fails over to the healthiest route or the configured local
//! model. No account creation, scraping, or credential harvesting is performed.

pub mod probe;
pub mod router;
pub mod vault;

pub use probe::{AuthStyle, ProbeSpec, QuotaSnapshot, QuotaStatus, PROBE_CATALOG};
pub use router::{QuotaRouter, RouteDecision};
pub use vault::{Vault, VaultEntry, VAULT_PASSPHRASE_ENV};
