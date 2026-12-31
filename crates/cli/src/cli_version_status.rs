use std::collections::BTreeMap;
use std::path::Path;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

const VERSION_ONLY_NOTE: &str = "version only (not a git checkout, no archive info)";
const BUILD_INFO_FILE: &str = "build-info.txt";
const GIT_PROBE_DEADLINE_MS: u64 = 5000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitIdentity {
    pub describe: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceArchive {
    pub commit: String,
    pub tag: Option<String>,
    pub date: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionInfo {
    pub version: String,
    pub git: Option<crate::cli_version_status::GitIdentity>,
    pub source_archive: Option<crate::cli_version_status::SourceArchive>,
    pub note: Option<String>,
    /// The built-in browser engine's name when this binary has it linked
    /// in, `None` when it was built without the browser. The `wefton`
    /// binary sets this from its engine declaration; a build without the
    /// engine says so in its version output instead of staying silent.
    pub browser: Option<String>,
    /// The sequence of the signed runtime list this binary embeds, `None`
    /// when it embeds none. The release packaging compares the whole
    /// `version --json` answer, including this, against the envelope in
    /// the tree the binary was built from.
    pub list_sequence: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusCounts {
    pub data_dir: std::path::PathBuf,
    pub projects: usize,
    pub plugins: usize,
    pub active_worktrees: usize,
}

pub fn probe_git(
    root: &std::path::Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<
    Option<crate::cli_version_status::GitIdentity>,
    wefton_foundation::core_error::WeftonError,
> {
    let Some(toplevel) = git_answer(
        root,
        whose,
        process,
        "rev-parse",
        &["rev-parse", "--show-toplevel"],
    )?
    else {
        return Ok(None);
    };
    let root_text = root.to_string_lossy();
    if normalize_path(&toplevel) != normalize_path(&root_text) {
        return Ok(None);
    }
    let Some(describe) = git_answer(
        root,
        whose,
        process,
        "describe",
        &["describe", "--tags", "--always", "--dirty"],
    )?
    else {
        return Ok(None);
    };
    let Some(commit) = git_answer(
        root,
        whose,
        process,
        "rev-parse",
        &["rev-parse", "--short", "HEAD"],
    )?
    else {
        return Ok(None);
    };
    Ok(Some(crate::cli_version_status::GitIdentity {
        describe,
        commit,
    }))
}

pub fn probe_archive(
    files: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
) -> Result<
    Option<crate::cli_version_status::SourceArchive>,
    wefton_foundation::core_error::WeftonError,
> {
    let Ok(bytes) = files.read(Path::new(BUILD_INFO_FILE)) else {
        return Ok(None);
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    Ok(parse_build_info(text.trim()))
}

pub fn version(
    argv: &[String],
    package_version: &str,
    root: &std::path::Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    files: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<crate::cli_version_status::VersionInfo, wefton_foundation::core_error::WeftonError> {
    check_version_args(argv)?;
    let version = package_version.to_string();
    if let Some(git) = probe_git(root, whose, process)? {
        return Ok(crate::cli_version_status::VersionInfo {
            version,
            git: Some(git),
            source_archive: None,
            note: None,
            browser: None,
            list_sequence: None,
        });
    }
    if let Some(source_archive) = probe_archive(files)? {
        return Ok(crate::cli_version_status::VersionInfo {
            version,
            git: None,
            source_archive: Some(source_archive),
            note: None,
            browser: None,
            list_sequence: None,
        });
    }
    Ok(crate::cli_version_status::VersionInfo {
        version,
        git: None,
        source_archive: None,
        note: Some(VERSION_ONLY_NOTE.to_string()),
        browser: None,
        list_sequence: None,
    })
}

pub fn version_without_source(
    argv: &[String],
    package_version: &str,
) -> Result<VersionInfo, WeftonError> {
    check_version_args(argv)?;
    Ok(VersionInfo {
        version: package_version.to_owned(),
        git: None,
        source_archive: None,
        note: Some(VERSION_ONLY_NOTE.to_owned()),
        browser: None,
        list_sequence: None,
    })
}

pub fn write_version(
    argv: &[String],
    info: &VersionInfo,
    stdout: &mut dyn std::io::Write,
) -> Result<crate::cli_output::ExitCode, WeftonError> {
    use wefton_feature_ports::commands::flags::{VERSION, find};
    let json = argv.iter().any(|word| {
        word.strip_prefix("--")
            .is_some_and(|name| find(VERSION, name).is_some())
    });
    let rendered = render_version(info, json, crate::cli_output::Language::En)?;
    writeln!(stdout, "{rendered}").map_err(|error| WeftonError {
        code: ErrorCode::IoError,
        message: error.to_string(),
        details: BTreeMap::new(),
    })?;
    Ok(crate::cli_output::ExitCode::Success)
}

pub fn render_version(
    info: &crate::cli_version_status::VersionInfo,
    json: bool,
    _lang: crate::cli_output::Language,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    if json {
        return Ok(render_json(info));
    }
    let version = &info.version;
    let text = match (&info.git, &info.source_archive, &info.note) {
        (Some(git), _, _) => format!("{version} ({}, {})", git.describe, git.commit),
        (None, Some(archive), _) => {
            let tag = archive
                .tag
                .as_deref()
                .filter(|tag| !tag.is_empty())
                .map(|tag| format!(", {tag}"))
                .unwrap_or_default();
            format!(
                "{version} ({}{tag}, {}; from a source archive)",
                archive.commit, archive.date
            )
        }
        (None, None, Some(note)) => format!("{version}; {note}"),
        (None, None, None) => version.clone(),
    };
    let browser = match &info.browser {
        Some(engine) => format!("; browser {engine}"),
        None => "; browser not built in".to_owned(),
    };
    Ok(format!("{text}{browser}"))
}

pub fn status(
    data_dir: &std::path::Path,
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
) -> Result<crate::cli_version_status::StatusCounts, wefton_foundation::core_error::WeftonError> {
    let project_records = projects.projects()?;
    let plugin_entries = plugins.manifest_inventory()?;
    Ok(crate::cli_version_status::StatusCounts {
        data_dir: data_dir.to_path_buf(),
        projects: project_records.len(),
        plugins: plugin_entries.len(),
        active_worktrees: 0,
    })
}

fn git_answer(
    root: &Path,
    whose: &wefton_foundation::git_repo::GitRepo,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    phase: &str,
    argv: &[&str],
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    let mut env = wefton_contracts::child_env::ChildEnvironment::new();
    wefton_contracts::child_env::git_message_locale(&mut env);
    let argv = argv.iter().map(|word| (*word).to_string()).collect();
    let Ok(wefton_execution_ports::process::PreparedGit {
        command,
        argv,
        environment,
        controls,
        mut lent,
    }) = process.git_runner().prepare_git(root, argv, &env, whose)
    else {
        return Ok(None);
    };
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        controls,
        command,
        argv,
        cwd: root.to_path_buf(),
        environment,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "version.git".to_string(),
            phase: phase.to_string(),
            remaining_ms: GIT_PROBE_DEADLINE_MS,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let Some(outcome) = wefton_execution_ports::bounded_run::run_port_or_none(process, &request)?
    else {
        return Ok(None);
    };
    if outcome.cleanup != wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead {
        let mut details = BTreeMap::new();
        details.insert(
            "reason".to_string(),
            JsonValue::String("cleanup_unconfirmed".to_string()),
        );
        return Err(wefton_error(
            ErrorCode::IoError,
            "git probe cleanup unconfirmed",
            &details,
            &held_value_registry(),
        ));
    }
    process.git_runner().finish_prepared_git(&mut lent)?;
    if outcome.timed_out || outcome.exit_code.is_none() {
        return Ok(None);
    }
    let Ok(text) = String::from_utf8(outcome.stdout) else {
        return Ok(None);
    };
    let answer = text.trim();
    Ok((!answer.is_empty()).then(|| answer.to_string()))
}

fn normalize_path(text: &str) -> String {
    text.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

pub fn parse_build_info(text: &str) -> Option<crate::cli_version_status::SourceArchive> {
    let parts: Vec<&str> = text.split('|').collect();
    let &[commit, middle, date] = parts.as_slice() else {
        return None;
    };
    if commit.len() != 40
        || !commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !is_iso_date(date)
    {
        return None;
    }
    let tag = middle
        .split(',')
        .map(str::trim)
        .find_map(|item| item.strip_prefix("tag: "))
        .filter(|tag| !tag.is_empty());
    Some(crate::cli_version_status::SourceArchive {
        commit: commit[..7].to_string(),
        tag: tag.map(str::to_string),
        date: date.to_string(),
    })
}

fn is_iso_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

fn check_version_args(argv: &[String]) -> Result<(), WeftonError> {
    let mut positionals: Vec<&String> = Vec::new();
    let mut after_terminator = false;
    for word in argv {
        if after_terminator || !word.starts_with('-') || word.len() == 1 {
            positionals.push(word);
        } else if word == "--" {
            after_terminator = true;
        } else if word != "--json" {
            return Err(usage_error(&format!(
                "unknown option: {word} / 未知選項：{word}"
            )));
        }
    }
    match positionals.first() {
        Some(word) => Err(usage_error(&format!(
            "version takes no positional arguments, got: {word}"
        ))),
        None => Ok(()),
    }
}

fn usage_error(message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("usage_error".to_string()),
    );
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &details,
        &held_value_registry(),
    )
}

fn render_json(info: &crate::cli_version_status::VersionInfo) -> String {
    let mut members = vec![format!("  \"version\": {}", json_string(&info.version))];
    if let Some(git) = &info.git {
        members.push(format!(
            "  \"git\": {{\n    \"describe\": {},\n    \"commit\": {}\n  }}",
            json_string(&git.describe),
            json_string(&git.commit)
        ));
    }
    if let Some(archive) = &info.source_archive {
        let mut fields = vec![format!("    \"commit\": {}", json_string(&archive.commit))];
        if let Some(tag) = &archive.tag {
            fields.push(format!("    \"tag\": {}", json_string(tag)));
        }
        fields.push(format!("    \"date\": {}", json_string(&archive.date)));
        members.push(format!(
            "  \"sourceArchive\": {{\n{}\n  }}",
            fields.join(",\n")
        ));
    }
    if let Some(note) = &info.note {
        members.push(format!("  \"note\": {}", json_string(note)));
    }
    match &info.browser {
        Some(engine) => members.push(format!(
            "  \"browser\": {{\n    \"builtIn\": true,\n    \"engine\": {}\n  }}",
            json_string(engine)
        )),
        None => members.push(
            "  \"browser\": {\n    \"builtIn\": false,\n    \"engine\": null\n  }".to_owned(),
        ),
    }
    match info.list_sequence {
        Some(sequence) => members.push(format!("  \"listSequence\": {sequence}")),
        None => members.push("  \"listSequence\": null".to_owned()),
    }
    format!("{{\n{}\n}}", members.join(",\n"))
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn status_with_retention(
    data_dir: &Path,
    projects: &dyn wefton_feature_ports::projects::ProjectService,
    plugins: &dyn wefton_feature_ports::plugins::PluginService,
    resolve: &dyn Fn(&JsonValue) -> Result<JsonValue, WeftonError>,
    storage: Option<JsonValue>,
) -> Result<String, WeftonError> {
    let counts = status(data_dir, projects, plugins)?;
    let records = projects.projects()?;
    if counts.projects != records.len() {
        return Err(usage_error(
            "project inventory changed while reading status",
        ));
    }
    let mut retention = BTreeMap::new();
    for project in &records {
        if project.id.trim().is_empty() || retention.contains_key(&project.id) {
            return Err(usage_error(
                "project inventory contains an empty or duplicate ID",
            ));
        }
        let limits = projects.effective_project_limits(&project.id)?;
        retention.insert(project.id.clone(), resolve(&limits)?);
    }
    let mut result = render_status(data_dir, counts.projects, counts.plugins, &retention)?;
    if let Some(storage) = storage {
        result.pop();
        result.push_str(&format!(",\"storage\":{}}}", status_json(&storage)?));
    }
    Ok(result)
}

fn render_status(
    data_dir: &Path,
    projects: usize,
    plugins: usize,
    retention: &BTreeMap<String, JsonValue>,
) -> Result<String, WeftonError> {
    let path = data_dir
        .to_str()
        .ok_or_else(|| usage_error("data directory is not UTF-8"))?;
    let mut entries = Vec::new();
    for (id, value) in retention {
        entries.push(format!("{}:{}", json_string(id), status_json(value)?));
    }
    Ok(format!(
        "{{\"dataDir\":{},\"projects\":{projects},\"plugins\":{plugins},\"activeWorktrees\":null,\"retention\":{{{}}}}}",
        json_string(path),
        entries.join(",")
    ))
}

fn status_json(value: &JsonValue) -> Result<String, WeftonError> {
    use wefton_foundation::core_error::JsonNumber;
    Ok(match value {
        JsonValue::Null => "null".into(),
        JsonValue::Bool(v) => v.to_string(),
        JsonValue::Number(JsonNumber::Signed(v)) => v.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(v)) => v.to_string(),
        JsonValue::Number(JsonNumber::Float(v)) if v.is_finite() => v.to_string(),
        JsonValue::Number(JsonNumber::Float(_)) => {
            return Err(usage_error("non-finite status value"));
        }
        JsonValue::String(v) => json_string(v),
        JsonValue::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(status_json)
                .collect::<Result<Vec<_>, _>>()?
                .join(",")
        ),
        JsonValue::Object(items) => {
            let fields = items
                .iter()
                .map(|(k, v)| Ok(format!("{}:{}", json_string(k), status_json(v)?)))
                .collect::<Result<Vec<_>, WeftonError>>()?;
            format!("{{{}}}", fields.join(","))
        }
    })
}

#[cfg(test)]
mod n01_status_tests {
    use super::*;
    use wefton_foundation::core_error::JsonNumber;

    type Res<T> = Result<T, WeftonError>;
    use wefton_feature_ports::{plugins as pl, projects as pr};

    struct Projects {
        fail: bool,
    }
    fn unavailable<T>() -> Res<T> {
        Err(usage_error("unavailable"))
    }
    impl pr::ProjectService for Projects {
        fn projects(&self) -> Res<Vec<pr::ProjectRecord>> {
            Ok(vec![pr::ProjectRecord {
                id: "p1".into(),
                name: "P".into(),
                repo: None,
                policy: JsonValue::Null,
                created_at: std::time::UNIX_EPOCH,
            }])
        }
        fn worktrees(&self, _: &str) -> Res<Vec<pr::WorktreeRecord>> {
            unavailable()
        }
        fn select_environment(&self, _: &str) -> Res<pr::EnvironmentSelection> {
            unavailable()
        }
        fn set_sandbox(
            &self,
            _: &pr::SandboxSetRequest,
            _: Option<&mut pr::SandboxMutation>,
        ) -> Res<pr::ProjectSandbox> {
            unavailable()
        }
        fn active_worktree_count(&self, _: &str) -> Res<usize> {
            Ok(3)
        }
        fn open_project(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<JsonValue>,
            _: &str,
        ) -> Res<pr::ProjectRecord> {
            unavailable()
        }
        fn get_project(&self, _: &str) -> Res<pr::ProjectRecord> {
            unavailable()
        }
        fn effective_project_limits(&self, id: &str) -> Res<JsonValue> {
            assert_eq!(id, "p1");
            if self.fail {
                unavailable()
            } else {
                Ok(JsonValue::String("persisted".into()))
            }
        }
    }
    struct Plugins;
    impl pl::PluginService for Plugins {
        fn manifest_inventory(&self) -> Res<Vec<pl::ManifestEntry>> {
            Ok(vec![])
        }
        fn approve(&self, _: &str) -> Res<pl::ManifestEntry> {
            unavailable()
        }
        fn probe(&self, _: &str) -> Res<pl::ProbeReport> {
            unavailable()
        }
    }

    #[test]
    fn status_uses_owner_limits_and_propagates_failures() {
        let resolver = |limits: &JsonValue| -> Res<JsonValue> {
            assert_eq!(limits, &JsonValue::String("persisted".into()));
            Ok(JsonValue::Object(BTreeMap::from([(
                "temp_days".into(),
                JsonValue::Number(JsonNumber::Signed(9)),
            )])))
        };
        let result = status_with_retention(
            Path::new("/data"),
            &Projects { fail: false },
            &Plugins,
            &resolver,
            None,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed["retention"]["p1"]["temp_days"], 9);
        assert!(parsed["activeWorktrees"].is_null());
        assert!(
            status_with_retention(
                Path::new("/data"),
                &Projects { fail: true },
                &Plugins,
                &resolver,
                None
            )
            .is_err()
        );
        let refuse = |_: &JsonValue| -> Res<JsonValue> { unavailable() };
        assert!(
            status_with_retention(
                Path::new("/data"),
                &Projects { fail: false },
                &Plugins,
                &refuse,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn status_json_preserves_project_keys_and_retention_values() {
        let limits = JsonValue::Object(BTreeMap::from([
            ("auto".into(), JsonValue::Bool(true)),
            (
                "run_log_days".into(),
                JsonValue::Number(JsonNumber::Signed(21)),
            ),
        ]));
        let result = render_status(
            Path::new("/data"),
            1,
            2,
            &BTreeMap::from([("p\"1".into(), limits)]),
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed["projects"], 1);
        assert_eq!(parsed["plugins"], 2);
        assert_eq!(parsed["retention"]["p\"1"]["run_log_days"], 21);
        assert_eq!(parsed["retention"]["p\"1"]["auto"], true);
    }

    #[test]
    fn status_rejects_non_finite_values() {
        assert!(status_json(&JsonValue::Number(JsonNumber::Float(f64::NAN))).is_err());
    }
}
