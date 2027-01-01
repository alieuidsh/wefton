//! Deterministic validation for first-party skill folders.
//!
//! Every function refuses with a stable `reason` code plus English (`message`)
//! and zh-TW (`message_zh`) text before anything is written. Raw input is never
//! interpolated into diagnostics. Hashing is platform-independent: the same
//! input bytes produce the same hash on Linux and Windows.

/// Maximum characters in a skill `name` (and in the directory name it must equal).
pub const MAX_NAME_CHARS: usize = 64;
/// The open format's limit.
pub const MAX_DESCRIPTION_CHARS: usize = 1024;
/// Maximum characters in the optional `compatibility` front-matter field.
pub const MAX_COMPATIBILITY_CHARS: usize = 500;
/// Maximum number of resources in one skill folder.
pub const MAX_RESOURCES: usize = 512;
/// Maximum bytes of a single resource.
pub const MAX_RESOURCE_BYTES: usize = 8 * 1024 * 1024;

const VENDOR_FIELDS_JSON: &str = include_str!("../../../assets/skills/vendor_fields.json");
const NEW_SKILL_TEMPLATE: &str = include_str!("../../../assets/skills/new-skill/skill.md");

const CORE_FIELDS: [&str; 6] = [
    "name",
    "description",
    "license",
    "compatibility",
    "metadata",
    "allowed-tools",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillResource {
    pub relative_path: String,
    pub content: Vec<u8>,
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillTree {
    pub directory_name: String,
    pub skill_md: Vec<u8>,
    pub resources: Vec<crate::format::SkillResource>,
    pub source_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldRegistry {
    pub revision: String,
    pub vendor_fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: std::collections::BTreeMap<String, String>,
    pub allowed_tools: Option<wefton_foundation::core_error::JsonValue>,
    pub extensions: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedSkill {
    pub frontmatter: crate::format::SkillFrontmatter,
    pub body: String,
    pub resources: Vec<crate::format::SkillResource>,
    pub stripped_field_names: Vec<String>,
    pub registry_revision: String,
    pub source_revision: String,
    pub source_hash: String,
    pub version_hash: String,
}

fn refusal(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    en: String,
    zh: &str,
) -> wefton_foundation::core_error::WeftonError {
    let details = std::collections::BTreeMap::from([
        (
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        ),
        (
            "message_zh".to_string(),
            wefton_foundation::core_error::JsonValue::String(zh.to_string()),
        ),
    ]);
    wefton_foundation::core_error::wefton_error(
        code,
        &en,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn missing_delimiters() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_missing_delimiters",
        "Skill SKILL.md is missing front-matter delimiters; no skill was written.".to_string(),
        "技能 SKILL.md 缺少 front-matter 分隔線；未寫入任何內容。",
    )
}

fn invalid_yaml() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_invalid_yaml",
        "Skill front matter is not valid YAML; no skill was written.".to_string(),
        "技能 front-matter 不是有效的 YAML；未寫入任何內容。",
    )
}

fn missing_name() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_missing_name",
        "Skill front matter is missing the required name field; no skill was written.".to_string(),
        "技能 front-matter 缺少必要的 name 欄位；未寫入任何內容。",
    )
}

fn name_too_long() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_name_too_long",
        format!("Skill name is longer than {MAX_NAME_CHARS} characters; no skill was written."),
        "技能名稱超過上限字元數；未寫入任何內容。",
    )
}

fn invalid_name() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_invalid_name",
        "Skill names must start with a lowercase letter or digit and use only lowercase letters, digits and hyphens. No skill was written."
            .to_string(),
        "技能名稱必須以小寫字母或數字開頭，僅可使用小寫字母、數字與連字號。未寫入任何內容。",
    )
}

fn name_mismatch() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_name_mismatch",
        "Skill name does not match its directory name; no skill was written.".to_string(),
        "技能名稱與目錄名稱不符；未寫入任何內容。",
    )
}

fn missing_description() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_missing_description",
        "Skill front matter is missing the required description field; no skill was written."
            .to_string(),
        "技能 front-matter 缺少必要的 description 欄位；未寫入任何內容。",
    )
}

fn description_too_long() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_description_too_long",
        format!(
            "Skill description is longer than {} characters; no skill was written.",
            MAX_DESCRIPTION_CHARS
        ),
        "技能描述超過上限字元數；未寫入任何內容。",
    )
}

fn description_invalid() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_description_invalid",
        "Skill description must be text; no skill was written.".to_string(),
        "技能描述須為文字；未寫入任何內容。",
    )
}

fn compatibility_too_long() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_compatibility_too_long",
        format!(
            "Skill compatibility is longer than {MAX_COMPATIBILITY_CHARS} characters; no skill was written."
        ),
        "技能 compatibility 欄位超過上限字元數；未寫入任何內容。",
    )
}

fn invalid_compatibility() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_invalid_compatibility",
        "Skill compatibility must be text; no skill was written.".to_string(),
        "技能 compatibility 欄位須為文字；未寫入任何內容。",
    )
}

fn invalid_license() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_invalid_license",
        "Skill license must be text; no skill was written.".to_string(),
        "技能 license 欄位須為文字；未寫入任何內容。",
    )
}

fn invalid_metadata() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_invalid_metadata",
        "Skill metadata must map text keys to scalar values; no skill was written.".to_string(),
        "技能 metadata 須為文字鍵對應純量值的映射；未寫入任何內容。",
    )
}

fn invalid_allowed_tools() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_invalid_allowed_tools",
        "Skill allowed-tools must be plain YAML data; no skill was written.".to_string(),
        "技能 allowed-tools 須為單純的 YAML 資料；未寫入任何內容。",
    )
}

fn resource_outside_root() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_resource_outside_root",
        "Skill resource path escapes the skill root or is not a relative path; no skill was written.".to_string(),
        "技能資源路徑超出技能根目錄或不是相對路徑；未寫入任何內容。",
    )
}

fn duplicate_resource() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "skill_format_duplicate_resource",
        "Skill resource path is listed more than once; no skill was written.".to_string(),
        "技能資源路徑重複列出；未寫入任何內容。",
    )
}

fn too_many_resources() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::LimitExceeded,
        "skill_format_too_many_resources",
        format!("Skill has more than {MAX_RESOURCES} resources; no skill was written."),
        "技能資源數量超過上限；未寫入任何內容。",
    )
}

fn resource_too_large() -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::LimitExceeded,
        "skill_format_resource_too_large",
        format!("Skill resource is larger than {MAX_RESOURCE_BYTES} bytes; no skill was written."),
        "技能資源超過上限位元組數；未寫入任何內容。",
    )
}

fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Split `SKILL.md` text into `(front_matter_yaml, body)`.
///
/// The file must start with a `---` line and contain a closing `---` (or
/// `...`) line; the body is everything after the closing line, byte-faithful.
fn split_frontmatter(
    text: &str,
) -> Result<(&str, &str), wefton_foundation::core_error::WeftonError> {
    let mut offset = 0usize;
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().ok_or_else(missing_delimiters)?;
    offset += first.len();
    if strip_newline(first) != "---" {
        return Err(missing_delimiters());
    }
    let mut yaml_len = 0usize;
    for line in lines {
        if strip_newline(line) == "---" || strip_newline(line) == "..." {
            let body = &text[offset + yaml_len + line.len()..];
            return Ok((&text[offset..offset + yaml_len], body));
        }
        yaml_len += line.len();
    }
    Err(missing_delimiters())
}

fn strip_newline(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    line.trim()
}

fn yaml_has_alias(value: &yaml_rust2::Yaml) -> bool {
    match value {
        yaml_rust2::Yaml::Alias(_) | yaml_rust2::Yaml::BadValue => true,
        yaml_rust2::Yaml::Array(items) => items.iter().any(yaml_has_alias),
        yaml_rust2::Yaml::Hash(entries) => entries
            .iter()
            .any(|(k, v)| yaml_has_alias(k) || yaml_has_alias(v)),
        _ => false,
    }
}

fn yaml_to_json(value: &yaml_rust2::Yaml) -> Option<wefton_foundation::core_error::JsonValue> {
    match value {
        yaml_rust2::Yaml::String(s) => {
            Some(wefton_foundation::core_error::JsonValue::String(s.clone()))
        }
        yaml_rust2::Yaml::Integer(n) => Some(wefton_foundation::core_error::JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::from_i64(*n),
        )),
        yaml_rust2::Yaml::Real(s) => s
            .parse::<f64>()
            .ok()
            .map(wefton_foundation::core_error::JsonNumber::Float)
            .map(wefton_foundation::core_error::JsonValue::Number),
        yaml_rust2::Yaml::Boolean(b) => Some(wefton_foundation::core_error::JsonValue::Bool(*b)),
        yaml_rust2::Yaml::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(yaml_to_json(item)?);
            }
            Some(wefton_foundation::core_error::JsonValue::Array(out))
        }
        yaml_rust2::Yaml::Hash(entries) => {
            let mut out = std::collections::BTreeMap::new();
            for (key, val) in entries {
                out.insert(key.as_str()?.to_string(), yaml_to_json(val)?);
            }
            Some(wefton_foundation::core_error::JsonValue::Object(out))
        }
        yaml_rust2::Yaml::Null => Some(wefton_foundation::core_error::JsonValue::Null),
        yaml_rust2::Yaml::Alias(_) | yaml_rust2::Yaml::BadValue => None,
    }
}

fn yaml_scalar_string(value: &yaml_rust2::Yaml) -> Option<String> {
    match value {
        yaml_rust2::Yaml::String(s) => Some(s.clone()),
        yaml_rust2::Yaml::Integer(n) => Some(n.to_string()),
        yaml_rust2::Yaml::Real(s) => Some(s.clone()),
        yaml_rust2::Yaml::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

fn field<'a>(map: &'a yaml_rust2::yaml::Hash, key: &str) -> Option<&'a yaml_rust2::Yaml> {
    map.get(&yaml_rust2::Yaml::String(key.to_string()))
}

fn parse_name(
    map: &yaml_rust2::yaml::Hash,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    match field(map, "name") {
        None | Some(yaml_rust2::Yaml::Null) => Err(missing_name()),
        Some(yaml_rust2::Yaml::String(name)) => {
            if name.chars().count() > MAX_NAME_CHARS {
                return Err(name_too_long());
            }
            if !is_valid_name(name) {
                return Err(invalid_name());
            }
            Ok(name.clone())
        }
        Some(_) => Err(invalid_name()),
    }
}

fn parse_description(
    map: &yaml_rust2::yaml::Hash,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    match field(map, "description") {
        None | Some(yaml_rust2::Yaml::Null) => Err(missing_description()),
        Some(yaml_rust2::Yaml::String(description)) => {
            if description.chars().count() > MAX_DESCRIPTION_CHARS {
                return Err(description_too_long());
            }
            if description.trim().is_empty() {
                return Err(missing_description());
            }
            Ok(description.clone())
        }
        Some(_) => Err(description_invalid()),
    }
}

/// Parse the YAML front matter into a frontmatter value plus the names of
/// fields that were stripped (unknown and not listed in the registry).
fn parse_frontmatter(
    yaml_text: &str,
    registry: &crate::format::FieldRegistry,
) -> Result<
    (crate::format::SkillFrontmatter, Vec<String>),
    wefton_foundation::core_error::WeftonError,
> {
    let docs = yaml_rust2::YamlLoader::load_from_str(yaml_text).map_err(|_| invalid_yaml())?;
    let doc = docs.first().ok_or_else(missing_name)?;
    if yaml_has_alias(doc) {
        return Err(invalid_yaml());
    }
    let yaml_rust2::Yaml::Hash(map) = doc else {
        return Err(invalid_yaml());
    };
    let name = parse_name(map)?;
    let description = parse_description(map)?;
    let license = match field(map, "license") {
        None | Some(yaml_rust2::Yaml::Null) => None,
        Some(yaml_rust2::Yaml::String(license)) => Some(license.clone()),
        Some(_) => return Err(invalid_license()),
    };
    let compatibility = match field(map, "compatibility") {
        None | Some(yaml_rust2::Yaml::Null) => None,
        Some(yaml_rust2::Yaml::String(compatibility)) => {
            if compatibility.chars().count() > MAX_COMPATIBILITY_CHARS {
                return Err(compatibility_too_long());
            }
            Some(compatibility.clone())
        }
        Some(_) => return Err(invalid_compatibility()),
    };
    let mut metadata = std::collections::BTreeMap::new();
    match field(map, "metadata") {
        None | Some(yaml_rust2::Yaml::Null) => {}
        Some(yaml_rust2::Yaml::Hash(entries)) => {
            for (key, value) in entries {
                let Some(key) = key.as_str() else {
                    return Err(invalid_metadata());
                };
                let Some(value) = yaml_scalar_string(value) else {
                    return Err(invalid_metadata());
                };
                metadata.insert(key.to_string(), value);
            }
        }
        Some(_) => return Err(invalid_metadata()),
    }
    let allowed_tools = match field(map, "allowed-tools") {
        None | Some(yaml_rust2::Yaml::Null) => None,
        Some(value) => Some(yaml_to_json(value).ok_or_else(invalid_allowed_tools)?),
    };
    let mut extensions = std::collections::BTreeMap::new();
    let mut stripped = Vec::new();
    for (key, value) in map {
        let Some(key) = key.as_str() else {
            return Err(invalid_yaml());
        };
        if CORE_FIELDS.contains(&key) {
            continue;
        }
        if registry.vendor_fields.iter().any(|v| v == key) {
            extensions.insert(
                key.to_string(),
                yaml_to_json(value).ok_or_else(invalid_yaml)?,
            );
        } else {
            stripped.push(key.to_string());
        }
    }
    stripped.sort();
    Ok((
        crate::format::SkillFrontmatter {
            name,
            description,
            license,
            compatibility,
            metadata,
            allowed_tools,
            extensions,
        },
        stripped,
    ))
}

/// Normalize `path` to its canonical skill-root-relative form.
fn normalize_resource_path(
    path: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if path.is_empty() {
        return Err(resource_outside_root());
    }
    if path.contains('\0') || path.contains('\\') || path.contains(':') {
        return Err(resource_outside_root());
    }
    if path.starts_with('/') {
        return Err(resource_outside_root());
    }
    if path.chars().any(|c| c.is_control()) {
        return Err(resource_outside_root());
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == ".." {
            return Err(resource_outside_root());
        }
        if part == "." {
            continue;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(resource_outside_root());
    }
    Ok(parts.join("/"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Hash the exact bytes of SKILL.md and of every resource, sorted by path. Every
/// variable-length field is length-prefixed (`u64` little-endian byte
/// count, then the bytes) so distinct inputs cannot share one hash: the
/// skill bytes, the resource count, and each resource's path and content.
/// The executable flag is one fixed byte and needs no prefix.
fn hash_version(skill_md: &[u8], resources: &[crate::format::SkillResource]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update((skill_md.len() as u64).to_le_bytes());
    hasher.update(skill_md);
    hasher.update((resources.len() as u64).to_le_bytes());
    let mut sorted: Vec<&crate::format::SkillResource> = resources.iter().collect();
    sorted.sort_by(|a, b| {
        a.relative_path
            .cmp(&b.relative_path)
            .then_with(|| a.content.cmp(&b.content))
            .then_with(|| a.executable.cmp(&b.executable))
    });
    for resource in sorted {
        hasher.update((resource.relative_path.len() as u64).to_le_bytes());
        hasher.update(resource.relative_path.as_bytes());
        hasher.update([u8::from(resource.executable)]);
        hasher.update((resource.content.len() as u64).to_le_bytes());
        hasher.update(&resource.content);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Parse `vendor_fields.json` (`{"fields": [...]}`) without a JSON dependency.
fn parse_vendor_fields(
    text: &str,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let skip_ws = |i: &mut usize| {
        while *i < bytes.len() && matches!(bytes[*i], b' ' | b'\t' | b'\n' | b'\r') {
            *i += 1;
        }
    };
    let parse_string = |i: &mut usize| -> Option<String> {
        if bytes.get(*i) != Some(&b'"') {
            return None;
        }
        *i += 1;
        let mut out = String::new();
        while let Some(&b) = bytes.get(*i) {
            *i += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *bytes.get(*i)?;
                    *i += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if *i + 4 > bytes.len() {
                                return None;
                            }
                            let hex = std::str::from_utf8(&bytes[*i..*i + 4]).ok()?;
                            let code = u32::from_str_radix(hex, 16).ok()?;
                            *i += 4;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return None,
                    }
                }
                _ => {
                    let start = *i - 1;
                    let mut end = start + 1;
                    while end < bytes.len() && bytes[end] >= 0x80 {
                        end += 1;
                    }
                    out.push_str(std::str::from_utf8(&bytes[start..end]).ok()?);
                    *i = end;
                }
            }
        }
        None
    };
    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'{') {
        return Err(invalid_yaml());
    }
    i += 1;
    skip_ws(&mut i);
    let key = parse_string(&mut i).ok_or_else(invalid_yaml)?;
    if key != "fields" {
        return Err(invalid_yaml());
    }
    skip_ws(&mut i);
    if bytes.get(i) != Some(&b':') {
        return Err(invalid_yaml());
    }
    i += 1;
    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'[') {
        return Err(invalid_yaml());
    }
    i += 1;
    let mut fields = Vec::new();
    loop {
        skip_ws(&mut i);
        if bytes.get(i) == Some(&b']') {
            i += 1;
            break;
        }
        fields.push(parse_string(&mut i).ok_or_else(invalid_yaml)?);
        skip_ws(&mut i);
        match bytes.get(i) {
            Some(b',') => {
                i += 1;
            }
            Some(b']') => {
                i += 1;
                break;
            }
            _ => return Err(invalid_yaml()),
        }
    }
    skip_ws(&mut i);
    if bytes.get(i) != Some(&b'}') {
        return Err(invalid_yaml());
    }
    i += 1;
    skip_ws(&mut i);
    if i != bytes.len() {
        return Err(invalid_yaml());
    }
    Ok(fields)
}

pub fn normalize(
    input: &crate::format::SkillTree,
    registry: &crate::format::FieldRegistry,
) -> Result<crate::format::NormalizedSkill, wefton_foundation::core_error::WeftonError> {
    let text = std::str::from_utf8(&input.skill_md).map_err(|_| invalid_yaml())?;
    let (yaml_text, body) = split_frontmatter(text)?;
    let (frontmatter, stripped_field_names) = parse_frontmatter(yaml_text, registry)?;
    validate_frontmatter(&frontmatter, &input.directory_name)?;
    if input.resources.len() > MAX_RESOURCES {
        return Err(too_many_resources());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut resources = Vec::with_capacity(input.resources.len());
    for resource in &input.resources {
        let relative_path = normalize_resource_path(&resource.relative_path)?;
        if resource.content.len() > MAX_RESOURCE_BYTES {
            return Err(resource_too_large());
        }
        if !seen.insert(relative_path.clone()) {
            return Err(duplicate_resource());
        }
        resources.push(crate::format::SkillResource {
            relative_path,
            content: resource.content.clone(),
            executable: resource.executable,
        });
    }
    let version_hash = hash_version(&input.skill_md, &resources);
    Ok(crate::format::NormalizedSkill {
        frontmatter,
        body: body.to_string(),
        resources,
        stripped_field_names,
        registry_revision: registry.revision.clone(),
        source_revision: input.source_revision.clone(),
        source_hash: sha256_hex(&input.skill_md),
        version_hash,
    })
}

pub fn validate_frontmatter(
    frontmatter: &crate::format::SkillFrontmatter,
    directory_name: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if frontmatter.name.chars().count() > MAX_NAME_CHARS {
        return Err(name_too_long());
    }
    if !is_valid_name(&frontmatter.name) {
        return Err(invalid_name());
    }
    if frontmatter.name != directory_name {
        return Err(name_mismatch());
    }
    if frontmatter.description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(description_too_long());
    }
    if frontmatter.description.trim().is_empty() {
        return Err(missing_description());
    }
    if frontmatter
        .compatibility
        .as_ref()
        .is_some_and(|c| c.chars().count() > MAX_COMPATIBILITY_CHARS)
    {
        return Err(compatibility_too_long());
    }
    Ok(())
}

pub fn validate_resource_path(
    relative_path: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    normalize_resource_path(relative_path).map(|_| ())
}

pub fn version_hash(
    skill_md: &[u8],
    resources: &[crate::format::SkillResource],
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    Ok(hash_version(skill_md, resources))
}

/// Maximum skill-name length; the directory name obeys the same bound.
pub fn max_name_chars() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_NAME_CHARS)
}

/// Maximum front-matter description length.
pub fn max_frontmatter_description_chars()
-> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_DESCRIPTION_CHARS)
}

/// Maximum `compatibility` field length.
pub fn max_compatibility_chars() -> Result<usize, wefton_foundation::core_error::WeftonError> {
    Ok(MAX_COMPATIBILITY_CHARS)
}

/// Registry embedded from `assets/skills/vendor_fields.json`; the revision is
/// the sha256 of those embedded bytes.
pub fn embedded_field_registry()
-> Result<crate::format::FieldRegistry, wefton_foundation::core_error::WeftonError> {
    Ok(crate::format::FieldRegistry {
        revision: sha256_hex(VENDOR_FIELDS_JSON.as_bytes()),
        vendor_fields: parse_vendor_fields(VENDOR_FIELDS_JSON)?,
    })
}

/// The approved `new-skill` template text from
/// `assets/skills/new-skill/skill.md`.
pub fn new_skill_template() -> Result<String, wefton_foundation::core_error::WeftonError> {
    Ok(NEW_SKILL_TEMPLATE.to_string())
}
