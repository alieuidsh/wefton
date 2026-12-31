use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const MAX_ROLE_FILE_BYTES: usize = 8192;

/// The stand-in runtime id for end-to-end tests. The id string is inert;
/// only the gated role file below admits the runtime, so test builds only.
pub const TEST_STUB_RUNTIME_ID: &str = "test.stub";

pub(super) const ROLE_FILES: &[(&str, &str)] = &[
    (
        // Reviewer is advisory only: the assign and promote guards stamp
        // and refuse a community verdict, so this table need not refuse
        // the seat. Leader, dispatcher and integrator stay out.
        "community.acp",
        include_str!("../../../assets/runtimes/roles/community.acp.json"),
    ),
    (
        "github.copilot",
        include_str!("../../../assets/runtimes/roles/github.copilot.json"),
    ),
    (
        // Reviewer is allowed on Linux (write mode in a disposable review
        // copy under bubblewrap; no written terms-of-use prohibition or
        // missing capability). Stays Linux-only (Windows agy dispatch is not
        // in this release), write-only (antigravity --print runs in write
        // mode and antigravity.rs::open enforces RuntimeWriteAccess::Write,
        // so read-only roles researcher/dispatcher/integrator stay excluded),
        // and no leader role (a leader seat starts no runtime program).
        "google.agy",
        include_str!("../../../assets/runtimes/roles/google.agy.json"),
    ),
    (
        "meta.muse",
        include_str!("../../../assets/runtimes/roles/meta.muse.json"),
    ),
    (
        "openai.codex",
        include_str!("../../../assets/runtimes/roles/openai.codex.json"),
    ),
    (
        "pi.pi",
        include_str!("../../../assets/runtimes/roles/pi.pi.json"),
    ),
    (
        "xai.grok",
        include_str!("../../../assets/runtimes/roles/xai.grok.json"),
    ),
    // The stand-in runtime for end-to-end tests: worker and reviewer turns
    // through the real runner. Never in production builds.
    #[cfg(feature = "test-runtime")]
    ("test.stub", include_str!("../tests/data/test.stub.json")),
];

const KNOWN_ROLES: &[&str] = &[
    "leader",
    "worker",
    "engineer",
    "reviewer",
    "researcher",
    "dispatcher",
    "integrator",
];
const KNOWN_PLATFORMS: &[&str] = &["linux", "windows"];
const KNOWN_MODES: &[&str] = &["read", "write"];

#[derive(Clone, Debug, Default)]
pub struct RuntimeRoleTable {
    entries: BTreeMap<String, BTreeMap<String, PlatformRoles>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PlatformRoles {
    roles: BTreeSet<String>,
    write_modes: BTreeSet<String>,
}

fn invalid(field: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: "runtime role file is unconfirmed".into(),
        details: [
            (
                "reason".into(),
                JsonValue::String("runtime_role_file_unconfirmed".into()),
            ),
            ("field".into(), JsonValue::String(field.into())),
        ]
        .into_iter()
        .collect(),
    }
}

enum Dom {
    Object(Vec<(String, Dom)>),
    Array(Vec<Dom>),
    Str(String),
}

enum ParseFail {
    Syntax,
    Duplicate,
}

struct Parser<'a> {
    text: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }

    fn value(&mut self) -> Result<Dom, ParseFail> {
        self.whitespace();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Dom::Str(self.string().map_err(|_| ParseFail::Syntax)?)),
            _ => Err(ParseFail::Syntax),
        }
    }

    fn object(&mut self) -> Result<Dom, ParseFail> {
        self.pos += 1;
        let mut members = Vec::new();
        self.whitespace();
        if self.eat(b'}') {
            return Ok(Dom::Object(members));
        }
        loop {
            self.whitespace();
            if self.peek() != Some(b'"') {
                return Err(ParseFail::Syntax);
            }
            let key = self.string().map_err(|_| ParseFail::Syntax)?;
            if members.iter().any(|(seen, _)| *seen == key) {
                return Err(ParseFail::Duplicate);
            }
            self.whitespace();
            if !self.eat(b':') {
                return Err(ParseFail::Syntax);
            }
            let item = self.value()?;
            members.push((key, item));
            self.whitespace();
            if self.eat(b'}') {
                return Ok(Dom::Object(members));
            }
            if !self.eat(b',') {
                return Err(ParseFail::Syntax);
            }
        }
    }

    fn array(&mut self) -> Result<Dom, ParseFail> {
        self.pos += 1;
        let mut items = Vec::new();
        self.whitespace();
        if self.eat(b']') {
            return Ok(Dom::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.whitespace();
            if self.eat(b']') {
                return Ok(Dom::Array(items));
            }
            if !self.eat(b',') {
                return Err(ParseFail::Syntax);
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ()> {
        let mut unit: u32 = 0;
        for _ in 0..4 {
            let digit = self.peek().ok_or(())?;
            let value = match digit {
                b'0'..=b'9' => (digit - b'0') as u32,
                b'a'..=b'f' => (digit - b'a' + 10) as u32,
                b'A'..=b'F' => (digit - b'A' + 10) as u32,
                _ => return Err(()),
            };
            unit = unit * 16 + value;
            self.pos += 1;
        }
        Ok(unit)
    }

    fn push_escape(&mut self, out: &mut String) -> Result<(), ()> {
        let code = self.peek().ok_or(())?;
        self.pos += 1;
        match code {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{0008}'),
            b'f' => out.push('\u{000C}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let high = self.hex4()?;
                let point = if (0xD800..0xDC00).contains(&high) {
                    if self.peek() == Some(b'\\') {
                        self.pos += 1;
                        if self.peek() == Some(b'u') {
                            self.pos += 1;
                            let low = self.hex4()?;
                            if !(0xDC00..0xE000).contains(&low) {
                                return Err(());
                            }
                            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                        } else {
                            return Err(());
                        }
                    } else {
                        return Err(());
                    }
                } else if (0xDC00..0xE000).contains(&high) {
                    return Err(());
                } else {
                    high
                };
                out.push(char::from_u32(point).ok_or(())?);
            }
            _ => return Err(()),
        }
        Ok(())
    }

    fn string(&mut self) -> Result<String, ()> {
        self.pos += 1;
        let mut out = String::new();
        let mut chunk_start = self.pos;
        loop {
            let byte = self.peek().ok_or(())?;
            if byte == b'"' {
                out.push_str(
                    std::str::from_utf8(&self.text[chunk_start..self.pos]).map_err(|_| ())?,
                );
                self.pos += 1;
                return Ok(out);
            }
            if byte == b'\\' {
                out.push_str(
                    std::str::from_utf8(&self.text[chunk_start..self.pos]).map_err(|_| ())?,
                );
                self.pos += 1;
                self.push_escape(&mut out)?;
                chunk_start = self.pos;
                continue;
            }
            if byte < 0x20 {
                return Err(());
            }
            self.pos += 1;
        }
    }
}

fn parse_document(text: &str) -> Result<Dom, ParseFail> {
    let mut parser = Parser::new(text);
    let value = parser.value()?;
    parser.whitespace();
    if parser.peek().is_some() {
        return Err(ParseFail::Syntax);
    }
    Ok(value)
}

fn object_members(value: &Dom) -> Option<&Vec<(String, Dom)>> {
    match value {
        Dom::Object(members) => Some(members),
        _ => None,
    }
}

fn member<'a>(members: &'a [(String, Dom)], key: &str) -> Option<&'a Dom> {
    members
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn string_list(value: &Dom) -> Option<Vec<&str>> {
    match value {
        Dom::Array(items) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Dom::Str(text) => out.push(text.as_str()),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn parse_role_file(
    expected_runtime: &str,
    text: &str,
) -> Result<(String, BTreeMap<String, PlatformRoles>), WeftonError> {
    if text.len() > MAX_ROLE_FILE_BYTES {
        return Err(invalid("size"));
    }
    let root = parse_document(text).map_err(|fail| match fail {
        ParseFail::Syntax => invalid("json"),
        ParseFail::Duplicate => invalid("duplicate"),
    })?;
    let root = object_members(&root).ok_or_else(|| invalid("shape"))?;
    if root.len() != 2
        || member(root, "runtime_id").is_none()
        || member(root, "platforms").is_none()
    {
        return Err(invalid("shape"));
    }
    let runtime_id = match member(root, "runtime_id") {
        Some(Dom::Str(id)) => id.as_str(),
        _ => return Err(invalid("runtime_id")),
    };
    if runtime_id.is_empty() || runtime_id != expected_runtime {
        return Err(invalid("runtime_id"));
    }
    let platforms = match member(root, "platforms") {
        Some(Dom::Object(entries)) => entries,
        _ => return Err(invalid("platforms")),
    };
    if platforms.is_empty() || platforms.len() > KNOWN_PLATFORMS.len() {
        return Err(invalid("platforms"));
    }
    let mut table = BTreeMap::new();
    for (os, entry) in platforms {
        if !KNOWN_PLATFORMS.contains(&os.as_str()) {
            return Err(invalid("platforms"));
        }
        let row = object_members(entry).ok_or_else(|| invalid("platforms"))?;
        if row.len() != 2 || member(row, "roles").is_none() || member(row, "write_modes").is_none()
        {
            return Err(invalid("shape"));
        }
        let roles = member(row, "roles")
            .and_then(string_list)
            .ok_or_else(|| invalid("roles"))?;
        if roles.is_empty() || roles.len() > KNOWN_ROLES.len() {
            return Err(invalid("roles"));
        }
        let mut role_set = BTreeSet::new();
        for role in roles {
            if !KNOWN_ROLES.contains(&role) || !role_set.insert(role.to_owned()) {
                return Err(invalid("roles"));
            }
        }
        let modes = member(row, "write_modes")
            .and_then(string_list)
            .ok_or_else(|| invalid("write_modes"))?;
        if modes.is_empty() || modes.len() > KNOWN_MODES.len() {
            return Err(invalid("write_modes"));
        }
        let mut mode_set = BTreeSet::new();
        for mode in modes {
            if !KNOWN_MODES.contains(&mode) || !mode_set.insert(mode.to_owned()) {
                return Err(invalid("write_modes"));
            }
        }
        if table
            .insert(
                os.clone(),
                PlatformRoles {
                    roles: role_set,
                    write_modes: mode_set,
                },
            )
            .is_some()
        {
            return Err(invalid("platforms"));
        }
    }
    Ok((runtime_id.to_owned(), table))
}

impl RuntimeRoleTable {
    /// The role files built into the program, parsed once per process: every
    /// start prediction and turn preflight asks, several times each.
    pub fn shipped() -> &'static Self {
        static SHIPPED: std::sync::LazyLock<RuntimeRoleTable> = std::sync::LazyLock::new(|| {
            RuntimeRoleTable::from_json_files(ROLE_FILES)
                .expect("shipped runtime role files are valid")
        });
        &SHIPPED
    }

    pub fn from_json_files(files: &[(&str, &str)]) -> Result<Self, WeftonError> {
        let mut entries = BTreeMap::new();
        for (expected, text) in files {
            let (runtime_id, platforms) = parse_role_file(expected, text)?;
            if entries.insert(runtime_id, platforms).is_some() {
                return Err(invalid("runtime_id"));
            }
        }
        Ok(Self { entries })
    }

    pub fn allows(&self, runtime_id: &str, os: &str, role: &str, write_mode: &str) -> bool {
        self.entries
            .get(if runtime_id.starts_with("unverified.") {
                "community.acp"
            } else {
                runtime_id
            })
            .and_then(|platforms| platforms.get(os))
            .is_some_and(|entry| {
                entry.roles.contains(role) && entry.write_modes.contains(write_mode)
            })
    }

    /// Whether any role file speaks for this runtime.
    pub fn has_role_file(&self, runtime_id: &str) -> bool {
        runtime_id.starts_with("unverified.") || self.entries.contains_key(runtime_id)
    }

    /// Runtime ids whose file takes `role` on `os` in `mode`, sorted.
    /// Refusal messages name them ("which runtime can take the role").
    pub fn takers(&self, os: &str, role: &str, mode: &str) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(_, platforms)| {
                platforms.get(os).is_some_and(|entry| {
                    entry.roles.contains(role) && entry.write_modes.contains(mode)
                })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Runtime ids with a role file, sorted.
    pub fn runtime_ids(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{"runtime_id":"test.fixture","platforms":{"linux":{"roles":["worker"],"write_modes":["write"]}}}"#;

    #[test]
    fn shipped_roles_match_main_plus_supported_integrators() {
        // Pin the merge-base files so this also works on hosts without Git refs.
        let baseline = [
            (
                "google.agy",
                r#"{"platforms":{"linux":{"roles":["reviewer","worker"],"write_modes":["write"]}},"runtime_id":"google.agy"}"#,
            ),
            (
                "meta.muse",
                r#"{"platforms":{"linux":{"roles":["dispatcher","engineer","reviewer","worker"],"write_modes":["read","write"]},"windows":{"roles":["reviewer"],"write_modes":["write"]}},"runtime_id":"meta.muse"}"#,
            ),
            (
                "openai.codex",
                r#"{"platforms":{"linux":{"roles":["dispatcher","engineer","leader","researcher","reviewer","worker"],"write_modes":["read","write"]},"windows":{"roles":["dispatcher","engineer","leader","researcher","reviewer","worker"],"write_modes":["read","write"]}},"runtime_id":"openai.codex"}"#,
            ),
        ];
        let mut expected = RuntimeRoleTable::from_json_files(&baseline).unwrap();
        for (runtime, platform) in [
            ("openai.codex", "linux"),
            ("openai.codex", "windows"),
            ("meta.muse", "linux"),
        ] {
            let row = expected
                .entries
                .get_mut(runtime)
                .unwrap()
                .get_mut(platform)
                .unwrap();
            assert!(row.roles.insert("integrator".into()));
        }
        assert!(ROLE_FILES.len() >= baseline.len());
        // Integrator seats are granted deliberately, one runtime at a
        // time: codex and muse from the baseline above, grok and copilot
        // on Linux (F208 F209). Any other runtime added since has none.
        for (runtime, platforms) in &RuntimeRoleTable::shipped().entries {
            match expected.entries.get(runtime) {
                Some(pinned) => assert_eq!(platforms, pinned, "{runtime}"),
                None => {
                    let integrator_platforms: Vec<_> = platforms
                        .iter()
                        .filter(|(_, row)| row.roles.contains("integrator"))
                        .map(|(platform, _)| platform.as_str())
                        .collect();
                    let granted = matches!(runtime.as_str(), "xai.grok" | "github.copilot")
                        && integrator_platforms == ["linux"];
                    assert!(
                        integrator_platforms.is_empty() || granted,
                        "{runtime}: {integrator_platforms:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn shipped_reproduces_today_exactly() {
        let table = RuntimeRoleTable::shipped();
        for os in ["linux", "windows"] {
            for role in KNOWN_ROLES {
                for mode in KNOWN_MODES {
                    assert!(
                        table.allows("openai.codex", os, role, mode),
                        "codex {os} {role} {mode}"
                    );
                }
            }
        }
        assert!(table.allows("meta.muse", "windows", "reviewer", "write"));
        assert!(!table.allows("meta.muse", "windows", "reviewer", "read"));
        assert!(!table.allows("meta.muse", "windows", "worker", "write"));
        for role in ["engineer", "reviewer", "worker"] {
            for mode in KNOWN_MODES {
                assert!(
                    table.allows("meta.muse", "linux", role, mode),
                    "muse linux {role} {mode}"
                );
            }
        }
        // Muse takes dispatchers on Linux (a user with Muse alone must
        // be able to use wefton); leaders and researchers stay refused.
        for mode in KNOWN_MODES {
            assert!(
                table.allows("meta.muse", "linux", "dispatcher", mode),
                "muse linux dispatcher {mode}"
            );
        }
        for role in ["leader", "researcher"] {
            assert!(!table.allows("meta.muse", "linux", role, "write"));
        }
        for role in ["reviewer", "worker"] {
            for mode in KNOWN_MODES {
                assert!(
                    table.allows("pi.pi", "linux", role, mode),
                    "pi linux {role} {mode}"
                );
            }
        }
        for role in ["leader", "dispatcher", "researcher", "engineer"] {
            assert!(!table.allows("pi.pi", "linux", role, "write"));
        }
        assert!(!table.allows("pi.pi", "windows", "worker", "write"));
        for runtime in ["cursor.cursor", "test.fixture", ""] {
            assert!(!table.allows(runtime, "linux", "worker", "write"));
            assert!(!table.allows(runtime, "windows", "reviewer", "write"));
        }
        // Grok and Copilot ACP serve on Linux (Windows login is
        // hands-on-host, so no Windows roles are granted).
        assert!(table.allows("xai.grok", "linux", "worker", "write"));
        assert!(table.allows("github.copilot", "linux", "worker", "write"));
        assert!(!table.allows("github.copilot", "windows", "reviewer", "write"));
        assert!(!table.allows("xai.grok", "windows", "worker", "write"));
        // agy serves both worker and reviewer on Linux in write mode;
        // read mode and Windows stay excluded.
        assert!(table.allows("google.agy", "linux", "worker", "write"));
        assert!(table.allows("google.agy", "linux", "reviewer", "write"));
        assert!(!table.allows("google.agy", "linux", "reviewer", "read"));
        assert!(!table.allows("google.agy", "windows", "reviewer", "write"));
    }

    #[test]
    fn fixture_parses_and_unknown_runtime_refuses() {
        let table = RuntimeRoleTable::from_json_files(&[("test.fixture", FIXTURE)]).unwrap();
        assert!(table.allows("test.fixture", "linux", "worker", "write"));
        assert!(!table.allows("test.fixture", "linux", "worker", "read"));
        assert!(!table.allows("test.fixture", "windows", "worker", "write"));
        assert!(!table.allows("other.runtime", "linux", "worker", "write"));
    }

    #[test]
    fn strict_schema_refuses_unknown_fields_and_values() {
        let cases = [
            (
                "top-level field",
                r#"{"runtime_id":"t","platforms":{},"extra":[]}"#,
                "shape",
            ),
            (
                "platform entry field",
                r#"{"runtime_id":"t","platforms":{"linux":{"roles":["worker"],"write_modes":["write"],"extra":[]}}}"#,
                "shape",
            ),
            (
                "unknown platform",
                r#"{"runtime_id":"t","platforms":{"macos":{"roles":["worker"],"write_modes":["write"]}}}"#,
                "platforms",
            ),
            (
                "unknown role",
                r#"{"runtime_id":"t","platforms":{"linux":{"roles":["owner"],"write_modes":["write"]}}}"#,
                "roles",
            ),
            (
                "unknown mode",
                r#"{"runtime_id":"t","platforms":{"linux":{"roles":["worker"],"write_modes":["admin"]}}}"#,
                "write_modes",
            ),
            (
                "duplicate role",
                r#"{"runtime_id":"t","platforms":{"linux":{"roles":["worker","worker"],"write_modes":["write"]}}}"#,
                "roles",
            ),
            (
                "empty roles",
                r#"{"runtime_id":"t","platforms":{"linux":{"roles":[],"write_modes":["write"]}}}"#,
                "roles",
            ),
            (
                "runtime mismatch",
                r#"{"runtime_id":"other","platforms":{"linux":{"roles":["worker"],"write_modes":["write"]}}}"#,
                "runtime_id",
            ),
            ("not json", "not json", "json"),
            (
                "number rejected",
                r#"{"runtime_id":1,"platforms":{}}"#,
                "json",
            ),
            ("not object", "[]", "shape"),
            ("trailing data", r#"{"a":1} {"b":2}"#, "json"),
            ("empty text", "", "json"),
        ];
        for (name, text, field) in cases {
            let error = RuntimeRoleTable::from_json_files(&[("t", text)]).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_role_file_unconfirmed".into())),
                "{name}"
            );
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String(field.into())),
                "{name}"
            );
        }
    }

    #[test]
    fn duplicate_json_keys_refuse_at_every_level() {
        let top = r#"{"runtime_id":"t","platforms":{"linux":{"roles":["worker"],"write_modes":["write"]}},"platforms":{}}"#;
        let platform = r#"{"runtime_id":"t","platforms":{"linux":{"roles":["worker"],"write_modes":["write"],"roles":["worker"]}}}"#;
        let os = r#"{"runtime_id":"t","platforms":{"linux":{"roles":["worker"],"write_modes":["write"]},"linux":{"roles":["worker"],"write_modes":["write"]}}}"#;
        for (name, text) in [("top", top), ("platform", platform), ("os", os)] {
            let error = RuntimeRoleTable::from_json_files(&[("t", text)]).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("runtime_role_file_unconfirmed".into())),
                "{name}"
            );
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String("duplicate".into())),
                "{name}"
            );
        }
    }

    #[test]
    fn community_acp_may_review_advisory() {
        // A third-party program reviews, but never gates. Gating
        // stays refused by the assign and promote guards (advisory stamp,
        // community tier), not by this table.
        let table = RuntimeRoleTable::shipped();
        assert!(table.allows("community.acp", "linux", "reviewer", "write"));
        assert!(table.allows("unverified.demo", "linux", "reviewer", "write"));
        for role in ["leader", "dispatcher", "integrator"] {
            assert!(!table.allows("community.acp", "linux", role, "write"));
        }
        assert!(!table.allows("community.acp", "windows", "reviewer", "write"));
        // The same rule through the spawn and turn-start gate.
        assert!(crate::launch_answer::check_role("unverified.demo", "reviewer", "linux").is_ok());
        assert!(
            crate::launch_answer::check_role("unverified.demo", "dispatcher", "linux").is_err()
        );
    }

    #[test]
    fn grok_dispatches_and_integrates_copilot_integrates() {
        // The refusal was our caution, not a missing ability
        // of the programs. Grok takes dispatcher and integrator seats,
        // Copilot the integrator seat, all on Linux only.
        let table = RuntimeRoleTable::shipped();
        for role in ["dispatcher", "integrator"] {
            assert!(table.allows("xai.grok", "linux", role, "read"));
            assert!(crate::launch_answer::check_role("xai.grok", role, "linux").is_ok());
        }
        assert!(table.allows("github.copilot", "linux", "integrator", "read"));
        assert!(crate::launch_answer::check_role("github.copilot", "integrator", "linux").is_ok());
        // Grok leads nothing; copilot's dispatcher and leader seats
        // predate this change. Windows stays shut for both.
        assert!(!table.allows("xai.grok", "linux", "leader", "read"));
        assert!(table.allows("github.copilot", "linux", "dispatcher", "read"));
        assert!(table.allows("github.copilot", "linux", "leader", "read"));
        assert!(!table.allows("xai.grok", "windows", "dispatcher", "read"));
        assert!(!table.allows("github.copilot", "windows", "integrator", "read"));
    }

    #[test]
    fn size_bound_accepts_at_cap_and_refuses_over() {
        let mut padded = FIXTURE.to_owned();
        while padded.len() < MAX_ROLE_FILE_BYTES {
            padded.push(' ');
        }
        assert_eq!(padded.len(), MAX_ROLE_FILE_BYTES);
        assert!(
            RuntimeRoleTable::from_json_files(&[("test.fixture", &padded)]).is_ok(),
            "exactly at the cap must parse"
        );
        padded.push(' ');
        let error = RuntimeRoleTable::from_json_files(&[("test.fixture", &padded)]).unwrap_err();
        assert_eq!(
            error.details.get("field"),
            Some(&JsonValue::String("size".into()))
        );
    }
}
