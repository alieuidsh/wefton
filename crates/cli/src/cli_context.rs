#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedContext {
    pub actor: Option<String>,
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextSource {
    Flag,
    Env,
    File,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveValue {
    pub value: Option<String>,
    pub source: crate::cli_context::ContextSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveContext {
    pub actor: crate::cli_context::EffectiveValue,
    pub project: crate::cli_context::EffectiveValue,
}

fn context_read_error(detail: &str) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: crate::ui_text::pick(
            &format!("cannot read context file: {detail}"),
            &format!("無法讀取 context 檔案：{detail}"),
        )
        .to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String("usage_error".into()),
        )]),
    }
}

pub fn read_context(
    files: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
) -> Result<crate::cli_context::SavedContext, wefton_foundation::core_error::WeftonError> {
    let relative = std::path::Path::new("context.json");
    let present = files
        .stat(relative)
        .map_err(|error| context_read_error(&error.message))?;
    if present.is_none() {
        return Ok(crate::cli_context::SavedContext {
            actor: None,
            project: None,
        });
    }
    let bytes = match files.read(relative) {
        Ok(bytes) => bytes,
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::NotFound => {
            return Ok(crate::cli_context::SavedContext {
                actor: None,
                project: None,
            });
        }
        Err(error) => return Err(context_read_error(&error.message)),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| context_read_error("invalid JSON"))?;
    let record = value
        .as_object()
        .ok_or_else(|| context_read_error("invalid JSON"))?;
    let field = |name: &str| -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        match record.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(context_read_error("invalid JSON")),
        }
    };
    Ok(crate::cli_context::SavedContext {
        actor: field("actor")?,
        project: field("project")?,
    })
}

pub fn write_context(
    _saved: &crate::cli_context::SavedContext,
    _files: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    todo!("S09:spec-cli-shell.md:143")
}

pub fn context_set(
    _project: Option<&str>,
    _actor: Option<&str>,
    _state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<crate::cli_context::SavedContext, wefton_foundation::core_error::WeftonError> {
    todo!("S09:spec-cli-shell.md:143")
}

pub fn is_valid_human_actor(value: &str) -> bool {
    // Real people have spaced names (`human:Jane Doe`, and OS users
    // with a space whom the actor default quotes): the name may hold
    // any visible characters including inner spaces, but no control
    // characters and no leading or trailing whitespace, which would
    // forge logs or mismatch the same person. Spoofing is stopped by
    // the channel and binding checks, never by the name's shape.
    value.strip_prefix("human:").is_some_and(|name| {
        !name.is_empty()
            && name.trim() == name
            && !name
                .chars()
                .any(|cell| cell.is_control() || cell == '\u{FEFF}')
    })
}

fn invalid_terminal_actor_error() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: crate::ui_text::pick(
            "WEFTON_ACTOR must be human:<name>; agent actors cannot use terminal defaults",
            "WEFTON_ACTOR 必須是 human:<name>；agent 不能使用終端機預設值",
        )
        .to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String("usage_error".into()),
        )]),
    }
}

pub fn context_show(
    actor: Option<&str>,
    project: Option<&str>,
    env: &std::collections::BTreeMap<String, String>,
    saved: &crate::cli_context::SavedContext,
) -> Result<crate::cli_context::EffectiveContext, wefton_foundation::core_error::WeftonError> {
    let agent = has_agent_identity(env);
    let actor = if let Some(flag) = actor {
        if !is_valid_human_actor(flag) {
            return Err(invalid_terminal_actor_error());
        }
        crate::cli_context::EffectiveValue {
            value: Some(flag.to_owned()),
            source: crate::cli_context::ContextSource::Flag,
        }
    } else if agent {
        crate::cli_context::EffectiveValue {
            value: None,
            source: crate::cli_context::ContextSource::None,
        }
    } else {
        match env.get("WEFTON_ACTOR") {
            Some(text) if !text.is_empty() => {
                if !is_valid_human_actor(text) {
                    return Err(invalid_terminal_actor_error());
                }
                crate::cli_context::EffectiveValue {
                    value: Some(text.clone()),
                    source: crate::cli_context::ContextSource::Env,
                }
            }
            _ => match saved.actor.clone() {
                Some(text) => crate::cli_context::EffectiveValue {
                    value: Some(text),
                    source: crate::cli_context::ContextSource::File,
                },
                None => crate::cli_context::EffectiveValue {
                    value: None,
                    source: crate::cli_context::ContextSource::None,
                },
            },
        }
    };
    let project = if let Some(flag) = project {
        crate::cli_context::EffectiveValue {
            value: Some(flag.to_owned()),
            source: crate::cli_context::ContextSource::Flag,
        }
    } else {
        match env.get("WEFTON_PROJECT") {
            Some(text) => crate::cli_context::EffectiveValue {
                value: Some(text.clone()),
                source: crate::cli_context::ContextSource::Env,
            },
            None => match saved.project.clone() {
                Some(text) => crate::cli_context::EffectiveValue {
                    value: Some(text),
                    source: crate::cli_context::ContextSource::File,
                },
                None => crate::cli_context::EffectiveValue {
                    value: None,
                    source: crate::cli_context::ContextSource::None,
                },
            },
        }
    };
    Ok(crate::cli_context::EffectiveContext { actor, project })
}

pub fn context_clear(
    _files: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    todo!("S09:spec-cli-shell.md:143")
}

pub fn has_agent_identity(env: &std::collections::BTreeMap<String, String>) -> bool {
    env.get("WEFTON_AGENT_ID")
        .is_some_and(|text| !text.is_empty())
        || env.get("WEFTON_AGENT").is_some_and(|text| !text.is_empty())
        || env
            .get("WEFTON_PRINCIPAL")
            .is_some_and(|text| text.starts_with("agent:"))
}

/// Whether this process runs outside every sandbox and worker mode:
/// the one [`crate::sandbox_role::answer`] found no evidence. The wall
/// believes the kernel signs first (no-new-privs plus a seccomp
/// filter) and then only wefton's own marks, never the general look of
/// the machine: a tmpfs root, `/host` or `/work` prove nothing. Ask
/// this before believing a person (`human:<name>` or no actor):
/// inside, only a bound agent identity counts.
pub fn outside_sandbox() -> bool {
    sandbox_evidence().is_none()
}

/// What wefton found that proves this process runs inside a wefton
/// sandbox or worker mode: the kernel confinement, the mark, the
/// channel or index mount, or the variable. `None` outside. The one
/// [`crate::sandbox_role::answer`] reads every sign; this is its
/// evidence arm, so the wall cannot drift from transport selection.
/// The refusal names this so that a wrongly refused person can see why.
pub fn sandbox_evidence() -> Option<String> {
    crate::sandbox_role::answer().evidence
}

/// What a mount table proves: wefton's own mark, the worker channel
/// (socket or helper), or the index mount — or the table being empty,
/// which no real host ever shows. `None` for a clean table. The one
/// mark matcher in this crate: the wall and `sandbox_role` both use
/// it, so the two cannot drift apart.
pub(crate) fn mount_table_finding(mounts: &str) -> Option<String> {
    if mounts.trim().is_empty() {
        return Some(EMPTY_MOUNT_TABLE.to_owned());
    }
    mount_table_mark(mounts)
}

/// An empty readable table is never legitimate; one sentence, with
/// what a real person can do. English stays for `--json`.
const EMPTY_MOUNT_TABLE: &str = "empty mount table; run wefton from an ordinary terminal";
const EMPTY_MOUNT_TABLE_ZH: &str = "掛載表是空的；請在一般的終端機執行 wefton";

/// The wall's finding in Chinese: the two sentence findings render
/// wholly in Chinese, so a refusal never mixes raw English into its
/// Chinese half. Variable, mark, channel and index findings name
/// paths and variables, which stay as they are.
pub fn localize_sandbox_finding(found: &str) -> std::borrow::Cow<'_, str> {
    if found == crate::sandbox_role::KERNEL_CONFINED {
        std::borrow::Cow::Borrowed(crate::sandbox_role::KERNEL_CONFINED_ZH)
    } else if found == EMPTY_MOUNT_TABLE {
        std::borrow::Cow::Borrowed(EMPTY_MOUNT_TABLE_ZH)
    } else {
        std::borrow::Cow::Borrowed(found)
    }
}

/// Wefton's own marks in the mount table: the sandbox mark, the worker
/// channel (socket or helper), or the index mount, at the mount point or
/// below it. A tmpfs root, `/host` or `/work` is not a mark: a container,
/// a dev container or a live system may carry those without wefton.
/// The one mark matcher in this crate: the wall and `sandbox_role` both
/// use it, so the two cannot drift apart.
pub(crate) fn mount_table_mark(mounts: &str) -> Option<String> {
    for line in mounts.lines() {
        let (point, _) = match mount_point_and_fs(line) {
            Some(pair) => pair,
            None => continue,
        };
        for mark in [
            wefton_contracts::sandbox_role::SANDBOX_MARK,
            wefton_contracts::sandbox_role::WORKER_CHANNEL_SOCKET,
            wefton_contracts::sandbox_role::WORKER_CHANNEL_CLI,
            "/run/wefton-index",
        ] {
            if point == mark || point.starts_with(&format!("{mark}/")) {
                let kind = if mark == wefton_contracts::sandbox_role::SANDBOX_MARK {
                    "mark"
                } else if mark == "/run/wefton-index" {
                    "index mount"
                } else {
                    "channel"
                };
                return Some(format!("{kind} {mark}"));
            }
        }
    }
    None
}

fn mount_point_and_fs(line: &str) -> Option<(&str, &str)> {
    // The mount point is always the fifth word: the optional fields of
    // a mountinfo line come after it. The filesystem type comes from
    // after the `-` separator, never from a fixed position (the
    // optional fields shift the tail).
    let point = line.split_whitespace().nth(4)?;
    let fs = line
        .split_once(" - ")
        .and_then(|(_, tail)| tail.split_whitespace().next())
        .or_else(|| line.split_whitespace().nth(7))?;
    Some((point, fs))
}

#[cfg(test)]
mod outside_sandbox_tests {
    use super::*;

    /// The wall decision lives in `sandbox_role::answer` (its tests pin
    /// it there); these tests pin this module's arm of it: the mark
    /// matcher over a mount table.
    #[test]
    fn wefton_marks_keep_inside() {
        let channel = "20 1 8:1 / /run/wefton-worker/cli.sock rw,relatime - tmpfs tmpfs rw\n";
        assert_eq!(
            mount_table_finding(channel).as_deref(),
            Some("channel /run/wefton-worker/cli.sock")
        );
        let mark = "30 1 8:1 / /run/wefton-sandbox rw,relatime - tmpfs tmpfs rw\n";
        assert_eq!(
            mount_table_finding(mark).as_deref(),
            Some("mark /run/wefton-sandbox")
        );
        let index = "31 1 8:1 / /run/wefton-index ro,relatime - tmpfs tmpfs rw\n";
        assert_eq!(
            mount_table_finding(index).as_deref(),
            Some("index mount /run/wefton-index")
        );
        assert!(mount_table_finding("1 2 3 /r /data ext4 a b c").is_none());
    }

    /// A bubblewrap space that is not wefton's lets a person act: a
    /// throwaway root, a host root, a work root, or any combination of
    /// them proves nothing without wefton's own mark.
    #[test]
    fn foreign_bubblewrap_layouts_are_outside() {
        let layouts = [
            // tmpfs root with a host root.
            "1 0 0:1 / / rw - tmpfs tmpfs rw\n2 1 0:2 / /host ro - ext4 /dev/sda rw",
            // tmpfs root with a work root.
            "1 0 0:1 / / rw - tmpfs tmpfs rw\n3 1 0:3 / /work rw - ext4 /dev/sda rw",
            // tmpfs root with both (the test environment).
            "1 0 0:1 / / rw - tmpfs tmpfs rw\n2 1 0:2 / /host ro - ext4 /dev/sda rw\n3 1 0:3 / /work rw - ext4 /dev/sda rw",
            // host and work roots on an ordinary root.
            "1 0 0:1 / / ro - ext4 /dev/sda rw\n2 1 0:2 / /host ro - ext4 /dev/sda rw\n3 1 0:3 / /work rw - ext4 /dev/sda rw",
            // /work and /host as ordinary mounts on a live system.
            "1 0 0:1 / / rw - ext4 /dev/sda rw\n5 1 0:5 / /work rw - ext4 /dev/sdb rw\n6 1 0:6 / /host ro - ext4 /dev/sdc rw",
        ];
        for mounts in layouts {
            assert!(mount_table_finding(mounts).is_none(), "{mounts:?}");
        }
    }

    /// (adapted to the kernel-sign design: the
    /// decision moved to `sandbox_role::answer`, which pins the faked
    /// table with its kernel signs): an empty readable table is never
    /// legitimate (real tables always carry mounts) and must fail
    /// closed. Fails while the matcher returns `None` for `""`.
    #[test]
    fn brk_empty_readable_mountinfo_is_refused() {
        assert!(
            mount_table_finding("").is_some(),
            "an empty table must refuse, got outside"
        );
    }

    /// The sentence findings render wholly in Chinese: no raw English
    /// half-sentence inside a Chinese refusal.
    #[test]
    fn sentence_findings_have_a_wholly_chinese_form() {
        for english in [
            crate::sandbox_role::KERNEL_CONFINED,
            super::mount_table_finding("").as_deref().unwrap(),
        ] {
            let zh = super::localize_sandbox_finding(english);
            assert_ne!(zh, english);
            for word in [
                "kernel",
                "confinement",
                "empty",
                "mount",
                "table",
                "ordinary",
                "terminal",
            ] {
                assert!(!zh.contains(word), "{english} -> {zh}");
            }
        }
        // Paths and variables stay as they are.
        assert_eq!(
            super::localize_sandbox_finding("variable WEFTON_SANDBOX"),
            "variable WEFTON_SANDBOX"
        );
        assert_eq!(
            super::localize_sandbox_finding("mark /run/wefton-sandbox"),
            "mark /run/wefton-sandbox"
        );
    }
}
