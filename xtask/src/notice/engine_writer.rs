use super::*;

/// Regenerates the engine license table from the live engine resolve, on a
/// host whose cargo cache holds the engine sources (one that built the
/// engine). Nothing is downloaded: without the cache the writer refuses.
pub(super) fn run_write_engine_table(root: &Path) -> i32 {
    let fail = |failure: Problem| {
        emit(&mut std::io::stdout(), &[failure]);
        println!("check-notice: FAIL engine table");
        1
    };
    if !root.join(ENGINE_LOCK).is_file() {
        return fail(problem(
            "notice_manifest_failed",
            "no engine lock; nothing to write".to_string(),
            "沒有引擎鎖定檔；無事可寫".to_string(),
        ));
    }
    let main = match main_entries(root) {
        Ok(entries) => entries,
        Err(failure) => return fail(failure),
    };
    let meta = match engine_metadata(root) {
        Ok(meta) => meta,
        Err(_) => {
            return fail(problem(
                "notice_metadata_failed",
                "cannot read the engine resolve on this host; run where the engine builds (its cargo cache is needed), without downloading".to_string(),
                "本機讀不到引擎解析結果；請在能建置引擎的主機上執行（需要其 cargo 快取），不得下載".to_string(),
            ));
        }
    };
    let ids = match closure_ids_with(&meta, root, ENGINE_ROOTS, "wefton-full engine crate") {
        Ok(ids) => ids,
        Err(e) => {
            return fail(problem(
                "notice_metadata_failed",
                format!("cannot derive the engine shipped set: {e}"),
                format!("無法推導引擎出貨組合：{e}"),
            ));
        }
    };
    let by_id = packages_by_id(&meta);
    let vendor = root.join("vendor");
    let mut shipped: BTreeMap<(String, String), TableCrate> = BTreeMap::new();
    for id in &ids {
        let Some(package) = by_id.get(id.as_str()) else {
            continue;
        };
        let name = package.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let manifest = package
            .get("manifest_path")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        let registry = package.get("source").and_then(|s| s.as_str()).is_some();
        if !registry && !Path::new(manifest).starts_with(&vendor) {
            continue;
        }
        if let Some(family) = family_of(name) {
            return fail(problem(
                "notice_unregistered_family",
                format!(
                    "engine crate {name} belongs to component family {family}, which needs dedicated vendored attribution instead of a crate line; register it with its license source"
                ),
                format!(
                    "引擎 crate {name} 屬於元件家族 {family}，須以 vendored 形式提供專屬授權聲明，而非 crate 條目；請登記其授權來源"
                ),
            ));
        }
        let version = package
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let license = package
            .get("license")
            .and_then(|l| l.as_str())
            .unwrap_or("");
        if license.is_empty() {
            return fail(problem(
                "notice_license_unknown",
                format!("engine crate {name} {version} declares no license"),
                format!("引擎 crate {name} {version} 未宣告授權"),
            ));
        }
        if main.contains_key(&(name.to_string(), version.to_string())) {
            continue;
        }
        let dir = if registry {
            None
        } else {
            let dir = match vendored_engine_dir(name) {
                Some(dir) => dir,
                None => {
                    return fail(problem(
                        "notice_manifest_failed",
                        format!(
                            "engine crate {name} is vendored in the tree but no in-tree source is mapped for it"
                        ),
                        format!("引擎 crate {name} 已 vendored 在樹內，但未映射其樹內來源"),
                    ));
                }
            };
            if !root.join(&dir).join("Cargo.toml").is_file() {
                return fail(problem(
                    "notice_manifest_failed",
                    format!("engine crate {name} maps to {dir} but {dir}/Cargo.toml is missing"),
                    format!("引擎 crate {name} 映射到 {dir}，但缺少 {dir}/Cargo.toml"),
                ));
            }
            Some(dir)
        };
        let mut texts = if name.starts_with("obscura-") {
            if !root.join(OBSCURA_LICENSE).is_file() {
                return fail(problem(
                    "notice_manifest_failed",
                    format!("engine crate {name} needs {OBSCURA_LICENSE} but it is missing"),
                    format!("引擎 crate {name} 需要 {OBSCURA_LICENSE}，但缺少該檔"),
                ));
            }
            vec![OBSCURA_LICENSE.to_string()]
        } else if let Some(ref rel_dir) = dir {
            let mut found = Vec::new();
            if let Ok(entries) = std::fs::read_dir(root.join(rel_dir)) {
                for entry in entries.flatten() {
                    let fname = entry.file_name().to_string_lossy().into_owned();
                    let upper = fname.to_ascii_uppercase();
                    if entry.file_type().is_ok_and(|k| k.is_file())
                        && (upper.starts_with("LICENSE") || upper.starts_with("COPYING"))
                    {
                        found.push(format!("{rel_dir}/{fname}"));
                    }
                }
            }
            found.sort();
            found
        } else {
            Vec::new()
        };
        texts.sort();
        let mut text_sha256 = BTreeMap::new();
        for rel_text in &texts {
            let bytes = match crate::notice_texts::read_bounded(
                &root.join(rel_text),
                crate::notice_texts::MAX_FILE_BYTES,
            ) {
                Ok(b) => b,
                Err(e) => {
                    return fail(problem(
                        "notice_manifest_failed",
                        format!("cannot read {rel_text} for {name}: {e}"),
                        format!("無法讀取 {name} 的授權文字 {rel_text}：{e}"),
                    ));
                }
            };
            text_sha256.insert(rel_text.clone(), sha256_hex(&bytes));
        }
        shipped.insert(
            (name.to_string(), version.to_string()),
            TableCrate {
                name: name.to_string(),
                version: version.to_string(),
                license: license.to_string(),
                authors: authors_of(package),
                dir,
                texts,
                text_sha256,
            },
        );
    }
    let lock = match parse_engine_lock(root) {
        Ok(lock) => lock,
        Err(failure) => return fail(failure),
    };
    let locked: BTreeSet<(String, String)> = lock
        .iter()
        .map(|p| (p.name.clone(), p.version.clone()))
        .collect();
    let mut excluded: Vec<(String, String, String)> = Vec::new();
    if root.join(ENGINE_TABLE).is_file() {
        match load_engine_table(root) {
            Ok(old) => {
                for (name, version, reason) in old.excluded {
                    let key = (name.clone(), version.clone());
                    if !locked.contains(&key) {
                        eprintln!(
                            "check-notice: dropping exclusion {name} {version}: no longer in the engine lock"
                        );
                        continue;
                    }
                    if shipped.contains_key(&key) || main.contains_key(&key) {
                        return fail(problem(
                            "notice_manifest_failed",
                            format!(
                                "excluded engine crate {name} {version} is shipped now; remove the exclusion"
                            ),
                            format!("被豁免的引擎 crate {name} {version} 已出貨；請移除豁免"),
                        ));
                    }
                    if reason.trim().is_empty() {
                        return fail(problem(
                            "notice_manifest_failed",
                            format!("excluded engine crate {name} {version} names no reason"),
                            format!("被豁免的引擎 crate {name} {version} 未載明理由"),
                        ));
                    }
                    excluded.push((name, version, reason));
                }
            }
            Err(failure) => return fail(failure),
        }
    }
    let excused: BTreeSet<(String, String)> = excluded
        .iter()
        .map(|(n, v, _)| (n.clone(), v.clone()))
        .collect();
    let mut unshipped: Vec<(String, String)> = Vec::new();
    for pkg in &lock {
        if is_first_party_pkg(&pkg.name, pkg.registry) {
            continue;
        }
        let key = (pkg.name.clone(), pkg.version.clone());
        if main.contains_key(&key) || shipped.contains_key(&key) || excused.contains(&key) {
            continue;
        }
        unshipped.push(key);
    }
    unshipped.sort();
    excluded.sort();
    let mut rows: Vec<TableCrate> = shipped.into_values().collect();
    rows.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    let path = root.join(ENGINE_TABLE);
    match write_engine_table_file(&path, &rows, &excluded, &unshipped) {
        Ok(()) => {
            println!(
                "check-notice: wrote {} engine crates, {} excluded, {} unshipped to {}",
                rows.len(),
                excluded.len(),
                unshipped.len(),
                path.display()
            );
            0
        }
        Err(error) => fail(problem(
            "notice_unreadable",
            format!("cannot write {}: {error}", path.display()),
            format!("無法寫入 {}：{error}", path.display()),
        )),
    }
}

fn write_engine_table_file(
    path: &Path,
    rows: &[TableCrate],
    excluded: &[(String, String, String)],
    unshipped: &[(String, String)],
) -> Result<(), String> {
    let mut out = String::from(
        "{\n  \"_note\": \"Engine-only third-party crates: engine/Cargo.lock minus the main release closure. Checked by `cargo xtask check-notice`; regenerate with `cargo xtask check-notice --write-engine-table` on a host that built the engine (its cargo cache is needed, nothing is downloaded). `excluded` needs a reason per row and survives regeneration; `unshipped` is recomputed.\",\n  \"crates\": [\n",
    );
    for (index, row) in rows.iter().enumerate() {
        let dir = match &row.dir {
            Some(dir) => serde_json::to_string(dir).map_err(|e| e.to_string())?,
            None => "null".to_string(),
        };
        let mut texts = String::from("[");
        for (ti, text) in row.texts.iter().enumerate() {
            if ti > 0 {
                texts.push_str(", ");
            }
            texts.push_str(&serde_json::to_string(text).map_err(|e| e.to_string())?);
        }
        texts.push(']');
        let sha_field = if row.text_sha256.is_empty() {
            String::new()
        } else {
            let mut m = String::from(", \"text_sha256\": {");
            for (si, (k, v)) in row.text_sha256.iter().enumerate() {
                if si > 0 {
                    m.push_str(", ");
                }
                m.push_str(&format!(
                    "{}: {}",
                    serde_json::to_string(k).map_err(|e| e.to_string())?,
                    serde_json::to_string(v).map_err(|e| e.to_string())?
                ));
            }
            m.push('}');
            m
        };
        out.push_str(&format!(
            "    {{\"name\": {}, \"version\": {}, \"license\": {}, \"authors\": {}, \"dir\": {}, \"texts\": {}{sha_field}}}{}\n",
            serde_json::to_string(&row.name).map_err(|e| e.to_string())?,
            serde_json::to_string(&row.version).map_err(|e| e.to_string())?,
            serde_json::to_string(&row.license).map_err(|e| e.to_string())?,
            serde_json::to_string(&row.authors).map_err(|e| e.to_string())?,
            dir,
            texts,
            if index + 1 == rows.len() { "" } else { "," },
        ));
    }
    out.push_str("  ],\n  \"excluded\": [\n");
    for (index, (name, version, reason)) in excluded.iter().enumerate() {
        out.push_str(&format!(
            "    {{\"name\": {}, \"version\": {}, \"reason\": {}}}{}\n",
            serde_json::to_string(name).map_err(|e| e.to_string())?,
            serde_json::to_string(version).map_err(|e| e.to_string())?,
            serde_json::to_string(reason).map_err(|e| e.to_string())?,
            if index + 1 == excluded.len() { "" } else { "," },
        ));
    }
    out.push_str("  ],\n  \"unshipped\": [\n");
    for (index, (name, version)) in unshipped.iter().enumerate() {
        out.push_str(&format!(
            "    {{\"name\": {}, \"version\": {}}}{}\n",
            serde_json::to_string(name).map_err(|e| e.to_string())?,
            serde_json::to_string(version).map_err(|e| e.to_string())?,
            if index + 1 == unshipped.len() {
                ""
            } else {
                ","
            },
        ));
    }
    out.push_str("  ]\n}\n");
    std::fs::write(path, out).map_err(|e| e.to_string())
}
