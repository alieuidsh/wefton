//! Working-style mods: folders with texts and settings, no code.
//!
//! The built-in style ships as the first mod under `builtin/` and passes the
//! same check as every other mod: [`loader::load_pack`] validates a pack as
//! data, [`loader::load_embedded`] feeds the embedded built-in files into
//! that same check, and [`store`] reads folders and installed copies through
//! a [`wefton_state_ports::mod_store::ModStorePort`]. There is no second
//! path, and this crate never touches the disk.

pub mod builtin;
pub mod core;
pub mod loader;
pub mod model;
pub mod resolve;
pub mod store;

pub use loader::{LoadedMod, load_embedded, load_pack};
pub use model::{ModManifest, ModSelection};
pub use resolve::{
    EffectiveReview, SettingSource, effective_review, review_mode_sentence, task_review,
};
pub use store::{ensure_builtin, install, list_installed, load_dir, load_installed};

/// This build's wefton version, for `min_wefton` defaults.
pub fn wefton_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The short digest shown in human output: the first 12 hex digits.
pub fn short_digest(digest: &str) -> &str {
    digest.get(..12).unwrap_or(digest)
}
