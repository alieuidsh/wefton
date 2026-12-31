use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::Path;

use wefton_contracts::child_env::ChildEnvironment;
use wefton_execution_ports::process::{ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_state_ports::filesystem::{EntryKind, OwnedEntry};

use super::{
    CHECK_MS, Dir, MARKER, Res, STAGE_PREFIX, STATE, STATE_PREV, StagedCheck, TEMP_PREFIX,
    UpdateExit, UpdatePlan, UpdatePlanKind, VERSIONS, active_of, all_digits, check_bookkeeping,
    core_version, deadline, ensure_dir, fail, hex_of, make_folders, open, read_version,
    run_request, valid_payload_name, version_dir_name,
};

pub(super) fn update_exit_status(exit: crate::install::UpdateExit) -> i32 {
    match exit {
        UpdateExit::Ok => 0,
        UpdateExit::Same => 2,
        UpdateExit::Older => 3,
        UpdateExit::RolledBack => 4,
        UpdateExit::Failed => 5,
    }
}

pub(super) fn plan_update(
    install_dir: &std::path::Path,
    source_dir: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<crate::install::UpdatePlan, wefton_foundation::core_error::WeftonError> {
    if install_dir.starts_with(source_dir) || source_dir.starts_with(install_dir) {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Refused: the download and installation folders must be separate.",
        ));
    }
    let source = open(fs, source_dir)?.ok_or_else(|| {
        fail(
            ErrorCode::NotFound,
            format!(
                "Refused: cannot read the downloaded program version: {}",
                source_dir.display()
            ),
        )
    })?;
    let candidate = read_version(&source, "package.json", "downloaded")?;
    let fresh = UpdatePlan {
        kind: UpdatePlanKind::Fresh,
        current: None,
        candidate: candidate.clone(),
        dir: None,
        resume: false,
    };
    let Some(inst) = open(fs, install_dir)? else {
        return Ok(fresh);
    };
    let Some(active) = active_of(install_dir, &inst)? else {
        return Ok(fresh);
    };
    let current = Some(active.version.clone());
    match compare_versions(&candidate, &active.version) {
        Ordering::Equal => Ok(UpdatePlan {
            kind: UpdatePlanKind::Same,
            current,
            candidate,
            dir: None,
            resume: false,
        }),
        Ordering::Less => Ok(UpdatePlan {
            kind: UpdatePlanKind::Older,
            current,
            candidate,
            dir: None,
            resume: false,
        }),
        Ordering::Greater => {
            let mut rel = format!("{VERSIONS}/{}", version_dir_name(&candidate)?);
            if let Some(found) = open(fs, &install_dir.join(&rel))? {
                check_bookkeeping(&found)?;
            }
            if inst.stat(&format!("{rel}/node_modules"))?.is_some()
                && inst
                    .stat(&format!("{rel}/node_modules/.package-lock.json"))?
                    .is_none()
            {
                rel = format!(
                    "{VERSIONS}/{}-retry-{}",
                    core_version(&candidate),
                    hex_of("retry")?
                );
            }
            let resume = match inst.stat(&rel)? {
                None => false,
                Some(id) if matches!(id.kind, EntryKind::Directory) => true,
                Some(_) => {
                    return Err(fail(
                        ErrorCode::Forbidden,
                        format!(
                            "Refused: the candidate folder is not a plain directory: {}",
                            inst.path(&rel)
                        ),
                    ));
                }
            };
            Ok(UpdatePlan {
                kind: UpdatePlanKind::Update,
                current,
                candidate,
                dir: Some(install_dir.join(&rel)),
                resume,
            })
        }
    }
}

pub(super) fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let (pa, pb): (Vec<&str>, Vec<&str>) = (a.split('.').collect(), b.split('.').collect());
    for i in 0..pa.len().max(pb.len()) {
        let ord = match (pa.get(i), pb.get(i)) {
            (None, _) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let canon = |s: &str| {
                    if all_digits(s) {
                        let t = s.trim_start_matches('0');
                        if t.is_empty() {
                            "0".to_string()
                        } else {
                            t.to_string()
                        }
                    } else {
                        s.to_string()
                    }
                };
                let (cx, cy) = (canon(x), canon(y));
                if all_digits(x) && all_digits(y) {
                    (cx.len(), cx).cmp(&(cy.len(), cy))
                } else {
                    cx.cmp(&cy)
                }
            }
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

pub(super) fn create_installer_stage(
    profile: &std::path::Path,
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    if !profile.is_absolute() {
        return Err(fail(
            ErrorCode::InvalidInput,
            "An absolute user profile is required for installer staging.",
        ));
    }
    if profile.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("AppData"))
    }) {
        return Err(fail(
            ErrorCode::InvalidInput,
            "Installer staging must be outside AppData.",
        ));
    }
    let root = open(fs, profile)?.ok_or_else(|| {
        fail(
            ErrorCode::NotFound,
            format!(
                "Refused: the user profile is missing: {}",
                profile.display()
            ),
        )
    })?;
    let name = format!("{STAGE_PREFIX}{}", hex_of("install")?);
    drop(root.create_dir(&name)?);
    Ok(profile.join(name))
}

struct Recovery {
    folder: String,
    held: Vec<Box<dyn OwnedEntry>>,
}

impl Recovery {
    fn file(&mut self, d: &Dir, rel: &str, bytes: &[u8]) -> Res<()> {
        if let Some((parent, _)) = rel.rsplit_once('/') {
            self.held.extend(make_folders(d, parent)?);
        }
        self.held.push(d.create_file(rel, bytes)?);
        Ok(())
    }

    fn remove_all(&mut self) -> Res<()> {
        for entry in self.held.drain(..).rev() {
            entry.remove()?;
        }
        Ok(())
    }
}

type Replacement = (String, Vec<u8>, Vec<u8>);

fn payload_files(source: &Dir, files: &[String]) -> Res<Vec<(String, Vec<u8>)>> {
    let mut out = Vec::with_capacity(files.len());
    for rel in files {
        if !valid_payload_name(rel) {
            return Err(fail(
                ErrorCode::InvalidInput,
                format!("Refused: unsupported program filename: {rel}"),
            ));
        }
        if !matches!(source.stat(rel)?, Some(id) if matches!(id.kind, EntryKind::File)) {
            return Err(fail(
                ErrorCode::Forbidden,
                format!("Refused: linked program entry: {}", source.path(rel)),
            ));
        }
        out.push((rel.clone(), source.read(rel)?));
    }
    Ok(out)
}

fn parse_marker(bytes: &[u8]) -> Res<Vec<String>> {
    let refuse = || {
        fail(
            ErrorCode::InvalidInput,
            "Invalid wefton installation record. Choose an empty folder.",
        )
    };
    let text = std::str::from_utf8(bytes).map_err(|_| refuse())?;
    let Some(JsonValue::Object(map)) = parse_json(text) else {
        return Err(refuse());
    };
    if map.get("product") != Some(&JsonValue::String("wefton".into()))
        || map.get("schema") != Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    {
        return Err(refuse());
    }
    let Some(JsonValue::Array(items)) = map.get("files") else {
        return Err(refuse());
    };
    let mut files: Vec<String> = Vec::new();
    for item in items {
        let JsonValue::String(name) = item else {
            return Err(refuse());
        };
        if !valid_payload_name(name) || files.iter().any(|f| f.eq_ignore_ascii_case(name)) {
            return Err(refuse());
        }
        files.push(name.clone());
    }
    Ok(files)
}

fn scan_unknown(d: &Dir, rel: &str, wanted: &[String], owned: &[String]) -> Res<()> {
    for name in d.list(rel)? {
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if rel.is_empty() {
            if [STATE, STATE_PREV, MARKER].contains(&name.as_str())
                || name.starts_with(TEMP_PREFIX)
                || name.starts_with(STAGE_PREFIX)
            {
                continue;
            }
            if name == "node_modules" || name == ".wefton-npm-cache" {
                if !d.is_dir(&child)? {
                    return Err(fail(
                        ErrorCode::Forbidden,
                        format!("Refused: linked dependency folder: {}", d.path(&child)),
                    ));
                }
                continue;
            }
        }
        if d.is_dir(&child)? {
            scan_unknown(d, &child, wanted, owned)?;
        } else if !wanted.contains(&child) && !owned.contains(&child) {
            return Err(fail(
                ErrorCode::Conflict,
                format!("Refused: the unfinished update holds an unknown file: {child}"),
            ));
        }
    }
    Ok(())
}

pub(super) fn complete_staged(
    source: &std::path::Path,
    dir: &std::path::Path,
    files: &[String],
    fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let src = open(fs, source)?.ok_or_else(|| {
        fail(
            ErrorCode::NotFound,
            format!(
                "Refused: cannot read the downloaded program: {}",
                source.display()
            ),
        )
    })?;
    let payload = payload_files(&src, files)?;
    let d = ensure_dir(fs, dir)?;
    check_bookkeeping(&d)?;
    let has_marker = d.stat(MARKER)?.is_some();
    let owned = if has_marker {
        parse_marker(&d.read(MARKER)?)?
    } else {
        Vec::new()
    };
    scan_unknown(&d, "", files, &owned)?;
    let mut creates: Vec<(String, Vec<u8>)> = Vec::new();
    let mut replaces: Vec<Replacement> = Vec::new();
    for (rel, bytes) in &payload {
        match d.stat(rel)? {
            None => creates.push((rel.clone(), bytes.clone())),
            Some(id) if matches!(id.kind, EntryKind::File) => {
                let current = d.read(rel)?;
                if current == *bytes {
                    continue;
                }
                if has_marker && !owned.contains(rel) {
                    return Err(fail(
                        ErrorCode::Conflict,
                        format!("Installation would overwrite an unowned file: {rel}"),
                    ));
                }
                replaces.push((rel.clone(), bytes.clone(), current));
            }
            Some(_) => {
                return Err(fail(
                    ErrorCode::Conflict,
                    format!("Refused: unexpected entry in the unfinished update: {rel}"),
                ));
            }
        }
    }
    let mut marker_files = owned.clone();
    marker_files.extend(
        payload
            .iter()
            .map(|(rel, _)| rel.clone())
            .filter(|rel| !owned.contains(rel)),
    );
    let mut recovery = Recovery {
        folder: format!("{STAGE_PREFIX}{}", hex_of("recovery")?),
        held: Vec::new(),
    };
    let mut written: Vec<(String, Vec<u8>)> = Vec::new();
    let mut created: Vec<String> = Vec::new();
    let applied = apply_payload(
        &d,
        &mut recovery,
        &creates,
        &replaces,
        &marker_files,
        &mut written,
        &mut created,
    );
    match applied {
        Ok(()) => recovery.remove_all(),
        Err(err) => {
            if restore(&d, &written, &created).is_err() {
                return Err(fail(
                    err.code,
                    format!(
                        "{} Original program files remain in {}.",
                        err.message,
                        d.path(&format!("{}/old", recovery.folder))
                    ),
                ));
            }
            recovery.remove_all()?;
            Err(err)
        }
    }
}

fn apply_payload(
    d: &Dir,
    recovery: &mut Recovery,
    creates: &[(String, Vec<u8>)],
    replaces: &[Replacement],
    marker_files: &[String],
    written: &mut Vec<(String, Vec<u8>)>,
    created: &mut Vec<String>,
) -> Res<()> {
    let folder = recovery.folder.clone();
    for (rel, new, old) in replaces {
        recovery.file(d, &format!("{folder}/old/{rel}"), old)?;
        recovery.file(d, &format!("{folder}/new/{rel}"), new)?;
        d.overwrite(rel, new)?;
        written.push((rel.clone(), old.clone()));
    }
    for (rel, bytes) in creates {
        if let Some((parent, _)) = rel.rsplit_once('/') {
            drop(make_folders(d, parent)?);
        }
        drop(d.create_file(rel, bytes)?);
        created.push(rel.clone());
    }
    d.put(MARKER, marker_bytes(marker_files).as_bytes())
}

fn restore(d: &Dir, written: &[(String, Vec<u8>)], created: &[String]) -> Res<()> {
    for (rel, old) in written.iter().rev() {
        d.overwrite(rel, old)?;
    }
    for rel in created.iter().rev() {
        if d.stat(rel)?.is_some() {
            d.owned(rel)?.remove()?;
        }
    }
    Ok(())
}

fn marker_bytes(files: &[String]) -> String {
    let list: Vec<String> = files.iter().map(|f| json_string(f)).collect();
    format!(
        "{{\"schema\":1,\"product\":\"wefton\",\"files\":[{}]}}\n",
        list.join(",")
    )
}

pub(super) fn verify_staged(
    dir: &std::path::Path,
    expected_version: &str,
    process: &dyn wefton_execution_ports::process::ProcessPort,
) -> Result<crate::install::StagedCheck, wefton_foundation::core_error::WeftonError> {
    let cli = dir.join("wefton.exe").display().to_string();
    let steps: [(&[&str], &str); 3] = [
        (&["--version"], "checkVersion"),
        (&["setup", "--help"], "checkSetup"),
        (&["doctor"], "checkDoctor"),
    ];
    for (index, (argv, code)) in steps.iter().enumerate() {
        let args: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let Some((exit, out)) = run_step(process, &cli, args, dir, CHECK_MS)? else {
            return Err(fail(
                ErrorCode::IoError,
                format!("The verification step timed out: {code}"),
            ));
        };
        let version_seen = index != 0 || out.contains(expected_version);
        if exit != 0 || !version_seen {
            return Ok(StagedCheck {
                ok: false,
                code: Some((*code).to_string()),
            });
        }
    }
    Ok(StagedCheck {
        ok: true,
        code: None,
    })
}

fn run_step(
    process: &dyn ProcessPort,
    command: &str,
    argv: Vec<String>,
    cwd: &Path,
    ms: u64,
) -> Res<Option<(i32, String)>> {
    let request = ProcessSpawnRequest {
        controls: wefton_execution_ports::process::SpawnControls::none(),
        command: command.to_string(),
        argv,
        cwd: cwd.to_path_buf(),
        environment: ChildEnvironment::new(),
        deadline: deadline("step", ms),
    };
    run_request(process, &request, ms)
}

pub(super) fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(super) fn parse_json(text: &str) -> Option<JsonValue> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let value = json_value(&chars, &mut at)?;
    skip_ws(&chars, &mut at);
    (at == chars.len()).then_some(value)
}

fn skip_ws(c: &[char], at: &mut usize) {
    while matches!(c.get(*at), Some(' ' | '\t' | '\n' | '\r')) {
        *at += 1;
    }
}

fn json_value(c: &[char], at: &mut usize) -> Option<JsonValue> {
    skip_ws(c, at);
    match *c.get(*at)? {
        '{' => {
            *at += 1;
            let mut map = BTreeMap::new();
            skip_ws(c, at);
            if c.get(*at) == Some(&'}') {
                *at += 1;
                return Some(JsonValue::Object(map));
            }
            loop {
                skip_ws(c, at);
                let key = json_str(c, at)?;
                skip_ws(c, at);
                if c.get(*at) != Some(&':') {
                    return None;
                }
                *at += 1;
                map.insert(key, json_value(c, at)?);
                skip_ws(c, at);
                match c.get(*at)? {
                    ',' => *at += 1,
                    '}' => {
                        *at += 1;
                        return Some(JsonValue::Object(map));
                    }
                    _ => return None,
                }
            }
        }
        '[' => {
            *at += 1;
            let mut items = Vec::new();
            skip_ws(c, at);
            if c.get(*at) == Some(&']') {
                *at += 1;
                return Some(JsonValue::Array(items));
            }
            loop {
                items.push(json_value(c, at)?);
                skip_ws(c, at);
                match c.get(*at)? {
                    ',' => *at += 1,
                    ']' => {
                        *at += 1;
                        return Some(JsonValue::Array(items));
                    }
                    _ => return None,
                }
            }
        }
        '"' => json_str(c, at).map(JsonValue::String),
        't' => json_word(c, at, "true", JsonValue::Bool(true)),
        'f' => json_word(c, at, "false", JsonValue::Bool(false)),
        'n' => json_word(c, at, "null", JsonValue::Null),
        _ => {
            let start = *at;
            while matches!(c.get(*at), Some(ch) if ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E'))
            {
                *at += 1;
            }
            let text: String = c[start..*at].iter().collect();
            if text.is_empty() {
                return None;
            }
            JsonNumber::parse_json_token(&text).map(JsonValue::Number)
        }
    }
}

fn json_word(c: &[char], at: &mut usize, word: &str, value: JsonValue) -> Option<JsonValue> {
    let end = *at + word.chars().count();
    let expected: Vec<char> = word.chars().collect();
    if c.get(*at..end)? == expected.as_slice() {
        *at = end;
        Some(value)
    } else {
        None
    }
}

fn json_str(c: &[char], at: &mut usize) -> Option<String> {
    if c.get(*at) != Some(&'"') {
        return None;
    }
    *at += 1;
    let mut out = String::new();
    loop {
        let ch = *c.get(*at)?;
        *at += 1;
        match ch {
            '"' => return Some(out),
            '\\' => {
                let esc = *c.get(*at)?;
                *at += 1;
                match esc {
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'u' => {
                        let hex: String = c.get(*at..*at + 4)?.iter().collect();
                        *at += 4;
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                    }
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
}
