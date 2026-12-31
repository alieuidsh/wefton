#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginTableEntry {
    pub plugin_id: String,
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginTable {
    pub protected_folders: Vec<String>,
    pub runtimes: Vec<crate::signin_store::LoginTableEntry>,
}

pub fn parse_login_table(
    table_json: &str,
) -> Result<crate::signin_store::LoginTable, wefton_foundation::core_error::WeftonError> {
    let invalid = || wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidInput,
        message: "Invalid login table".to_string(),
        details: Default::default(),
    };
    let value: serde_json::Value = serde_json::from_str(table_json).map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    let protected_folders = match object.get("protectedFolders") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(values)) => values
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(invalid()),
    };
    let mut runtimes = Vec::new();
    if let Some(value) = object.get("runtimes").filter(|v| !v.is_null()) {
        let rows = value.as_object().ok_or_else(invalid)?;
        let members = json_members(table_json).ok_or_else(invalid)?;
        let raw = members
            .iter()
            .rev()
            .find(|(name, _)| name == "runtimes")
            .map(|(_, raw)| *raw)
            .ok_or_else(invalid)?;
        let mut names = Vec::<String>::new();
        for (name, _) in json_members(raw).ok_or_else(invalid)? {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names.sort_by_key(|name| {
            let index = name
                .parse::<u32>()
                .ok()
                .filter(|n| *n != u32::MAX && n.to_string() == *name);
            index.map(|n| (0, n)).unwrap_or((1, 0))
        });
        for plugin_id in names {
            let folder = rows
                .get(&plugin_id)
                .and_then(|row| row.as_object())
                .and_then(|row| row.get("folder"))
                .and_then(|v| v.as_str())
                .ok_or_else(invalid)?
                .to_string();
            runtimes.push(LoginTableEntry { plugin_id, folder });
        }
    }
    Ok(LoginTable {
        protected_folders,
        runtimes,
    })
}

fn json_members(input: &str) -> Option<Vec<(String, &str)>> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let ws = |i: &mut usize| {
        while bytes.get(*i).is_some_and(u8::is_ascii_whitespace) {
            *i += 1;
        }
    };
    ws(&mut i);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut out = Vec::new();
    loop {
        ws(&mut i);
        if bytes.get(i) == Some(&b'}') {
            return Some(out);
        }
        let start = i;
        if bytes.get(i) != Some(&b'"') {
            return None;
        }
        i += 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                i += 1;
                break;
            }
            i += 1;
        }
        let name: String = serde_json::from_str(input.get(start..i)?).ok()?;
        ws(&mut i);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        ws(&mut i);
        let start = i;
        let mut depth = 0usize;
        let mut string = false;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if string => {
                    i += 2;
                    continue;
                }
                b'"' => string = !string,
                b'{' | b'[' if !string => depth += 1,
                b'}' | b']' if !string && depth > 0 => depth -= 1,
                b',' | b'}' if !string && depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        out.push((name, input.get(start..i)?.trim()));
        if bytes.get(i) == Some(&b'}') {
            return Some(out);
        }
        if bytes.get(i) != Some(&b',') {
            return None;
        }
        i += 1;
    }
}

/// On Linux the protected bytes are an opaque kernel keyring reference.
pub fn protect_credential(
    value: &[u8],
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        crate::windows_credential::protect(value)
    }
    #[cfg(target_os = "linux")]
    {
        use wefton_state_ports::credentials::credential_reference_text;
        let reference = crate::linux_credential::save(std::path::Path::new("/"), value)?;
        Ok(credential_reference_text(&reference).as_bytes().to_vec())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = value;
        Err(protected_backend_unavailable())
    }
}

pub fn save_api_credential(
    data_dir: &std::path::Path,
    value: &[u8],
) -> Result<
    wefton_state_ports::credentials::CredentialReference,
    wefton_foundation::core_error::WeftonError,
> {
    let valid = std::str::from_utf8(value).is_ok_and(|s| {
        (1..=8192).contains(&s.encode_utf16().count())
            && !s.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n'))
    });
    if !valid || !data_dir.is_absolute() {
        return Err(crate::file_credential_store::error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
        ));
    }
    #[cfg(windows)]
    {
        crate::windows_credential::save(data_dir, value)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_credential::save(data_dir, value)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = data_dir;
        Err(protected_backend_unavailable())
    }
}

#[allow(missing_docs)]
pub fn load_api_credential(
    data_dir: &std::path::Path,
    reference: &wefton_state_ports::credentials::CredentialReference,
) -> Result<Vec<u8>, wefton_foundation::core_error::WeftonError> {
    #[cfg(windows)]
    {
        crate::windows_credential::load(data_dir, reference)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_credential::load(data_dir, reference)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (data_dir, reference);
        Err(crate::file_credential_store::error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
        ))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn protected_backend_unavailable() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not supported in this release".into(),
        details: [(
            "reason".into(),
            JsonValue::String("protected_credential_backend_unavailable".into()),
        )]
        .into_iter()
        .collect(),
    }
}

/// Operations on one runtime's key in the Linux user keyring.
#[cfg(target_os = "linux")]
pub enum ApiKeyringOperation<'a> {
    /// Create or overwrite the key.
    Paste(&'a [u8]),
    /// Check presence without reading the payload.
    Status,
    /// Unlink the key, succeeding if it is already missing.
    Delete,
}

/// The key stored under `name` by [`api_keyring_operation`], if there is one.
#[cfg(target_os = "linux")]
pub fn read_named_api_key(
    data_dir: &std::path::Path,
    name: &str,
) -> Result<Option<Vec<u8>>, wefton_foundation::core_error::WeftonError> {
    crate::linux_credential::read_named(data_dir, name)
}

/// The names of the keys noted for a data folder; read them before it goes.
#[cfg(target_os = "linux")]
pub fn noted_api_keys(data_dir: &std::path::Path) -> Vec<String> {
    crate::linux_credential::noted(data_dir)
}

/// Forget every key kept for a data folder, as when the folder itself goes: how
/// many there were, or as the error how many could not be removed.
#[cfg(target_os = "linux")]
pub fn forget_api_keys(data_dir: &std::path::Path, noted: &[String]) -> Result<usize, usize> {
    crate::linux_credential::forget_all(data_dir, noted)
}

/// Apply a named keyring operation and return whether the key is present.
#[cfg(target_os = "linux")]
pub fn api_keyring_operation(
    data_dir: &std::path::Path,
    runtime: &str,
    operation: ApiKeyringOperation<'_>,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    crate::linux_credential::named(data_dir, runtime, operation)
}

pub struct HostCredentialStore {
    inner: std::sync::Arc<crate::file_credential_store::FileCredentialStore>,
    bindings: std::collections::BTreeMap<String, CredentialIdentityBinding>,
}

pub struct CredentialIdentityBinding {
    root: std::path::PathBuf,
    context: wefton_contracts::usage_records::UsageLaunchContext,
    namespace: String,
    user: String,
}

impl std::fmt::Debug for HostCredentialStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostCredentialStore(<redacted>)")
    }
}
impl std::fmt::Debug for CredentialIdentityBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialIdentityBinding(<redacted>)")
    }
}

pub fn credential_identity_binding(
    data_root: &std::path::Path,
    context: &wefton_contracts::usage_records::UsageLaunchContext,
    namespace: &str,
) -> Result<CredentialIdentityBinding, wefton_foundation::core_error::WeftonError> {
    let (root, user) = crate::file_credential_store::identity(data_root)?;
    if context.effective_os_identity != user
        || context.launch_context_ref.is_empty()
        || namespace.is_empty()
    {
        return Err(crate::file_credential_store::error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
        ));
    }
    Ok(CredentialIdentityBinding {
        root,
        context: context.clone(),
        namespace: namespace.to_owned(),
        user,
    })
}

pub fn host_credential_store(
    data_root: &std::path::Path,
    bindings: Vec<CredentialIdentityBinding>,
) -> Result<HostCredentialStore, wefton_foundation::core_error::WeftonError> {
    let inner = std::sync::Arc::new(crate::file_credential_store::FileCredentialStore::open(
        data_root,
    )?);
    let mut map = std::collections::BTreeMap::new();
    for binding in bindings {
        if binding.root != inner.root
            || binding.user != inner.user
            || map.contains_key(&binding.context.launch_context_ref)
        {
            return Err(crate::file_credential_store::error(
                wefton_foundation::core_error::ErrorCode::Forbidden,
            ));
        }
        map.insert(binding.context.launch_context_ref.clone(), binding);
    }
    Ok(HostCredentialStore {
        inner,
        bindings: map,
    })
}

impl HostCredentialStore {
    fn namespace(
        &self,
        context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<&str, wefton_foundation::core_error::WeftonError> {
        let binding = self
            .bindings
            .get(&context.launch_context_ref)
            .filter(|b| b.context == *context)
            .ok_or_else(|| {
                crate::file_credential_store::error(
                    wefton_foundation::core_error::ErrorCode::Forbidden,
                )
            })?;
        self.inner.check_identity()?;
        Ok(&binding.namespace)
    }
}

impl wefton_state_ports::credentials::CredentialPort for HostCredentialStore {
    fn save(
        &self,
        context: &wefton_contracts::usage_records::UsageLaunchContext,
        value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner.save(context, self.namespace(context)?, value)
    }
    fn acquire(
        &self,
        reference: &wefton_state_ports::credentials::CredentialReference,
        context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        self.inner
            .acquire(reference, context, self.namespace(context)?)
    }
}
