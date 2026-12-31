use std::collections::BTreeMap;
use std::path::Path;
use wefton_contracts::acp_manifest_facts::{CREDENTIAL_NAMES, HOME_MASK_DIRS};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_path_key::{path_key, path_key_text};
use wefton_foundation::redact::held_value_registry;

pub use wefton_contracts::isolation_plan::{MountAccess, MountPlanEntry as MountPlan};

const PROTECTED_BASENAMES: [&str; 5] = [
    "secret.key",
    "secrets.env",
    wefton_foundation::LEGACY_AUDIT_LOG_FILE,
    wefton_foundation::AUDIT_LOG_FILE,
    "audit-segments.json",
];

pub struct HostMaskInputs<'a> {
    pub user_homes: &'a [String],
    pub data_dir: &'a str,

    pub login_dirs: &'a [String],
    pub host_login_dir: Option<&'a str>,
}

pub fn compute_mounts(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    role: &str,
    host: &HostMaskInputs<'_>,
) -> Result<Vec<crate::mount_plan::MountPlan>, wefton_foundation::core_error::WeftonError> {
    let writable = check_grant(policy, role)?;
    let Some(work_root) = policy.approved_root_identities.first() else {
        return Err(no_approved_root());
    };
    let access = if writable {
        MountAccess::ReadWrite
    } else {
        MountAccess::ReadOnly
    };
    let work = MountPlan {
        source: work_root.clone(),
        target: "/work".to_string(),
        access,
        alias: None,
    };
    validate_mount_approved(&work, &policy.approved_root_identities)?;
    let mut mounts = vec![work];
    // The dispatcher's whole view is its pack folder at /work: no references, no host view, so
    // no masks either.
    if role == "dispatcher" {
        return Ok(mounts);
    }
    let mut aliases: Vec<String> = Vec::new();
    for root in &policy.reference_roots {
        check_ref_host_path(Path::new(root), &policy.approved_root_identities)?;
        let Some(base) = lexical(root).segments.last().cloned() else {
            return Err(ref_refused());
        };
        let mut alias = base.clone();
        let mut index = 2;
        while aliases.contains(&alias.to_lowercase()) {
            alias = format!("{base}.{index}");
            index += 1;
        }
        aliases.push(alias.to_lowercase());
        mounts.push(MountPlan {
            source: root.clone(),
            target: ref_mount_target(&alias),
            access: MountAccess::ReadOnly,
            alias: Some(alias),
        });
    }
    // Empty: the launch puts only the project and what was opened into it.
    mounts.push(MountPlan {
        source: String::new(),
        target: "/host".into(),
        access: MountAccess::ReadOnly,
        alias: None,
    });
    mounts.extend(host_masks(host)?);
    Ok(mounts)
}

pub fn external_login_dir(sign_in_store_access_ref: &str, state_identity: &str) -> Option<String> {
    if let Some(rest) = drive_prefix(sign_in_store_access_ref) {
        let file = sign_in_store_access_ref.trim_end_matches(['/', '\\']);
        let state = state_identity
            .trim_end_matches(['/', '\\'])
            .replace('\\', "/");
        if file
            .replace('\\', "/")
            .eq_ignore_ascii_case(&format!("{state}/auth.json"))
        {
            return None;
        }
        let suffix = rest.trim_end_matches(['/', '\\']);
        let index = suffix.rfind(['/', '\\'])?;
        return Some(sign_in_store_access_ref[..2 + index.max(1)].to_owned());
    }

    let file = Path::new(sign_in_store_access_ref);
    if !(file.is_absolute() || sign_in_store_access_ref.starts_with('/'))
        || file == Path::new(state_identity).join("auth.json")
    {
        return None;
    }
    file.parent().and_then(Path::to_str).map(str::to_owned)
}

pub fn masked_host_prefixes(host: &HostMaskInputs<'_>) -> Result<Vec<String>, WeftonError> {
    let mut prefixes = Vec::new();
    for mount in host_masks(host)? {
        match mount.access {
            MountAccess::MaskDirectory | MountAccess::MaskFile => {
                if let Some(path) = mount.target.strip_prefix("/host") {
                    prefixes.push(path.to_string());
                }
            }
            MountAccess::ReadOnly | MountAccess::ReadWrite => {}
        }
    }
    Ok(prefixes)
}

pub fn host_masks(host: &HostMaskInputs<'_>) -> Result<Vec<MountPlan>, WeftonError> {
    let mut mounts = Vec::new();
    for home in host.user_homes {
        if home != "/" {
            validate_mask_path(home)?;
        }
        for name in HOME_MASK_DIRS {
            add_mask(
                &mut mounts,
                &join_mask(home, name),
                MountAccess::MaskDirectory,
            )?;
        }
        for name in CREDENTIAL_NAMES {
            add_mask(&mut mounts, &join_mask(home, name), MountAccess::MaskFile)?;
        }
    }
    // Whole: no launch shows anything of wefton's data folder.
    add_mask(&mut mounts, host.data_dir, MountAccess::MaskDirectory)?;
    for path in host.login_dirs {
        if !crate::launch_plan::is_login_volume(path) {
            add_mask(&mut mounts, path, MountAccess::MaskDirectory)?;
            add_mask(
                &mut mounts,
                &join_mask(path, "auth.json"),
                MountAccess::MaskFile,
            )?;
        }
    }
    if let Some(path) = host.host_login_dir {
        add_mask(&mut mounts, path, MountAccess::MaskDirectory)?;
        add_mask(
            &mut mounts,
            &join_mask(path, "auth.json"),
            MountAccess::MaskFile,
        )?;
    }
    Ok(mounts)
}

fn join_mask(base: &str, name: &str) -> String {
    let separator = if base.contains('\\') { '\\' } else { '/' };
    format!("{}{separator}{name}", base.trim_end_matches(separator))
}

fn add_mask(
    mounts: &mut Vec<MountPlan>,
    path: &str,
    access: MountAccess,
) -> Result<(), WeftonError> {
    validate_mask_path(path)?;
    let spelling = lexical(path).text();
    let target = if spelling.starts_with('/') {
        format!("/host{spelling}")
    } else {
        format!("/host/{spelling}")
    };
    if let Some(existing) = mounts.iter().find(|mount| mount.target == target) {
        if existing.access != access {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "host_mask_invalid: conflicting host mask types",
                &[("reason", text_value("host_mask_invalid"))],
            ));
        }
    } else {
        mounts.push(MountPlan {
            source: String::new(),
            target,
            access,
            alias: None,
        });
    }
    Ok(())
}

fn validate_mask_path(path: &str) -> Result<(), WeftonError> {
    let drive = drive_prefix(path);
    let rest = drive.unwrap_or(path);
    let separator = if rest.starts_with('\\') { '\\' } else { '/' };
    let other = if separator == '/' { '\\' } else { '/' };
    // SAFETY: Check the original spelling before lexical normalization erases namespace prefixes or mixed separators.
    if (drive.is_none() && (!rest.starts_with('/') || rest.starts_with("//")))
        || rest.contains([other, ':', ',', '\0', '\n', '\r'])
        || rest.trim_matches(separator).is_empty()
        || rest.split(separator).any(|part| {
            part == "." || part == ".." || (drive.is_some() && part.ends_with(['.', ' ']))
        })
    {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "host_mask_invalid: invalid host mask path",
            &[("reason", text_value("host_mask_invalid"))],
        ));
    }
    Ok(())
}

fn drive_prefix(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\'))
    .then(|| &text[2..])
}

pub fn validate_mount_approved(
    mount: &crate::mount_plan::MountPlan,
    approved_roots: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let source = key_of(&lexical(&mount.source).text());
    let approved = approved_roots.iter().any(|root| {
        let lx = lexical(root);
        !lx.segments.is_empty() && within(&source, &key_of(&lx.text()))
    });
    if approved {
        Ok(())
    } else {
        Err(refusal(
            ErrorCode::Forbidden,
            &format!(
                "mount_outside_approved: worktree \"{}\" is not an approved folder",
                last_name(&mount.source)
            ),
            &[("reason", text_value("mount_outside_approved"))],
        ))
    }
}

pub fn validate_data_mounts(
    _policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    mounts: &[crate::iso_policy::DataMount],
    protected_paths: &[String],
    env_dir: Option<&str>,
    _fs: &dyn wefton_state_ports::filesystem::FilesystemPort,
) -> Result<Vec<crate::iso_policy::DataMount>, wefton_foundation::core_error::WeftonError> {
    let protected: Vec<(String, bool)> = protected_paths
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| {
            let text = match _fs.real_path(Path::new(p)) {
                Ok(real) => real
                    .to_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| p.clone()),
                Err(_) => p.clone(),
            };
            let lx = lexical(&text);
            (key_of(&lx.text()), lx.segments.is_empty())
        })
        .collect();
    let mut out = Vec::with_capacity(mounts.len());
    for mount in mounts {
        let unreadable = || {
            data_refusal(
                ErrorCode::InvalidInput,
                &format!(
                    "data mount {} must be an existing readable directory",
                    mount.name
                ),
                "data_mount_unreadable",
                &mount.name,
            )
        };
        let Ok(real) = _fs.real_path(Path::new(&mount.host)) else {
            return Err(unreadable());
        };
        if _fs.readable_dir(&real) != Ok(true) {
            return Err(unreadable());
        }
        let Some(host) = real.to_str().map(str::to_string) else {
            return Err(unreadable());
        };
        let key = key_of(&lexical(&host).text());
        if protected
            .iter()
            .any(|(pk, root)| *root || within(&key, pk) || within(pk, &key))
        {
            return Err(data_refusal(
                ErrorCode::Forbidden,
                &format!("data mount {} overlaps a protected folder", mount.name),
                "data_mount_protected",
                &mount.name,
            ));
        }
        if env_dir.is_some_and(|env| collides(env, &mount.name)) {
            return Err(data_refusal(
                ErrorCode::InvalidInput,
                &format!("data mount {} overlaps the project environment", mount.name),
                "data_mount_collision",
                &mount.name,
            ));
        }
        out.push(crate::iso_policy::DataMount {
            name: mount.name.clone(),
            host,
            agents: mount.agents.clone(),
        });
    }
    Ok(out)
}

pub fn check_ref_host_path(
    host_path: &std::path::Path,
    approved_roots: &[String],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let Some(raw) = host_path.to_str() else {
        return Err(ref_refused());
    };

    if raw.is_empty() || raw.contains([',', '"', '\r', '\n', '\0']) {
        return Err(ref_refused());
    }
    let forward = raw.replace('\\', "/");
    let has_drive = forward.len() >= 3
        && forward.as_bytes()[0].is_ascii_alphabetic()
        && forward[1..].starts_with(":/");
    if !has_drive && !forward.starts_with('/') {
        return Err(ref_refused());
    }
    if has_drive && platform() != "win32" {
        return Err(ref_refused());
    }
    let after_drive = if has_drive {
        &forward[2..]
    } else {
        &forward[..]
    };
    if after_drive.contains(':') {
        return Err(ref_refused());
    }
    let lx = lexical(&forward);
    if lx
        .segments
        .iter()
        .any(|s| s.eq_ignore_ascii_case(".git") || s.eq_ignore_ascii_case("audit-segments"))
    {
        return Err(ref_refused());
    }
    if lx.segments.last().is_some_and(|s| {
        PROTECTED_BASENAMES
            .iter()
            .any(|p| s.eq_ignore_ascii_case(p))
            || is_audit_segment(s)
    }) {
        return Err(ref_refused());
    }
    let canonical = key_of(&lx.text());
    let inside = approved_roots.iter().any(|root| {
        let r = lexical(root);
        !r.segments.is_empty() && within(&canonical, &key_of(&r.text()))
    });
    if inside { Ok(()) } else { Err(ref_refused()) }
}

pub fn ref_mount_target(alias: &str) -> String {
    format!("/ref/{alias}")
}

pub(crate) fn check_grant(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
    role: &str,
) -> Result<bool, WeftonError> {
    if crate::iso_policy::role_never_runs(role) {
        return Err(refusal(
            ErrorCode::Forbidden,
            "The leader is your own agent and is not run by wefton; use it to send work to workers and reviewers.",
            &[(
                "reason",
                text_value(crate::iso_policy::IDENTITY_ONLY_REASON),
            )],
        ));
    }
    if !matches!(
        role,
        "worker" | "engineer" | "reviewer" | "researcher" | "dispatcher" | "integrator"
    ) {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "role must be worker, reviewer, researcher or dispatcher",
            &[],
        ));
    }
    if role != policy.role {
        return Err(refusal(
            ErrorCode::InvalidInput,
            "policy role does not match the requested role",
            &[],
        ));
    }
    match policy.work_access.as_str() {
        "rw" if matches!(role, "worker" | "engineer") => Ok(true),
        "rw" => Err(refusal(
            ErrorCode::Forbidden,
            "role cannot write to its worktree",
            &[],
        )),
        "ro" => Ok(false),
        _ => Err(refusal(
            ErrorCode::InvalidInput,
            "work_access must be rw or ro",
            &[],
        )),
    }
}

pub(crate) fn no_approved_root() -> WeftonError {
    refusal(
        ErrorCode::Forbidden,
        "mount_outside_approved: no approved worktree",
        &[("reason", text_value("mount_outside_approved"))],
    )
}

pub(crate) fn refusal(
    code: ErrorCode,
    message: &str,
    details: &[(&str, JsonValue)],
) -> WeftonError {
    let map: BTreeMap<String, JsonValue> = details
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    wefton_error(code, message, &map, &held_value_registry())
}

fn text_value(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn data_refusal(code: ErrorCode, message: &str, reason: &str, name: &str) -> WeftonError {
    refusal(
        code,
        message,
        &[("reason", text_value(reason)), ("name", text_value(name))],
    )
}

fn ref_refused() -> WeftonError {
    refusal(
        ErrorCode::InvalidInput,
        "ref_path_refused: reference host path is not allowed",
        &[("reason", text_value("ref_path_refused"))],
    )
}

fn platform() -> &'static str {
    if cfg!(windows) { "win32" } else { "linux" }
}

struct Lexical {
    drive: String,
    absolute: bool,
    segments: Vec<String>,
}

impl Lexical {
    fn text(&self) -> String {
        let mut out = self.drive.clone();
        if self.absolute {
            out.push('/');
        }
        out.push_str(&self.segments.join("/"));
        out
    }
}

fn lexical(path: &str) -> Lexical {
    let mut text = path.replace('\\', "/");
    if let Some(rest) = text.strip_prefix("//?/") {
        text = rest.to_string();
    }
    let has_drive =
        text.len() >= 2 && text.as_bytes()[0].is_ascii_alphabetic() && text.as_bytes()[1] == b':';
    let (drive, rest) = if has_drive {
        (text[..2].to_string(), text[2..].to_string())
    } else {
        (String::new(), text)
    };
    let absolute = rest.starts_with('/');
    let mut segments: Vec<String> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|s| s != "..") {
                    segments.pop();
                } else if !absolute {
                    segments.push("..".to_string());
                }
            }
            other => segments.push(other.to_string()),
        }
    }
    Lexical {
        drive,
        absolute,
        segments,
    }
}

fn key_of(text: &str) -> String {
    path_key_text(&path_key(text, platform())).to_string()
}

fn within(child: &str, root: &str) -> bool {
    child == root
        || child
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn last_name(path: &str) -> String {
    lexical(path)
        .segments
        .last()
        .cloned()
        .unwrap_or_else(|| "(root)".to_string())
}

fn collides(env: &str, name: &str) -> bool {
    let e = lexical(env).text();
    e == "/data" || e == format!("/data/{name}") || e.starts_with(&format!("/data/{name}/"))
}

fn is_audit_segment(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let Some(numbers) = name
        .strip_prefix("audit-")
        .and_then(|s| s.strip_suffix(".log"))
    else {
        return false;
    };
    let Some((first, last)) = numbers.split_once('-') else {
        return false;
    };
    !first.is_empty()
        && !last.is_empty()
        && first.bytes().all(|b| b.is_ascii_digit())
        && last.bytes().all(|b| b.is_ascii_digit())
}
