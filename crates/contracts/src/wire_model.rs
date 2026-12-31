//! The one step from a stored or written model to the program's own id.
//!
//! Seats, flags, policy cells and the catalogue name models as labels,
//! ids or aliases (`gemini neon`, `gemini-4-neon`); the vendor's program
//! takes only its own id. [`WireModelId::resolve`] is the one place that
//! translates, at the last moment before the command line is made: every
//! turn-start path (session run, ask, review, dispatch, steer, legacy
//! message, retry) funnels through it when the launch is built, and the
//! argv builders take only this type, so a display name can never reach a
//! vendor's program. Anything unresolvable stays as written for the turn's
//! own start to judge, exactly like the one start core's fallback.

use super::launch_answer::{CatalogRow, normalize_choice, preferred_namespace};

/// A model id as the vendor's program takes it. Made only by
/// [`WireModelId::resolve`]; read as a string everywhere downstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WireModelId(String);

impl std::ops::Deref for WireModelId {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl WireModelId {
    /// The one translation: what a person wrote or what is stored
    /// (label, id, alias) becomes the program's own model id, judged
    /// against the live catalogue rows for `runtime`. Unresolvable
    /// values stay as written; `None` stays `None`.
    pub fn resolve(runtime: &str, catalog: &[CatalogRow], stored: Option<&str>) -> Option<Self> {
        let stored = stored?;
        let space = preferred_namespace(catalog, runtime);
        let rows: Vec<&CatalogRow> = catalog
            .iter()
            .filter(|row| row.namespace == space)
            .collect();
        if rows.is_empty() {
            return Some(Self(stored.to_owned()));
        }
        // Exact wins first, on either spelling; ambiguity stays as
        // written for the turn's own start (same rule as the core).
        let mut exact = rows
            .iter()
            .filter(|row| row.model == stored || row.cli_id.as_deref() == Some(stored));
        match (exact.next(), exact.next()) {
            (Some(row), None) => {
                return Some(Self(
                    row.cli_id.clone().unwrap_or_else(|| row.model.clone()),
                ));
            }
            (Some(_), Some(_)) => return Some(Self(stored.to_owned())),
            _ => {}
        }
        // Normalization only disambiguates selections that match no
        // row exactly, and only when unambiguous (same rule as the
        // core: letter case and separators do not count). Community
        // rows spell it as the manifest lists it (`M-A` turns as
        // `m-a`), so the turn, its receipt and its resume name one
        // model.
        let key = normalize_choice(stored);
        if key.is_empty() {
            return Some(Self(stored.to_owned()));
        }
        let mut fuzzy = rows.iter().filter(|row| {
            normalize_choice(&row.model) == key
                || row
                    .cli_id
                    .as_deref()
                    .is_some_and(|id| normalize_choice(id) == key)
        });
        match (fuzzy.next(), fuzzy.next()) {
            (Some(row), None) => Some(Self(
                row.cli_id.clone().unwrap_or_else(|| row.model.clone()),
            )),
            _ => Some(Self(stored.to_owned())),
        }
    }

    /// The program's own id, for argv, bindings, records and displays.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(model: &str, cli_id: Option<&str>, namespace: &str) -> CatalogRow {
        CatalogRow {
            model: model.to_owned(),
            cli_id: cli_id.map(str::to_owned),
            efforts: vec!["low".to_owned()],
            namespace: namespace.to_owned(),
        }
    }

    fn agy_catalog() -> Vec<CatalogRow> {
        vec![
            row("gemini neon", Some("gemini-4-neon"), "google.agy"),
            row("antigravity-default", None, "google.agy"),
        ]
    }

    #[test]
    fn label_becomes_the_program_id() {
        let id = WireModelId::resolve("google.agy", &agy_catalog(), Some("gemini neon"));
        assert_eq!(id.as_deref(), Some("gemini-4-neon"));
    }

    #[test]
    fn id_and_fuzzy_spelling_are_stable() {
        let catalog = agy_catalog();
        let id = WireModelId::resolve("google.agy", &catalog, Some("gemini-4-neon"));
        assert_eq!(id.as_deref(), Some("gemini-4-neon"));
        let fuzzy = WireModelId::resolve("google.agy", &catalog, Some("Gemini-Neon"));
        assert_eq!(fuzzy.as_deref(), Some("gemini-4-neon"));
    }

    #[test]
    fn unknown_and_empty_catalog_stay_as_written() {
        let catalog = agy_catalog();
        let kept = WireModelId::resolve("google.agy", &catalog, Some("mystery-9"));
        assert_eq!(kept.as_deref(), Some("mystery-9"));
        let kept = WireModelId::resolve("google.agy", &[], Some("gemini neon"));
        assert_eq!(kept.as_deref(), Some("gemini neon"));
        assert_eq!(WireModelId::resolve("google.agy", &catalog, None), None);
    }

    #[test]
    fn other_namespaces_do_not_leak() {
        let catalog = vec![row("gemini neon", Some("gemini-4-neon"), "other.rt")];
        let kept = WireModelId::resolve("google.agy", &catalog, Some("gemini neon"));
        assert_eq!(kept.as_deref(), Some("gemini neon"));
    }

    #[test]
    fn community_spelling_turns_as_the_manifest_lists_it() {
        // Static community rows carry the id twice (model and cli
        // id); a written `M-A` turns as the listed `m-a`, so the
        // turn, its receipt and its resume name one model.
        let catalog = vec![
            row("m-a", Some("m-a"), "unverified.demo"),
            row("m-b", Some("m-b"), "unverified.demo"),
        ];
        let id = WireModelId::resolve("unverified.demo", &catalog, Some("M-A"));
        assert_eq!(id.as_deref(), Some("m-a"));
        let kept = WireModelId::resolve("unverified.demo", &catalog, Some("m-c"));
        assert_eq!(kept.as_deref(), Some("m-c"));
    }
}
