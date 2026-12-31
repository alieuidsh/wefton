//! One name for a model, worked out from the catalogue each time.
//!
//! Seats store the program's own id. Holds, pins and lists may still
//! carry the display label of an older row. [`program_id`] is the one
//! translation; [`hold_names`] lists every spelling a reader must try
//! so an old row is still found; [`same_model`] is the one comparison.

use crate::launch_answer::CatalogRow;
use crate::wire_model::WireModelId;
use wefton_foundation::core_error::JsonValue;

/// The program's own id for `name` (label, id or alias). Unresolvable
/// values stay as written.
pub fn program_id(runtime: &str, catalog: &[CatalogRow], name: &str) -> String {
    WireModelId::resolve(runtime, catalog, Some(name))
        .map(|id| id.as_str().to_owned())
        .unwrap_or_else(|| name.to_owned())
}

/// The runtime a hold pool names: the id before any `#account` or
/// `#label` suffix.
pub fn runtime_of_pool(pool: &str) -> &str {
    pool.split('#').next().unwrap_or(pool)
}

/// Whether a catalogue row belongs to `runtime`: its namespace is the
/// full id or the last id segment, as sync writes it.
fn row_belongs(row: &CatalogRow, runtime: &str) -> bool {
    row.namespace == runtime || row.namespace == runtime.rsplit('.').next().unwrap_or(runtime)
}

/// Every spelling of `name` a hold or pin may have been written with:
/// the program id first, then the catalogue label, then the original.
/// Only rows of this runtime's own namespace are read: another
/// runtime's row never lends its spellings.
pub fn hold_names(runtime: &str, catalog: &[CatalogRow], name: &str) -> Vec<String> {
    let id = program_id(runtime, catalog, name);
    let mut names = vec![id.clone()];
    for row in catalog.iter().filter(|row| {
        row_belongs(row, runtime)
            && (row.cli_id.as_deref() == Some(id.as_str())
                || row.model == id
                || row.model == name
                || row.cli_id.as_deref() == Some(name))
    }) {
        if row.model != id && !names.iter().any(|seen| seen == &row.model) {
            names.push(row.model.clone());
        }
        if let Some(cli) = row.cli_id.as_deref()
            && cli != id
            && !names.iter().any(|seen| seen == cli)
        {
            names.push(cli.to_owned());
        }
    }
    if name != id && !names.iter().any(|seen| seen == name) {
        names.push(name.to_owned());
    }
    names
}

/// Whether two written names mean the same model of `runtime`.
pub fn same_model(runtime: &str, catalog: &[CatalogRow], left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    program_id(runtime, catalog, left) == program_id(runtime, catalog, right)
}

/// What to show for a seat that chose no model: the name the program
/// reported, or that it did not say.
pub fn vendor_default_shown(reported: Option<&str>) -> String {
    match reported.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("vendor default: {name}"),
        None => "vendor default (not told)".to_owned(),
    }
}

/// Catalogue rows from a stored `model-policy` catalog array.
pub fn catalog_from_json(catalog: &JsonValue) -> Vec<CatalogRow> {
    let JsonValue::Array(rows) = catalog else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let JsonValue::Object(fields) = row else {
                return None;
            };
            let text = |field: &str| match fields.get(field) {
                Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
                _ => None,
            };
            let efforts = match fields.get("efforts") {
                Some(JsonValue::Array(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        JsonValue::String(value) => Some(value.clone()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(CatalogRow {
                model: text("model")?,
                cli_id: text("cliId"),
                efforts,
                namespace: text("cli").or_else(|| text("runtime")).unwrap_or_default(),
            })
        })
        .collect()
}

/// The runtime and account a seat draws from, and the model pool if known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatPool {
    runtime: String,
    account: Option<String>,
    model: Option<String>,
}

impl SeatPool {
    /// The last turn on this runtime and account supplies the reported model.
    pub fn new(
        runtime: &str,
        account: Option<&str>,
        stored: Option<&str>,
        reported: Option<&str>,
    ) -> Self {
        Self {
            runtime: runtime.to_owned(),
            account: account.map(str::to_owned),
            model: clean(reported).or_else(|| clean(stored)).map(str::to_owned),
        }
    }

    pub fn runtime(&self) -> &str {
        &self.runtime
    }

    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    /// The persisted hold's pool name encodes the account without collisions.
    pub fn hold_pool(&self) -> String {
        match self.account() {
            Some(account) => format!(
                "{}#{}",
                escape_pool_part(self.runtime()),
                escape_pool_part(account)
            ),
            None => self.runtime.clone(),
        }
    }

    /// Key for the turn count and usage refresh. Codex side limits can hold
    /// individual models but all of them draw from the same account limit.
    pub fn ledger_key(&self, source_pool: Option<&str>) -> String {
        if self.account().is_some() {
            return self.hold_pool();
        }
        let source_pool = if self.runtime() == "openai.codex" {
            crate::codex_quota::ACCOUNT_LIMIT
        } else {
            source_pool
                .filter(|pool| !pool.is_empty())
                .unwrap_or("default")
        };
        format!("{}#{source_pool}", self.runtime())
    }

    /// The other storage spelling when an account name needs escaping.
    pub fn legacy_hold_pool(&self) -> Option<String> {
        let account = self.account()?;
        (self.runtime.contains(['%', '#']) || account.contains(['%', '#']))
            .then(|| format!("{}#{account}", self.runtime))
    }

    /// A named hold key (for example a CLI clear command), without history.
    pub fn from_hold_pool(pool: &str, group: &str) -> Self {
        let model = (group != "default").then(|| model_of_group(group));
        if let Some((runtime, account)) = pool.split_once('#') {
            return Self::new(
                &unescape_pool_part(runtime),
                Some(&unescape_pool_part(account)),
                model,
                None,
            );
        }
        Self::new(pool, None, model, None)
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Use this turn's fallback model on another account before reading that
    /// account's own report.
    pub fn on_account(&self, account: &str) -> Self {
        Self::new(self.runtime(), Some(account), self.model(), None)
    }

    /// A turn report names the pool of that turn, including on failure.
    pub fn with_report(&self, reported: Option<&str>) -> Self {
        Self::new(self.runtime(), self.account(), self.model(), reported)
    }

    fn subscription_group(&self, catalog: &[CatalogRow]) -> Option<&'static str> {
        let model = self
            .model()
            .map(|model| program_id(self.runtime(), catalog, model));
        crate::runtime_start::quota_pool(self.runtime(), model.as_deref())
    }

    pub fn group(&self, catalog: &[CatalogRow]) -> String {
        // Codex draws every model from one account pot, so a seat without
        // a failover account whose limit is not named holds at the default
        // group where an account reading clears it. A raw model as group
        // would strand it: no reading ever names that group, and the pool
        // would stay held until its reset. Seats on a failover account
        // hold per model, as do all other runtimes without model pools
        // (api.pi, pi.pi, unverified.*): a hold on route A says nothing
        // about route B.
        if self.runtime() == "openai.codex"
            && self.account().is_none()
            && self.model().is_some()
            && self.subscription_group(catalog).is_none()
        {
            return "default".to_owned();
        }
        self.model_group(catalog)
    }

    /// The seat's own group, naming its model when one is known: the
    /// subscription pool, the route, or the model id. A Codex side-limit
    /// hold sits here (freed by its own window's reading); a Codex
    /// account hold sits at `default` (freed by an account reading).
    pub fn model_group(&self, catalog: &[CatalogRow]) -> String {
        // A pool literally named `default` is the single unnamed pot,
        // not a subscription group: the seat keeps its model's group.
        if let Some(pool) = self
            .subscription_group(catalog)
            .filter(|pool| *pool != "default")
        {
            return pool.to_owned();
        }
        let Some(model) = self.model() else {
            return "default".to_owned();
        };
        known_group(program_id(self.runtime(), catalog, model))
    }

    /// The group a quota refusal writes, from the limit it used up: a
    /// Codex account refusal holds every model at `default`; a Codex
    /// side-limit refusal holds only its model at its own group. Other
    /// runtimes hold as the seat says.
    pub fn quota_group(
        &self,
        catalog: &[CatalogRow],
        scope: crate::vendor_fault::QuotaLimit,
    ) -> String {
        if self.runtime() == "openai.codex" && scope == crate::vendor_fault::QuotaLimit::Side {
            return self.model_group(catalog);
        }
        // Only a published pool can join different routes. This includes
        // the single pool named "default" for Muse and Grok.
        if scope == crate::vendor_fault::QuotaLimit::Account
            && let Some(pool) = self.subscription_group(catalog)
        {
            return pool.to_owned();
        }
        self.group(catalog)
    }

    pub fn group_names(&self, catalog: &[CatalogRow]) -> Vec<String> {
        let model = self.model();
        let mut names = model.map_or_else(
            || vec!["default".to_owned()],
            |model| {
                hold_names(self.runtime(), catalog, model)
                    .into_iter()
                    .map(known_group)
                    .collect()
            },
        );
        if let Some(group) = self.subscription_group(catalog)
            && !names.iter().any(|name| name == group)
        {
            names.insert(0, group.into());
        }
        if self.account().is_some()
            && self.covers_group(catalog, "default")
            && !names.iter().any(|group| group == "default")
        {
            names.push("default".into());
        }
        names
    }

    pub fn covers_hold(&self, catalog: &[CatalogRow], pool: &str, group: &str) -> bool {
        self.covers_group(catalog, group)
            && (self.hold_pool() == pool || self.legacy_hold_pool().as_deref() == Some(pool))
    }

    /// On a named account with several published pools, an unscoped refusal
    /// only pauses work whose model is unknown. A single pool covers the account.
    pub fn covers_group(&self, catalog: &[CatalogRow], group: &str) -> bool {
        if self.subscription_group(catalog) == Some(group) {
            return true;
        }
        if group == "default" {
            return self.account().is_none()
                || self.model().is_none()
                || crate::runtime_start::model_pools(self.runtime())
                    .next()
                    .is_none();
        }
        self.model()
            .is_some_and(|model| same_model(self.runtime(), catalog, model_of_group(group), model))
    }

    /// Missing scope covers the entire source. Empty scope is display-only.
    pub fn matches_quota_scope(&self, catalog: &[CatalogRow], scope: Option<&str>) -> bool {
        scope.is_none()
            || self.model().is_some_and(|model| {
                scope_models(scope).any(|name| {
                    same_model(self.runtime(), catalog, name, model)
                        || crate::usage_records::names_model(name, model)
                })
            })
    }

    /// Match a durable hold to a vendor status row. A Codex account window
    /// only shows the account hold, and side windows show their model holds.
    pub fn reading_covers_hold(
        runtime: &str,
        scope: Option<&str>,
        catalog: &[CatalogRow],
        hold_pool: &str,
        hold_group: &str,
    ) -> bool {
        if let Some(scope) = scope {
            if runtime == "openai.codex" && hold_group == "default" {
                return false;
            }
            return scope_models(Some(scope)).any(|model| {
                Self::new(runtime, None, Some(model), None)
                    .covers_hold(catalog, hold_pool, hold_group)
            });
        }
        hold_pool == runtime && (runtime != "openai.codex" || hold_group == "default")
    }
}

const KNOWN_GROUP_PREFIX: &str = "%model:";

fn known_group(name: String) -> String {
    if name == "default" || name.starts_with(KNOWN_GROUP_PREFIX) {
        format!("{KNOWN_GROUP_PREFIX}{name}")
    } else {
        name
    }
}

fn model_of_group(group: &str) -> &str {
    group.strip_prefix(KNOWN_GROUP_PREFIX).unwrap_or(group)
}

fn escape_pool_part(part: &str) -> String {
    part.replace('%', "%25").replace('#', "%23")
}

fn unescape_pool_part(part: &str) -> String {
    part.replace("%23", "#").replace("%25", "%")
}

fn clean(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|name| !name.is_empty())
}

/// A reading can cover several pools. A missing scope describes the entire
/// source, and has no individual model names.
pub fn scope_models(scope: Option<&str>) -> impl Iterator<Item = &str> {
    scope
        .into_iter()
        .flat_map(|scope| scope.split('|'))
        .filter_map(|name| clean(Some(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<CatalogRow> {
        vec![CatalogRow {
            model: "gemini neon".into(),
            cli_id: Some("gemini-4-neon".into()),
            efforts: vec!["high".into()],
            namespace: "google.agy".into(),
        }]
    }

    #[test]
    fn label_and_id_are_one_name() {
        let catalog = rows();
        assert_eq!(
            program_id("google.agy", &catalog, "gemini neon"),
            "gemini-4-neon"
        );
        assert!(same_model(
            "google.agy",
            &catalog,
            "gemini neon",
            "gemini-4-neon"
        ));
        let names = hold_names("google.agy", &catalog, "gemini-4-neon");
        assert!(names.iter().any(|name| name == "gemini-4-neon"));
        assert!(names.iter().any(|name| name == "gemini neon"));
    }

    #[test]
    fn hold_names_stay_inside_the_runtime_namespace() {
        let catalog = vec![
            CatalogRow {
                model: "shared-label".into(),
                cli_id: Some("other-id".into()),
                efforts: Vec::new(),
                namespace: "openai.codex".into(),
            },
            CatalogRow {
                model: "gemini neon".into(),
                cli_id: Some("gemini-4-neon".into()),
                efforts: Vec::new(),
                namespace: "google.agy".into(),
            },
        ];
        let names = hold_names("google.agy", &catalog, "gemini-4-neon");
        assert!(names.iter().any(|name| name == "gemini-4-neon"));
        assert!(names.iter().any(|name| name == "gemini neon"));
        assert!(!names.iter().any(|name| name == "other-id"));
        assert!(!names.iter().any(|name| name == "shared-label"));
    }

    #[test]
    fn seat_pool_prefers_the_report_and_keeps_unknown_account_local() {
        let catalog = rows();
        let pool = SeatPool::new(
            "google.agy",
            Some("first"),
            Some("stored"),
            Some("gemini neon"),
        );
        assert_eq!(pool.group(&catalog), "gemini");
        assert!(pool.covers_group(&catalog, "gemini"));
        assert!(!pool.covers_group(&catalog, "default"));
        let unknown = SeatPool::new("google.agy", Some("first"), None, Some(" "));
        assert!(unknown.covers_group(&catalog, "default"));
        assert!(!unknown.covers_group(&catalog, "gemini-4-neon"));
        let named_default = unknown.with_report(Some("default"));
        let group = named_default.group(&catalog);
        assert_ne!(group, unknown.group(&catalog));
        assert!(named_default.covers_group(&catalog, &group));
        assert_eq!(
            SeatPool::from_hold_pool(&unknown.hold_pool(), &group),
            named_default
        );
        assert_eq!(runtime_of_pool("google.agy#acct-1"), "google.agy");
    }

    #[test]
    fn account_wide_runtime_holds_at_the_default_group() {
        // Codex draws every model from one account pot, so a seat whose
        // limit is not named holds at `default` however it names its
        // model. A raw model as group would strand it: no reading ever
        // names that group, and the pool would stay held until its reset.
        let catalog = rows();
        for model in [None, Some("gpt-5.6-terra")] {
            let pool = SeatPool::new("openai.codex", None, model, None);
            assert_eq!(pool.group(&catalog), "default");
            assert!(pool.covers_group(&catalog, "default"));
        }
    }

    #[test]
    fn api_routes_hold_apart_per_route() {
        // api.pi ships no model pools, but its routes are separate pots:
        // a hold on route-a says nothing about route-b.
        let catalog = rows();
        for runtime in ["api.pi", "pi.pi", "unverified.vendor"] {
            let a = SeatPool::new(runtime, None, Some("route-a"), None);
            let b = SeatPool::new(runtime, None, Some("route-b"), None);
            assert_eq!(a.group(&catalog), "route-a");
            assert_eq!(b.group(&catalog), "route-b");
            assert!(!a.covers_group(&catalog, &b.group(&catalog)));
            assert!(!b.covers_group(&catalog, &a.group(&catalog)));
        }
    }

    #[test]
    fn codex_failover_account_seats_hold_per_model() {
        // A seat on a failover account names its model in the group: one
        // model's hold never blocks the account's other models.
        let catalog = rows();
        let seat = SeatPool::new("openai.codex", Some("first"), Some("served"), None);
        assert_eq!(seat.group(&catalog), "served");
    }

    #[test]
    fn codex_side_limit_holds_only_its_own_model_group() {
        use crate::vendor_fault::QuotaLimit;
        let catalog = rows();
        let terra = SeatPool::new("openai.codex", None, Some("gpt-5.6-terra"), None);
        let mini = SeatPool::new("openai.codex", None, Some("gpt-5.6-mini"), None);
        // An account refusal holds every model at `default`.
        assert_eq!(terra.quota_group(&catalog, QuotaLimit::Account), "default");
        // A side-limit refusal holds only its model at its own group,
        // freed by its own window's reading; an account reading with
        // room never touches it, and other models go on.
        let side = terra.quota_group(&catalog, QuotaLimit::Side);
        assert_eq!(side, terra.model_group(&catalog));
        assert_ne!(side, "default");
        assert!(terra.covers_group(&catalog, &side));
        assert!(!mini.covers_group(&catalog, &side));
        assert!(mini.covers_group(&catalog, "default"));
    }

    #[test]
    fn vendor_default_never_guesses() {
        assert_eq!(
            vendor_default_shown(Some("muse-spark-1.3")),
            "vendor default: muse-spark-1.3"
        );
        assert_eq!(vendor_default_shown(None), "vendor default (not told)");
        assert_eq!(vendor_default_shown(Some("")), "vendor default (not told)");
    }
}
