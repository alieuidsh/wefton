pub mod chunk;
pub mod embed;
pub mod ingest;
#[allow(missing_docs)]
pub mod keyword;
pub mod media;
pub mod parts;
pub mod query;
pub mod search;
pub mod skips;
pub mod tier2;
pub mod wiki;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord, default_lock_options};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

fn error(code: ErrorCode, message: impl Into<String>) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}
fn io(e: std::io::Error) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}
/// A library folder only its owner enters: `0o700` on creation, whatever the
/// umask. Already-existing folders keep their modes.
fn create_owner_only_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}
fn text(s: impl Into<String>) -> JsonValue {
    JsonValue::String(s.into())
}
fn field<'a>(r: &'a StoredRecord, name: &str) -> Option<&'a str> {
    match r.fields.get(name) {
        Some(JsonValue::String(s)) => Some(s),
        _ => None,
    }
}
pub fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut result = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}
pub fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}
pub fn default_id(root: &Path) -> String {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "lib" } else { slug };
    let slug = slug
        .get(..slug.len().min(57))
        .unwrap_or(slug)
        .trim_end_matches('-');
    let digest = Sha256::digest(root.to_string_lossy().as_bytes());
    format!("{slug}-{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2])
}
pub struct AddRequest {
    pub root: PathBuf,
    pub scope: String,
    pub id: Option<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}
#[allow(missing_docs)]
pub const PDF_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Registry {
    data: PathBuf,
    store: FileStore,
    pdf_timeout: Duration,
}
impl Registry {
    pub fn new(data: PathBuf) -> Self {
        let store = open_file_store(FileStoreOptions {
            dir: data.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        });
        Self {
            data,
            store,
            pdf_timeout: PDF_TIMEOUT,
        }
    }

    #[allow(missing_docs)]
    pub fn with_pdf_timeout(mut self, timeout: Duration) -> Self {
        self.pdf_timeout = timeout;
        self
    }
    fn validate_scope(&self, scope: &str) -> Result<(), WeftonError> {
        if scope == "global" {
            return Ok(());
        }
        let Some(id) = scope.strip_prefix("project:").filter(|s| !s.is_empty()) else {
            return Err(error(ErrorCode::InvalidInput, "invalid library scope"));
        };
        if self.store.get("projects", id)?.is_none() {
            return Err(error(
                ErrorCode::NotFound,
                format!("project not found: {id}"),
            ));
        }
        Ok(())
    }
    pub fn add(&self, request: AddRequest) -> Result<StoredRecord, WeftonError> {
        if !request.root.is_absolute() || !request.root.is_dir() {
            return Err(error(
                ErrorCode::InvalidInput,
                "root must be an existing directory",
            ));
        }
        if request
            .include
            .iter()
            .chain(&request.exclude)
            .any(|s| s.is_empty())
        {
            return Err(error(ErrorCode::InvalidInput, "glob must be non-empty"));
        }
        let id = request.id.unwrap_or_else(|| default_id(&request.root));
        if !valid_id(&id) {
            return Err(error(ErrorCode::InvalidInput, "invalid library id"));
        }
        self.validate_scope(&request.scope)?;
        let index_root = self.data.join("libraries");
        let index = index_root.join(&id);
        let canonical_root = request.root.canonicalize().map_err(io)?;
        let physical_data = physical_path(&self.data)?;
        let physical_index_root = physical_data.join("libraries");
        if request.root.starts_with(&index_root)
            || index_root.starts_with(&request.root)
            || canonical_root.starts_with(&physical_index_root)
            || physical_index_root.starts_with(&canonical_root)
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "library root overlaps the index directory",
            ));
        }
        if index_root
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "index directory must not be a symlink",
            ));
        }
        create_owner_only_dir_all(&self.data).map_err(io)?;
        let _guard = self
            .store
            .acquire_file_lock(Path::new("library-registry.lock"), &default_lock_options())?;
        for existing in self.store.list("libraries", &|_| true)? {
            if field(&existing, "scope") == Some(&request.scope)
                && field(&existing, "root") == canonical_root.to_str()
            {
                return Err(error(
                    ErrorCode::Conflict,
                    format!("library root already registered: {}", existing.id),
                ));
            }
            if existing.id == id {
                return Err(error(
                    ErrorCode::Conflict,
                    format!("library id already registered: {id}"),
                ));
            }
        }
        if index.exists() {
            return Err(error(
                ErrorCode::Conflict,
                "library index directory already exists",
            ));
        }
        create_owner_only_dir_all(&index).map_err(io)?;
        let strings = |v: Vec<String>| JsonValue::Array(v.into_iter().map(text).collect());
        let fields = BTreeMap::from([
            ("scope".into(), text(request.scope)),
            ("root".into(), text(canonical_root.to_string_lossy())),
            ("include".into(), strings(request.include)),
            ("exclude".into(), strings(request.exclude)),
            ("status".into(), text("registered")),
            ("created_at".into(), text(now())),
        ]);
        match self.store.insert("libraries", &InsertRecord { id, fields }) {
            Ok(commit) => Ok(commit.value),
            Err(e) => {
                let _ = std::fs::remove_dir(&index);
                Err(e)
            }
        }
    }
    pub fn list(&self, scope: Option<&str>) -> Result<Vec<StoredRecord>, WeftonError> {
        let mut records = self.store.list("libraries", &|r| {
            scope.is_none_or(|s| field(r, "scope") == Some(s))
        })?;
        records.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(records)
    }
    pub fn remove(&self, id: &str) -> Result<(), WeftonError> {
        if !valid_id(id) {
            return Err(error(ErrorCode::InvalidInput, "invalid library id"));
        }
        if !self.data.is_dir() {
            return Err(error(ErrorCode::NotFound, "library not found"));
        }
        let _guard = self
            .store
            .acquire_file_lock(Path::new("library-registry.lock"), &default_lock_options())?;
        let record = self
            .store
            .get("libraries", id)?
            .ok_or_else(|| error(ErrorCode::NotFound, format!("library not found: {id}")))?;
        let index_root = self.data.join("libraries");
        if index_root
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(error(
                ErrorCode::InvalidInput,
                "index directory must not be a symlink",
            ));
        }
        let index = index_root.join(id);
        if index.symlink_metadata().is_ok() {
            std::fs::remove_dir_all(&index).map_err(io)?;
        }
        self.store.delete("libraries", id, Some(record.version))?;
        Ok(())
    }
}
fn physical_path(path: &Path) -> Result<PathBuf, WeftonError> {
    if path.exists() {
        return path.canonicalize().map_err(io);
    }
    let parent = path
        .parent()
        .ok_or_else(|| error(ErrorCode::InvalidInput, "invalid data directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| error(ErrorCode::InvalidInput, "invalid data directory"))?;
    Ok(physical_path(parent)?.join(name))
}
fn now() -> String {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let days = (d.as_secs() / 86_400) as i64;
    let seconds = d.as_secs() % 86_400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
        d.subsec_millis()
    )
}
