use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum JsonType {
    String,
    Boolean,
    Integer,
    Number,
    Object,
    Array,
    Null,
    Any,
}

impl JsonType {
    fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Boolean => "boolean",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Object => "object",
            Self::Array => "array",
            Self::Null => "null",
            Self::Any => "any",
        }
    }
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "string" => Self::String,
            "boolean" => Self::Boolean,
            "integer" => Self::Integer,
            "number" => Self::Number,
            "object" => Self::Object,
            "array" => Self::Array,
            "null" => Self::Null,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy)]
pub struct PathCheck {
    pub file: &'static str,
    pub path: &'static [&'static str],
    pub ty: JsonType,
    pub access: Access,
    pub values: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct ObjectCheck {
    pub file: &'static str,
    pub path: &'static [&'static str],
    pub discriminator: Option<(&'static str, &'static str)>,
    pub always_written: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct ProtocolContract {
    pub protocol_id: &'static str,
    pub paths: &'static [PathCheck],
    pub objects: &'static [ObjectCheck],
}

impl ProtocolContract {
    pub fn files(&self) -> Vec<&'static str> {
        let set: BTreeSet<&'static str> = self
            .paths
            .iter()
            .map(|check| check.file)
            .chain(self.objects.iter().map(|check| check.file))
            .collect();
        set.into_iter().collect()
    }

    pub fn canonical_text(&self) -> String {
        let mut lines = vec![format!("protocol {}", self.protocol_id)];
        for check in self.paths {
            lines.push(format!(
                "{} {}#{} {} [{}]",
                match check.access {
                    Access::Read => "read",
                    Access::Write => "write",
                },
                check.file,
                pointer(check.path),
                check.ty.name(),
                check.values.join(",")
            ));
        }
        for check in self.objects {
            lines.push(format!(
                "object {}#{} {} [{}]",
                check.file,
                pointer(check.path),
                check
                    .discriminator
                    .map(|(key, value)| format!("{key}={value}"))
                    .unwrap_or_default(),
                check.always_written.join(",")
            ));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatReport {
    pub compatible: bool,
    pub mismatches: Vec<String>,
    pub contract_digest: String,
}

fn pointer(path: &[&str]) -> String {
    if path.is_empty() {
        return String::new();
    }
    path.iter()
        .map(|segment| {
            if *segment == "[]" {
                "*".to_string()
            } else {
                segment.replace('~', "~0").replace('/', "~1")
            }
        })
        .fold(String::new(), |mut out, segment| {
            out.push('/');
            out.push_str(&segment);
            out
        })
}

const MAX_DEPTH: usize = 64;

fn deref<'a>(root: &'a Value, mut node: &'a Value) -> &'a Value {
    for _ in 0..MAX_DEPTH {
        let Some(reference) = node.get("$ref").and_then(Value::as_str) else {
            return node;
        };
        let name = reference
            .strip_prefix("#/definitions/")
            .or_else(|| reference.strip_prefix("#/$defs/"));
        let target = name.and_then(|name| {
            root.get("definitions")
                .and_then(|defs| defs.get(name))
                .or_else(|| root.get("$defs").and_then(|defs| defs.get(name)))
        });
        match target {
            Some(target) => node = target,
            None => return &Value::Null,
        }
    }
    &Value::Null
}

fn branches<'a>(root: &'a Value, node: &'a Value, depth: usize, out: &mut Vec<&'a Value>) {
    let node = deref(root, node);
    if depth > MAX_DEPTH {
        return;
    }
    let Some(map) = node.as_object() else {
        if node.as_bool() == Some(true) {
            out.push(node);
        }
        return;
    };
    let mut union = false;
    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(items) = map.get(key).and_then(Value::as_array) {
            union = true;
            for item in items {
                branches(root, item, depth + 1, out);
            }
        }
    }
    if !union
        || map.contains_key("properties")
        || map.contains_key("type")
        || map.contains_key("enum")
    {
        out.push(node);
    }
}

fn types_of(branch: &Value) -> BTreeSet<JsonType> {
    let mut found = BTreeSet::new();
    let Some(map) = branch.as_object() else {
        found.insert(JsonType::Any);
        return found;
    };
    match map.get("type") {
        Some(Value::String(name)) => found.extend(JsonType::from_name(name)),
        Some(Value::Array(names)) => found.extend(
            names
                .iter()
                .filter_map(Value::as_str)
                .filter_map(JsonType::from_name),
        ),
        _ => {
            let values: Vec<&Value> = match (map.get("enum"), map.get("const")) {
                (Some(Value::Array(values)), _) => values.iter().collect(),
                (_, Some(value)) => vec![value],
                _ => Vec::new(),
            };
            if values.is_empty() {
                found.insert(JsonType::Any);
            }
            for value in values {
                found.insert(match value {
                    Value::String(_) => JsonType::String,
                    Value::Bool(_) => JsonType::Boolean,
                    Value::Number(number) if number.is_i64() || number.is_u64() => {
                        JsonType::Integer
                    }
                    Value::Number(_) => JsonType::Number,
                    Value::Object(_) => JsonType::Object,
                    Value::Array(_) => JsonType::Array,
                    Value::Null => JsonType::Null,
                });
            }
        }
    }
    found
}

fn step<'a>(branch: &'a Value, segment: &str) -> Vec<&'a Value> {
    let Some(map) = branch.as_object() else {
        return if branch.as_bool() == Some(true) {
            vec![branch]
        } else {
            Vec::new()
        };
    };
    if segment == "[]" {
        return match map.get("items") {
            Some(Value::Array(items)) => items.iter().collect(),
            Some(items) => vec![items],
            None => Vec::new(),
        };
    }
    if let Some(found) = map
        .get("properties")
        .and_then(|properties| properties.get(segment))
    {
        return vec![found];
    }
    match map.get("additionalProperties") {
        Some(Value::Bool(true)) => vec![&Value::Bool(true)],
        Some(extra @ Value::Object(_)) => vec![extra],
        _ => Vec::new(),
    }
}

fn resolve<'a>(root: &'a Value, path: &[&str]) -> Vec<&'a Value> {
    let mut current = Vec::new();
    branches(root, root, 0, &mut current);
    for segment in path {
        let mut next = Vec::new();
        for branch in current {
            for node in step(branch, segment) {
                branches(root, node, 0, &mut next);
            }
        }
        current = next;
        if current.is_empty() {
            break;
        }
    }
    current
}

fn accepts_value(branch: &Value, value: &str) -> bool {
    let Some(map) = branch.as_object() else {
        return branch.as_bool() == Some(true);
    };
    if let Some(Value::Array(values)) = map.get("enum") {
        return values
            .iter()
            .any(|candidate| candidate.as_str() == Some(value));
    }
    if let Some(constant) = map.get("const") {
        return constant.as_str() == Some(value);
    }
    let types = types_of(branch);
    types.contains(&JsonType::String) || types.contains(&JsonType::Any)
}

fn compatible(expected: JsonType, found: &BTreeSet<JsonType>) -> bool {
    expected == JsonType::Any
        || found.contains(&JsonType::Any)
        || found.contains(&expected)
        || (expected == JsonType::Number && found.contains(&JsonType::Integer))
}

fn names(types: &BTreeSet<JsonType>) -> String {
    if types.is_empty() {
        return "missing".into();
    }
    types
        .iter()
        .map(|ty| ty.name())
        .collect::<Vec<_>>()
        .join("|")
}

pub fn check(contract: &ProtocolContract, file: &dyn Fn(&str) -> Option<Vec<u8>>) -> CompatReport {
    let mut mismatches = Vec::new();
    let mut resolved = Vec::new();
    let mut roots = std::collections::BTreeMap::new();
    for name in contract.files() {
        match file(name).and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) {
            Some(root) => {
                roots.insert(name, root);
            }
            None => mismatches.push(format!("{name}#: present vs missing")),
        }
    }
    for check in contract.paths {
        let Some(root) = roots.get(check.file) else {
            continue;
        };
        let nodes = resolve(root, check.path);
        let found: BTreeSet<JsonType> = nodes.iter().flat_map(|node| types_of(node)).collect();
        let at = format!("{}#{}", check.file, pointer(check.path));
        resolved.push(format!("{at}={}", names(&found)));
        if nodes.is_empty() || !compatible(check.ty, &found) {
            mismatches.push(format!("{at}: {} vs {}", check.ty.name(), names(&found)));
            continue;
        }
        for value in check.values {
            if !nodes.iter().any(|node| accepts_value(node, value)) {
                mismatches.push(format!("{at}: accepts \"{value}\" vs not accepted"));
            }
        }
    }
    for check in contract.objects {
        let Some(root) = roots.get(check.file) else {
            continue;
        };
        let at = format!("{}#{}", check.file, pointer(check.path));
        let candidates: Vec<&Value> = resolve(root, check.path)
            .into_iter()
            .filter(|node| node.get("properties").is_some() || node.get("required").is_some())
            .filter(|node| {
                check.discriminator.is_none_or(|(key, value)| {
                    node.get("properties")
                        .and_then(|properties| properties.get(key))
                        .is_some_and(|property| {
                            let mut alternatives = Vec::new();
                            branches(root, property, 0, &mut alternatives);
                            alternatives
                                .iter()
                                .any(|branch| accepts_value(branch, value))
                        })
                })
            })
            .collect();
        if candidates.is_empty() {
            mismatches.push(format!("{at}: object vs missing"));
            continue;
        }
        let unwritten = |node: &Value| -> Vec<String> {
            node.get("required")
                .and_then(Value::as_array)
                .map(|required| {
                    required
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|name| !check.always_written.contains(name))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let best = candidates
            .iter()
            .map(|node| unwritten(node))
            .min_by_key(Vec::len);
        if let Some(missing) = best
            && !missing.is_empty()
        {
            mismatches.push(format!(
                "{at}/required: [{}] vs [{}]",
                check.always_written.join(","),
                missing.join(",")
            ));
        }
        resolved.push(format!("{at}/required=ok"));
    }
    resolved.sort();
    let mut digest = Sha256::new();
    digest.update(contract.canonical_text().as_bytes());
    for line in &resolved {
        digest.update(b"\n");
        digest.update(line.as_bytes());
    }
    CompatReport {
        compatible: mismatches.is_empty(),
        mismatches,
        contract_digest: format!("sha256:{}", super::hex(&digest.finalize())),
    }
}
