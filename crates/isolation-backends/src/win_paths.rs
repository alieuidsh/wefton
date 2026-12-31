use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_path_key::{path_key, path_key_text};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogicalAlias {
    Work,
    Ref(String),
    Review,
    WorkEvidence,
    AgentState,
    SignIn,
    GitMetadataRoot(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantedAccess {
    ReadOnly,
    Writable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePathGrant {
    pub alias: crate::win_paths::LogicalAlias,
    pub native_path: std::path::PathBuf,
    pub access: crate::win_paths::GrantedAccess,
}

pub fn canonicalize_native_path(
    path: &std::path::Path,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    std::fs::canonicalize(path)
        .map_err(|_| refusal(ErrorCode::IoError, "io_error", "cannot resolve path"))
}

pub fn check_escape(
    canonical: &std::path::Path,
    approved_roots: &[std::path::PathBuf],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let text = canonical.to_string_lossy();
    let path = lexical(&text);
    if approved_roots
        .iter()
        .any(|root| within(&lexical(&root.to_string_lossy()), &path))
    {
        return Ok(());
    }
    Err(refusal(
        ErrorCode::Forbidden,
        "policy_denied",
        "path is outside the approved roots",
    ))
}

pub fn map_native_paths(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
) -> Result<Vec<crate::win_paths::NativePathGrant>, wefton_foundation::core_error::WeftonError> {
    if policy.role == "reviewer" && !policy.git_metadata_roots.is_empty() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "reviewers get no shared Git metadata grants",
        ));
    }
    if policy.role == "reviewer"
        && let Some(grants) = map_sealed_reviewer(policy)?
    {
        return Ok(grants);
    }
    let access = match (policy.role.as_str(), policy.work_access.as_str()) {
        ("worker" | "engineer", "rw") => GrantedAccess::Writable,
        ("worker" | "engineer" | "reviewer" | "researcher" | "dispatcher" | "integrator", "ro") => {
            GrantedAccess::ReadOnly
        }
        _ => {
            return Err(refusal(
                ErrorCode::InvalidInput,
                "invalid_input",
                "role and work access are not a granted pair",
            ));
        }
    };
    let work = match policy.approved_root_identities.first() {
        Some(first) => granted_root(first)?,
        None => {
            return Err(refusal(
                ErrorCode::Forbidden,
                "policy_denied",
                "the /work alias needs an approved root",
            ));
        }
    };
    for root in policy.approved_root_identities.iter().skip(1) {
        granted_root(root)?;
    }
    let mut grants = vec![NativePathGrant {
        alias: LogicalAlias::Work,
        native_path: work,
        access: access.clone(),
    }];
    for root in &policy.reference_roots {
        let native_path = granted_root(root)?;
        add_root(
            &mut grants,
            native_path,
            LogicalAlias::Ref,
            GrantedAccess::ReadOnly,
        );
    }
    for root in &policy.git_metadata_roots {
        let native_path = granted_root(root)?;
        add_root(
            &mut grants,
            native_path,
            LogicalAlias::GitMetadataRoot,
            access.clone(),
        );
    }
    Ok(grants)
}

fn map_sealed_reviewer(
    policy: &wefton_contracts::platform_policy_records::EffectivePolicy,
) -> Result<Option<Vec<crate::win_paths::NativePathGrant>>, WeftonError> {
    if policy.work_access != "rw" {
        return Ok(None);
    }
    let [copy] = policy.approved_root_identities.as_slice() else {
        return Ok(None);
    };
    let [first, second] = policy.review_roots.as_slice() else {
        return Ok(None);
    };
    if first != copy {
        return Ok(None);
    }
    if !policy.git_metadata_roots.is_empty() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "reviewers get no shared Git metadata grants",
        ));
    }
    if !policy.data_mounts.is_empty() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "reviewers get no integration mounts",
        ));
    }
    if !policy.reference_roots.is_empty() {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "reviewers get no external references",
        ));
    }
    let copy_path = granted_root(copy)?;
    let scratch_path = granted_root(second)?;
    if copy_path == scratch_path
        || copy_path.starts_with(&scratch_path)
        || scratch_path.starts_with(&copy_path)
    {
        return Err(refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "review copy and scratch must be disjoint",
        ));
    }
    Ok(Some(vec![
        NativePathGrant {
            alias: LogicalAlias::Review,
            native_path: copy_path,
            access: GrantedAccess::ReadOnly,
        },
        NativePathGrant {
            alias: LogicalAlias::Work,
            native_path: scratch_path,
            access: GrantedAccess::Writable,
        },
    ]))
}

fn refusal(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(code, message, &details, &held_value_registry())
}

fn safe_name(text: &str) -> &str {
    text.rsplit(['\\', '/'])
        .find(|part| !part.is_empty())
        .unwrap_or("")
}

fn alias_of(path: &Path) -> String {
    safe_name(&path.to_string_lossy()).to_string()
}

fn granted_root(text: &str) -> Result<PathBuf, WeftonError> {
    canonicalize_native_path(Path::new(text)).map_err(|_| {
        refusal(
            ErrorCode::Forbidden,
            "policy_denied",
            "root cannot be granted",
        )
    })
}

fn alias_name(alias: &LogicalAlias) -> &str {
    match alias {
        LogicalAlias::Ref(name) | LogicalAlias::GitMetadataRoot(name) => name,
        _ => "",
    }
}

fn add_root(
    grants: &mut Vec<NativePathGrant>,
    native_path: PathBuf,
    kind: fn(String) -> LogicalAlias,
    access: GrantedAccess,
) {
    let same_kind = |alias: &LogicalAlias| {
        std::mem::discriminant(alias) == std::mem::discriminant(&kind(String::new()))
    };
    if grants
        .iter()
        .any(|g| same_kind(&g.alias) && g.native_path == native_path)
    {
        return;
    }
    let base = alias_of(&native_path);
    let mut name = base.clone();
    let mut suffix = 2;
    while grants
        .iter()
        .any(|g| same_kind(&g.alias) && alias_name(&g.alias) == name)
    {
        name = format!("{base}-{suffix}");
        suffix += 1;
    }
    grants.push(NativePathGrant {
        alias: kind(name),
        native_path,
        access,
    });
}

struct Lexical {
    prefix: String,
    parts: Vec<String>,
}

fn fold(text: &str) -> String {
    path_key_text(&path_key(text, "win32")).to_string()
}

fn strip_ci<'a>(text: &'a str, head: &str) -> Option<&'a str> {
    let front = text.get(..head.len())?;
    if front.eq_ignore_ascii_case(head) {
        Some(&text[head.len()..])
    } else {
        None
    }
}

fn lexical(text: &str) -> Lexical {
    let mut s = text.replace('/', "\\");
    let mut verbatim = false;
    for head in ["\\\\?\\", "\\\\.\\"] {
        if let Some(rest) = strip_ci(&s, head) {
            s = rest.to_string();
            verbatim = true;
            break;
        }
    }
    if let Some(rest) = strip_ci(&s, "UNC\\").filter(|_| verbatim) {
        s = format!("\\\\{rest}");
    }
    let (prefix, rest) = match s.strip_prefix("\\\\") {
        Some(unc) => {
            let mut it = unc.splitn(3, '\\');
            let server = it.next().unwrap_or("");
            let share = it.next().unwrap_or("");
            let tail = it.next().unwrap_or("").to_string();
            (format!("\\\\{}\\{}", fold(server), fold(share)), tail)
        }
        None => {
            let b = s.as_bytes();
            if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
                (fold(&s[..2]), s[2..].to_string())
            } else {
                (String::new(), s.clone())
            }
        }
    };
    let mut parts: Vec<String> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| last != "..") {
                    parts.pop();
                } else {
                    parts.push("..".to_string());
                }
            }
            name => parts.push(fold(name)),
        }
    }
    Lexical { prefix, parts }
}

fn within(root: &Lexical, path: &Lexical) -> bool {
    root.prefix == path.prefix && path.parts.starts_with(&root.parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
    use wefton_contracts::platform_records::PlatformScope;

    fn policy(work: &str) -> EffectivePolicy {
        EffectivePolicy {
            interface_revision: "test".into(),
            schema_version: 1,
            request_id: "req".into(),
            scope: PlatformScope {
                os: "windows".into(),
                user_identity: "user".into(),
                data_dir_identity: "data".into(),
                project_id: None,
            },
            reason_code: "test".into(),
            actor_ref: "actor".into(),
            authorization_revision: 1,
            policy_revision: 1,
            role: "worker".into(),
            work_access: "rw".into(),
            approved_root_identities: vec![work.into()],
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state".into(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in".into(),
            install_identity: "install".into(),
            env_name_allowlist: Vec::new(),
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::None,
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: Default::default(),
            stop_intent_revision: 0,
        }
    }

    #[test]
    fn container_grants_cover_only_policy_roots_never_the_admission_store() {
        let root =
            std::env::temp_dir().join(format!("wefton-winegress2-winpaths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::create_dir_all(root.join("data").join("runtimes")).unwrap();
        let root = root.canonicalize().unwrap();
        let work = root.join("work");
        let store = root.join("data").join("runtimes");
        let grants = map_native_paths(&policy(work.to_str().unwrap())).unwrap();
        assert_eq!(grants.len(), 1, "only the work root is granted: {grants:?}");
        for grant in &grants {
            assert!(
                !store.starts_with(&grant.native_path),
                "no grant may cover the admission store: {grant:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
