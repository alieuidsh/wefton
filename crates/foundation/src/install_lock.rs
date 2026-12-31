//! The one entry an installed-tree walk leaves out: the lock file itself.
//!
//! Sessions running from a fetched or snapshot copy hold a shared lock on
//! the regular, empty file `.in-use` at the root of that copy (canonical
//! name in `wefton_process::in_use::IN_USE_FILE`, which this crate cannot
//! name). Every walk over an installed release — the fetch-time digest,
//! the launch re-verification, the installed listing — asks [`excluded`],
//! so anything else with that name (nested, a folder, a link, or a lock
//! file with content) stays in the digest and marks the tree changed.

/// Whether the walk leaves this entry out of the digest: only the lock
/// file itself — a regular, empty file, not a link, directly at the
/// root of the tree (`relpath` is the `/`-separated path relative to
/// the root). `meta` must come from a stat that does not follow links
/// (or from an already-opened file), so a link never counts as plain.
pub fn excluded(relpath: &str, meta: &std::fs::Metadata) -> bool {
    relpath == ".in-use" && meta.is_file() && meta.len() == 0
}
