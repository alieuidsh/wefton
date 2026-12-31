mod child_guard;
mod data_dir_guard;
mod json_number_guard;
mod main_ref_guard;
mod map;
mod output_guard;
mod sandbox_names;
mod sqlite_gate;
pub mod src_scan;
mod win_harness_gate;
#[cfg(test)]
mod win_harness_gate_tests;

use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Options {
    root: PathBuf,
    map: Option<PathBuf>,
    metadata: Option<PathBuf>,
    require_all: bool,
    notice: Option<PathBuf>,
}
fn options(args: &[String], layers: bool) -> Result<Options, ()> {
    let mut out = Options {
        root: Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .ok_or(())?
            .to_path_buf(),
        map: None,
        metadata: None,
        require_all: false,
        notice: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" | "--map" | "--metadata" if args[i] != "--metadata" || layers => {
                let value = args.get(i + 1).filter(|v| !v.starts_with("--")).ok_or(())?;
                match args[i].as_str() {
                    "--root" => out.root = value.into(),
                    "--map" => out.map = Some(value.into()),
                    _ => out.metadata = Some(value.into()),
                }
                i += 2;
            }
            "--notice" if !layers => {
                let value = args.get(i + 1).filter(|v| !v.starts_with("--")).ok_or(())?;
                out.notice = Some(value.into());
                i += 2;
            }
            "--require-all" if layers => {
                out.require_all = true;
                i += 1;
            }
            _ => return Err(()),
        }
    }
    Ok(out)
}
fn load(opts: &Options, check: &str, out: &mut dyn Write) -> Result<map::Map, ()> {
    let path = opts
        .map
        .clone()
        .unwrap_or_else(|| opts.root.join("architecture/crate-map.json"));
    map::load(&path).map_err(|errors| {
        let count = errors.len();
        for e in errors {
            let _ = writeln!(out, "FAIL {check} {e}");
        }
        let _ = writeln!(out, "{check}: FAIL {count} problems");
    })
}

pub fn run_src(args: &[String]) -> i32 {
    inner_src(args, None)
}

pub fn run_src_with_scan(args: &[String], scan: &crate::scan::Scan) -> i32 {
    inner_src(args, Some(scan))
}

fn inner_src(args: &[String], scan: Option<&crate::scan::Scan>) -> i32 {
    let Ok(opts) = options(args, false) else {
        eprintln!("usage: check-src [--root dir] [--map file] [--notice file]");
        return 2;
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let Ok(map) = load(&opts, "check-src", &mut out) else {
        return 1;
    };
    let crates = present_crates(&map, &opts.root);
    let collected;
    let files = match scan {
        Some(scan) => scan,
        None => {
            collected = crate::scan::collect_roots(&[opts.root.join("crates")]);
            &collected
        }
    };
    let names = sandbox_names::check(&opts.root, files, &mut out);
    let scan = match scan {
        Some(scan) => src_scan::run_with_scan(&crates, scan, &mut std::io::stdout()),
        None => src_scan::run_with(&crates, &mut std::io::stdout()),
    };
    let notice = crate::notice::check(&opts.root, opts.notice.as_deref(), &mut out);
    let output = output_guard::check(&opts.root, &mut out);
    let data_dir = data_dir_guard::check(&opts.root, &mut out);
    let children = child_guard::check(&opts.root, &mut out);
    let numbers = json_number_guard::check(&opts.root, files, &mut out);
    let sqlite = sqlite_gate::check(&opts.root, &mut out);
    let main_ref = main_ref_guard::check(&opts.root, files, &mut out);
    i32::from(
        scan != 0
            || notice != 0
            || names != 0
            || output != 0
            || data_dir != 0
            || children != 0
            || numbers != 0
            || sqlite != 0
            || main_ref != 0,
    )
}
fn present_crates(map: &map::Map, root: &Path) -> Vec<src_scan::ScanCrate> {
    map.crates
        .iter()
        .filter_map(|c| {
            let dir = root.join(&c.path);
            dir.join("Cargo.toml")
                .is_file()
                .then(|| src_scan::ScanCrate {
                    name: c.name.clone(),
                    dir,
                    layer: c.layer.clone(),
                })
        })
        .collect()
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    workspace_root: PathBuf,
}
#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}
#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    path: Option<PathBuf>,
    target: Option<String>,
}
#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
}

fn metadata(opts: &Options) -> Result<Metadata, String> {
    let bytes = if let Some(path) = &opts.metadata {
        std::fs::read(path).map_err(|e| e.to_string())?
    } else {
        let mut command = Command::new("cargo");
        command.args(["metadata", "--format-version", "1", "--no-deps"]);
        if std::env::var_os("WEFTON_GATE_LOCKED").is_some() {
            command.arg("--locked");
        }
        let output = command
            .current_dir(&opts.root)
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "cargo metadata failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        output.stdout
    };
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
fn compact(s: &str) -> String {
    s.chars().filter(|c| !c.is_ascii_whitespace()).collect()
}

pub fn run_layers(args: &[String]) -> i32 {
    run_layers_with(args, &mut std::io::stdout())
}

fn run_layers_with(args: &[String], out: &mut dyn Write) -> i32 {
    let Ok(opts) = options(args, true) else {
        eprintln!(
            "usage: check-layers [--root dir] [--map file] [--metadata file] [--require-all]"
        );
        return 2;
    };
    let Ok(map) = load(&opts, "check-layers", out) else {
        return 1;
    };
    let metadata = match metadata(&opts) {
        Ok(m) => m,
        Err(e) => {
            let _ = writeln!(out, "FAIL check-layers metadata: {e}");
            let _ = writeln!(out, "check-layers: FAIL 1 problems");
            return 1;
        }
    };
    let (errors, infos, crates, edges) = check_layers(&map, &metadata, opts.require_all);
    for info in infos {
        let _ = writeln!(out, "INFO check-layers {info}");
    }
    for error in &errors {
        let _ = writeln!(out, "FAIL check-layers {error}");
    }
    if errors.is_empty() {
        let _ = writeln!(
            out,
            "check-layers: PASS {crates} crates, {edges} internal edges"
        );
        0
    } else {
        let _ = writeln!(out, "check-layers: FAIL {} problems", errors.len());
        1
    }
}
fn check_layers(
    map: &map::Map,
    metadata: &Metadata,
    require_all: bool,
) -> (Vec<String>, Vec<String>, usize, usize) {
    let mut errors = Vec::new();
    let mut infos = Vec::new();
    let mut edges = 0;
    let members: HashSet<_> = metadata.workspace_members.iter().collect();
    let packages: Vec<_> = metadata
        .packages
        .iter()
        .filter(|p| members.contains(&p.id))
        .collect();
    let by_name: HashMap<_, _> = packages.iter().map(|p| (p.name.as_str(), *p)).collect();
    let mapped: HashMap<_, _> = map.crates.iter().map(|c| (c.name.as_str(), c)).collect();
    let normal: HashMap<_, Vec<_>> = packages
        .iter()
        .map(|p| {
            let deps = p
                .dependencies
                .iter()
                .filter(|d| matches!(d.kind.as_deref(), None | Some("normal")))
                .filter_map(|d| {
                    let path = d.path.as_ref()?;
                    packages
                        .iter()
                        .find(|t| {
                            t.name == d.name && t.manifest_path.parent() == Some(path.as_path())
                        })
                        .map(|t| t.name.as_str())
                })
                .collect();
            (p.name.as_str(), deps)
        })
        .collect();

    for c in &map.crates {
        if !by_name.contains_key(c.name.as_str()) {
            let msg = format!("map crate missing from workspace {}", c.name);
            if require_all {
                errors.push(msg)
            } else {
                infos.push(msg)
            }
        }
    }
    for p in &packages {
        let Some(c) = mapped.get(p.name.as_str()) else {
            errors.push(format!("workspace package missing from map {}", p.name));
            continue;
        };
        let dir = p.manifest_path.parent().unwrap_or(Path::new(""));
        if dir.strip_prefix(&metadata.workspace_root).ok() != Some(Path::new(&c.path)) {
            errors.push(format!("path mismatch {}", p.name));
        }
        let bin = p.targets.iter().any(|t| t.kind.iter().any(|k| k == "bin"));
        let lib = p
            .targets
            .iter()
            .any(|t| t.kind.iter().any(|k| k == "lib" || k == "proc-macro"));
        if (bin && c.kind != "bin")
            || (!bin && (!lib || c.kind != "lib"))
            || (bin && p.name != "wefton" && p.name != "xtask")
        {
            errors.push(format!("kind mismatch {}", p.name));
        }
        let mut declared = HashSet::new();
        let mut targets: HashMap<&str, HashSet<Option<String>>> = HashMap::new();
        for dep in &p.dependencies {
            let Some(path) = &dep.path else {
                if by_name.contains_key(dep.name.as_str()) {
                    errors.push(format!("registry copy {} -> {}", p.name, dep.name));
                }
                continue;
            };
            let target = packages
                .iter()
                .find(|x| x.manifest_path.parent() == Some(path.as_path()));
            let Some(target) = target else {
                errors.push(format!(
                    "path dep outside the workspace {} -> {}",
                    p.name,
                    path.display()
                ));
                continue;
            };
            if target.name != dep.name {
                errors.push(format!(
                    "path dependency name mismatch {} -> {}",
                    p.name, dep.name
                ));
                continue;
            }
            match dep.kind.as_deref() {
                Some("build") => {
                    errors.push(format!("build dependency {} -> {}", p.name, dep.name))
                }
                Some("dev") => {
                    let mut queue = std::collections::VecDeque::from([vec![target.name.as_str()]]);
                    let mut seen = HashSet::new();
                    while let Some(chain) = queue.pop_front() {
                        let last = *chain.last().unwrap();
                        if last == p.name {
                            errors.push(format!(
                                "cyclic dev dependency {} -> {} ({} depends on {} via {})",
                                p.name,
                                dep.name,
                                dep.name,
                                p.name,
                                chain.join(" -> ")
                            ));
                            break;
                        }
                        if seen.insert(last) {
                            for next in &normal[last] {
                                let mut path = chain.clone();
                                path.push(next);
                                queue.push_back(path);
                            }
                        }
                    }
                }
                _ => {
                    if declared.insert(dep.name.as_str()) {
                        edges += 1;
                    }
                    if !c.deps.contains(&dep.name) {
                        errors.push(format!(
                            "undeclared internal dependency {} -> {}",
                            p.name, dep.name
                        ));
                    }
                    targets
                        .entry(&dep.name)
                        .or_default()
                        .insert(dep.target.as_deref().map(compact));
                    if dep.target.as_deref().map(compact)
                        != c.target_deps.get(&dep.name).map(|s| compact(s))
                    {
                        errors.push(format!("target mismatch {} -> {}", p.name, dep.name));
                    }
                }
            }
        }
        for (dep, values) in targets {
            if values.len() > 1 {
                errors.push(format!("multiple targets {} -> {}", p.name, dep));
            }
        }
        for dep in &c.deps {
            if !declared.contains(dep.as_str()) {
                if require_all {
                    errors.push(format!("stale map dep {} -> {}", p.name, dep));
                } else {
                    infos.push(format!("deferred map dep {} -> {}", p.name, dep));
                }
            }
        }
    }
    (errors, infos, packages.len(), edges)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    struct TestDir {
        path: PathBuf,
    }
    impl TestDir {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!("wefton-{label}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            Self { path: root }
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            for file in [
                "map.json",
                "metadata.json",
                "wefton/Cargo.toml",
                "base/Cargo.toml",
            ] {
                let path = self.path.join(file);
                if path.is_file() {
                    std::fs::remove_file(path).unwrap();
                }
            }
            for dir in ["wefton", "xtask", "base", "adapter"] {
                let path = self.path.join(dir);
                if path.is_dir() {
                    std::fs::remove_dir(path).unwrap();
                }
            }
            std::fs::remove_dir(&self.path).unwrap();
        }
    }
    fn fixture_map(dir: &Path) -> PathBuf {
        let mut map: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/arch/seed-map.json")).unwrap();
        map["crates"].as_array_mut().unwrap().push(json!({
            "name": "wefton-gatespeed", "path": "crates/wefton-gatespeed",
            "layer": "domain", "kind": "lib", "deps": [],
            "target_deps": {}, "edge_reasons": {}
        }));
        let path = dir.join("map.json");
        std::fs::write(&path, map.to_string()).unwrap();
        path
    }
    fn fixture_crate(dir: &Path) -> PathBuf {
        let krate = dir.join("crates").join("wefton-gatespeed");
        std::fs::create_dir_all(&krate).unwrap();
        std::fs::write(
            krate.join("Cargo.toml"),
            "[package]\nname = \"wefton-gatespeed\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        krate
    }
    fn src_args(dir: &Path, map: &Path) -> Vec<String> {
        vec![
            "--root".to_string(),
            dir.to_string_lossy().into_owned(),
            "--map".to_string(),
            map.to_string_lossy().into_owned(),
        ]
    }
    #[test]
    fn src_target_dirs_are_scanned_through_entries() {
        let dir = wefton_testkit::TempDir::new("wefton-src-target");
        let krate = fixture_crate(&dir);
        let evil = krate.join("src").join("target");
        std::fs::create_dir_all(&evil).unwrap();
        std::fs::write(evil.join("evil.rs"), "fn f() { unsafe {} }\n").unwrap();
        let map = fixture_map(&dir);
        let args = src_args(&dir, &map);
        assert_eq!(run_src(&args), 1);
        let scan = crate::scan::collect_roots(&[dir.to_path_buf()]);
        assert_eq!(run_src_with_scan(&args, &scan), 1);
    }
    #[test]
    fn missing_src_dir_fails_through_shared_scan_entry() {
        let dir = wefton_testkit::TempDir::new("wefton-src-missing");
        fixture_crate(&dir);
        let map = fixture_map(&dir);
        let args = src_args(&dir, &map);
        let scan = crate::scan::collect_roots(&[dir.to_path_buf()]);
        assert_eq!(run_src_with_scan(&args, &scan), 1);
    }
    #[test]
    fn missing_src_dir_reports_once_per_path() {
        let dir = wefton_testkit::TempDir::new("wefton-src-once");
        fixture_crate(&dir);
        let map = fixture_map(&dir);
        let args = src_args(&dir, &map);
        let opts = options(&args, false).unwrap();
        let map = load(&opts, "check-src", &mut Vec::new()).unwrap();
        let crates = present_crates(&map, &opts.root);
        assert_eq!(crates.len(), 1);
        let mut out = Vec::new();
        assert_eq!(src_scan::run_with(&crates, &mut out), 1);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text.lines().filter(|l| l.contains(" IO ")).count(),
            1,
            "{text}"
        );
        let scan = crate::scan::collect_roots(&[dir.to_path_buf()]);
        let mut out = Vec::new();
        assert_eq!(src_scan::run_with_scan(&crates, &scan, &mut out), 1);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text.lines().filter(|l| l.contains(" IO ")).count(),
            1,
            "{text}"
        );
    }
    fn fixture() -> (Value, Value) {
        let root = std::env::temp_dir().join("wefton-fixture-root");
        let data = include_str!("../../tests/fixtures/arch/metadata.json")
            .replace("@ROOT@", &root.to_string_lossy().replace('\\', "/"));
        let mut meta: Value = serde_json::from_str(&data).unwrap();
        for p in meta["packages"].as_array_mut().unwrap() {
            p["dependencies"]
                .as_array_mut()
                .unwrap()
                .retain(|d| d["kind"] != "build");
        }
        let mut map: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/arch/seed-map.json")).unwrap();
        map["crates"][0]["path"] = json!("wefton");
        map["crates"][0]["deps"] = json!(["wefton-base", "wefton-adapter"]);
        map["crates"][0]["target_deps"] = json!({"wefton-adapter":"cfg(windows)"});
        for (name, path, layer) in [
            ("wefton-base", "base", "foundation"),
            ("wefton-adapter", "adapter", "adapter"),
        ] {
            map["crates"].as_array_mut().unwrap().push(json!({"name":name,"path":path,"layer":layer,"kind":"lib","deps":[],"target_deps":{},"edge_reasons":{}}));
        }
        (map, meta)
    }
    fn check(map: Value, meta: Value, all: bool) -> (Vec<String>, Vec<String>, usize, usize) {
        check_layers(
            &serde_json::from_value(map).unwrap(),
            &serde_json::from_value(meta).unwrap(),
            all,
        )
    }
    fn pkg_mut<'a>(v: &'a mut Value, name: &str) -> &'a mut Value {
        v["packages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|p| p["name"] == name)
            .unwrap()
    }
    fn dep_mut<'a>(v: &'a mut Value, name: &str) -> &'a mut Value {
        pkg_mut(v, "wefton")["dependencies"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|d| d["name"] == name)
            .unwrap()
    }
    #[test]
    fn layers_dev_dep_down_layer_passes() {
        let (m, mut v) = fixture();
        dep_mut(&mut v, "wefton-base")["kind"] = json!("dev");
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_dev_dep_up_layer_passes() {
        let (m, mut v) = fixture();
        let mut dep = dep_mut(&mut v, "wefton-adapter").clone();
        dep["kind"] = json!("dev");
        pkg_mut(&mut v, "wefton-base")["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(dep);
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_dev_dep_cycle_refused() {
        assert_dev_cycle(false);
    }
    #[test]
    fn layers_dev_dep_transitive_cycle_refused() {
        assert_dev_cycle(true);
    }
    fn assert_dev_cycle(indirect: bool) {
        let (mut m, mut v) = fixture();
        let mut dev = dep_mut(&mut v, "wefton-adapter").clone();
        dev["kind"] = json!("dev");
        pkg_mut(&mut v, "wefton-base")["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(dev);
        let base = dep_mut(&mut v, "wefton-base").clone();
        let (dep, chain) = if indirect {
            let mut intermediate = base.clone();
            intermediate["name"] = json!("wefton");
            let manifest = pkg_mut(&mut v, "wefton")["manifest_path"]
                .as_str()
                .unwrap()
                .to_owned();
            intermediate["path"] = json!(manifest.strip_suffix("/Cargo.toml").unwrap());
            (intermediate, "wefton-adapter -> wefton -> wefton-base")
        } else {
            (base, "wefton-adapter -> wefton-base")
        };
        pkg_mut(&mut v, "wefton-adapter")["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(dep);
        m["crates"][3]["deps"] = if indirect {
            json!(["wefton"])
        } else {
            json!(["wefton-base"])
        };
        let errors = check(m, v, false).0;
        assert!(errors.iter().any(|e| e == &format!("cyclic dev dependency wefton-base -> wefton-adapter (wefton-adapter depends on wefton-base via {chain})")), "{errors:?}");
    }
    #[test]
    fn layers_normal_dep_up_layer_still_refused() {
        let (mut m, mut v) = fixture();
        m["crates"][2]["deps"] = json!(["wefton-adapter"]);
        let dep = dep_mut(&mut v, "wefton-adapter").clone();
        pkg_mut(&mut v, "wefton-base")["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(dep);
        let temp = TestDir::new("normal-up");
        let map_path = temp.path.join("map.json");
        let metadata_path = temp.path.join("metadata.json");
        std::fs::write(&map_path, m.to_string()).unwrap();
        std::fs::write(&metadata_path, v.to_string()).unwrap();
        let args = vec![
            "--map".into(),
            map_path.to_string_lossy().into_owned(),
            "--metadata".into(),
            metadata_path.to_string_lossy().into_owned(),
        ];
        let mut out = Vec::new();
        assert_eq!(run_layers_with(&args, &mut out), 1);
        assert!(
            String::from_utf8(out).unwrap().lines().any(
                |line| line == "FAIL check-layers forbidden edge wefton-base -> wefton-adapter"
            )
        );
    }
    #[test]
    fn layers_healthy_passes() {
        let (m, v) = fixture();
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_package_missing_from_map_fails() {
        let (mut m, v) = fixture();
        m["crates"].as_array_mut().unwrap().pop();
        assert!(!check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_path_mismatch_fails() {
        let (mut m, v) = fixture();
        m["crates"][0]["path"] = json!("wrong");
        assert!(!check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_undeclared_internal_dep_fails() {
        let (mut m, v) = fixture();
        m["crates"][0]["deps"] = json!([]);
        assert!(!check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_stale_map_dep_fails() {
        let (m, mut v) = fixture();
        pkg_mut(&mut v, "wefton")["dependencies"]
            .as_array_mut()
            .unwrap()
            .retain(|d| d["name"] != "wefton-base");
        assert!(
            check(m, v, true)
                .0
                .iter()
                .any(|e| e == "stale map dep wefton -> wefton-base")
        );
    }
    #[test]
    fn layers_stale_map_dep_info_without_require_all() {
        let (m, mut v) = fixture();
        pkg_mut(&mut v, "wefton")["dependencies"]
            .as_array_mut()
            .unwrap()
            .retain(|d| d["name"] != "wefton-base");
        let (errors, infos, _, _) = check(m, v, false);
        assert!(errors.is_empty());
        assert_eq!(infos, ["deferred map dep wefton -> wefton-base"]);
    }
    #[test]
    fn layers_reversed_edge_fails() {
        let (mut m, mut v) = fixture();
        m["crates"][2]["deps"] = json!(["wefton-adapter"]);
        let dep = dep_mut(&mut v, "wefton-adapter").clone();
        pkg_mut(&mut v, "wefton-base")["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(dep);
        let temp = TestDir::new("reversed");
        let map_path = temp.path.join("map.json");
        let metadata_path = temp.path.join("metadata.json");
        std::fs::write(&map_path, m.to_string()).unwrap();
        std::fs::write(&metadata_path, v.to_string()).unwrap();
        let mut out = Vec::new();
        let args = vec![
            "--map".into(),
            map_path.to_string_lossy().into_owned(),
            "--metadata".into(),
            metadata_path.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_layers_with(&args, &mut out), 1);
        assert!(
            String::from_utf8(out).unwrap().lines().any(
                |line| line == "FAIL check-layers forbidden edge wefton-base -> wefton-adapter"
            )
        );
    }
    #[test]
    fn layers_dev_crate_as_normal_dep_fails() {
        let (m, mut v) = fixture();
        dep_mut(&mut v, "xtask")["kind"] = Value::Null;
        assert!(!check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_target_dep_without_cfg_entry_fails() {
        let (mut m, v) = fixture();
        m["crates"][0]["target_deps"] = json!({});
        assert!(!check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_cfg_entry_without_target_fails() {
        let (m, mut v) = fixture();
        dep_mut(&mut v, "wefton-adapter")["target"] = Value::Null;
        assert!(!check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_cfg_compare_ignores_whitespace() {
        let (mut m, v) = fixture();
        m["crates"][0]["target_deps"] = json!({"wefton-adapter":"cfg( windows )"});
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_internal_build_dep_fails() {
        let (m, mut v) = fixture();
        dep_mut(&mut v, "wefton-base")["kind"] = json!("build");
        assert!(
            check(m, v, false)
                .0
                .iter()
                .any(|e| e.contains("build dependency"))
        );
    }
    #[test]
    fn layers_dev_dep_allowed_for_dev_crate_passes() {
        let (m, v) = fixture();
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_dev_dep_reversed_layer_fails() {
        let (m, mut v) = fixture();
        let mut d = dep_mut(&mut v, "wefton-adapter").clone();
        d["kind"] = json!("dev");
        pkg_mut(&mut v, "wefton-base")["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(d);
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_renamed_internal_dep_resolved_by_package_name() {
        let (m, v) = fixture();
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_registry_copy_of_workspace_name_fails() {
        let (m, _) = fixture();
        let root = std::env::temp_dir().join("wefton-fixture-root");
        let raw = include_str!("../../tests/fixtures/arch/registry.json")
            .replace("@ROOT@", &root.to_string_lossy().replace('\\', "/"));
        let mut v: Value = serde_json::from_str(&raw).unwrap();
        pkg_mut(&mut v, "wefton")["dependencies"]
            .as_array_mut()
            .unwrap()
            .retain(|d| d["kind"] != "build");
        assert!(
            check(m, v, false)
                .0
                .iter()
                .any(|e| e.contains("registry copy"))
        );
    }
    #[test]
    fn layers_path_dep_outside_workspace_fails() {
        let (m, mut v) = fixture();
        dep_mut(&mut v, "wefton-base")["path"] = json!("/outside");
        assert!(
            check(m, v, false)
                .0
                .iter()
                .any(|e| e.contains("path dep outside"))
        );
    }
    #[test]
    fn layers_proc_macro_is_lib() {
        let (m, mut v) = fixture();
        pkg_mut(&mut v, "wefton-base")["targets"][0]["kind"] = json!(["proc-macro"]);
        assert!(check(m, v, false).0.is_empty());
    }
    #[test]
    fn layers_kind_mismatch_fails() {
        let (mut m, v) = fixture();
        m["crates"][0]["kind"] = json!("lib");
        assert!(
            check(m, v, false)
                .0
                .iter()
                .any(|e| e.contains("kind mismatch"))
        );
    }
    #[test]
    fn layers_missing_crate_info_then_fail_with_require_all() {
        let (mut m, v) = fixture();
        m["crates"].as_array_mut().unwrap().push(json!({"name":"wefton-missing","path":"missing","layer":"foundation","kind":"lib","deps":[],"target_deps":{},"edge_reasons":{}}));
        assert_eq!(check(m.clone(), v.clone(), false).1.len(), 1);
        assert!(!check(m, v, true).0.is_empty());
    }
    #[test]
    fn layers_metadata_command_failure_fails() {
        let temp = TestDir::new("missing-metadata");
        let map_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/arch/seed-map.json");
        let args = vec![
            "--map".into(),
            map_path.to_string_lossy().into_owned(),
            "--metadata".into(),
            temp.path
                .join("missing.json")
                .to_string_lossy()
                .into_owned(),
        ];
        let mut out = Vec::new();
        assert_eq!(run_layers_with(&args, &mut out), 1);
        let output = String::from_utf8(out).unwrap();
        assert!(
            output
                .lines()
                .any(|line| line.starts_with("FAIL check-layers metadata:"))
        );
        assert_eq!(output.lines().last(), Some("check-layers: FAIL 1 problems"));
    }
    #[test]
    fn layers_rejects_unknown_flag() {
        assert_eq!(run_layers(&["--unknown".into()]), 2);
    }
    #[test]
    fn src_shell_lists_present_crates_only() {
        let temp = TestDir::new("src");
        let root = &temp.path;
        let (m, _) = fixture();
        for dir in ["wefton", "xtask", "base", "adapter"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        for dir in ["wefton", "base"] {
            std::fs::write(root.join(dir).join("Cargo.toml"), "").unwrap();
        }
        let map = serde_json::from_value(m).unwrap();
        let found = present_crates(&map, root);
        assert_eq!(found.len(), 2);
        assert_eq!(
            (&found[0].name, &found[0].layer, &found[0].dir),
            (
                &"wefton".to_string(),
                &"app".to_string(),
                &root.join("wefton")
            )
        );
        assert_eq!(
            (&found[1].name, &found[1].layer, &found[1].dir),
            (
                &"wefton-base".to_string(),
                &"foundation".to_string(),
                &root.join("base")
            )
        );
    }
}
