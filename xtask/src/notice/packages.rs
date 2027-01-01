use super::*;

fn is_workspace_member(root: &Path, manifest: &str) -> bool {
    Path::new(manifest).starts_with(root)
}

fn closure_ids(meta: &serde_json::Value, root: &Path) -> Result<BTreeSet<String>, String> {
    closure_ids_with(meta, root, RELEASE_ROOTS, "wefton release crate")
}

pub(super) fn closure_ids_with(
    meta: &serde_json::Value,
    root: &Path,
    wanted: &[&str],
    what: &str,
) -> Result<BTreeSet<String>, String> {
    let empty = Vec::new();
    let packages = meta
        .get("packages")
        .and_then(|p| p.as_array())
        .ok_or_else(|| "cargo metadata has no packages array".to_string())?;
    let mut roots = Vec::new();
    for package in packages {
        let name = package.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let manifest = package
            .get("manifest_path")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        if wanted.contains(&name) && is_workspace_member(root, manifest) {
            let id = package
                .get("id")
                .and_then(|i| i.as_str())
                .ok_or_else(|| format!("release crate {name} has no id"))?;
            roots.push(id.to_string());
        }
    }
    if roots.is_empty() {
        return Err(format!("cargo metadata has no {what}"));
    }
    let resolve = meta
        .get("resolve")
        .ok_or_else(|| "cargo metadata has no resolve".to_string())?;
    let nodes = resolve
        .get("nodes")
        .and_then(|n| n.as_array())
        .ok_or_else(|| "cargo metadata resolve has no nodes".to_string())?;
    let mut by_id = BTreeMap::new();
    for node in nodes {
        let id = node
            .get("id")
            .and_then(|i| i.as_str())
            .ok_or_else(|| "cargo metadata resolve node has no id".to_string())?;
        by_id.insert(
            id,
            node.get("deps")
                .and_then(|d| d.as_array())
                .unwrap_or(&empty),
        );
    }
    let mut seen = BTreeSet::new();
    let mut stack = roots;
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(deps) = by_id.get(id.as_str()) {
            for dep in *deps {
                let kinds = dep
                    .get("dep_kinds")
                    .and_then(|k| k.as_array())
                    .cloned()
                    .unwrap_or_default();
                if !kinds.is_empty()
                    && kinds
                        .iter()
                        .all(|k| k.get("kind").and_then(|v| v.as_str()) == Some("dev"))
                {
                    continue;
                }
                if let Some(pkg) = dep.get("pkg").and_then(|p| p.as_str()) {
                    stack.push(pkg.to_string());
                }
            }
        }
    }
    Ok(seen)
}

pub(super) fn authors_of(package: &serde_json::Value) -> String {
    let names = package.get("authors").and_then(|a| a.as_array());
    names
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn main_entries(root: &Path) -> Result<BTreeMap<(String, String), Entry>, Problem> {
    let meta = metadata(root)?;
    let ids = closure_ids(&meta, root).map_err(|e| {
        problem(
            "notice_metadata_failed",
            format!("cannot derive the shipped set: {e}"),
            format!("無法推導出貨組合：{e}"),
        )
    })?;
    let empty = Vec::new();
    let packages = meta
        .get("packages")
        .and_then(|p| p.as_array())
        .unwrap_or(&empty);
    let mut by_id = BTreeMap::new();
    for package in packages {
        if let Some(id) = package.get("id").and_then(|i| i.as_str()) {
            by_id.insert(id, package);
        }
    }
    let mut expected: BTreeMap<(String, String), Entry> = BTreeMap::new();
    let mut shipped_ts: BTreeMap<String, String> = BTreeMap::new();
    for id in &ids {
        let Some(package) = by_id.get(id.as_str()) else {
            continue;
        };
        let name = package.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if let Some(family) = family_of(name) {
            return Err(problem(
                "notice_unregistered_family",
                format!(
                    "shipped crate {name} belongs to component family {family}, which needs dedicated vendored attribution instead of a crate line; register it with its license source"
                ),
                format!(
                    "出貨 crate {name} 屬於元件家族 {family}，須以 vendored 形式提供專屬授權聲明，而非 crate 條目；請登記其授權來源",
                ),
            ));
        }
        let manifest = package
            .get("manifest_path")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        let third_party = !is_workspace_member(root, manifest)
            || package.get("source").and_then(|s| s.as_str()).is_some();
        if !third_party {
            continue;
        }
        let version = package
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        if is_registered_tree_sitter(name) {
            shipped_ts.insert(name.to_string(), version.to_string());
        }
        let license = package
            .get("license")
            .and_then(|l| l.as_str())
            .unwrap_or("");
        if license.is_empty() {
            return Err(problem(
                "notice_license_unknown",
                format!("shipped crate {name} {version} declares no license"),
                format!("出貨 crate {name} {version} 未宣告授權"),
            ));
        }
        expected.insert(
            (name.to_string(), version.to_string()),
            Entry::authored(
                name.to_string(),
                version.to_string(),
                license.to_string(),
                authors_of(package),
                Path::new(manifest)
                    .parent()
                    .map(PathBuf::from)
                    .unwrap_or_default(),
            ),
        );
    }
    verify_tree_sitter_attribution(root, &shipped_ts)
        .map_err(|(reason, en, zh)| problem(reason, en, zh))?;
    Ok(expected)
}

pub(super) fn packages_by_id(meta: &serde_json::Value) -> BTreeMap<&str, &serde_json::Value> {
    let mut by_id = BTreeMap::new();
    if let Some(packages) = meta.get("packages").and_then(|p| p.as_array()) {
        for package in packages {
            if let Some(id) = package.get("id").and_then(|i| i.as_str()) {
                by_id.insert(id, package);
            }
        }
    }
    by_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closure_skips_dev_edges_and_selects_release_root() {
        let meta: serde_json::Value = serde_json::json!({
            "packages": [
                {"id": "wefton", "name": "wefton", "manifest_path": "/root/crates/wefton/Cargo.toml"},
                {"id": "normal", "name": "normal", "manifest_path": "/cache/normal/Cargo.toml"},
                {"id": "dev", "name": "dev", "manifest_path": "/cache/dev/Cargo.toml"},
                {"id": "other", "name": "other", "manifest_path": "/root/other/Cargo.toml"}
            ],
            "resolve": {"nodes": [
                {"id": "wefton", "deps": [
                    {"name": "normal", "pkg": "normal", "dep_kinds": [{"kind": null}]},
                    {"name": "dev", "pkg": "dev", "dep_kinds": [{"kind": "dev"}]}
                ]},
                {"id": "normal", "deps": []},
                {"id": "dev", "deps": []},
                {"id": "other", "deps": []}
            ]}
        });
        let ids = closure_ids(&meta, Path::new("/root")).unwrap();
        assert!(ids.contains("wefton"));
        assert!(ids.contains("normal"));
        assert!(!ids.contains("dev"));
        assert!(!ids.contains("other"));
        let err = closure_ids(
            &serde_json::json!({"packages": [], "resolve": {"nodes": []}}),
            Path::new("/root"),
        )
        .expect_err("missing root");
        assert!(err.contains("no wefton release crate"), "{err}");
    }
}
