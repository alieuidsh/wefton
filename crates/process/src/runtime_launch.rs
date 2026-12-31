use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_contracts::child_env::ChildEnvironment;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

fn env_value<'a>(env: &'a ChildEnvironment, key: &str) -> Option<&'a str> {
    env.iter()
        .find(|(name, _)| name.to_uppercase() == key)
        .map(|(_, value)| value.as_str())
}

fn pathext_list(env: &ChildEnvironment) -> Vec<String> {
    let raw = env_value(env, "PATHEXT")
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_PATHEXT);
    raw.split(';')
        .filter(|ext| !ext.is_empty())
        .map(str::to_string)
        .collect()
}

fn windows_candidates(name: &str, exts: &[String]) -> Vec<String> {
    let lower = name.to_lowercase();
    let bare_ok = exts
        .iter()
        .any(|ext| lower.ends_with(ext.to_lowercase().as_str()));
    // An explicitly suffixed name refers to that file: try it before any
    // double-extension sibling so `tool.exe` never resolves to
    // `tool.exe.EXE` when both exist.
    let mut out = Vec::new();
    if bare_ok {
        out.push(name.to_string());
    }
    out.extend(exts.iter().map(|ext| format!("{name}{ext}")));
    out
}

fn is_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

fn join_win(dir: &Path, relative: &str) -> PathBuf {
    relative
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .fold(dir.to_path_buf(), |acc, part| acc.join(part))
}

fn strip_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn spaces(s: &str) -> Option<&str> {
    let rest = s.trim_start();
    if rest.len() < s.len() {
        Some(rest)
    } else {
        None
    }
}

fn eat_word<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    spaces(strip_ci(s, word)?)
}

fn after_prefix(line: &str) -> Option<&str> {
    if strip_ci(line, "endLocal").is_none() {
        return Some(line);
    }
    [
        "endLocal",
        "&",
        "goto",
        "#_undefined_#",
        "2>NUL",
        "||",
        "title",
        "%COMSPEC%",
        "&",
    ]
    .iter()
    .try_fold(line, |rest, word| eat_word(rest, word))
}

fn dp0_target(rest: &str) -> Option<&str> {
    let body = strip_ci(rest, "\"%dp0%\\")?;
    let end = body.find(|c: char| "\"%&|<>^*".contains(c))?;
    let target = &body[..end];
    let tail = body[end..].strip_prefix('"')?;
    if target.is_empty() || spaces(tail)? != "%*" {
        return None;
    }
    Some(target)
}

fn node_line_target(line: &str) -> Option<&str> {
    let rest = strip_ci(after_prefix(line)?, "\"%_prog%\"")?;
    dp0_target(spaces(rest)?)
}

fn exe_line_target(line: &str) -> Option<&str> {
    let target = dp0_target(after_prefix(line)?)?;
    let stem = target.len().checked_sub(".exe".len())?;
    let is_exe = target.get(stem..)?.eq_ignore_ascii_case(".exe");
    if stem > 0 && is_exe {
        Some(target)
    } else {
        None
    }
}

fn has_prog_assignment(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.match_indices("set").any(|(at, _)| {
        spaces(&lower[at + 3..])
            .map(|rest| rest.strip_prefix('"').unwrap_or(rest))
            .is_some_and(|rest| rest.starts_with("_prog="))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchRefusalReason {
    ShimUnresolvable,
}

impl LaunchRefusalReason {
    fn wire(self) -> &'static str {
        match self {
            Self::ShimUnresolvable => "shim_unresolvable",
        }
    }
}

fn refuse(shim: &Path, detail: &str) -> WeftonError {
    let shim_name = shim
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let message = format!("the shim {shim_name} does not name a target wefton can run ({detail})");
    let details = BTreeMap::from([
        (
            "reason".to_string(),
            JsonValue::String(LaunchRefusalReason::ShimUnresolvable.wire().to_string()),
        ),
        ("shim".to_string(), JsonValue::String(shim_name)),
        ("detail".to_string(), JsonValue::String(detail.to_string())),
    ]);
    wefton_error(
        ErrorCode::IoError,
        &message,
        &details,
        &held_value_registry(),
    )
}

struct ShimTarget {
    command: String,
    prefix: Vec<String>,
    via: LaunchVia,
}

fn shim_target(shim: &Path, env: &ChildEnvironment) -> Result<ShimTarget, WeftonError> {
    let text = std::fs::read_to_string(shim).map_err(|_| refuse(shim, "unreadable"))?;
    let program: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("%*"))
        .collect();
    let line = match program.as_slice() {
        [line] => *line,
        _ => return Err(refuse(shim, "expected one program line")),
    };
    let dir = shim.parent().unwrap_or_else(|| Path::new(""));
    if let Some(script) = node_line_target(line) {
        if !has_prog_assignment(&text) {
            return Err(refuse(shim, "no _prog assignment"));
        }
        let script = join_win(dir, script);
        if !is_file(&script) {
            return Err(refuse(shim, "script not found"));
        }
        let beside = dir.join("node.exe");
        let node = if is_file(&beside) {
            beside
        } else {
            find_on_path("node", env, "win32").ok_or_else(|| refuse(shim, "node not found"))?
        };
        return Ok(ShimTarget {
            command: node.to_string_lossy().into_owned(),
            prefix: vec![script.to_string_lossy().into_owned()],
            via: LaunchVia::NodeScript,
        });
    }
    if let Some(target) = exe_line_target(line) {
        let target = join_win(dir, target);
        if !is_file(&target) {
            return Err(refuse(shim, "target not found"));
        }
        return Ok(ShimTarget {
            command: target.to_string_lossy().into_owned(),
            prefix: Vec::new(),
            via: LaunchVia::NativeExe,
        });
    }
    Err(refuse(shim, "unrecognized program line"))
}

fn locate_windows(command: &str, env: &ChildEnvironment) -> Option<PathBuf> {
    if !command.contains(['\\', '/']) {
        return find_on_path(command, env, "win32");
    }
    let base = std::path::absolute(command).ok()?;
    windows_candidates(&base.to_string_lossy(), &pathext_list(env))
        .into_iter()
        .map(PathBuf::from)
        .find(|path| is_file(path))
}

fn direct(command: &str, args: &[String]) -> ResolvedLaunch {
    ResolvedLaunch {
        command: command.to_string(),
        args: args.to_vec(),
        via: LaunchVia::Direct,
    }
}

pub fn find_on_path(
    name: &str,
    env: &wefton_contracts::child_env::ChildEnvironment,
    platform: &str,
) -> Option<std::path::PathBuf> {
    if name.is_empty() {
        return None;
    }
    let win = platform == "win32";
    let delimiter = if win { ';' } else { ':' };
    let dirs: Vec<&str> = env_value(env, "PATH")
        .unwrap_or("")
        .split(delimiter)
        .filter(|dir| !dir.is_empty() && Path::new(dir).is_absolute())
        .collect();
    let candidates = if win {
        windows_candidates(name, &pathext_list(env))
    } else {
        vec![name.to_string()]
    };
    dirs.iter()
        .flat_map(|dir| {
            candidates
                .iter()
                .map(move |candidate| Path::new(dir).join(candidate))
        })
        .find(|full| is_file(full))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchVia {
    Direct,
    NodeScript,
    NativeExe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub via: crate::runtime_launch::LaunchVia,
}

pub fn resolve_launch(
    command: &str,
    args: &[String],
    env: &wefton_contracts::child_env::ChildEnvironment,
    platform: &str,
) -> Result<crate::runtime_launch::ResolvedLaunch, wefton_foundation::core_error::WeftonError> {
    if platform != "win32" {
        return Ok(direct(command, args));
    }
    let Some(file) = locate_windows(command, env) else {
        return Ok(direct(command, args));
    };
    let ext = file
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "exe" | "com" => Ok(ResolvedLaunch {
            command: file.to_string_lossy().into_owned(),
            args: args.to_vec(),
            via: LaunchVia::Direct,
        }),
        "cmd" | "bat" => {
            let target = shim_target(&file, env)?;
            let argv: Vec<String> = target
                .prefix
                .into_iter()
                .chain(args.iter().cloned())
                .collect();
            Ok(ResolvedLaunch {
                command: target.command,
                args: argv,
                via: target.via,
            })
        }
        _ => Err(refuse(
            &file,
            "not an executable, shim or script wefton runs",
        )),
    }
}
