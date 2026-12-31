pub use wefton_contracts::win_acl_records::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AncestorState {
    pub path: String,
    pub listable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreCatalogue {
    roots: Vec<String>,
}

impl StoreCatalogue {
    pub fn new(roots: impl IntoIterator<Item = String>) -> Self {
        let mut roots: Vec<String> = roots
            .into_iter()
            .map(|r| normalize(&r))
            .filter(|r| !r.is_empty())
            .collect();
        roots.sort();
        roots.dedup();
        Self { roots }
    }

    pub fn roots(&self) -> &[String] {
        &self.roots
    }

    pub fn on_or_under(&self, path: &str) -> bool {
        let path = normalize(path);
        self.roots.iter().any(|root| is_within(&path, root))
    }

    pub fn any_under(&self, path: &str) -> bool {
        let path = normalize(path);
        self.roots
            .iter()
            .any(|root| root != &path && is_within(root, &path))
    }
}

pub fn default_store_roots(env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    const TEMPLATES: &[&str] = &[
        "%LOCALAPPDATA%\\Google\\Chrome\\User Data",
        "%LOCALAPPDATA%\\Microsoft\\Edge\\User Data",
        "%LOCALAPPDATA%\\BraveSoftware\\Brave-Browser\\User Data",
        "%APPDATA%\\Mozilla\\Firefox\\Profiles",
        "%APPDATA%\\Microsoft\\Credentials",
        "%LOCALAPPDATA%\\Microsoft\\Credentials",
        "%APPDATA%\\Microsoft\\Protect",
        "%LOCALAPPDATA%\\Microsoft\\Vault",
        "%ProgramData%\\Microsoft\\Vault",
        "%USERPROFILE%\\.gcm",
        "%APPDATA%\\GitHub CLI",
        "%USERPROFILE%\\.codex",
        "%CODEX_HOME%",
        "%USERPROFILE%\\.claude",
        "%APPDATA%\\Claude",
        "%USERPROFILE%\\.copilot",
        "%LOCALAPPDATA%\\github-copilot",
        "%USERPROFILE%\\.grok",
        "%GROK_HOME%",
        "%USERPROFILE%\\.antigravity",
        "%APPDATA%\\Antigravity",
        "%USERPROFILE%\\.ssh",
        "%ProgramData%\\ssh",
        "%USERPROFILE%\\.aws",
        "%USERPROFILE%\\.azure",
        "%USERPROFILE%\\.kube",
        "%USERPROFILE%\\.docker",
        "%USERPROFILE%\\.gnupg",
        "%APPDATA%\\gcloud",
        "%APPDATA%\\terraform.d",
    ];
    TEMPLATES
        .iter()
        .filter_map(|template| {
            let rest = template.strip_prefix('%')?;
            let (name, tail) = rest.split_once('%')?;
            let value = env(name).filter(|v| !v.trim().is_empty())?;
            Some(format!("{}{tail}", value.trim_end_matches(['\\', '/'])))
        })
        .collect()
}

fn normalize(path: &str) -> String {
    let mut s = path.replace('/', "\\");
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_ascii_lowercase()
}

fn is_within(path: &str, root: &str) -> bool {
    path == root
        || (path.starts_with(root)
            && (root.ends_with('\\') || path.as_bytes().get(root.len()) == Some(&b'\\')))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclPlanInput<'a> {
    pub data_dir: &'a str,
    pub ancestors: &'a [AncestorState],
    pub agents: &'a [(String, u32)],
    pub logins: &'a [(String, u32)],
    pub registry_keys: &'a [String],
    pub stores: &'a StoreCatalogue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclPlanRefusal {
    pub reason: &'static str,
    pub subject: String,
}

pub fn plan(input: &AclPlanInput<'_>) -> Result<Vec<AclRow>, AclPlanRefusal> {
    let data = input.data_dir.trim_end_matches('\\');
    if !is_drive_path(data) {
        return Err(refusal("acl_plan_data_dir_invalid", data));
    }
    let mut rows = vec![protect(data), list_only(data), list_only(&spaces_dir(data))];
    for ancestor in input.ancestors.iter().filter(|a| !a.listable) {
        if !is_drive_path(ancestor.path.trim_end_matches('\\')) && !is_volume_root(&ancestor.path) {
            return Err(refusal("acl_plan_ancestor_invalid", &ancestor.path));
        }
        if !is_within(&normalize(data), &normalize(&ancestor.path)) {
            return Err(refusal("acl_plan_ancestor_invalid", &ancestor.path));
        }
        rows.push(traverse_only(&ancestor.path));
    }
    rows.push(AclRow {
        target: AclTarget::File(runtimes_dir(data)),
        kind: AclRowKind::Allow,
        rid: Some(ENVIRONMENT_RID),
        mask: MASK_READ_EXECUTE,
        inherit: INHERIT_DIR,
        owner: RowOwner::Install,
    });
    let mut logins = input.logins.to_vec();
    logins.sort();
    for (runtime, rid) in &logins {
        rows.extend(login_rows(data, runtime, *rid)?);
    }
    let mut agents = input.agents.to_vec();
    agents.sort();
    for (agent, rid) in &agents {
        rows.extend(space_rows(data, agent, *rid)?);
    }
    let mut keys = input.registry_keys.to_vec();
    keys.sort();
    keys.dedup();
    for key in &keys {
        rows.push(registry_deny(key)?);
    }
    check_rows(data, &rows, input.stores)?;
    Ok(rows)
}

pub fn space_rows(data: &str, agent: &str, rid: u32) -> Result<Vec<AclRow>, AclPlanRefusal> {
    if !valid_folder_id(agent) {
        return Err(refusal("acl_plan_agent_invalid", agent));
    }
    if rid < AGENT_RID_BASE {
        return Err(refusal("acl_plan_rid_invalid", agent));
    }
    let path = space_dir(data, agent);
    let owner = RowOwner::Agent(agent.to_string());
    Ok(vec![
        AclRow {
            target: AclTarget::File(path.clone()),
            kind: AclRowKind::Allow,
            rid: Some(rid),
            mask: MASK_FULL,
            inherit: INHERIT_DIR,
            owner: owner.clone(),
        },
        low_label(&path, owner),
    ])
}

pub fn login_rows(data: &str, runtime: &str, rid: u32) -> Result<Vec<AclRow>, AclPlanRefusal> {
    if !valid_folder_id(runtime) {
        return Err(refusal("acl_plan_runtime_invalid", runtime));
    }
    if !(LOGIN_RID_BASE..AGENT_RID_BASE).contains(&rid) {
        return Err(refusal("acl_plan_rid_invalid", runtime));
    }
    let path = login_dir(data, runtime);
    let owner = RowOwner::Login(runtime.to_string());
    Ok(vec![
        AclRow {
            target: AclTarget::File(path.clone()),
            kind: AclRowKind::Allow,
            rid: Some(rid),
            mask: MASK_MODIFY,
            inherit: INHERIT_DIR,
            owner: owner.clone(),
        },
        low_label(&path, owner),
    ])
}

pub fn registry_deny(key: &str) -> Result<AclRow, AclPlanRefusal> {
    let valid = !key.is_empty()
        && key.len() <= 255
        && !key.starts_with('\\')
        && !key.ends_with('\\')
        && !key.contains("\\\\")
        && key.chars().all(|c| !c.is_control());
    if !valid {
        return Err(refusal("acl_plan_regkey_invalid", key));
    }
    Ok(AclRow {
        target: AclTarget::RegistryKey(key.to_string()),
        kind: AclRowKind::Deny,
        rid: Some(ENVIRONMENT_RID),
        mask: MASK_KEY_ALL,
        inherit: CONTAINER_INHERIT,
        owner: RowOwner::Install,
    })
}

pub fn check_rows(
    data: &str,
    rows: &[AclRow],
    stores: &StoreCatalogue,
) -> Result<(), AclPlanRefusal> {
    let control = normalize(&control_dir(data));
    for row in rows {
        let AclTarget::File(path) = &row.target else {
            continue;
        };
        if is_within(&normalize(path), &control) {
            return Err(refusal("acl_plan_control_touched", path));
        }
        let sid_row = matches!(row.kind, AclRowKind::Allow | AclRowKind::Deny);
        if sid_row != row.rid.is_some() {
            return Err(refusal("acl_plan_row_invalid", path));
        }
        if matches!(row.kind, AclRowKind::Allow | AclRowKind::Label)
            && (stores.on_or_under(path) || (row.inherit != 0 && stores.any_under(path)))
        {
            return Err(refusal("acl_plan_store_touched", path));
        }
    }
    Ok(())
}

fn protect(data: &str) -> AclRow {
    AclRow {
        target: AclTarget::File(data.to_string()),
        kind: AclRowKind::Protect,
        rid: None,
        mask: MASK_FULL,
        inherit: INHERIT_DIR,
        owner: RowOwner::Install,
    }
}

fn list_only(path: &str) -> AclRow {
    AclRow {
        target: AclTarget::File(if is_volume_root(path) {
            path.to_string()
        } else {
            path.trim_end_matches('\\').to_string()
        }),
        kind: AclRowKind::Allow,
        rid: Some(ENVIRONMENT_RID),
        mask: MASK_LIST_ONLY,
        inherit: INHERIT_NONE,
        owner: RowOwner::Install,
    }
}

fn traverse_only(path: &str) -> AclRow {
    AclRow {
        mask: MASK_TRAVERSE_ONLY,
        ..list_only(path)
    }
}

fn low_label(path: &str, owner: RowOwner) -> AclRow {
    AclRow {
        target: AclTarget::File(path.to_string()),
        kind: AclRowKind::Label,
        rid: None,
        mask: LABEL_NO_WRITE_UP,
        inherit: INHERIT_DIR,
        owner,
    }
}

fn is_volume_root(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

fn is_drive_path(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2] == b'\\'
        && !path.contains('/')
        && !path
            .split('\\')
            .skip(1)
            .any(|s| s.is_empty() || s == "." || s == "..")
        && !path
            .chars()
            .any(|c| c.is_control() || matches!(c, '*' | '?' | '"' | '<' | '>' | '|'))
        && !path[2..].contains(':')
}

fn refusal(reason: &'static str, subject: &str) -> AclPlanRefusal {
    AclPlanRefusal {
        reason,
        subject: subject.to_string(),
    }
}

pub fn refusal_text(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "acl_plan_data_dir_invalid" => (
            "the data folder must be an absolute drive-letter path",
            "資料資料夾必須是含磁碟代號的絕對路徑",
        ),
        "acl_plan_ancestor_invalid" => (
            "an ancestor of the data folder is not a valid parent path",
            "資料資料夾的上層路徑無效",
        ),
        "acl_plan_agent_invalid" => (
            "the agent id cannot name a folder",
            "代理代號不能當成資料夾名稱",
        ),
        "acl_plan_runtime_invalid" => (
            "the runtime id cannot name a folder",
            "執行環境代號不能當成資料夾名稱",
        ),
        "acl_plan_rid_invalid" => (
            "the identity number is outside its range",
            "身分編號超出範圍",
        ),
        "acl_plan_regkey_invalid" => (
            "the registry key path is not a valid HKCU key",
            "登錄機碼路徑不是有效的 HKCU 機碼",
        ),
        "acl_plan_control_touched" => (
            "no wefton identity may be granted inside the control folder",
            "控制資料夾內不可授權任何 wefton 身分",
        ),
        "acl_plan_row_invalid" => (
            "an access row has an inconsistent identity",
            "存取規則的身分不一致",
        ),
        "acl_plan_store_touched" => (
            "an allow rule would reach a credential store",
            "允許規則會碰到憑證存放處",
        ),
        _ => ("access plan refused", "存取計畫被拒絕"),
    }
}
