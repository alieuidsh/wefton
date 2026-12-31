use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_setup::setup_skills::embedded_tiers::{SHIPPED_LEADER_TIERS, ShippedLeaderTier};
use wefton_skill_rules::format::{SkillTree, embedded_field_registry, normalize};
use wefton_skill_rules::skill_description::check_description;

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\n' | b'\r' | b'\t')
        {
            self.pos += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }
    fn parse_string(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = *self.bytes.get(self.pos).ok_or("eof in escape")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    other => return Err(format!("unsupported escape \\{}", other as char)),
                }
            } else {
                let start = self.pos - 1;
                while self.pos < self.bytes.len()
                    && self.bytes[self.pos] != b'"'
                    && self.bytes[self.pos] != b'\\'
                {
                    self.pos += 1;
                }
                let slice = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|e| format!("utf8 error: {e}"))?;
                out.push_str(slice);
            }
        }
        Err("unterminated string".into())
    }
    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > 8 {
            return Err("excessive nesting in skill metadata".into());
        }
        match self.peek().ok_or("unexpected eof")? {
            b'"' => Ok(JsonValue::String(self.parse_string()?)),
            b'{' => {
                self.pos += 1;
                let mut map = BTreeMap::new();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(JsonValue::Object(map));
                }
                loop {
                    let key = self.parse_string()?;
                    if self.peek() != Some(b':') {
                        return Err(format!("expected ':' at {}", self.pos));
                    }
                    self.pos += 1;
                    let val = self.parse_value(depth + 1)?;
                    if map.insert(key, val).is_some() {
                        return Err("duplicate skill metadata field".into());
                    }
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(JsonValue::Object(map));
                        }
                        other => return Err(format!("expected ',' or '}}' got {other:?}")),
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                loop {
                    items.push(self.parse_value(depth + 1)?);
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(JsonValue::Array(items));
                        }
                        other => return Err(format!("expected ',' or ']' got {other:?}")),
                    }
                }
            }
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(JsonValue::Bool(true))
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(JsonValue::Bool(false))
            }
            b'n' if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(JsonValue::Null)
            }
            b'0'..=b'9' => {
                let start = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                let text = std::str::from_utf8(&self.bytes[start..self.pos])
                    .map_err(|e| format!("num utf8: {e}"))?;
                let n: u64 = text.parse().map_err(|e| format!("bad int {text}: {e}"))?;
                Ok(JsonValue::Number(JsonNumber::Unsigned(n)))
            }
            other => Err(format!(
                "unexpected byte '{}' at {}",
                other as char, self.pos
            )),
        }
    }
}

fn parse_json(raw: &str) -> Result<JsonValue, String> {
    let mut cursor = JsonCursor {
        bytes: raw.as_bytes(),
        pos: 0,
    };
    let val = cursor.parse_value(0)?;
    cursor.skip_ws();
    if cursor.pos != cursor.bytes.len() {
        return Err(format!("trailing bytes at {}", cursor.pos));
    }
    Ok(val)
}

const TIER1_MAX_BYTES: usize = 4096;
const DEEPER_MAX_BYTES: usize = 8192;
const REQUIRED_TRIGGER_COUNT: usize = 5;
const REQUIRED_NO_TRIGGER_COUNT: usize = 5;

#[derive(Debug, Clone)]
struct CatalogRow {
    tier: u64,
    name: String,
    destination: String,
}

fn assets_skills_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("assets/skills")
}

fn parse_catalog(raw: &str) -> Result<Vec<CatalogRow>, String> {
    let parsed = parse_json(raw).map_err(|e| format!("catalog.json invalid JSON: {e:?}"))?;
    let JsonValue::Object(root) = parsed else {
        return Err("catalog.json root must be an object".into());
    };
    let Some(JsonValue::Array(skills)) = root.get("skills") else {
        return Err("catalog.json missing skills array".into());
    };
    let mut names = BTreeSet::new();
    let mut rows = Vec::new();
    for item in skills {
        let JsonValue::Object(map) = item else {
            return Err("catalog.json skill row must be an object".into());
        };
        let tier = match map.get("tier") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(n))) => *n,
            other => return Err(format!("invalid tier: {other:?}")),
        };
        let name = match map.get("name") {
            Some(JsonValue::String(s)) if !s.trim().is_empty() => s.clone(),
            other => return Err(format!("invalid name: {other:?}")),
        };
        let destination = match map.get("destination") {
            Some(JsonValue::String(s)) if !s.trim().is_empty() => s.clone(),
            other => return Err(format!("invalid destination: {other:?}")),
        };
        if !names.insert(name.clone()) {
            return Err(format!("duplicate catalog skill {name}"));
        }
        let expected_tier = if name == "wefton-leader" { 1 } else { 2 };
        if tier != expected_tier {
            return Err(format!("unexpected tier for {name}"));
        }
        if !matches!(map.get("role_delivery"), Some(JsonValue::Array(roles))
            if matches!(roles.as_slice(), [JsonValue::String(role)] if role == "leader"))
        {
            return Err(format!("expected leader-only delivery for {name}"));
        }
        rows.push(CatalogRow {
            tier,
            name,
            destination,
        });
    }
    let Some(JsonValue::Object(roles)) = root.get("role_delivery") else {
        return Err("missing role_delivery index".into());
    };
    let Some(JsonValue::Array(leaders)) = roles.get("leader") else {
        return Err("missing leader index".into());
    };
    if roles.len() != 1
        || leaders.len() != names.len()
        || !leaders
            .iter()
            .all(|item| matches!(item, JsonValue::String(name) if names.remove(name)))
    {
        return Err("role_delivery must list each leader skill exactly once".into());
    }
    Ok(rows)
}

fn validate_asset_size(tier: u64, bytes: usize) -> Result<(), String> {
    let cap = if tier == 1 {
        TIER1_MAX_BYTES
    } else {
        DEEPER_MAX_BYTES
    };
    if bytes > cap {
        return Err(format!(
            "tier {tier} asset exceeds size cap: {bytes} > {cap} bytes"
        ));
    }
    Ok(())
}

fn validate_entry_links(entry_body: &str, deeper_names: &BTreeSet<String>) -> Result<(), String> {
    for name in deeper_names {
        if !entry_body.contains(name) {
            return Err(format!(
                "tier-1 entry skill does not name deeper skill '{name}'"
            ));
        }
    }
    // Check backticked `wefton-<slug>` references in the entry skill all exist in deeper_names or self.
    let mut rest = entry_body;
    while let Some(start) = rest.find("`wefton-") {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let token = &after[..end];
        if !token.contains(' ')
            && !token.contains('/')
            && token != "wefton-leader"
            && !deeper_names.contains(token)
        {
            return Err(format!(
                "tier-1 entry skill names missing deeper skill '{token}'"
            ));
        }
        rest = &after[end + 1..];
    }
    Ok(())
}

fn parse_trigger_prompts(raw: &str) -> Result<BTreeMap<String, (usize, usize)>, String> {
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = parse_json(trimmed)
            .map_err(|e| format!("trigger-prompts.jsonl line {} invalid JSON: {e:?}", idx + 1))?;
        let JsonValue::Object(map) = parsed else {
            return Err(format!("line {} must be an object", idx + 1));
        };
        let skill = match map.get("skill") {
            Some(JsonValue::String(s)) if !s.trim().is_empty() => s.clone(),
            other => return Err(format!("line {} invalid skill: {other:?}", idx + 1)),
        };
        let prompt = match map.get("prompt") {
            Some(JsonValue::String(s)) if !s.trim().is_empty() => s,
            other => return Err(format!("line {} invalid prompt: {other:?}", idx + 1)),
        };
        let _ = prompt;
        let should_trigger = match map.get("should_trigger") {
            Some(JsonValue::Bool(b)) => *b,
            other => {
                return Err(format!(
                    "line {} invalid should_trigger: {other:?}",
                    idx + 1
                ));
            }
        };
        let slot = counts.entry(skill).or_insert((0, 0));
        if should_trigger {
            slot.0 += 1;
        } else {
            slot.1 += 1;
        }
    }
    Ok(counts)
}

fn validate_references(dir: &Path, depth: usize, remaining: &mut usize) -> Result<(), String> {
    if depth > 16 {
        return Err(format!("reference nesting too deep at {}", dir.display()));
    }
    for item in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let path = item.path();
        *remaining = remaining
            .checked_sub(1)
            .ok_or("too many bundled references")?;
        let kind = item.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            validate_references(&path, depth + 1, remaining)?;
        } else if kind.is_file() {
            let bytes = item.metadata().map_err(|e| e.to_string())?.len();
            validate_asset_size(2, bytes as usize)
                .map_err(|e| format!("{} {e}", path.display()))?;
        } else {
            return Err(format!("unsupported reference {}", path.display()));
        }
    }
    Ok(())
}

fn read_asset(path: &Path, limit: usize) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(format!("expected a regular file: {}", path.display()));
    }
    let mut text = String::new();
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > limit {
        return Err(format!(
            "{} exceeds size cap of {limit} bytes",
            path.display()
        ));
    }
    Ok(text)
}

fn validate_catalog_contract(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let catalog_raw = read_asset(&root.join("catalog.json"), 256 * 1024)?;
    let rows = parse_catalog(&catalog_raw)?;
    if rows.is_empty() {
        return Err("catalog.json must list shipped leader skills".into());
    }
    let tier1: Vec<&CatalogRow> = rows.iter().filter(|r| r.tier == 1).collect();
    if tier1.len() != 1 || tier1[0].name != "wefton-leader" {
        return Err(format!(
            "catalog must have exactly one tier-1 wefton-leader, found {tier1:?}"
        ));
    }
    let deeper: Vec<&CatalogRow> = rows.iter().filter(|r| r.tier >= 2).collect();
    if deeper.len() < 2 {
        return Err(format!(
            "catalog must have at least two tier-2+ skills, found {}",
            deeper.len()
        ));
    }
    if !deeper.iter().any(|r| r.name == "wefton-handover") {
        return Err("catalog must include tier-2+ skill 'wefton-handover'".into());
    }

    let registry = embedded_field_registry().map_err(|e| format!("registry: {e:?}"))?;
    let mut deeper_names = BTreeSet::new();

    let mut payloads = BTreeMap::new();
    for row in &rows {
        let path = root.join(&row.destination);
        if row.destination != format!("{}/SKILL.md", row.name)
            || Path::new(&row.name).components().count() != 1
            || row.name.starts_with('.')
            || Path::new(&row.name).is_absolute()
        {
            return Err(format!("unexpected skill destination {}", path.display()));
        }
        let dir = root.join(&row.name);
        if !std::fs::symlink_metadata(&dir)
            .map_err(|e| e.to_string())?
            .is_dir()
        {
            return Err(format!("unexpected skill directory {}", dir.display()));
        }
        validate_references(&dir, 0, &mut 4096)?;
        let text = read_asset(&path, DEEPER_MAX_BYTES)?;
        validate_asset_size(row.tier, text.len())?;

        let tree = SkillTree {
            directory_name: row.name.clone(),
            skill_md: text.as_bytes().to_vec(),
            resources: Vec::new(),
            source_revision: "shipped".to_string(),
        };
        let normalized = normalize(&tree, &registry)
            .map_err(|e| format!("skill '{}' failed normalize: {e:?}", row.name))?;
        if normalized.frontmatter.name != row.name {
            return Err(format!(
                "skill '{}' frontmatter name mismatch: {}",
                row.name, normalized.frontmatter.name
            ));
        }
        let desc_len = normalized.frontmatter.description.chars().count();
        if !check_description(&normalized.frontmatter.description) {
            return Err(format!(
                "skill '{}' invalid description ({desc_len} chars): {:?}",
                row.name, normalized.frontmatter.description
            ));
        }
        // Language ruling: every line a model
        // reads is English only, including the skill files agents get.
        if text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
            return Err(format!(
                "skill '{}' must be English only for the model reading it",
                row.name
            ));
        }

        if row.tier != 1 {
            deeper_names.insert(row.name.clone());
        }
        payloads.insert(row.name.clone(), text);
    }

    validate_entry_links(&payloads["wefton-leader"], &deeper_names)?;

    let prompts_raw = read_asset(&root.join("trigger-prompts.jsonl"), 1024 * 1024)?;
    let counts = parse_trigger_prompts(&prompts_raw)?;
    if counts.keys().ne(payloads.keys()) {
        return Err("prompt skills and catalog must match".into());
    }
    for row in &rows {
        let got = counts.get(&row.name).copied().unwrap_or((0, 0));
        if got != (REQUIRED_TRIGGER_COUNT, REQUIRED_NO_TRIGGER_COUNT) {
            return Err(format!(
                "skill '{}' must have 5 trigger + 5 no-trigger prompts, got {got:?}",
                row.name
            ));
        }
    }
    Ok(payloads)
}

// Compare the actual list compiled into setup, including extra or repeated tiers.
// A valid source tree alone cannot tell us what the executable will copy.
fn check_embedded(
    mut payloads: BTreeMap<String, String>,
    tiers: &[ShippedLeaderTier],
) -> Result<(), String> {
    for tier in tiers {
        let Some(body) = payloads.remove(tier.name) else {
            return Err(format!(
                "unexpected or duplicate embedded skill {}",
                tier.name
            ));
        };
        if tier.destination != format!("{}/SKILL.md", tier.name) || tier.body != body {
            return Err(format!(
                "wrong embedded destination or payload for {}",
                tier.name
            ));
        }
    }
    if let Some(name) = payloads.keys().next() {
        return Err(format!("catalog skill {name} is missing from setup"));
    }
    Ok(())
}

#[test]
fn shipped_leader_skill_catalog_meets_contract() {
    let payloads = validate_catalog_contract(&assets_skills_dir()).unwrap();
    check_embedded(payloads, SHIPPED_LEADER_TIERS).unwrap();
}

#[test]
fn shipped_skills_are_english_only_and_say_so() {
    let base = (
        "wefton",
        wefton_setup::setup_skills::embedded::WEFTON_SKILL_MD,
    );
    for (name, body) in
        std::iter::once(base).chain(SHIPPED_LEADER_TIERS.iter().map(|t| (t.name, t.body)))
    {
        assert!(
            !body.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{name} ships Chinese to agents"
        );
        assert!(
            body.contains("Agents write English"),
            "{name} misses the write-English line"
        );
    }
}

#[test]
fn negative_fixtures_refuse_oversize_tiers_and_missing_skill_link() {
    assert!(
        validate_asset_size(1, TIER1_MAX_BYTES).is_ok(),
        "4096 B tier-1 must pass"
    );
    assert!(
        validate_asset_size(1, TIER1_MAX_BYTES + 1).is_err(),
        "4097 B tier-1 fixture must fail"
    );
    assert!(
        validate_asset_size(2, DEEPER_MAX_BYTES).is_ok(),
        "8192 B tier-2/reference must pass"
    );
    assert!(
        validate_asset_size(2, DEEPER_MAX_BYTES + 1).is_err(),
        "8193 B tier-2/reference fixture must fail"
    );
    let mut remaining = 0;
    assert!(validate_references(&assets_skills_dir(), 0, &mut remaining).is_err());
    assert!(validate_references(&assets_skills_dir(), 17, &mut 1).is_err());
    let known = BTreeSet::from(["wefton-handover".to_string(), "wefton-dispatch".to_string()]);
    assert!(
        validate_entry_links(
            "Use `wefton-handover`, `wefton-dispatch`, and `wefton-ghost`.",
            &known
        )
        .is_err(),
        "entry naming a missing skill must fail"
    );
    assert!(
        validate_entry_links("Use `wefton-handover` only.", &known).is_err(),
        "entry omitting a catalog deeper skill must fail"
    );
}

#[test]
fn catalog_only_and_template_payloads_do_not_ship() {
    let mut shipped = validate_catalog_contract(&assets_skills_dir()).unwrap();
    let (omitted, rest) = SHIPPED_LEADER_TIERS.split_last().unwrap();
    assert_eq!(
        check_embedded(shipped.clone(), rest).unwrap_err(),
        format!("catalog skill {} is missing from setup", omitted.name)
    );
    let mut missing = shipped.clone();
    missing.remove("wefton-handover").unwrap();
    assert!(check_embedded(missing, SHIPPED_LEADER_TIERS).is_err());
    shipped.insert(
        "wefton-handover".into(),
        include_str!("../../../../assets/skills/new-skill/skill.md").into(),
    );
    assert!(
        check_embedded(shipped, SHIPPED_LEADER_TIERS)
            .unwrap_err()
            .contains("payload")
    );
}

#[test]
fn leader_delivery_requires_matching_rows_and_index() {
    let valid = r#"{"skills":[{"name":"wefton-example","tier":2,"destination":"wefton-example/SKILL.md","role_delivery":["leader"]}],"role_delivery":{"leader":["wefton-example"]}}"#;
    parse_catalog(valid).unwrap();
    for invalid in [
        valid.replace(r#"["leader"]"#, r#"["leader","worker"]"#),
        valid.replace(r#"["wefton-example"]"#, "[]"),
        valid.replace(
            r#"["wefton-example"]"#,
            r#"["wefton-example","wefton-example"]"#,
        ),
        valid.replace(r#""tier":2"#, r#""tier":1"#),
    ] {
        assert!(parse_catalog(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn pmg26_catalog_tree() {
    let src = assets_skills_dir();
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let tmp = builder.prefix("catalog-").tempdir().unwrap();
    let root = tmp.path().to_owned();
    let catalog = read_asset(&src.join("catalog.json"), 256 * 1024).unwrap();
    let prompts = read_asset(&src.join("trigger-prompts.jsonl"), 1024 * 1024).unwrap();
    std::fs::write(root.join("catalog.json"), &catalog).unwrap();
    std::fs::write(root.join("trigger-prompts.jsonl"), &prompts).unwrap();
    for (name, body) in validate_catalog_contract(&src).unwrap() {
        let dir = root.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
    }
    let short = prompts.trim_start().split_once('\n').unwrap().1;
    std::fs::write(root.join("trigger-prompts.jsonl"), short).unwrap();
    assert!(
        validate_catalog_contract(&root)
            .unwrap_err()
            .contains("5 trigger + 5 no-trigger")
    );
    std::fs::write(root.join("trigger-prompts.jsonl"), prompts).unwrap();
    let guide = root.join("wefton-handover/references/guide.md");
    std::fs::create_dir_all(guide.parent().unwrap()).unwrap();
    std::fs::write(&guide, vec![b'a'; 8192]).unwrap();
    validate_catalog_contract(&root).unwrap();
    std::fs::write(&guide, vec![b'a'; 8193]).unwrap();
    let result = validate_catalog_contract(&root);
    assert!(result.unwrap_err().contains("guide.md"));
    std::fs::remove_file(guide).unwrap();
    for (name, limit) in [("wefton-leader", 4096), ("wefton-dispatch", 8192)] {
        let path = root.join(name).join("SKILL.md");
        let original = read_asset(&path, limit).unwrap().into_bytes();
        let mut bytes = original.clone();
        bytes.resize(limit, b' ');
        std::fs::write(&path, &bytes).unwrap();
        validate_catalog_contract(&root).unwrap();
        bytes.push(b' ');
        std::fs::write(&path, bytes).unwrap();
        assert!(
            validate_catalog_contract(&root)
                .unwrap_err()
                .contains("size cap")
        );
        std::fs::write(&path, original).unwrap();
    }
    let path = root.join("wefton-leader/SKILL.md");
    let text = read_asset(&path, TIER1_MAX_BYTES)
        .unwrap()
        .replace("wefton-handover", "wefton-ghost");
    std::fs::write(path, text).unwrap();
    assert!(
        validate_catalog_contract(&root)
            .unwrap_err()
            .contains("wefton-handover")
    );
}
