//! SpaceLens core library.
//!
//! The minimal subset (`sanitize`, `dpkg`, `protected`, `ops`) has no heavy
//! dependencies and is shared with the root helper. Everything else is behind
//! the default `full` feature.

pub mod dpkg;
pub mod ops;
pub mod protected;
pub mod sanitize;

#[cfg(feature = "full")]
pub mod actions;
#[cfg(feature = "full")]
pub mod audit;
#[cfg(feature = "full")]
pub mod client;
#[cfg(feature = "full")]
pub mod config;
#[cfg(feature = "full")]
pub mod dev;
#[cfg(feature = "full")]
pub mod env;
#[cfg(feature = "full")]
pub mod executor;
#[cfg(feature = "full")]
pub mod model;
#[cfg(feature = "full")]
pub mod planner;
#[cfg(feature = "full")]
pub mod query;
#[cfg(feature = "full")]
pub mod ram;
#[cfg(feature = "full")]
pub mod scan;
#[cfg(feature = "full")]
pub mod server;
#[cfg(feature = "full")]
pub mod server_dev;
#[cfg(feature = "full")]
pub mod service;
#[cfg(feature = "full")]
pub mod service_dev;
#[cfg(feature = "full")]
pub mod snapshot;
#[cfg(feature = "full")]
pub mod store;
#[cfg(feature = "full")]
pub mod tagger;
#[cfg(feature = "full")]
#[doc(hidden)]
pub mod testkit;
#[cfg(feature = "full")]
pub mod theme;
#[cfg(feature = "full")]
pub mod tokens;
#[cfg(feature = "full")]
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Path of the `slens` CLI binary (for spawning background refreshes).
#[cfg(feature = "full")]
pub fn slens_exe() -> std::path::PathBuf {
    if let Ok(p) = std::env::current_exe()
        && p.file_name().is_some_and(|n| n == "slens")
    {
        return p;
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            let c = d.join("slens");
            if c.is_file() {
                return c;
            }
        }
    }
    std::path::PathBuf::from("/usr/bin/slens")
}
