//! The one vendor of a (runtime, model) pair for review diversity.
//!
//! Every diversity check (routing, dispatch, spawn, review assignment,
//! take-over, record, rotation) calls [`vendor_of_runtime_model`] and
//! compares the result only with [`Vendor::differs`]. Unknown is never
//! different from anybody: not from a known vendor, not even from
//! unknown. There is deliberately no other comparison: [`Vendor`] has
//! no `PartialEq`, and its maker string never leaves this module
//! except as an opaque storage/display label.
//!
//! A runtime that serves models of many vendors (Copilot, agy, pi,
//! every `api.*` route) counts by its model alone; the multi-vendor
//! rows say so in their `multi_vendor` field in the shipped
//! `runtime_records.json`, and the model families live in the
//! `model-families.json` data file next to this module. Any other
//! runtime counts by its model when the model names a known maker and
//! by its row otherwise. Unknown is: an empty or missing runtime, an
//! `unverified.*` runtime, a runtime without a row whose model names
//! no known maker, and a multi-vendor runtime with an empty,
//! automatic, default or unknown model. A default or automatic model
//! id (among them `antigravity-default`, the agy default) names no
//! maker: it is Unknown, whatever the data file says about its text.

use super::aliases::canonical_runtime_id;
use std::collections::BTreeMap;
use std::sync::OnceLock;

const MODEL_FAMILIES_JSON: &str = include_str!("../../assets/model-families.json");

/// The vendor of an agent: a known maker, or Unknown.
///
/// The maker is private and this type implements no `PartialEq`: two
/// vendors compare only with [`Vendor::differs`], which is false as
/// soon as one side is Unknown. [`Vendor::label`] exists only to write
/// records, audits and tried-vendor history; stored labels compare
/// only after parsing them back with [`Vendor::from_label`].
#[derive(Clone, Debug)]
pub struct Vendor {
    maker: Option<String>,
}

impl Vendor {
    /// The unknown vendor: never different from anybody.
    pub fn unknown() -> Self {
        Self { maker: None }
    }

    /// Whether two vendors count as different vendors. False as soon
    /// as one side is Unknown; true only for two known, different
    /// makers. This is the only vendor comparison.
    pub fn differs(left: &Self, right: &Self) -> bool {
        matches!(
            (&left.maker, &right.maker),
            (Some(a), Some(b)) if a != b
        )
    }

    /// Whether this vendor is Unknown.
    pub fn is_unknown(&self) -> bool {
        self.maker.is_none()
    }

    /// The storage/display label: the maker name, or `None` for
    /// Unknown. Labels are written to records and history only; they
    /// are never compared (parse them back with [`Vendor::from_label`]
    /// and use [`Vendor::differs`]). The label type is write-only on
    /// purpose: it implements [`Display`][std::fmt::Display] but no
    /// equality, hash, `AsRef` or `Deref`, so two labels cannot be
    /// compared and Unknown (`None`) cannot count as another vendor.
    pub fn label(&self) -> Option<VendorLabel> {
        self.maker.clone().map(VendorLabel)
    }

    /// Parses a stored label back into a vendor. Empty labels are
    /// Unknown; every other label round-trips through [`Vendor::label`].
    pub fn from_label(label: &str) -> Self {
        let maker = label.trim().to_ascii_lowercase();
        Self {
            maker: (!maker.is_empty()).then_some(maker),
        }
    }
}

/// A vendor's storage/display label: write-only by construction.
/// It renders with [`Display`][std::fmt::Display] and converts into a
/// `String`, but it implements no `PartialEq`, `Eq`, `Hash`, `AsRef`
/// or `Deref`, so two labels can never be compared with `==` and an
/// Unknown (`None`) label can never count as another vendor.
#[derive(Clone, Debug, Default)]
pub struct VendorLabel(String);

impl VendorLabel {
    /// The maker text, for records, audits and tried-vendor history.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Display for VendorLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

struct Families {
    exact: BTreeMap<String, String>,
    prefixes: BTreeMap<String, String>,
    tokens: BTreeMap<String, String>,
    /// Model-id segments that name a provider, never a maker
    /// (`google-vertex`, `azure-openai`, `google-antigravity`,
    /// `openrouter`, `bedrock`, ...). Such a segment never decides the
    /// vendor while another segment names a family; when only such a
    /// segment names anything, the model is Unknown.
    provider_prefixes: Vec<String>,
}

struct Tables {
    /// Shipped runtime rows: runtime id -> serves many vendors' models.
    multi_vendor: BTreeMap<String, bool>,
    families: Families,
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut multi_vendor = BTreeMap::new();
        if let Ok(records) =
            serde_json::from_str::<serde_json::Value>(crate::runtime_start::RECORDS_JSON)
            && let Some(profiles) = records.get("profiles").and_then(|p| p.as_array())
        {
            for row in profiles {
                if let (Some(id), Some(multi)) = (
                    row.get("runtime_id").and_then(|id| id.as_str()),
                    row.get("multi_vendor").and_then(|m| m.as_bool()),
                ) {
                    multi_vendor.insert(id.to_owned(), multi);
                }
            }
        }
        let mut families = Families {
            exact: BTreeMap::new(),
            prefixes: BTreeMap::new(),
            tokens: BTreeMap::new(),
            provider_prefixes: Vec::new(),
        };
        if let Ok(data) = serde_json::from_str::<serde_json::Value>(MODEL_FAMILIES_JSON) {
            for (key, map) in [
                ("exact", &mut families.exact),
                ("prefixes", &mut families.prefixes),
                ("tokens", &mut families.tokens),
            ] {
                if let Some(entries) = data.get(key).and_then(|v| v.as_object()) {
                    for (name, maker) in entries {
                        if let Some(maker) = maker.as_str()
                            && !name.is_empty()
                            && !maker.is_empty()
                        {
                            map.insert(name.to_owned(), maker.to_owned());
                        }
                    }
                }
            }
            if let Some(prefixes) = data.get("provider_prefixes").and_then(|v| v.as_array()) {
                for prefix in prefixes.iter().filter_map(|v| v.as_str()) {
                    if !prefix.is_empty() {
                        families.provider_prefixes.push(prefix.to_owned());
                    }
                }
            }
        }
        Tables {
            multi_vendor,
            families,
        }
    })
}

/// The maker of a model id from the model-families data, or `None`
/// when the model is empty, automatic, default or unknown.
///
/// The MODEL part decides: the last `/` segment first, then the ones
/// before it from right to left; a provider prefix never decides while
/// another segment names a family, and a model where only the prefix
/// names anything is Unknown.
fn model_maker(model: &str) -> Option<&str> {
    let name = model.trim().to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    let families = &tables().families;
    if let Some(maker) = families.exact.get(&name) {
        return Some(maker);
    }
    let segments: Vec<&str> = name.split('/').collect();
    // The MODEL part decides: the last `/` segment first, then the
    // ones before it from right to left. A segment that only names a
    // provider never decides while another segment names a family;
    // when only such a segment names anything, the model is Unknown.
    for segment in segments.iter().rev() {
        if families.provider_prefixes.iter().any(|p| *p == *segment) {
            continue;
        }
        if let Some(maker) = segment_maker(families, segment) {
            return Some(maker);
        }
    }
    None
}

/// The maker of one `/`-separated segment of a model id, or `None`
/// when the segment names no known family.
fn segment_maker<'a>(families: &'a Families, segment: &str) -> Option<&'a str> {
    if segment.is_empty() {
        return None;
    }
    if let Some(maker) = families.exact.get(segment) {
        return Some(maker);
    }
    for (prefix, maker) in &families.prefixes {
        // `contains`, not `starts_with`, so an `org.` prefix inside the
        // segment (`us.anthropic.claude-3`) never hides the family.
        if segment.contains(prefix) {
            return Some(maker);
        }
    }
    // Whole tokens only, so `mini` inside `gemini` never counts.
    for token in segment.split(|c: char| !c.is_ascii_alphanumeric()) {
        if let Some(maker) = families.tokens.get(token) {
            return Some(maker);
        }
    }
    None
}

/// The one bilingual sentence every Unknown-vendor hold or refusal
/// uses: it names the agent, says that its vendor is not known, and
/// gives the command that helps, in English and Traditional Chinese.
///
/// `help_en` / `help_zh` are the fixing commands for this site (the
/// `agent set-model` command for the agent, the `review assign`
/// command for another reviewer, or the cross-vendor switch for
/// routing): one function makes the sentence, every site shares it.
/// The two halves return separately so each site can join several
/// notes per language.
pub fn unknown_vendor_sentence(
    agent_en: &str,
    agent_zh: &str,
    runtime: &str,
    model: &str,
    help_en: &str,
    help_zh: &str,
) -> (String, String) {
    (
        format!("{agent_en} has no known vendor (runtime {runtime}, model {model}); {help_en}"),
        format!("{agent_zh} 的供應商不明（執行環境 {runtime}，模型 {model}）；{help_zh}"),
    )
}

/// The one vendor of a (runtime, model) pair, or Unknown: an empty or
/// missing runtime, an `unverified.*` runtime, a runtime without a row
/// in the shipped records whose model names no known maker, or a
/// multi-vendor runtime (Copilot, agy, pi, every `api.*` route) with an
/// empty, automatic, default or unknown model. A known model always
/// names its maker, whatever the runtime.
pub fn vendor_of_runtime_model(runtime: &str, model: &str) -> Vendor {
    let canonical = canonical_runtime_id(runtime);
    if canonical.is_empty() || canonical.starts_with("unverified.") {
        return Vendor::unknown();
    }
    if let Some(maker) = model_maker(model) {
        return Vendor {
            maker: Some(maker.to_owned()),
        };
    }
    // A route serves whatever the route points at: with no known model
    // its vendor is unknown, like every multi-vendor row.
    if canonical.starts_with("api.") {
        return Vendor::unknown();
    }
    match tables().multi_vendor.get(&canonical) {
        Some(false) => Vendor::from_label(canonical.split('.').next().unwrap_or(&canonical)),
        _ => Vendor::unknown(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_hold_the_shipped_rows_and_families() {
        let tables = tables();
        assert_eq!(tables.multi_vendor.len(), 6);
        for (id, multi) in [
            ("openai.codex", false),
            ("xai.grok", false),
            ("meta.muse", false),
            ("pi.pi", true),
            ("github.copilot", true),
            ("google.agy", true),
        ] {
            assert_eq!(tables.multi_vendor.get(id), Some(&multi), "{id}");
        }
        assert!(!tables.families.tokens.is_empty());
        assert!(tables.families.exact.is_empty());
        assert!(!tables.families.prefixes.is_empty());
        assert!(!tables.families.provider_prefixes.is_empty());
    }

    fn label_of(runtime: &str, model: &str) -> Option<String> {
        vendor_of_runtime_model(runtime, model)
            .label()
            .map(VendorLabel::into_string)
    }

    /// Every runtime of the shipped list with a known, an automatic
    /// and an unknown model.
    #[test]
    fn vendor_table_over_every_shipped_runtime() {
        // Single-vendor runtimes: the model names the maker when it can,
        // otherwise the row does.
        for (runtime, known, maker) in [
            ("openai.codex", "gpt-6.3-astra", "openai"),
            ("xai.grok", "grok-4.7", "xai"),
            ("meta.muse", "muse-spark-1.3", "meta"),
        ] {
            assert_eq!(label_of(runtime, known).as_deref(), Some(maker));
            assert_eq!(label_of(runtime, "auto").as_deref(), Some(maker));
            assert_eq!(label_of(runtime, "default").as_deref(), Some(maker));
            assert_eq!(label_of(runtime, "").as_deref(), Some(maker));
            assert_eq!(label_of(runtime, "mystery-model-9").as_deref(), Some(maker));
        }
        // Multi-vendor runtimes: a known model names its maker, an
        // automatic, default or unknown model is Unknown.
        for (runtime, known, maker) in [
            ("github.copilot", "claude-opus-5-5", "anthropic"),
            ("github.copilot", "gpt-6.1-terra", "openai"),
            ("github.copilot", "gemini-4-neon", "google"),
            ("github.copilot", "mai-code-2", "microsoft"),
            ("google.agy", "gemini-4-neon", "google"),
            ("google.agy", "claude-opus-5-5", "anthropic"),
            ("pi.pi", "claude-opus-5-5", "anthropic"),
            ("pi.pi", "gpt-6.1-terra", "openai"),
            ("pi.pi", "kimi-k3.1-pro", "moonshot"),
        ] {
            assert_eq!(
                label_of(runtime, known).as_deref(),
                Some(maker),
                "{runtime} {known}"
            );
        }
        // A default model id names no maker, even on its own runtime:
        // `antigravity-default` is the agy default, so it is Unknown.
        for runtime in ["github.copilot", "google.agy", "pi.pi", "api.route"] {
            for model in [
                "auto",
                "default",
                "copilot-default",
                "antigravity-default",
                "runtime-default",
                "",
                "   ",
                "unknown",
                "composer-2.5",
                "mystery-model-9",
            ] {
                assert_eq!(label_of(runtime, model), None, "{runtime} {model:?}");
            }
        }
    }

    #[test]
    fn empty_missing_and_unverified_runtimes_are_unknown() {
        for runtime in [
            "",
            "   ",
            "unverified.demo",
            "Unverified.demo",
            "  unverified.demo  ",
        ] {
            for model in ["", "auto", "gpt-6.1-terra", "mystery-model-9"] {
                assert_eq!(label_of(runtime, model), None, "{runtime:?} {model:?}");
            }
        }
    }

    #[test]
    fn runtimes_without_a_row_have_no_vendor_of_their_own() {
        // No prefix fallback: the model names the maker when it can,
        // otherwise the runtime is Unknown.
        assert_eq!(
            label_of("gateway.cli", "claude-opus"),
            Some("anthropic".into())
        );
        assert_eq!(label_of("gateway.cli", ""), None);
        assert_eq!(label_of("gateway.cli", "mystery-model-9"), None);
        assert_eq!(label_of("community.tool", "gpt-6"), Some("openai".into()));
        assert_eq!(label_of("community.tool", "auto"), None);
        assert_eq!(label_of("maker-a.cli", "mystery-model-9"), None);
        assert_eq!(
            label_of("anthropic.claude", "claude-opus"),
            Some("anthropic".into())
        );
        assert_eq!(label_of("anthropic.claude", "auto"), None);
        // Retired runtimes keep their spelling but have no row.
        assert_eq!(
            label_of("cursor.cursor", "claude-opus"),
            Some("anthropic".into())
        );
        assert_eq!(label_of("cursor.cursor", "auto"), None);
    }

    #[test]
    fn canonical_ids_resolve_the_same_row() {
        // Bare spellings live in aliases.rs (with its own vendor
        // coverage there); here only canonical ids appear.
        assert_eq!(label_of("github.copilot", "auto"), None);
        assert_eq!(label_of("openai.codex", ""), Some("openai".into()));
        assert_eq!(label_of("google.agy", "auto"), None);
        assert_eq!(label_of("pi.pi", "auto"), None);
    }

    #[test]
    fn model_families_cover_prefixes_and_codex() {
        assert_eq!(model_maker("muse-spark-1.3"), Some("meta"));
        assert_eq!(model_maker("muse-unknown"), None);
        assert_eq!(model_maker("grok-4.7"), Some("xai"));
        assert_eq!(model_maker("Grok-4.6"), Some("xai"));
        assert_eq!(model_maker("xai/grok-4.7"), Some("xai"));
        assert_eq!(model_maker("codex-5-3"), Some("openai"));
        assert_eq!(model_maker("o5-mini"), Some("openai"));
        assert_eq!(model_maker("models/gemini-2.5-pro"), Some("google"));
        assert_eq!(model_maker("meta/muse-spark-1.3"), Some("meta"));
        assert_eq!(
            model_maker("openrouter/anthropic/claude-opus"),
            Some("anthropic")
        );
        assert_eq!(model_maker("us.anthropic.claude-3"), Some("anthropic"));
        assert_eq!(model_maker("github/claude-sonnet"), Some("anthropic"));
        assert_eq!(model_maker("  claude-opus "), Some("anthropic"));
        // A default model id names no maker, even when its text
        // mentions a family word.
        assert_eq!(model_maker("antigravity-default"), None);
        assert_eq!(model_maker("antigravity-default-x"), None);
        assert_eq!(model_maker("auto"), None);
        assert_eq!(model_maker("gemini-flash-mini"), Some("google"));
        assert_eq!(model_maker("mai-code-2"), Some("microsoft"));
        assert_eq!(model_maker("kimi-k3.1-pro"), Some("moonshot"));
    }

    /// The MODEL part decides: the last `/` segment first, then the
    /// ones before it from right to left. A provider prefix never
    /// decides while another segment names a family; when only the
    /// prefix names anything, the model is Unknown.
    #[test]
    fn provider_prefixed_model_ids_count_by_the_model_part() {
        // Every `<provider>/<model>` form of the multi-vendor lists:
        // the model part names Claude, GPT, Gemini or an open model.
        for (model, maker) in [
            ("google-antigravity/claude-sonnet-4-5", "anthropic"),
            ("google-vertex/claude-opus", "anthropic"),
            ("azure-openai/claude-opus", "anthropic"),
            ("openrouter/anthropic/claude-opus", "anthropic"),
            ("bedrock/anthropic.claude-opus", "anthropic"),
            ("google-vertex/gpt-6.1-terra", "openai"),
            ("azure-openai/gpt-6.1-terra", "openai"),
            ("openrouter/openai/gpt-6.1-terra", "openai"),
            ("google-antigravity/gemini-4-neon", "google"),
            ("google-vertex/gemini-4-neon", "google"),
            ("openrouter/google/gemini-4-neon", "google"),
            ("bedrock/meta.muse-spark-1.3", "meta"),
            ("openrouter/xai/grok-4.7", "xai"),
            ("openrouter/moonshot/kimi-k3.1-pro", "moonshot"),
            ("openrouter/microsoft/mai-code-2", "microsoft"),
            // An earlier segment still counts when the last one names
            // nothing.
            ("openrouter/anthropic/mystery-model-9", "anthropic"),
            ("anthropic/mystery-model-9", "anthropic"),
        ] {
            assert_eq!(model_maker(model), Some(maker), "{model}");
        }
        // Only the prefix names anything: Unknown.
        for model in [
            "google-vertex/mystery-model-9",
            "azure-openai/mystery-model-9",
            "azure-openai-responses/mystery-model-9",
            "google-antigravity/mystery-model-9",
            "openrouter/mystery-model-9",
            "bedrock/mystery-model-9",
            "google-vertex",
            "azure-openai",
            "openrouter",
            "bedrock",
        ] {
            assert_eq!(model_maker(model), None, "{model}");
        }
    }

    #[test]
    fn unknown_is_never_different_from_anybody() {
        let known = |runtime: &str, model: &str| vendor_of_runtime_model(runtime, model);
        assert!(Vendor::differs(
            &known("xai.grok", "grok-4.7"),
            &known("openai.codex", "gpt-6")
        ));
        assert!(!Vendor::differs(
            &known("github.copilot", "auto"),
            &known("xai.grok", "grok-4.7")
        ));
        assert!(!Vendor::differs(
            &known("github.copilot", "composer-2.5"),
            &known("pi.pi", "mystery-model-9")
        ));
        assert!(!Vendor::differs(
            &known("xai.grok", "grok-4.7"),
            &known("xai.grok", "auto")
        ));
        assert!(!Vendor::differs(
            &known("unverified.demo", "gpt-6"),
            &known("openai.codex", "gpt-6")
        ));
        assert!(!Vendor::differs(
            &known("", ""),
            &known("xai.grok", "grok-4.7")
        ));
        assert!(!Vendor::differs(&Vendor::unknown(), &Vendor::unknown()));
        assert!(!Vendor::differs(
            &known("cursor.cursor", "auto"),
            &known("openai.codex", "gpt-6")
        ));
    }

    #[test]
    fn stored_labels_round_trip_but_never_compare() {
        let vendor = vendor_of_runtime_model("openai.codex", "gpt-6");
        let label = vendor.label().unwrap().into_string();
        let parsed = Vendor::from_label(&label);
        assert!(!Vendor::differs(&vendor, &parsed));
        assert!(!parsed.is_unknown());
        assert!(Vendor::from_label("").is_unknown());
        assert!(Vendor::from_label("   ").is_unknown());
        assert!(
            vendor_of_runtime_model("github.copilot", "auto")
                .label()
                .is_none()
        );
        // Labels render but never compare: no equality on the type.
        let other = vendor_of_runtime_model("xai.grok", "grok-4.7")
            .label()
            .unwrap();
        assert_eq!(format!("{other}"), "xai");
    }
}
