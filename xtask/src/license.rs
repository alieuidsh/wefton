use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn header_ok(first: &str, second: Option<&str>) -> bool {
    first.trim() == "Apache License"
        && second.is_some_and(|line| line.contains("Version 2.0, January 2004"))
}

fn check_header(root: &Path, out: &mut dyn Write) -> i32 {
    let path = root.join("LICENSE");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let _ = writeln!(out, "FAIL check-license LICENSE missing");
            return 1;
        }
        Err(e) => {
            let _ = writeln!(out, "FAIL check-license cannot read LICENSE: {e}");
            return 1;
        }
    };
    let mut lines = text.lines();
    let first = lines.next().unwrap_or("");
    let second = lines.next();
    if header_ok(first, second) {
        let _ = writeln!(out, "PASS check-license LICENSE header");
        0
    } else {
        let _ = writeln!(
            out,
            "FAIL check-license LICENSE header: first line {first:?}, second line {second:?}"
        );
        1
    }
}

fn manifest_ok(content: &str) -> bool {
    let Ok(manifest) = content.parse::<toml::Value>() else {
        return false;
    };
    manifest
        .get("package")
        .and_then(|package| package.get("license"))
        .and_then(|license| license.get("workspace"))
        .and_then(toml::Value::as_bool)
        == Some(true)
}

fn members(root: &Path) -> Vec<PathBuf> {
    let mut manifests = Vec::new();
    if let Ok(entries) = fs::read_dir(root.join("crates")) {
        let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        dirs.sort();
        for dir in dirs {
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file() {
                manifests.push(manifest);
            }
        }
    }
    let xtask = root.join("xtask").join("Cargo.toml");
    if xtask.is_file() {
        manifests.push(xtask);
    }
    manifests
}

fn check_manifests(root: &Path, out: &mut dyn Write) -> i32 {
    let manifests = members(root);
    if manifests.is_empty() {
        let _ = writeln!(out, "FAIL check-license no member manifests found");
        return 1;
    }
    let mut problems = 0;
    for manifest in &manifests {
        match fs::read_to_string(manifest) {
            Ok(content) if manifest_ok(&content) => {}
            Ok(_) => {
                let _ = writeln!(
                    out,
                    "FAIL check-license {} lacks `license.workspace = true`",
                    manifest.strip_prefix(root).unwrap_or(manifest).display()
                );
                problems += 1;
            }
            Err(e) => {
                let _ = writeln!(
                    out,
                    "FAIL check-license cannot read {}: {e}",
                    manifest.display()
                );
                problems += 1;
            }
        }
    }
    if problems == 0 {
        let _ = writeln!(
            out,
            "PASS check-license license.workspace in {} manifests",
            manifests.len()
        );
    }
    problems
}

fn notices_beside(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("cannot list NOTICE files in {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read an entry in {}: {e}", dir.display()))?;
        if !entry.file_name().to_string_lossy().starts_with("NOTICE") {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
        if kind.is_symlink() || !kind.is_file() {
            continue;
        }
        out.push(entry.path());
    }
    out.sort();
    Ok(out)
}

fn metadata_packages(root: &Path) -> Result<Vec<(String, String, PathBuf)>, String> {
    let mut command = Command::new("cargo");
    command.args(["metadata", "--format-version", "1"]);
    if std::env::var_os("WEFTON_GATE_LOCKED").is_some() {
        command.arg("--locked");
    }
    let output = command
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("cannot parse cargo metadata: {e}"))?;
    let packages = value
        .get("packages")
        .and_then(|p| p.as_array())
        .ok_or_else(|| "cargo metadata has no packages array".to_string())?;
    let mut out = Vec::new();
    for package in packages {
        let name = package
            .get("name")
            .and_then(|n| n.as_str())
            .ok_or_else(|| "package without a name".to_string())?;
        let version = package
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let manifest = package
            .get("manifest_path")
            .and_then(|m| m.as_str())
            .ok_or_else(|| format!("package {name} without a manifest_path"))?;
        out.push((
            name.to_string(),
            version.to_string(),
            PathBuf::from(manifest),
        ));
    }
    out.sort();
    Ok(out)
}

fn scan_notices(root: &Path, out: &mut dyn Write) -> i32 {
    let packages = match metadata_packages(root) {
        Ok(packages) => packages,
        Err(e) => {
            let _ = writeln!(out, "FAIL check-license {e}");
            return 1;
        }
    };
    let mut found = 0;
    for (name, version, manifest) in &packages {
        let dir = manifest.parent().unwrap_or(Path::new(""));
        let notices = match notices_beside(dir) {
            Ok(notices) => notices,
            Err(e) => {
                let _ = writeln!(out, "FAIL check-license {e}");
                return 1;
            }
        };
        for notice in notices {
            let _ = writeln!(
                out,
                "NOTICE check-license {name} {version}: {}",
                notice.display().to_string().replace('\\', "/")
            );
            found += 1;
        }
    }
    let _ = writeln!(
        out,
        "check-license NOTICE scan: {} packages, {found} NOTICE files",
        packages.len()
    );
    if found == 0 {
        let _ = writeln!(out, "check-license NOTICE scan: no NOTICE files found");
    }
    0
}

fn check(root: &Path, out: &mut dyn io::Write) -> i32 {
    let mut problems = 0;
    problems += check_header(root, out);
    problems += check_manifests(root, out);
    problems += scan_notices(root, out);
    if problems == 0 {
        let _ = writeln!(out, "check-license: PASS");
    } else {
        let _ = writeln!(out, "check-license: FAIL {problems} problems");
    }
    problems.min(1)
}

pub fn run(args: &[String]) -> i32 {
    let mut root = workspace();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--root" {
            match iter.next() {
                Some(value) if !value.starts_with('-') => root = value.into(),
                _ => {
                    eprintln!("Usage: check-license [--root DIR]");
                    return 2;
                }
            }
        } else {
            eprintln!("Usage: check-license [--root DIR]");
            return 2;
        }
    }
    check(&root, &mut io::stdout())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_accepts_centered_apache_lines() {
        assert!(header_ok(
            "                                 Apache License",
            Some("                           Version 2.0, January 2004")
        ));
        assert!(header_ok(
            "Apache License",
            Some("Version 2.0, January 2004 (http://www.apache.org/licenses/)")
        ));
    }

    #[test]
    fn header_rejects_missing_or_wrong_lines() {
        assert!(!header_ok("", None));
        assert!(!header_ok("MIT License", Some("Version 2.0, January 2004")));
        assert!(!header_ok("Apache License", None));
        assert!(!header_ok(
            "Apache License",
            Some("Version 2.1, March 2005")
        ));
        assert!(!header_ok(
            "Apache License (draft)",
            Some("Version 2.0, January 2004")
        ));
    }

    #[test]
    fn manifest_needs_exact_workspace_field() {
        assert!(manifest_ok(
            "[package]\nname = \"x\"\nlicense.workspace = true\n"
        ));
        assert!(manifest_ok("[package]\n  license.workspace = true  \n"));
        assert!(!manifest_ok("license.workspace = true\n"));
        assert!(!manifest_ok("[package]\nname = \"x\"\n"));
        assert!(!manifest_ok("license = \"MIT\"\n"));
    }

    #[test]
    fn missing_package_dir_is_an_error_not_an_empty_list() {
        let name = format!("wefton-license-test-vanished-{}", std::process::id());
        let missing = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&missing);
        let err = notices_beside(&missing).expect_err("a vanished package dir must not scan empty");
        assert!(
            err.contains(&missing.to_string_lossy().into_owned()),
            "enumeration error must name the path, got {err:?}"
        );
    }

    #[test]
    fn workspace_license_files_and_manifests() {
        let root = workspace();
        let text = fs::read_to_string(root.join("LICENSE")).expect("LICENSE must exist");
        let mut lines = text.lines();
        let first = lines.next().expect("LICENSE must have a first line");
        let second = lines.next();
        assert!(
            header_ok(first, second),
            "LICENSE header must be the Apache 2.0 header, got {first:?} / {second:?}"
        );
        let manifests = members(&root);
        assert!(
            manifests.len() >= 2,
            "expected workspace member manifests, found {}",
            manifests.len()
        );
        let mut missing = Vec::new();
        for manifest in &manifests {
            let content = fs::read_to_string(manifest).expect("member manifest must be readable");
            if !manifest_ok(&content) {
                missing.push(manifest.clone());
            }
        }
        assert!(
            missing.is_empty(),
            "manifests lacking license.workspace: {missing:?}"
        );
    }

    #[test]
    fn rejects_unknown_flag() {
        assert_eq!(run(&["--bad".into()]), 2);
        assert_eq!(run(&["--root".into()]), 2);
    }
}
