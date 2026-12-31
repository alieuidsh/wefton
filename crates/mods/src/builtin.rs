//! The built-in mod: the first mod, read through the same loader.
//!
//! Its files are data inside the program; [`builtin`] feeds the embedded
//! bytes into the one validation every folder mod passes, with no second
//! path and no special case.

use std::collections::BTreeMap;

use crate::loader::{LoadedMod, load_embedded};

/// Relative paths, from the mod folder root, of every file a v1 mod carries.
pub const MOD_FILES: [&str; 10] = [
    "mod.toml",
    "roles/worker.md",
    "roles/reviewer.md",
    "roles/researcher.md",
    "roles/dispatcher.md",
    "details/shared.md",
    "details/worker.md",
    "details/reviewer.md",
    "details/researcher.md",
    "details/dispatcher.md",
];

/// The embedded bytes of the built-in mod, keyed by mod-relative path.
pub fn embedded_files() -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([
        (
            "mod.toml".to_owned(),
            include_str!("../builtin/mod.toml").as_bytes().to_vec(),
        ),
        (
            "roles/worker.md".to_owned(),
            include_str!("../builtin/roles/worker.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "roles/reviewer.md".to_owned(),
            include_str!("../builtin/roles/reviewer.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "roles/researcher.md".to_owned(),
            include_str!("../builtin/roles/researcher.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "roles/dispatcher.md".to_owned(),
            include_str!("../builtin/roles/dispatcher.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "details/shared.md".to_owned(),
            include_str!("../builtin/details/shared.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "details/worker.md".to_owned(),
            include_str!("../builtin/details/worker.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "details/reviewer.md".to_owned(),
            include_str!("../builtin/details/reviewer.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "details/researcher.md".to_owned(),
            include_str!("../builtin/details/researcher.md")
                .as_bytes()
                .to_vec(),
        ),
        (
            "details/dispatcher.md".to_owned(),
            include_str!("../builtin/details/dispatcher.md")
                .as_bytes()
                .to_vec(),
        ),
    ])
}

/// Loads the built-in mod through the one validation.
pub fn builtin() -> Result<LoadedMod, wefton_foundation::core_error::WeftonError> {
    load_embedded(embedded_files())
}
