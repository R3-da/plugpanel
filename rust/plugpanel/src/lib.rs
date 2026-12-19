//! plugpanel: switch coding-agent harnesses between subscriptions and API providers.
//!
//! The library holds everything the `plugpanel` CLI and the desktop app share:
//! the catalog, key lookup, the per-harness adapters, shims and the routing
//! page's server.

pub mod antigravity_acp;
pub mod catalog;
pub mod cli;
pub mod credentials;
pub mod error;
pub mod files;
pub mod gemini_bridge;
pub mod keystore;
pub mod models;
pub mod shims;
pub mod sys;
pub mod tools;
pub mod ui;
pub mod util;

pub use error::{Error, Result};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The built-in catalog: providers, credentials and every harness.
pub const DEFAULT_CATALOG: &str = include_str!("../assets/default_catalog.toml");

/// The routing page `plugpanel ui` and the desktop app serve.
pub const UI_HTML: &str = include_str!("../assets/ui.html");
