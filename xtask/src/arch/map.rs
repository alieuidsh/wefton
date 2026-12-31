use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;

const TABLE: &[(&str, &[&str])] = &[
    ("foundation", &[]),
    ("contracts", &["foundation"]),
    ("ports", &["foundation", "contracts"]),
    ("domain", &["foundation", "contracts", "ports", "domain"]),
    (
        "orchestration",
        &[
            "foundation",
            "contracts",
            "ports",
            "domain",
            "orchestration",
        ],
    ),
    ("adapter", &["foundation", "contracts", "ports", "adapter"]),
    (
        "app",
        &[
            "foundation",
            "contracts",
            "ports",
            "domain",
            "orchestration",
            "adapter",
        ],
    ),
    (
        "dev",
        &[
            "foundation",
            "contracts",
            "ports",
            "domain",
            "orchestration",
            "adapter",
            "app",
            "dev",
        ],
    ),
];

#[derive(Deserialize)]
pub(super) struct Map {
    pub schema: String,
    pub layers: Vec<Layer>,
    pub crates: Vec<Crate>,
}
#[derive(Deserialize)]
pub(super) struct Layer {
    name: String,
    may_depend_on: Vec<String>,
}
#[derive(Deserialize)]
pub(super) struct Crate {
    pub name: String,
    pub path: String,
    pub layer: String,
    pub kind: String,
    pub deps: Vec<String>,
    pub target_deps: HashMap<String, String>,
    pub edge_reasons: HashMap<String, String>,
}

pub(super) fn allowed(from: &str, to: &str) -> bool {
    TABLE
        .iter()
        .any(|(name, deps)| *name == from && deps.contains(&to))
}

pub(super) fn load(path: &Path) -> Result<Map, Vec<String>> {
    let text = std::fs::read_to_string(path).map_err(|e| vec![format!("cannot read map: {e}")])?;
    let map: Map = serde_json::from_str(&text).map_err(|e| vec![format!("invalid map: {e}")])?;
    let errors = validate(&map);
    if errors.is_empty() {
        Ok(map)
    } else {
        Err(errors)
    }
}

fn valid_name(name: &str) -> bool {
    let mut parts = name.split('-');
    parts.next() == Some("wefton")
        && parts.all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn visit<'a>(
    name: &'a str,
    by_name: &HashMap<&'a str, &'a Crate>,
    state: &mut HashMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
    errors: &mut Vec<String>,
) {
    state.insert(name, 1);
    stack.push(name);
    if let Some(item) = by_name.get(name) {
        for dep in &item.deps {
            let Some((&next, _)) = by_name.get_key_value(dep.as_str()) else {
                continue;
            };
            match state.get(next).copied().unwrap_or(0) {
                0 => visit(next, by_name, state, stack, errors),
                1 => {
                    if let Some(start) = stack.iter().position(|n| *n == next) {
                        let mut cycle = stack[start..].to_vec();
                        cycle.push(next);
                        errors.push(format!("dependency cycle {}", cycle.join(" -> ")));
                    }
                }
                _ => {}
            }
        }
    }
    stack.pop();
    state.insert(name, 2);
}

pub(super) fn validate(map: &Map) -> Vec<String> {
    let mut errors = Vec::new();
    if map.schema != "wefton-crate-map/1" {
        errors.push("wrong schema".into());
    }
    if map.layers.len() != TABLE.len()
        || TABLE.iter().any(|(name, expected)| {
            let matching: Vec<_> = map.layers.iter().filter(|l| l.name == *name).collect();
            matching.len() != 1
                || matching[0].may_depend_on.len() != expected.len()
                || expected
                    .iter()
                    .any(|x| !matching[0].may_depend_on.iter().any(|v| v == x))
        })
    {
        errors.push("layer table differs from fixed table".into());
    }
    let mut names = HashSet::new();
    let mut paths = HashSet::new();
    for c in &map.crates {
        if !names.insert(c.name.as_str()) {
            errors.push(format!("duplicate crate {}", c.name));
        }
        if !paths.insert(c.path.as_str()) {
            errors.push(format!("duplicate path {}", c.path));
        }
        if !(valid_name(&c.name)
            || c.name == "xtask" && c.path == "xtask" && c.layer == "dev" && c.kind == "bin")
        {
            errors.push(format!("invalid crate {}", c.name));
        }
        if !TABLE.iter().any(|(name, _)| *name == c.layer) {
            errors.push(format!("unknown layer {}", c.layer));
        }
        if c.kind != "lib" && c.kind != "bin" {
            errors.push(format!("invalid kind {}", c.name));
        }
        if c.path.as_bytes().get(1) == Some(&b':')
            || c.path.contains('\\')
            || c.path
                .split('/')
                .any(|p| p.is_empty() || p == "." || p == "..")
            || Path::new(&c.path).is_absolute()
        {
            errors.push(format!("invalid path {}", c.path));
        }
        for key in c.target_deps.keys().chain(c.edge_reasons.keys()) {
            if !c.deps.contains(key) {
                errors.push(format!("{} has undeclared key {}", c.name, key));
            }
        }
    }
    let by_name: HashMap<_, _> = map.crates.iter().map(|c| (c.name.as_str(), c)).collect();
    for c in &map.crates {
        for dep in &c.deps {
            if let Some(target) = by_name.get(dep.as_str()) {
                if !allowed(&c.layer, &target.layer)
                    && !(c.name == "wefton-feature-ports" && dep == "wefton-state-ports")
                    && !(c.name == "wefton-review" && dep == "wefton-code-index")
                {
                    errors.push(format!("forbidden edge {} -> {}", c.name, dep));
                }
                if c.layer == target.layer
                    && ["domain", "orchestration", "adapter", "dev"].contains(&c.layer.as_str())
                    && c.edge_reasons.get(dep).is_none_or(|r| r.trim().is_empty())
                {
                    errors.push(format!("missing edge reason {} -> {}", c.name, dep));
                }
            } else {
                errors.push(format!("unknown dependency {} -> {}", c.name, dep));
            }
        }
    }
    let mut state = HashMap::new();
    let mut stack = Vec::new();
    for name in by_name.keys() {
        if !state.contains_key(name) {
            visit(name, &by_name, &mut state, &mut stack, &mut errors);
        }
    }
    let bins: Vec<_> = map
        .crates
        .iter()
        .filter(|c| c.kind == "bin" && c.layer != "dev")
        .collect();
    if bins.len() != 1 || bins[0].name != "wefton" || bins[0].layer != "app" {
        errors.push("expected exactly one shipped bin: wefton in app".into());
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn seed() -> Value {
        serde_json::from_str(include_str!("../../tests/fixtures/arch/seed-map.json")).unwrap()
    }
    fn errors(v: Value) -> Vec<String> {
        validate(&serde_json::from_value(v).unwrap())
    }
    fn add(v: &mut Value, name: &str, layer: &str, deps: &[&str]) {
        v["crates"].as_array_mut().unwrap().push(json!({"name": name, "path": format!("crates/{name}"), "layer": layer, "kind":"lib", "deps": deps, "target_deps":{}, "edge_reasons":{}}));
    }
    fn assert_fail_line(value: Value, label: &str, expected: &str) {
        use std::io::Write as _;
        let path =
            std::env::temp_dir().join(format!("wefton-map-{label}-{}.json", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        write!(file, "{value}").unwrap();
        drop(file);
        let args = vec!["--map".to_string(), path.to_string_lossy().into_owned()];
        let mut output = Vec::new();
        let code = super::super::run_layers_with(&args, &mut output);
        std::fs::remove_file(path).unwrap();
        assert_eq!(code, 1);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!("{expected}\ncheck-layers: FAIL 1 problems\n")
        );
    }
    #[test]
    fn map_seed_is_valid() {
        assert!(errors(seed()).is_empty());
    }
    #[test]
    fn map_extra_top_level_keys_ignored() {
        let mut v = seed();
        v["other"] = json!(true);
        assert!(errors(v).is_empty());
    }
    #[test]
    fn map_wrong_schema_fails() {
        let mut v = seed();
        v["schema"] = json!("wrong");
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_layer_table_changed_fails() {
        let mut v = seed();
        v["layers"][0]["may_depend_on"] = json!(["app"]);
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_unknown_layer_fails() {
        let mut v = seed();
        add(&mut v, "wefton-extra", "domian", &[]);
        assert_fail_line(v, "layer", "FAIL check-layers unknown layer domian");
    }
    #[test]
    fn map_bad_kind_fails() {
        let mut v = seed();
        add(&mut v, "wefton-extra", "foundation", &[]);
        v["crates"][2]["kind"] = json!("other");
        assert_fail_line(v, "kind", "FAIL check-layers invalid kind wefton-extra");
    }
    #[test]
    fn map_bad_path_fails() {
        for p in ["../bad", "/absolute", "bad\\path", "trailing/"] {
            let mut v = seed();
            v["crates"][0]["path"] = json!(p);
            assert!(!errors(v).is_empty(), "{p}");
        }
    }
    #[test]
    fn map_bad_crate_name_fails() {
        let mut v = seed();
        add(&mut v, "foo", "foundation", &[]);
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_xtask_exception_enforced() {
        let mut v = seed();
        v["crates"][1]["layer"] = json!("app");
        assert!(errors(v).iter().any(|e| e == "invalid crate xtask"));
    }
    #[test]
    fn map_xtask_kind_enforced() {
        let mut v = seed();
        v["crates"][1]["kind"] = json!("lib");
        assert!(errors(v).iter().any(|e| e == "invalid crate xtask"));
    }
    #[test]
    fn map_unknown_dep_fails() {
        let mut v = seed();
        v["crates"][0]["deps"] = json!(["missing"]);
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_target_dep_key_not_in_deps_fails() {
        let mut v = seed();
        v["crates"][0]["target_deps"] = json!({"xtask":"cfg(windows)"});
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_reversed_layer_edge_fails() {
        let mut v = seed();
        add(&mut v, "wefton-base", "foundation", &["wefton-domain"]);
        add(&mut v, "wefton-domain", "domain", &[]);
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn held_project_lock_port_is_the_only_ports_exception() {
        let mut v = seed();
        add(
            &mut v,
            "wefton-feature-ports",
            "ports",
            &["wefton-state-ports"],
        );
        add(&mut v, "wefton-state-ports", "ports", &[]);
        assert!(errors(v.clone()).is_empty());
        v["crates"][2]["name"] = json!("wefton-other-ports");
        assert!(errors(v).iter().any(|e| e.contains("forbidden edge")));
    }
    #[test]
    fn map_same_layer_edge_without_reason_fails() {
        let mut v = seed();
        add(&mut v, "wefton-a", "domain", &["wefton-b"]);
        add(&mut v, "wefton-b", "domain", &[]);
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_same_layer_edge_with_reason_passes() {
        let mut v = seed();
        add(&mut v, "wefton-a", "domain", &["wefton-b"]);
        add(&mut v, "wefton-b", "domain", &[]);
        v["crates"][2]["edge_reasons"] = json!({"wefton-b":"needed"});
        assert!(errors(v).is_empty());
    }
    #[test]
    fn map_cycle_fails() {
        let mut v = seed();
        add(&mut v, "wefton-a", "domain", &["wefton-b"]);
        add(&mut v, "wefton-b", "domain", &["wefton-a"]);
        v["crates"][2]["edge_reasons"] = json!({"wefton-b":"needed"});
        v["crates"][3]["edge_reasons"] = json!({"wefton-a":"needed"});
        assert!(
            errors(v)
                .iter()
                .any(|e| e.contains("cycle") && e.contains("wefton-a") && e.contains("wefton-b"))
        );
    }
    #[test]
    fn map_second_shipped_bin_fails() {
        let mut v = seed();
        add(&mut v, "wefton-a", "app", &[]);
        v["crates"][2]["kind"] = json!("bin");
        assert!(!errors(v).is_empty());
    }
    #[test]
    fn map_bin_not_named_wefton_fails() {
        let mut v = seed();
        v["crates"][0]["name"] = json!("wefton-other");
        assert!(!errors(v).is_empty());
    }
}
