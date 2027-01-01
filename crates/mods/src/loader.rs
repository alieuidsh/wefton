//! One check for every mod, the built-in one included.
//!
//! [`load_pack`] validates a pack as data: relative path to bytes plus what
//! kind of entry each path was. The filesystem side
//! ([`wefton_state_ports::mod_store::ModStorePort`]) reads folders into packs;
//! this loader never touches the disk and does every check there is: names,
//! counts, sizes, UTF-8, pins, styles and the digest. Any problem refuses the
//! whole mod with the file, the line and the reason in both languages; the
//! caller never falls back to the built-in one silently.

use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::mod_store::{ModPack, PackEntry, PackEntryKind, pack_digest};

use crate::model::{
    CheckSettings, DETAIL_PAGES, FORMAT_VERSION, MANIFEST_FILE, MAX_FILE_BYTES, MAX_TOTAL_BYTES,
    ModManifest, ModTexts, ROLES, ReviewSettings, mod_files,
};

#[cfg(test)]
#[path = "loader_tests.rs"]
mod tests;

/// A fully checked mod: manifest, texts, raw bytes and content digest.
#[derive(Debug, Clone)]
pub struct LoadedMod {
    pub manifest: ModManifest,
    pub texts: ModTexts,
    pub files: BTreeMap<String, String>,
    pub digest: String,
}

impl LoadedMod {
    /// Render the limits of this exact mod alongside its reviewer guidance.
    pub fn into_effective_texts(mut self) -> ModTexts {
        let review = &self.manifest.review;
        let limits = format!(
            "\nActive mod repair limits: at most {} files and {} changed lines. Worker confirmation: {}.\n",
            review.repair_files,
            review.repair_lines,
            if review.confirm_repair {
                "required"
            } else {
                "not required"
            }
        );
        if let Some(role) = self.texts.roles.get_mut("reviewer") {
            *role = role.replace(
                "<=3 files and <=60 changed lines",
                &format!(
                    "<={} files and <={} changed lines",
                    review.repair_files, review.repair_lines
                ),
            );
            role.push_str(&limits);
        }
        if let Some(details) = self.texts.details.get_mut("reviewer") {
            *details = details.replace(
                "at most 3 files and at most 60 changed lines",
                &format!(
                    "at most {} files and at most {} changed lines",
                    review.repair_files, review.repair_lines
                ),
            );
            if !review.confirm_repair {
                *details = details.replace("Once they pass, the original worker checks the repair in the same conversation and confirms it or reports a correction. A correction comes back to you as a delta review.", "Once they pass, this mod does not require worker confirmation.");
            }
            details.push_str(&limits);
        }
        self.texts
    }

    pub fn selection(&self) -> crate::model::ModSelection {
        crate::model::ModSelection {
            id: self.manifest.id.clone(),
            version: self.manifest.version.clone(),
            digest: self.digest.clone(),
            mode: self.manifest.review.mode.clone(),
            second_look_percent: self.manifest.review.second_look_percent,
            max_rework_rounds: self.manifest.review.max_rework_rounds,
            blocks_after_first: self.manifest.review.blocks_after_first.clone(),
            rerun_failed_once: self.manifest.checks.rerun_failed_once,
        }
    }
}

fn refuse(reason: &str, file: &str, line: Option<usize>, en: &str, zh: &str) -> WeftonError {
    let at = match line {
        Some(line) => format!("{file}:{line}"),
        None => file.to_owned(),
    };
    let mut details = BTreeMap::from([
        ("reason".to_string(), JsonValue::String(reason.to_string())),
        ("file".to_string(), JsonValue::String(file.to_string())),
    ]);
    if let Some(line) = line {
        details.insert(
            "line".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                line as u64,
            )),
        );
    }
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("{at}: {en} / {zh}"),
        details,
    }
}

fn utf8_line(bytes: &[u8], upto: usize) -> usize {
    bytes[..upto].iter().filter(|b| **b == b'\n').count() + 1
}

fn decode_utf8(bytes: &[u8], rel: &str) -> Result<String, WeftonError> {
    String::from_utf8(bytes.to_vec()).map_err(|error| {
        let line = utf8_line(bytes, error.utf8_error().valid_up_to());
        refuse(
            "mod_file_not_utf8",
            rel,
            Some(line),
            &format!("`{rel}` is not valid UTF-8"),
            &format!("`{rel}` 不是有效的 UTF-8"),
        )
    })
}

fn missing_file(rel: &str) -> WeftonError {
    refuse(
        "mod_file_missing",
        rel,
        None,
        &format!("required mod file `{rel}` is missing"),
        &format!("缺少必要的 mod 檔案 `{rel}`"),
    )
}

/// Checks a pack as data. Only the fixed file names are read, so no manifest
/// entry can steer a path out of the folder; every non-regular entry kind the
/// port reported refuses the whole mod with its file and reason.
pub fn load_pack(pack: &ModPack) -> Result<LoadedMod, WeftonError> {
    let mut raw = BTreeMap::new();
    for rel in mod_files() {
        let Some(entry) = pack.files.get(&rel) else {
            return Err(missing_file(&rel));
        };
        match entry.kind {
            PackEntryKind::Regular if entry.bytes.len() as u64 <= MAX_FILE_BYTES => {
                raw.insert(rel.clone(), entry.bytes.clone());
            }
            PackEntryKind::Symlink => {
                return Err(refuse(
                    "mod_path_is_link",
                    &rel,
                    None,
                    &format!("`{rel}` is a link; a mod carries regular files only"),
                    &format!("`{rel}` 是連結；mod 只能包含一般檔案"),
                ));
            }
            PackEntryKind::Other => {
                return Err(refuse(
                    "mod_path_not_file",
                    &rel,
                    None,
                    &format!("`{rel}` is not a regular file"),
                    &format!("`{rel}` 不是一般檔案"),
                ));
            }
            PackEntryKind::Missing => return Err(missing_file(&rel)),
            PackEntryKind::Unreadable => {
                return Err(refuse(
                    "mod_file_unreadable",
                    &rel,
                    None,
                    &format!("cannot read `{rel}`"),
                    &format!("無法讀取 `{rel}`"),
                ));
            }
            PackEntryKind::Regular => {
                let size = entry.bytes.len();
                return Err(refuse(
                    "mod_file_too_large",
                    &rel,
                    None,
                    &format!(
                        "`{rel}` is {size} bytes, larger than the limit of {MAX_FILE_BYTES} bytes"
                    ),
                    &format!("`{rel}` 為 {size} 位元組，超過 {MAX_FILE_BYTES} 位元組上限"),
                ));
            }
            PackEntryKind::TooLarge { size } => {
                return Err(refuse(
                    "mod_file_too_large",
                    &rel,
                    None,
                    &format!(
                        "`{rel}` is {size} bytes, larger than the limit of {MAX_FILE_BYTES} bytes"
                    ),
                    &format!("`{rel}` 為 {size} 位元組，超過 {MAX_FILE_BYTES} 位元組上限"),
                ));
            }
        }
    }
    validate_files(raw)
}

/// Checks the embedded built-in files through the same validation as packs.
pub fn load_embedded(files: BTreeMap<String, Vec<u8>>) -> Result<LoadedMod, WeftonError> {
    let pack = ModPack {
        files: files
            .into_iter()
            .map(|(rel, bytes)| (rel, PackEntry::regular(bytes)))
            .collect(),
    };
    load_pack(&pack)
}

/// The content digest: sha256 over the sorted `path NUL bytes NUL` records.
pub fn content_digest(files: &BTreeMap<String, Vec<u8>>) -> String {
    pack_digest(
        mod_files()
            .iter()
            .filter_map(|rel| files.get(rel).map(|bytes| (rel.as_str(), bytes.as_slice()))),
    )
}

fn validate_files(raw: BTreeMap<String, Vec<u8>>) -> Result<LoadedMod, WeftonError> {
    let total: u64 = raw.values().map(|bytes| bytes.len() as u64).sum();
    if total > MAX_TOTAL_BYTES {
        return Err(refuse(
            "mod_total_too_large",
            MANIFEST_FILE,
            None,
            &format!("the mod is larger than {MAX_TOTAL_BYTES} bytes in all"),
            &format!("mod 全部檔案超過 {MAX_TOTAL_BYTES} 位元組上限"),
        ));
    }
    let mut files = BTreeMap::new();
    for (rel, bytes) in &raw {
        let text = decode_utf8(bytes, rel)?;
        if text.is_empty() {
            return Err(refuse(
                "mod_file_empty",
                rel,
                Some(1),
                &format!("`{rel}` is empty"),
                &format!("`{rel}` 是空的"),
            ));
        }
        files.insert(rel.clone(), text);
    }
    let manifest_text = files
        .get(MANIFEST_FILE)
        .ok_or_else(|| missing_file(MANIFEST_FILE))?;
    let manifest = parse_manifest(manifest_text)?;
    let mut texts = ModTexts::default();
    for role in ROLES {
        let rel = format!("roles/{role}.md");
        texts.roles.insert(
            role.to_owned(),
            files.get(&rel).ok_or_else(|| missing_file(&rel))?.clone(),
        );
    }
    for page in DETAIL_PAGES {
        let rel = format!("details/{page}.md");
        texts.details.insert(
            page.to_owned(),
            files.get(&rel).ok_or_else(|| missing_file(&rel))?.clone(),
        );
    }
    Ok(LoadedMod {
        manifest,
        texts,
        files,
        digest: content_digest(&raw),
    })
}

/// Finds the `key =` line of a top-level or `[section]` TOML key.
fn key_line(text: &str, section: Option<&str>, key: &str) -> Option<usize> {
    let mut in_section = section.is_none();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = section.is_some_and(|name| {
                trimmed == format!("[{name}]") || trimmed.starts_with(&format!("[{name}]"))
            });
            continue;
        }
        if !in_section {
            continue;
        }
        let candidate = trimmed.trim_start_matches('"').trim_start_matches('\'');
        if let Some((name, _)) = candidate.split_once('=') {
            let name = name.trim().trim_matches('"').trim_matches('\'').trim();
            if name == key {
                return Some(index + 1);
            }
        }
    }
    None
}

fn toml_error_line(error: &toml::de::Error) -> Option<usize> {
    let text = error.to_string();
    let start = text.find("line ")? + 5;
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

fn parse_manifest(text: &str) -> Result<ModManifest, WeftonError> {
    let table: toml::Table = toml::from_str(text).map_err(|error: toml::de::Error| {
        refuse(
            "mod_manifest_invalid",
            MANIFEST_FILE,
            toml_error_line(&error),
            &format!("`mod.toml` does not parse: {error}"),
            &format!("`mod.toml` 無法解析：{error}"),
        )
    })?;
    for key in table.keys() {
        if !matches!(
            key.as_str(),
            "format_version" | "id" | "version" | "min_wefton" | "review" | "checks"
        ) {
            return Err(refuse(
                "mod_key_unknown",
                MANIFEST_FILE,
                key_line(text, None, key),
                &format!("unknown key `{key}` in `mod.toml`"),
                &format!("`mod.toml` 有未知的鍵 `{key}`"),
            ));
        }
    }
    let need = |key: &str| {
        table.get(key).ok_or_else(|| {
            refuse(
                "mod_key_missing",
                MANIFEST_FILE,
                None,
                &format!("`mod.toml` needs `{key}`"),
                &format!("`mod.toml` 需要 `{key}`"),
            )
        })
    };
    let format_version = match need("format_version")? {
        toml::Value::Integer(n) => *n,
        _ => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, None, "format_version"),
                "`format_version` must be a whole number",
                "`format_version` 必須是整數",
            ));
        }
    };
    if format_version != i64::from(FORMAT_VERSION) {
        return Err(refuse(
            "mod_format_unsupported",
            MANIFEST_FILE,
            key_line(text, None, "format_version"),
            &format!("unsupported `format_version` {format_version}; this build reads 1"),
            &format!("不支援的 `format_version` {format_version}；此版本只讀 1"),
        ));
    }
    let id = match need("id")? {
        toml::Value::String(id) => id.clone(),
        _ => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, None, "id"),
                "`id` must be text",
                "`id` 必須是文字",
            ));
        }
    };
    if !is_mod_id(&id) {
        return Err(refuse(
            "mod_id_invalid",
            MANIFEST_FILE,
            key_line(text, None, "id"),
            "`id` must match [a-z0-9-]{1,40}",
            "`id` 必須符合 [a-z0-9-]{1,40}",
        ));
    }
    let version = match table.get("version") {
        None => "0.1.0".to_owned(),
        Some(toml::Value::String(version)) => version.clone(),
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, None, "version"),
                "`version` must be text",
                "`version` 必須是文字",
            ));
        }
    };
    if semver::Version::parse(&version).is_err() {
        return Err(refuse(
            "mod_version_invalid",
            MANIFEST_FILE,
            key_line(text, None, "version"),
            &format!("`version` {version} is not a semantic version"),
            &format!("`version` {version} 不是語意化版本"),
        ));
    }
    let min_wefton = match need("min_wefton")? {
        toml::Value::String(min) => min.clone(),
        _ => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, None, "min_wefton"),
                "`min_wefton` must be text",
                "`min_wefton` 必須是文字",
            ));
        }
    };
    let min = semver::Version::parse(&min_wefton).map_err(|_| {
        refuse(
            "mod_wefton_invalid",
            MANIFEST_FILE,
            key_line(text, None, "min_wefton"),
            &format!("`min_wefton` {min_wefton} is not a semantic version"),
            &format!("`min_wefton` {min_wefton} 不是語意化版本"),
        )
    })?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| {
        refuse(
            "mod_wefton_invalid",
            MANIFEST_FILE,
            None,
            "this build has no version to compare",
            "此版本沒有可比較的版號",
        )
    })?;
    if current.cmp_precedence(&min).is_lt() {
        return Err(refuse(
            "mod_wefton_too_old",
            MANIFEST_FILE,
            key_line(text, None, "min_wefton"),
            &format!("this mod needs wefton {min_wefton} or newer"),
            &format!("此 mod 需要 wefton {min_wefton} 以上版本"),
        ));
    }
    let review_table = match table.get("review") {
        None => toml::Table::new(),
        Some(toml::Value::Table(review)) => review.clone(),
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, None, "review"),
                "`[review]` must be a table",
                "`[review]` 必須是表格",
            ));
        }
    };
    for key in review_table.keys() {
        if !matches!(
            key.as_str(),
            "mode"
                | "second_look_percent"
                | "max_rework_rounds"
                | "blocks_after_first"
                | "confirm_repair"
                | "repair_files"
                | "repair_lines"
        ) {
            return Err(refuse(
                "mod_key_unknown",
                MANIFEST_FILE,
                key_line(text, Some("review"), key),
                &format!("unknown key `{key}` in `[review]`"),
                &format!("`[review]` 有未知的鍵 `{key}`"),
            ));
        }
    }
    let mode = match review_table.get("mode") {
        None => "standard".to_owned(),
        Some(toml::Value::String(mode)) => mode.clone(),
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, Some("review"), "mode"),
                "`mode` must be text",
                "`mode` 必須是文字",
            ));
        }
    };
    if !matches!(mode.as_str(), "standard" | "t3-only" | "off") {
        return Err(refuse(
            "mod_review_mode_invalid",
            MANIFEST_FILE,
            key_line(text, Some("review"), "mode"),
            "`mode` must be standard, t3-only or off",
            "`mode` 必須是 standard、t3-only 或 off",
        ));
    }
    let second_look_percent = match review_table.get("second_look_percent") {
        None => 0,
        Some(toml::Value::Integer(n)) if (0..=100).contains(n) => {
            u8::try_from(*n).unwrap_or_default()
        }
        _ => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, Some("review"), "second_look_percent"),
                "`second_look_percent` must be a whole number from 0 to 100",
                "`second_look_percent` 必須是 0 到 100 的整數",
            ));
        }
    };
    let max_rework_rounds = match review_table.get("max_rework_rounds") {
        None => 3,
        Some(toml::Value::Integer(n)) => *n,
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, Some("review"), "max_rework_rounds"),
                "`max_rework_rounds` must be a whole number",
                "`max_rework_rounds` 必須是整數",
            ));
        }
    };
    if !(0..=20).contains(&max_rework_rounds) {
        return Err(refuse(
            "mod_review_rounds_invalid",
            MANIFEST_FILE,
            key_line(text, Some("review"), "max_rework_rounds"),
            "`max_rework_rounds` must be 0 to 20",
            "`max_rework_rounds` 必須是 0 到 20",
        ));
    }
    let confirm_repair = match review_table.get("confirm_repair") {
        None => true,
        Some(toml::Value::Boolean(value)) => *value,
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, Some("review"), "confirm_repair"),
                "`confirm_repair` must be true or false",
                "`confirm_repair` 必須是 true 或 false",
            ));
        }
    };
    let repair_limit = |key: &str, default: i64, max: i64| -> Result<u32, WeftonError> {
        let value = match review_table.get(key) {
            None => default,
            Some(toml::Value::Integer(value)) => *value,
            Some(_) => {
                return Err(refuse(
                    "mod_key_type",
                    MANIFEST_FILE,
                    key_line(text, Some("review"), key),
                    &format!("`{key}` must be a whole number"),
                    &format!("`{key}` 必須是整數"),
                ));
            }
        };
        if !(0..=max).contains(&value) {
            return Err(refuse(
                "mod_repair_limit_invalid",
                MANIFEST_FILE,
                key_line(text, Some("review"), key),
                &format!("`{key}` must be 0 to {max}"),
                &format!("`{key}` 必須是 0 到 {max}"),
            ));
        }
        Ok(value as u32)
    };
    let repair_files = repair_limit("repair_files", 3, 100)?;
    let repair_lines = repair_limit("repair_lines", 60, 5000)?;
    let blocks_after_first = match review_table.get("blocks_after_first") {
        None => "serious".to_owned(),
        Some(toml::Value::String(value)) => value.clone(),
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, Some("review"), "blocks_after_first"),
                "`blocks_after_first` must be text",
                "`blocks_after_first` 必須是文字",
            ));
        }
    };
    if !matches!(blocks_after_first.as_str(), "all" | "serious") {
        return Err(refuse(
            "mod_blocks_invalid",
            MANIFEST_FILE,
            key_line(text, Some("review"), "blocks_after_first"),
            "`blocks_after_first` must be all or serious",
            "`blocks_after_first` 必須是 all 或 serious",
        ));
    }
    let checks_table = match table.get("checks") {
        None => toml::Table::new(),
        Some(toml::Value::Table(checks)) => checks.clone(),
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, None, "checks"),
                "`[checks]` must be a table",
                "`[checks]` 必須是表格",
            ));
        }
    };
    for key in checks_table.keys() {
        if key.as_str() != "rerun_failed_once" {
            return Err(refuse(
                "mod_key_unknown",
                MANIFEST_FILE,
                key_line(text, Some("checks"), key),
                &format!("unknown key `{key}` in `[checks]`"),
                &format!("`[checks]` 有未知的鍵 `{key}`"),
            ));
        }
    }
    let rerun_failed_once = match checks_table.get("rerun_failed_once") {
        None => true,
        Some(toml::Value::Boolean(flag)) => *flag,
        Some(_) => {
            return Err(refuse(
                "mod_key_type",
                MANIFEST_FILE,
                key_line(text, Some("checks"), "rerun_failed_once"),
                "`rerun_failed_once` must be true or false",
                "`rerun_failed_once` 必須是 true 或 false",
            ));
        }
    };
    Ok(ModManifest {
        format_version: FORMAT_VERSION,
        id,
        version,
        min_wefton,
        review: ReviewSettings {
            mode,
            second_look_percent,
            max_rework_rounds: u32::try_from(max_rework_rounds).unwrap_or(3),
            blocks_after_first,
            confirm_repair,
            repair_files,
            repair_lines,
        },
        checks: CheckSettings { rerun_failed_once },
    })
}

/// A mod id is a `[a-z0-9-]{1,40}` slug, like the check names the core uses.
pub fn is_mod_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Derives a mod id from a folder name for `mod copy`; `None` when nothing usable remains.
pub fn id_from_folder_name(name: &str) -> Option<String> {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_owned();
    let slug: String = slug.chars().take(40).collect();
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() { None } else { Some(slug) }
}
