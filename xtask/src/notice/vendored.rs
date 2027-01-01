use super::*;

/// Vendored components the check knows how to attribute: each manifest row
/// must name one of these, with its license text, attribution notice and
/// upstream provenance files all present in the tree.
struct VendoredSpec {
    name: &'static str,
    license: &'static str,
    notice: &'static str,
    upstream: &'static str,
}

const VENDORED_SPECS: &[VendoredSpec] = &[VendoredSpec {
    name: "oxllm",
    license: GATEWAY_LICENSE,
    notice: GATEWAY_NOTICE,
    upstream: GATEWAY_UPSTREAM,
}];

pub(super) fn vendored_entries(root: &Path) -> Result<Vec<Entry>, Problem> {
    let fail = |en: String, zh: String, reason: &'static str| problem(reason, en, zh);
    let data = root.join(ARTIFACT_DATA_DIR);
    let mut listed: BTreeMap<String, String> = BTreeMap::new();
    if data.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&data)
            .map_err(|e| {
                fail(
                    format!("cannot list {}: {e}", data.display()),
                    format!("無法列出 {}：{e}", data.display()),
                    "notice_manifest_failed",
                )
            })?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        for file in files {
            let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if KNOWN_RUNTIME_MANIFESTS.contains(&name) {
                continue;
            }
            if name != VENDORED_MANIFEST {
                return Err(fail(
                    format!(
                        "unregistered vendored manifest {}; allowlist it or exclude it explicitly",
                        file.display()
                    ),
                    format!(
                        "未登記的 vendored manifest {}；請明確列入或排除",
                        file.display()
                    ),
                    "notice_manifest_failed",
                ));
            }
            let text = read_capped(&file, NOTICE_MAX_BYTES).map_err(|e| {
                fail(
                    format!("cannot read {}: {e}", file.display()),
                    format!("無法讀取 {}：{e}", file.display()),
                    "notice_manifest_failed",
                )
            })?;
            let rows: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| {
                fail(
                    format!("cannot parse {}: {e}", file.display()),
                    format!("無法解析 {}：{e}", file.display()),
                    "notice_manifest_failed",
                )
            })?;
            for row in rows {
                let item = row.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let version = row.get("version").and_then(|v| v.as_str()).unwrap_or("");
                if item.is_empty() || version.is_empty() {
                    return Err(fail(
                        format!("{} has an entry without name or version", file.display()),
                        format!("{} 有缺名或缺版本的項目", file.display()),
                        "notice_manifest_failed",
                    ));
                }
                if let Some(seen) = listed.get(item) {
                    if seen != version {
                        return Err(fail(
                            format!("vendored {item} pins divergent versions {seen} and {version}"),
                            format!("vendored {item} 鎖定分歧版本 {seen} 與 {version}"),
                            "notice_manifest_failed",
                        ));
                    }
                } else {
                    listed.insert(item.to_string(), version.to_string());
                }
            }
        }
    }
    for name in listed.keys() {
        if !VENDORED_SPECS.iter().any(|spec| spec.name == name) {
            return Err(fail(
                format!(
                    "unregistered vendored component `{name}` in {VENDORED_MANIFEST}; register its license and attribution before it can ship"
                ),
                format!(
                    "{VENDORED_MANIFEST} 有未登記的 vendored 元件 `{name}`；出貨前請登記其授權與聲明",
                ),
                "notice_manifest_failed",
            ));
        }
    }
    let mut entries = Vec::new();
    for spec in VENDORED_SPECS {
        let present = listed.contains_key(spec.name) || root.join(spec.upstream).is_file();
        if !present {
            continue;
        }
        entries.push(vendored_entry(root, spec, &listed, &fail)?);
    }
    Ok(entries)
}

fn vendored_entry(
    root: &Path,
    spec: &VendoredSpec,
    listed: &BTreeMap<String, String>,
    fail: &dyn Fn(String, String, &'static str) -> Problem,
) -> Result<Entry, Problem> {
    let upstream = read_capped(&root.join(spec.upstream), NOTICE_MAX_BYTES).map_err(|e| {
        fail(
            format!("cannot read {}: {e}", spec.upstream),
            format!("無法讀取 {}：{e}", spec.upstream),
            "notice_manifest_failed",
        )
    })?;
    let mut tag: Option<String> = None;
    for line in upstream.lines() {
        if let Some(value) = line.strip_prefix("Tag:") {
            tag = Some(
                value
                    .trim()
                    .strip_prefix('v')
                    .unwrap_or(value.trim())
                    .to_string(),
            );
        }
    }
    let Some(tag) = tag else {
        return Err(fail(
            format!("{} names no Tag", spec.upstream),
            format!("{} 未載明 Tag", spec.upstream),
            "notice_manifest_failed",
        ));
    };
    if let Some(pinned) = listed.get(spec.name)
        && pinned != &tag
    {
        return Err(fail(
            format!(
                "vendored {} pins {pinned} but the fork is at {tag}",
                spec.name
            ),
            format!("vendored {} 鎖定 {pinned}，但 fork 為 {tag}", spec.name),
            "notice_manifest_failed",
        ));
    }
    let license_text = read_capped(&root.join(spec.license), NOTICE_MAX_BYTES).map_err(|e| {
        fail(
            format!("cannot read {}: {e}", spec.license),
            format!("無法讀取 {}：{e}", spec.license),
            "notice_manifest_failed",
        )
    })?;
    let mut lines = license_text.lines();
    let apache = lines.next().unwrap_or("").trim() == "Apache License"
        && lines
            .next()
            .is_some_and(|second| second.contains("Version 2.0, January 2004"));
    if !apache {
        return Err(fail(
            format!("{} is not the Apache 2.0 text", spec.license),
            format!("{} 不是 Apache 2.0 授權文本", spec.license),
            "notice_manifest_failed",
        ));
    }
    let notice_text = read_capped(&root.join(spec.notice), NOTICE_MAX_BYTES).map_err(|e| {
        fail(
            format!("cannot read {}: {e}", spec.notice),
            format!("無法讀取 {}：{e}", spec.notice),
            "notice_manifest_failed",
        )
    })?;
    if !notice_text.contains("Apache License, Version 2.0") || !notice_text.contains(spec.name) {
        return Err(fail(
            format!(
                "{} names neither {} nor its license; keep the upstream attribution",
                spec.notice, spec.name
            ),
            format!(
                "{} 未載明 {} 及其授權；請保留上游聲明",
                spec.notice, spec.name
            ),
            "notice_manifest_failed",
        ));
    }
    let version = listed.get(spec.name).cloned().unwrap_or(tag);
    Ok(Entry {
        name: spec.name.to_string(),
        version,
        license: "Apache-2.0".to_string(),
        vendored: true,
        attribution: vec![
            "THIRD-PARTY/oxllm-LICENSE".into(),
            "THIRD-PARTY/oxllm-NOTICE".into(),
        ],
        authors: String::new(),
        dir: PathBuf::new(),
        texts: None,
        optional: false,
        missing_reason: None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::TempDir;
    use super::*;

    #[test]
    fn vendored_entries_require_consistent_pins_and_apache_text() {
        let dir = TempDir::new();
        dir.write(
            "crates/artifacts/data/gateway_artifacts.json",
            "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"}]",
        );
        dir.write("crates/gateway/UPSTREAM.md", "Tag: v0.1.33\n");
        dir.write(
            "crates/gateway/LICENSE",
            "Apache License\nVersion 2.0, January 2004\n",
        );
        dir.write(
            "crates/gateway/NOTICE",
            "oxllm\nApache License, Version 2.0\n",
        );
        let entries = vendored_entries(&dir.0).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].version, "0.1.33");
        assert_eq!(entries[0].license, "Apache-2.0");
        assert_eq!(
            entries[0].attribution,
            vec![
                "THIRD-PARTY/oxllm-LICENSE".to_string(),
                "THIRD-PARTY/oxllm-NOTICE".to_string()
            ]
        );

        dir.write("crates/artifacts/data/gateway_artifacts.json", "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"},{\"name\":\"oxllm\",\"version\":\"0.1.34\"}]");
        let err = vendored_entries(&dir.0).expect_err("divergent pins");
        assert_eq!(err.reason, "notice_manifest_failed");

        dir.write(
            "crates/artifacts/data/gateway_artifacts.json",
            "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"}]",
        );
        dir.write("crates/artifacts/data/extra.json", "{}");
        let err = vendored_entries(&dir.0).expect_err("unknown manifest");
        assert_eq!(err.reason, "notice_manifest_failed");
    }

    #[test]
    fn vendored_entries_fail_closed_on_unregistered_rows_and_missing_notice() {
        let dir = TempDir::new();
        dir.write(
            "crates/artifacts/data/gateway_artifacts.json",
            "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"},{\"name\":\"unlisted-component\",\"version\":\"9.9.9\"}]",
        );
        dir.write("crates/gateway/UPSTREAM.md", "Tag: v0.1.33\n");
        dir.write(
            "crates/gateway/LICENSE",
            "Apache License\nVersion 2.0, January 2004\n",
        );
        dir.write(
            "crates/gateway/NOTICE",
            "oxllm\nApache License, Version 2.0\n",
        );
        let err = vendored_entries(&dir.0).expect_err("unregistered row");
        assert_eq!(err.reason, "notice_manifest_failed");
        assert!(err.en.contains("unlisted-component"), "{}", err.en);
        assert!(!err.zh.is_empty() && err.en != err.zh);

        dir.write(
            "crates/artifacts/data/gateway_artifacts.json",
            "[{\"name\":\"oxllm\",\"version\":\"0.1.33\"}]",
        );
        std::fs::remove_file(dir.0.join("crates/gateway/NOTICE")).unwrap();
        let err = vendored_entries(&dir.0).expect_err("missing notice");
        assert_eq!(err.reason, "notice_manifest_failed");
        assert!(err.en.contains("crates/gateway/NOTICE"), "{}", err.en);

        dir.write("crates/gateway/NOTICE", "unrelated text\n");
        let err = vendored_entries(&dir.0).expect_err("empty notice");
        assert_eq!(err.reason, "notice_manifest_failed");
    }

    #[test]
    fn vendored_entries_are_empty_without_fork_or_manifest() {
        let dir = TempDir::new();
        assert!(vendored_entries(&dir.0).unwrap().is_empty());
    }
}
