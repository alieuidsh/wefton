use super::*;

pub(super) fn parse_engine_lock(root: &Path) -> Result<Vec<LockPackage>, Problem> {
    let path = root.join(ENGINE_LOCK);
    let meta = std::fs::metadata(&path).map_err(|e| {
        problem(
            "notice_manifest_failed",
            format!("cannot read {}: {e}", path.display()),
            format!("無法讀取 {}：{e}", path.display()),
        )
    })?;
    if meta.len() > ENGINE_LOCK_MAX_BYTES {
        return Err(problem(
            "notice_manifest_failed",
            format!(
                "{} exceeds the {ENGINE_LOCK_MAX_BYTES} byte cap",
                path.display()
            ),
            format!("{} 超過 {ENGINE_LOCK_MAX_BYTES} 位元組上限", path.display()),
        ));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| {
        problem(
            "notice_manifest_failed",
            format!("cannot read {}: {e}", path.display()),
            format!("無法讀取 {}：{e}", path.display()),
        )
    })?;
    let mut out = Vec::new();
    let mut name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut registry = false;
    let flush = |name: &mut Option<String>,
                 version: &mut Option<String>,
                 registry: &mut bool,
                 out: &mut Vec<LockPackage>| {
        if let (Some(name), Some(version)) = (name.take(), version.take()) {
            out.push(LockPackage {
                name,
                version,
                registry: *registry,
            });
        }
        *registry = false;
    };
    for line in text.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            flush(&mut name, &mut version, &mut registry, &mut out);
        } else if let Some(value) = line.strip_prefix("name = ") {
            name = Some(unquote(value));
        } else if let Some(value) = line.strip_prefix("version = ") {
            version = Some(unquote(value));
        } else if line.starts_with("source = ") {
            registry = true;
        }
        if out.len() > 100_000 {
            return Err(problem(
                "notice_manifest_failed",
                format!("{} lists more than 100000 packages", path.display()),
                format!("{} 列出超過 100000 個套件", path.display()),
            ));
        }
    }
    flush(&mut name, &mut version, &mut registry, &mut out);
    if out.is_empty() {
        return Err(problem(
            "notice_manifest_failed",
            format!("{} lists no packages", path.display()),
            format!("{} 未列出任何套件", path.display()),
        ));
    }
    Ok(out)
}

fn unquote(value: &str) -> String {
    value
        .trim()
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or("")
        .to_string()
}

fn table_string(row: &serde_json::Value, key: &str, cap: usize) -> Result<String, String> {
    let value = row
        .get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("row lacks a string {key}"))?;
    if value.len() > cap {
        return Err(format!("row {key} exceeds the {cap} byte cap"));
    }
    Ok(value.to_string())
}

pub(super) fn load_engine_table(root: &Path) -> Result<EngineTable, Problem> {
    let path = root.join(ENGINE_TABLE);
    let fail = |en: String, zh: String| problem("notice_manifest_failed", en, zh);
    let meta = std::fs::metadata(&path).map_err(|e| {
        fail(
            format!(
                "the engine lock is present but {} is missing; regenerate it with `cargo xtask check-notice --write-engine-table` where the engine builds: {e}",
                path.display()
            ),
            format!(
                "已有引擎鎖定檔但缺少 {}；請在能建置引擎的主機上以 `cargo xtask check-notice --write-engine-table` 重新產生：{e}",
                path.display()
            ),
        )
    })?;
    if meta.len() > ENGINE_TABLE_MAX_BYTES {
        return Err(fail(
            format!(
                "{} exceeds the {ENGINE_TABLE_MAX_BYTES} byte cap",
                path.display()
            ),
            format!(
                "{} 超過 {ENGINE_TABLE_MAX_BYTES} 位元組上限",
                path.display()
            ),
        ));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| {
        fail(
            format!("cannot read {}: {e}", path.display()),
            format!("無法讀取 {}：{e}", path.display()),
        )
    })?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        fail(
            format!("cannot parse {}: {e}", path.display()),
            format!("無法解析 {}：{e}", path.display()),
        )
    })?;
    let rows = |key: &str| -> Result<Vec<serde_json::Value>, Problem> {
        let list = json.get(key).and_then(|v| v.as_array()).ok_or_else(|| {
            fail(
                format!("{} lacks a {key} array", path.display()),
                format!("{} 缺少 {key} 陣列", path.display()),
            )
        })?;
        if list.len() > ENGINE_TABLE_MAX_ROWS {
            return Err(fail(
                format!(
                    "{} {key} exceeds the {ENGINE_TABLE_MAX_ROWS} row cap",
                    path.display()
                ),
                format!(
                    "{} 的 {key} 超過 {ENGINE_TABLE_MAX_ROWS} 列上限",
                    path.display()
                ),
            ));
        }
        Ok(list.clone())
    };
    let mut crates = Vec::new();
    for row in rows("crates")? {
        let dir = match row.get("dir") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(dir)) if dir.len() <= 1024 => Some(dir.clone()),
            _ => {
                return Err(fail(
                    format!("{} crates row has a bad dir", path.display()),
                    format!("{} 的 crates 列 dir 不正確", path.display()),
                ));
            }
        };
        let texts = match row.get("texts") {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(serde_json::Value::Array(list)) => {
                if list.len() > 16 {
                    return Err(fail(
                        format!("{} crates row lists too many texts", path.display()),
                        format!("{} 的 crates 列 texts 太多", path.display()),
                    ));
                }
                let mut texts = Vec::new();
                for item in list {
                    match item.as_str() {
                        Some(text) if !text.is_empty() && text.len() <= 1024 => {
                            texts.push(text.to_string());
                        }
                        _ => {
                            return Err(fail(
                                format!("{} crates row has a bad texts entry", path.display()),
                                format!("{} 的 crates 列 texts 不正確", path.display()),
                            ));
                        }
                    }
                }
                texts
            }
            _ => {
                return Err(fail(
                    format!("{} crates row has a bad texts array", path.display()),
                    format!("{} 的 crates 列 texts 不正確", path.display()),
                ));
            }
        };
        let mut text_sha256 = BTreeMap::new();
        match row.get("text_sha256") {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::Object(map)) => {
                if map.len() > 16 {
                    return Err(fail(
                        format!(
                            "{} crates row lists too many text_sha256 entries",
                            path.display()
                        ),
                        format!("{} 的 crates 列 text_sha256 太多", path.display()),
                    ));
                }
                for (k, v) in map {
                    match v.as_str() {
                        Some(hex)
                            if k.len() <= 1024
                                && hex.len() == 64
                                && hex
                                    .bytes()
                                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
                        {
                            text_sha256.insert(k.clone(), hex.to_string());
                        }
                        _ => {
                            return Err(fail(
                                format!(
                                    "{} crates row has a bad text_sha256 entry for {k}",
                                    path.display()
                                ),
                                format!(
                                    "{} 的 crates 列 {k} 的 text_sha256 不正確",
                                    path.display()
                                ),
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(fail(
                    format!("{} crates row has a bad text_sha256 object", path.display()),
                    format!("{} 的 crates 列 text_sha256 不正確", path.display()),
                ));
            }
        }
        crates.push(TableCrate {
            name: table_string(&row, "name", 1024).map_err(|e| {
                fail(
                    format!("{} crates: {e}", path.display()),
                    format!("{} 的 crates：{e}", path.display()),
                )
            })?,
            version: table_string(&row, "version", 1024).map_err(|e| {
                fail(
                    format!("{} crates: {e}", path.display()),
                    format!("{} 的 crates：{e}", path.display()),
                )
            })?,
            license: table_string(&row, "license", 1024).map_err(|e| {
                fail(
                    format!("{} crates: {e}", path.display()),
                    format!("{} 的 crates：{e}", path.display()),
                )
            })?,
            authors: table_string(&row, "authors", 8192).map_err(|e| {
                fail(
                    format!("{} crates: {e}", path.display()),
                    format!("{} 的 crates：{e}", path.display()),
                )
            })?,
            dir,
            texts,
            text_sha256,
        });
    }
    let mut excluded = Vec::new();
    for row in rows("excluded")? {
        excluded.push((
            table_string(&row, "name", 1024).map_err(|e| {
                fail(
                    format!("{} excluded: {e}", path.display()),
                    format!("{} 的 excluded：{e}", path.display()),
                )
            })?,
            table_string(&row, "version", 1024).map_err(|e| {
                fail(
                    format!("{} excluded: {e}", path.display()),
                    format!("{} 的 excluded：{e}", path.display()),
                )
            })?,
            table_string(&row, "reason", 2048).map_err(|e| {
                fail(
                    format!("{} excluded: {e}", path.display()),
                    format!("{} 的 excluded：{e}", path.display()),
                )
            })?,
        ));
    }
    let mut unshipped = Vec::new();
    for row in rows("unshipped")? {
        unshipped.push((
            table_string(&row, "name", 1024).map_err(|e| {
                fail(
                    format!("{} unshipped: {e}", path.display()),
                    format!("{} 的 unshipped：{e}", path.display()),
                )
            })?,
            table_string(&row, "version", 1024).map_err(|e| {
                fail(
                    format!("{} unshipped: {e}", path.display()),
                    format!("{} 的 unshipped：{e}", path.display()),
                )
            })?,
        ));
    }
    Ok(EngineTable {
        crates,
        excluded,
        unshipped,
    })
}

/// The in-tree source folder of an engine-only path crate: the vendored
/// Obscura crates and their vendored forks. Anything else without a
/// registry source is a new vendored crate that must be mapped here before
/// it can ship.
pub(super) fn vendored_engine_dir(name: &str) -> Option<String> {
    if let Some(rest) = name.strip_prefix("obscura-") {
        let shaped = !rest.is_empty()
            && rest.len() <= 64
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if shaped {
            return Some(format!("vendor/obscura/crates/{name}"));
        }
    }
    match name {
        "cosmic-text" => Some("vendor/obscura/vendor/cosmic-text".to_string()),
        "taffy" => Some("vendor/obscura/vendor/taffy".to_string()),
        _ => None,
    }
}

/// First-party engine lock entries: our own crates, linked from the tree.
pub(super) fn is_first_party_pkg(name: &str, registry: bool) -> bool {
    !registry && name.starts_with("wefton")
}

pub(super) fn engine_entries(
    root: &Path,
    main: &BTreeMap<(String, String), Entry>,
) -> Result<Vec<Entry>, Problem> {
    if !root.join(ENGINE_LOCK).is_file() {
        return Ok(Vec::new());
    }
    let stale = |en: String, zh: String| problem("notice_engine_table_stale", en, zh);
    let lock = parse_engine_lock(root)?;
    let table = load_engine_table(root)?;
    for (name, version, reason) in &table.excluded {
        if reason.trim().is_empty() {
            return Err(stale(
                format!("excluded engine crate {name} {version} names no reason"),
                format!("排除的引擎 crate {name} {version} 未說明原因"),
            ));
        }
    }
    let locked: BTreeSet<(String, String)> = lock
        .iter()
        .map(|p| (p.name.clone(), p.version.clone()))
        .collect();
    for row in &table.crates {
        if row.name.is_empty() || row.version.is_empty() {
            return Err(stale(
                "the engine license table names an empty crate".to_string(),
                "引擎授權表有空白的 crate 項目".to_string(),
            ));
        }
        if row.license.is_empty() {
            return Err(problem(
                "notice_license_unknown",
                format!(
                    "engine crate {} {} declares no license",
                    row.name, row.version
                ),
                format!("引擎 crate {} {} 未宣告授權", row.name, row.version),
            ));
        }
        if let Some(family) = family_of(&row.name) {
            return Err(problem(
                "notice_unregistered_family",
                format!(
                    "engine crate {} belongs to component family {family}, which needs dedicated vendored attribution instead of a crate line; register it with its license source",
                    row.name
                ),
                format!(
                    "引擎 crate {} 屬於元件家族 {family}，須以 vendored 形式提供專屬授權聲明，而非 crate 條目；請登記其授權來源",
                    row.name
                ),
            ));
        }
        let key = (row.name.clone(), row.version.clone());
        if !locked.contains(&key) {
            return Err(stale(
                format!(
                    "engine table lists {} {} but the engine lock no longer does; regenerate with `cargo xtask check-notice --write-engine-table`",
                    row.name, row.version
                ),
                format!(
                    "引擎授權表列有 {} {}，但引擎鎖定檔已無；請以 `cargo xtask check-notice --write-engine-table` 重新產生",
                    row.name, row.version
                ),
            ));
        }
        if main.contains_key(&key) {
            return Err(stale(
                format!(
                    "engine table lists {} {} but the main closure already covers it; remove it from the table",
                    row.name, row.version
                ),
                format!(
                    "引擎授權表列有 {} {}，但主閉包已涵蓋；請自表中移除",
                    row.name, row.version
                ),
            ));
        }
    }
    for (name, version) in table
        .excluded
        .iter()
        .map(|row| (&row.0, &row.1))
        .chain(table.unshipped.iter().map(|row| (&row.0, &row.1)))
    {
        let key = (name.clone(), version.clone());
        if !locked.contains(&key) {
            return Err(stale(
                format!(
                    "engine table excuses {name} {version} but the engine lock no longer lists it; regenerate",
                    name = name,
                    version = version
                ),
                format!(
                    "引擎授權表豁免 {name} {version}，但引擎鎖定檔已無；請重新產生",
                    name = name,
                    version = version
                ),
            ));
        }
        if main.contains_key(&key) {
            return Err(stale(
                format!(
                    "engine table excuses {name} {version} but the main closure covers it; regenerate",
                    name = name,
                    version = version
                ),
                format!(
                    "引擎授權表豁免 {name} {version}，但主閉包已涵蓋；請重新產生",
                    name = name,
                    version = version
                ),
            ));
        }
    }
    let tabled: BTreeSet<(String, String)> = table
        .crates
        .iter()
        .map(|r| (r.name.clone(), r.version.clone()))
        .collect();
    let excused: BTreeSet<(String, String)> = table
        .excluded
        .iter()
        .map(|(n, v, _)| (n.clone(), v.clone()))
        .chain(table.unshipped.iter().cloned())
        .collect();
    for pkg in &lock {
        if is_first_party_pkg(&pkg.name, pkg.registry) {
            continue;
        }
        let key = (pkg.name.clone(), pkg.version.clone());
        if main.contains_key(&key) || tabled.contains(&key) || excused.contains(&key) {
            continue;
        }
        return Err(stale(
            format!(
                "engine lock lists {} {} but neither the main closure nor the engine table covers it; regenerate with `cargo xtask check-notice --write-engine-table`",
                pkg.name, pkg.version
            ),
            format!(
                "引擎鎖定檔列有 {} {}，但主閉包與引擎授權表皆未涵蓋；請以 `cargo xtask check-notice --write-engine-table` 重新產生",
                pkg.name, pkg.version
            ),
        ));
    }
    let mut entries = Vec::new();
    for row in &table.crates {
        let dir = match &row.dir {
            Some(dir) => {
                let want = vendored_engine_dir(&row.name).ok_or_else(|| {
                    stale(
                        format!(
                            "engine table maps {} to {dir} but no in-tree source is known for it",
                            row.name
                        ),
                        format!("引擎授權表將 {} 指向 {dir}，但樹內無此來源", row.name),
                    )
                })?;
                if *dir != want {
                    return Err(stale(
                        format!(
                            "engine table maps {} to {dir} but its in-tree source is {want}",
                            row.name
                        ),
                        format!(
                            "引擎授權表將 {} 指向 {dir}，但其樹內來源為 {want}",
                            row.name
                        ),
                    ));
                }
                let manifest = root.join(dir).join("Cargo.toml");
                if !manifest.is_file() {
                    return Err(stale(
                        format!(
                            "engine table maps {} to {dir} but {}/Cargo.toml is missing",
                            row.name, dir
                        ),
                        format!(
                            "引擎授權表將 {} 指向 {dir}，但缺少 {}/Cargo.toml",
                            row.name, dir
                        ),
                    ));
                }
                root.join(dir)
            }
            None => PathBuf::new(),
        };
        let mut texts = Vec::new();
        for text in &row.texts {
            let rel = Path::new(text);
            if rel.is_absolute()
                || rel
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(stale(
                    format!(
                        "engine table gives {} a text outside the tree: {text}",
                        row.name
                    ),
                    format!("引擎授權表給 {} 的文字檔在樹外：{text}", row.name),
                ));
            }
            let file = root.join(rel);
            let bytes =
                crate::notice_texts::read_bounded(&file, crate::notice_texts::MAX_FILE_BYTES)
                    .map_err(|e| {
                        problem(
                            "notice_attribution_missing",
                            format!(
                                "engine table gives {} a missing or oversized text {text}: {e}",
                                row.name
                            ),
                            format!("引擎授權表給 {} 的文字檔遺失或過大 {text}：{e}", row.name),
                        )
                    })?;
            let want = row.text_sha256.get(text).ok_or_else(|| {
                problem(
                    "notice_attribution_missing",
                    format!(
                        "engine table gives {} text {text} with no pinned sha256",
                        row.name
                    ),
                    format!(
                        "引擎授權表給 {} 的文字檔 {text} 缺少鎖定的 sha256",
                        row.name
                    ),
                )
            })?;
            if sha256_hex(&bytes) != *want {
                return Err(problem(
                    "notice_attribution_missing",
                    format!(
                        "{text} is not the tabled {} text (sha256 mismatch)",
                        row.name
                    ),
                    format!("{text} 不是表中的 {} 文字（sha256 不符）", row.name),
                ));
            }
            texts.push(PublishedFile {
                path: file,
                sha256: want.clone(),
            });
        }
        entries.push(Entry {
            name: row.name.clone(),
            version: row.version.clone(),
            license: row.license.clone(),
            vendored: false,
            attribution: Vec::new(),
            authors: row.authors.clone(),
            dir,
            texts: if texts.is_empty() { None } else { Some(texts) },
            optional: true,
            missing_reason: None,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ENGINE_LOCK_TWO, TempDir, entry};
    use super::*;

    fn engine_root(lock: &str, table: &str) -> TempDir {
        let dir = TempDir::new();
        dir.write(ENGINE_LOCK, lock);
        dir.write(ENGINE_TABLE, table);
        dir
    }

    const ENGINE_TABLE_ONE: &str = "{\"crates\": [{\"name\": \"eng-only\", \"version\": \"1.2.3\", \"license\": \"MIT\", \"authors\": \"\", \"dir\": null}], \"excluded\": [], \"unshipped\": []}";

    #[test]
    fn engine_lock_parses_packages_and_sources() {
        let dir = engine_root(ENGINE_LOCK_TWO, ENGINE_TABLE_ONE);
        let lock = parse_engine_lock(&dir.0).unwrap();
        assert_eq!(lock.len(), 2);
        assert_eq!(lock[0].name, "wefton-full");
        assert!(!lock[0].registry);
        assert_eq!(lock[1].name, "eng-only");
        assert!(lock[1].registry);
        let empty = TempDir::new();
        empty.write(ENGINE_LOCK, "# nothing here\n");
        assert!(parse_engine_lock(&empty.0).is_err());
    }

    #[test]
    fn engine_entries_cover_lock_or_fail_stale() {
        let main: BTreeMap<(String, String), Entry> = BTreeMap::new();
        let dir = engine_root(ENGINE_LOCK_TWO, ENGINE_TABLE_ONE);
        let entries = engine_entries(&dir.0, &main).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "eng-only");
        assert!(entries[0].optional);
        assert!(entries[0].dir.as_os_str().is_empty());

        let dir = engine_root(
            ENGINE_LOCK_TWO,
            "{\"crates\": [], \"excluded\": [], \"unshipped\": []}",
        );
        let failure = engine_entries(&dir.0, &main).expect_err("uncovered lock entry");
        assert_eq!(failure.reason, "notice_engine_table_stale");
        assert!(failure.en.contains("eng-only 1.2.3"), "{}", failure.en);

        let main: BTreeMap<(String, String), Entry> =
            [entry("eng-only", "1.2.3", "MIT")].into_iter().collect();
        let dir = engine_root(ENGINE_LOCK_TWO, ENGINE_TABLE_ONE);
        let failure = engine_entries(&dir.0, &main).expect_err("shadowed table row");
        assert_eq!(failure.reason, "notice_engine_table_stale");
        assert!(failure.en.contains("already covers"), "{}", failure.en);

        let main: BTreeMap<(String, String), Entry> = BTreeMap::new();
        let dir = engine_root(
            ENGINE_LOCK_TWO,
            "{\"crates\": [{\"name\": \"gone\", \"version\": \"9.9.9\", \"license\": \"MIT\", \"authors\": \"\", \"dir\": null}], \"excluded\": [], \"unshipped\": []}",
        );
        let failure = engine_entries(&dir.0, &main).expect_err("table row outside the lock");
        assert_eq!(failure.reason, "notice_engine_table_stale");
        assert!(failure.en.contains("no longer does"), "{}", failure.en);
    }

    #[test]
    fn engine_table_rejects_unregistered_family() {
        let main: BTreeMap<(String, String), Entry> = BTreeMap::new();
        let dir = engine_root(
            "[[package]]\nname = \"playwright\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
            "{\"crates\": [{\"name\": \"playwright\", \"version\": \"1.0.0\", \"license\": \"Apache-2.0\", \"authors\": \"\", \"dir\": null}], \"excluded\": [], \"unshipped\": []}",
        );
        let failure = engine_entries(&dir.0, &main).expect_err("guarded family");
        assert_eq!(failure.reason, "notice_unregistered_family");
        assert!(failure.en.contains("playwright"), "{}", failure.en);
    }

    #[test]
    fn vendored_engine_dir_maps_known_trees() {
        assert_eq!(
            vendored_engine_dir("obscura-cdp"),
            Some("vendor/obscura/crates/obscura-cdp".to_string())
        );
        assert_eq!(
            vendored_engine_dir("cosmic-text"),
            Some("vendor/obscura/vendor/cosmic-text".to_string())
        );
        assert_eq!(
            vendored_engine_dir("taffy"),
            Some("vendor/obscura/vendor/taffy".to_string())
        );
        assert_eq!(vendored_engine_dir("obscura-"), None);
        assert_eq!(vendored_engine_dir("serde"), None);
    }
}
