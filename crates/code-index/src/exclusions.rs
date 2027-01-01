//! Code-index exclusions and skip counters.
//!
//! Rules enforced on tracked git tree inputs (never reading the working tree):
//! - Sandbox red-list paths compiled by the shared `wefton_isolation_backends::red_list_rules`
//!   engine (same catalogue, `<data>/red-list.txt` bare patterns + `!` exceptions, `$VAR`/XDG
//!   expansion, ancestor matching, and fail-closed validation), matched both repository-relative
//!   and absolute (`repo_root/path`).
//! - Secret-shaped filenames (`*.pem`, `*.key`, `id_*`, `.env*`, `*.pfx`, `*credentials*`, `*.kdbx`)
//!   in one user-extendable table.
//! - Files strictly over 1 MiB (`> 1_048_576` bytes) skipped (`exact 1 MiB` is allowed).
//! - Binary files (NUL byte in the first 8 KiB, or invalid UTF-8) skipped.
//! - Lock files skipped.
//! - Generated and vendored files receive Layer I0 (`files` row) only.
//! - Every skip is counted by reason in `meta` and exposed by `index status`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_isolation_backends::red_list_rules::{CompiledRedList, RedListMatch, windows_red_path};

use crate::bilingual_error;

/// Exact maximum file size indexed (1 MiB inclusive; > 1 MiB is skipped as `too_large`).
pub const MAX_INDEXED_FILE_BYTES: u64 = 1_048_576;

/// Prefix length scanned for NUL bytes to detect binary files (8 KiB).
pub const BINARY_PROBE_BYTES: usize = 8 * 1024;

/// Default secret-shaped filename globs (user-extendable table): the one
/// list in `wefton-foundation`, shared with the document library.
pub use wefton_foundation::secret_names::DEFAULT_SECRET_PATTERNS;

const LOCK_FILENAMES: &[&str] = &[
    "cargo.lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "poetry.lock",
    "pipfile.lock",
    "gemfile.lock",
    "composer.lock",
    "go.sum",
    "flake.lock",
    "packages.lock.json",
    "bun.lock",
    "bun.lockb",
    "mix.lock",
    "podfile.lock",
    "package.resolved",
    "uv.lock",
    "pdm.lock",
    "gradle.lockfile",
    "pubspec.lock",
];

const VENDORED_OR_GENERATED_DIRS: &[&str] = &[
    "vendor",
    "_vendor",
    "third_party",
    "node_modules",
    "generated",
    "gen",
    "__generated__",
];

const GENERATED_SUFFIXES: &[&str] = &[
    ".generated.rs",
    ".generated.ts",
    ".generated.js",
    ".generated.go",
    ".generated.py",
    ".generated.cs",
    ".pb.go",
    ".pb.rs",
    "_pb2.py",
    ".g.dart",
    ".g.cs",
    ".designer.cs",
    ".min.js",
    ".min.css",
];

const GENERATED_MARKERS: &[&str] = &[
    "code generated",
    "@generated",
    "do not edit",
    "auto-generated",
    "automatically generated",
];

/// Reason why a tracked git tree entry was excluded from indexing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkipReason {
    RedListed,
    SecretName,
    UserExcluded,
    TooLarge,
    Binary,
    LockFile,
    NonRegular,
    ParserFailed,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RedListed => "red_listed",
            Self::SecretName => "secret_name",
            Self::UserExcluded => "user_excluded",
            Self::TooLarge => "too_large",
            Self::Binary => "binary",
            Self::LockFile => "lock_file",
            Self::NonRegular => "non_regular",
            Self::ParserFailed => "parser_failed",
        }
    }
}

/// Classification outcome for a tracked git entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDisposition {
    IndexFull,
    IndexI0Only,
    Skip(SkipReason),
}

/// Deterministic per-reason skip counters persisted in `meta.skip_counts_json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkipCounts {
    pub red_listed: u64,
    pub secret_name: u64,
    pub user_excluded: u64,
    pub too_large: u64,
    pub binary: u64,
    pub lock_file: u64,
    pub non_regular: u64,
    pub parser_failed: u64,
    pub i0_only_generated_or_vendored: u64,
}

impl SkipCounts {
    pub fn record_skip(&mut self, reason: SkipReason) {
        match reason {
            SkipReason::RedListed => self.red_listed += 1,
            SkipReason::SecretName => self.secret_name += 1,
            SkipReason::UserExcluded => self.user_excluded += 1,
            SkipReason::TooLarge => self.too_large += 1,
            SkipReason::Binary => self.binary += 1,
            SkipReason::LockFile => self.lock_file += 1,
            SkipReason::NonRegular => self.non_regular += 1,
            SkipReason::ParserFailed => self.parser_failed += 1,
        }
    }

    pub fn total_skipped(&self) -> u64 {
        self.red_listed
            + self.secret_name
            + self.user_excluded
            + self.too_large
            + self.binary
            + self.lock_file
            + self.non_regular
            + self.parser_failed
    }

    pub fn to_json(&self) -> Value {
        json!({
            "red_listed": self.red_listed,
            "secret_name": self.secret_name,
            "user_excluded": self.user_excluded,
            "too_large": self.too_large,
            "binary": self.binary,
            "lock_file": self.lock_file,
            "non_regular": self.non_regular,
            "parser_failed": self.parser_failed,
            "i0_only_generated_or_vendored": self.i0_only_generated_or_vendored,
            "total_skipped": self.total_skipped(),
        })
    }

    pub fn from_json(value: &Value) -> Result<Self, WeftonError> {
        let obj = value.as_object().ok_or_else(|| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "index_skip_counts_corrupt",
                "skip_counts_json is not an object",
                "skip_counts_json 不是有效的 JSON 物件",
            )
        })?;
        let req_u64 = |k: &str| -> Result<u64, WeftonError> {
            obj.get(k).and_then(Value::as_u64).ok_or_else(|| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_skip_counts_corrupt",
                    &format!("skip_counts_json missing integer `{k}`"),
                    &format!("skip_counts_json 缺少整數欄位 `{k}`"),
                )
            })
        };
        Ok(Self {
            red_listed: req_u64("red_listed")?,
            secret_name: req_u64("secret_name")?,
            user_excluded: req_u64("user_excluded")?,
            too_large: req_u64("too_large")?,
            binary: req_u64("binary")?,
            lock_file: req_u64("lock_file")?,
            non_regular: req_u64("non_regular")?,
            parser_failed: req_u64("parser_failed")?,
            i0_only_generated_or_vendored: req_u64("i0_only_generated_or_vendored")?,
        })
    }
}

/// Configuration for building an `ExclusionEngine`.
#[derive(Debug, Clone, Default)]
pub struct ExclusionConfig {
    /// Compile the built-in catalogue alone, without `<data>/red-list.txt`.
    pub catalogue_only: bool,
    /// Optional `<data>` directory (to load `<data>/red-list.txt` and `<data>/index-exclusions.txt`).
    pub data_dir: Option<PathBuf>,
    /// User home directories used to expand `~/` in the red-list catalogue.
    pub user_homes: Vec<String>,
    /// Extra repository-relative or basename exclusion patterns provided by the user.
    pub user_patterns: Vec<String>,
    /// Extra explicit red-list paths (repo-relative or absolute) for tests / custom policy.
    pub extra_red_paths: Vec<String>,
}

/// Compiled exclusion engine for code indexing, sharing the sandbox red-list compiler directly.
pub struct ExclusionEngine {
    data_dir: Option<PathBuf>,
    seat_cache: OnceLock<Option<PathBuf>>,
    /// Folder verdicts repeat across the files below them; a hot loop
    /// over thousands of files pays for each folder once.
    ancestor_cache: std::sync::Mutex<std::collections::HashMap<String, RedListMatch>>,
    shared_red_list: Arc<CompiledRedList>,
    red_exact_rel: Vec<String>,
    red_exact_abs: Vec<String>,
    secret_globs: Arc<GlobSet>,
    user_globs: GlobSet,
    policy_fingerprint: String,
}

impl ExclusionEngine {
    pub fn compile(config: &ExclusionConfig) -> Result<Self, WeftonError> {
        Self::compile_with_env(config, None)
    }

    /// Compile with optional deterministic environment overrides (useful for testing `$VAR` rules).
    pub fn compile_with_env(
        config: &ExclusionConfig,
        env_overrides: Option<&BTreeMap<String, String>>,
    ) -> Result<Self, WeftonError> {
        let mut homes: Vec<String> = config.user_homes.clone();
        if homes.is_empty() {
            if let Ok(home) = std::env::var("HOME")
                && !home.is_empty()
            {
                homes.push(home);
            }
            // Windows tools can use the profile even when a shell also sets HOME.
            #[cfg(windows)]
            if let Ok(profile) = std::env::var("USERPROFILE")
                && !profile.is_empty()
                && !homes.contains(&profile)
            {
                homes.push(profile);
            }
        }
        let shared_red_list = if config.catalogue_only {
            CompiledRedList::compile_catalogue(&homes, config.data_dir.as_deref(), env_overrides)?
        } else {
            CompiledRedList::compile(&homes, config.data_dir.as_deref(), env_overrides)?
        };

        let mut red_exact_rel = Vec::new();
        let mut red_exact_abs = Vec::new();
        for raw in &config.extra_red_paths {
            let norm = if cfg!(windows) {
                windows_red_path(raw.trim())
            } else {
                normalize_slashes(raw.trim())
            };
            if norm.is_empty() {
                continue;
            }
            if norm.starts_with('/') || Path::new(&norm).is_absolute() {
                red_exact_abs.push(norm.trim_end_matches('/').to_owned());
            } else {
                red_exact_rel.push(
                    norm.trim_start_matches("./")
                        .trim_end_matches('/')
                        .to_owned(),
                );
            }
        }

        static SECRETS: OnceLock<Arc<GlobSet>> = OnceLock::new();
        let secret_globs = if let Some(set) = SECRETS.get() {
            set.clone()
        } else {
            let mut builder = GlobSetBuilder::new();
            for pat in DEFAULT_SECRET_PATTERNS {
                add_pattern(&mut builder, pat, true)?;
            }
            let set = Arc::new(build_set(builder)?);
            let _ = SECRETS.set(set.clone());
            set
        };

        let mut user_builder = GlobSetBuilder::new();
        let mut sorted_user_patterns = BTreeSet::new();
        if let Some(data_dir) = &config.data_dir {
            let user_file = data_dir.join("index-exclusions.txt");
            if !wefton_foundation::fs_probe::path_is_absent(&user_file) {
                let text = wefton_foundation::fs_probe::read_regular_file_bounded(
                    &user_file,
                    4 * 1024 * 1024,
                )
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .ok_or_else(|| {
                    bilingual_error(
                        ErrorCode::IoError,
                        "index_user_exclusions_read_failed",
                        "cannot read index-exclusions.txt as a UTF-8 file of at most 4 MiB",
                        "無法將 index-exclusions.txt 讀取為不超過 4 MiB 的 UTF-8 檔案",
                    )
                })?;
                for line in text.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    add_pattern(&mut user_builder, trimmed, true)?;
                    sorted_user_patterns.insert(normalize_slashes(trimmed).to_ascii_lowercase());
                }
            }
        }
        for pat in &config.user_patterns {
            let trimmed = pat.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                add_pattern(&mut user_builder, trimmed, true)?;
                sorted_user_patterns.insert(normalize_slashes(trimmed).to_ascii_lowercase());
            }
        }

        // Fingerprint everything that decides whether a file is indexed: the
        // fully expanded absolute red-list entries (including the data-dir
        // location wherever a rule expands it), secret patterns, user
        // exclusions, and extra red paths — sorted deterministically, so any
        // policy change, including a data-dir move, forces a full rebuild
        // with zero reuse. A location-independent shape alone would reuse a
        // stale generation after a move and leave newly allowed files
        // unindexed.
        red_exact_rel.sort();
        red_exact_rel.dedup();
        red_exact_abs.sort();
        red_exact_abs.dedup();
        let mut sorted_secrets: Vec<String> = DEFAULT_SECRET_PATTERNS
            .iter()
            .map(|p| normalize_slashes(p).to_ascii_lowercase())
            .collect();
        sorted_secrets.sort();
        sorted_secrets.dedup();

        let mut fp_hasher = Sha256::new();
        fp_hasher.update(b"excl-expanded-v5\n");
        let mut hash_entry = |tag: &str, entry: &str| {
            fp_hasher.update(tag.as_bytes());
            fp_hasher.update(b":");
            fp_hasher.update(entry.len().to_string().as_bytes());
            fp_hasher.update(b":");
            fp_hasher.update(entry.as_bytes());
            fp_hasher.update(b"\n");
        };
        for entry in shared_red_list.expanded_policy_entries() {
            hash_entry("red", entry);
        }
        for entry in &red_exact_rel {
            hash_entry("erel", entry);
        }
        for entry in &red_exact_abs {
            hash_entry("eabs", entry);
        }
        for entry in &sorted_secrets {
            hash_entry("sec", entry);
        }
        for entry in &sorted_user_patterns {
            hash_entry("user", entry);
        }
        let digest = fp_hasher.finalize();
        let mut policy_fingerprint = String::with_capacity(32);
        for b in &digest[..16] {
            use std::fmt::Write as _;
            let _ = write!(policy_fingerprint, "{b:02x}");
        }

        Ok(Self {
            data_dir: config.data_dir.clone(),
            seat_cache: OnceLock::new(),
            ancestor_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            shared_red_list,
            red_exact_rel,
            red_exact_abs,
            secret_globs,
            user_globs: build_set(user_builder)?,
            policy_fingerprint,
        })
    }

    /// Deterministic fingerprint of the active exclusion policy (used to trigger full rebuild
    /// when exclusion rules change between builds).
    pub fn policy_fingerprint(&self) -> &str {
        &self.policy_fingerprint
    }

    /// The same rules can select different files after a repository move.
    /// Match the path spelling used by classify_metadata and the resolved
    /// seat boundary used by its ancestor walk. Overlay tombstones also
    /// depend on which paths the base generation actually contains.
    pub fn generation_fingerprint(&self, root: &Path, base_policy: Option<&str>) -> String {
        let mut digest = wefton_foundation::sha256_hex::Sha256Hasher::new();
        digest.update(self.policy_fingerprint().as_bytes());
        let absolute = Self::index_root(root);
        digest.update(
            absolute
                .as_deref()
                .unwrap_or(root)
                .as_os_str()
                .as_encoded_bytes(),
        );
        digest.update(&[0]);
        if let Ok(resolved) = root.canonicalize() {
            digest.update(resolved.as_os_str().as_encoded_bytes());
        }
        digest.update(&[0]);
        if let Some(scope) = self.seat_scope(root) {
            digest.update(scope.as_os_str().as_encoded_bytes());
        }
        digest.update(&[0]);
        if let Some(base) = base_policy {
            digest.update(base.as_bytes());
        }
        digest.finish_hex()[..32].to_owned()
    }

    /// Whether a live worktree file hides a private key under its name: small
    /// regular files only, the first bytes only. For worktree (uncommitted)
    /// content only, at query time; committed blobs stay as classified, and
    /// the policy fingerprint does not cover it.
    pub fn live_content_secret(&self, root: &Path, rel: &str, len: u64) -> bool {
        use wefton_isolation_backends::red_list_rules::{
            PRIVATE_KEY_CONTENT_HEAD_BYTES, PRIVATE_KEY_CONTENT_MAX_BYTES, private_key_header,
        };
        if len > PRIVATE_KEY_CONTENT_MAX_BYTES {
            return false;
        }
        let path = root.join(rel);
        let Ok(link) = std::fs::symlink_metadata(&path) else {
            return false;
        };
        if !link.is_file() || link.len() != len {
            return false;
        }
        let Ok(mut file) = std::fs::File::open(&path) else {
            return false;
        };
        let Ok(fresh) = file.metadata() else {
            return false;
        };
        if !fresh.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if fresh.dev() != link.dev() || fresh.ino() != link.ino() {
                return false;
            }
        }
        let mut head = [0_u8; PRIVATE_KEY_CONTENT_HEAD_BYTES];
        let mut got = 0;
        while got < PRIVATE_KEY_CONTENT_HEAD_BYTES {
            match std::io::Read::read(&mut file, &mut head[got..]) {
                Ok(0) | Err(_) => break,
                Ok(count) => got += count,
            }
        }
        private_key_header(&head[..got])
    }

    fn index_root(root: &Path) -> Option<std::borrow::Cow<'_, Path>> {
        if root.is_absolute() {
            Some(std::borrow::Cow::Borrowed(root))
        } else {
            std::path::absolute(root).ok().map(std::borrow::Cow::Owned)
        }
    }

    /// Pre-blob classification using path, git mode, and blob byte size.
    /// Returns `Some(SkipReason)` when the blob does not even need to be read from git.
    pub fn classify_metadata(
        &self,
        repo_root: &Path,
        rel_path: &str,
        is_regular_blob: bool,
        size_bytes: u64,
    ) -> Option<SkipReason> {
        if !is_regular_blob {
            return Some(SkipReason::NonRegular);
        }
        let norm_rel = normalize_slashes(rel_path)
            .trim_start_matches("./")
            .to_owned();
        let Some(repo_root) = Self::index_root(repo_root) else {
            return Some(SkipReason::RedListed);
        };
        let abs_path = repo_root.join(&norm_rel);
        let abs = normalize_slashes(&abs_path.to_string_lossy());

        let red_match = self.match_red_list(&repo_root, &norm_rel, &abs);
        if red_match == RedListMatch::CoreDenied {
            return Some(SkipReason::RedListed);
        }
        if self.is_excepted(&abs_path) {
            // A built-in `E` or user `!` exception lifts broad and
            // secret-name refusals, as in the sandbox. Core refusals
            // above still hold.
        } else if self.matches_secret_name(&norm_rel) {
            return Some(SkipReason::SecretName);
        } else if red_match == RedListMatch::BroadDenied {
            return Some(SkipReason::RedListed);
        }
        if self.matches_user_exclusion(&norm_rel) {
            return Some(SkipReason::UserExcluded);
        }
        if is_lock_file(&norm_rel) {
            return Some(SkipReason::LockFile);
        }
        if size_bytes > MAX_INDEXED_FILE_BYTES {
            return Some(SkipReason::TooLarge);
        }
        None
    }

    /// Protection-only verdict for file readers outside git (libraries,
    /// brief packs): the sandbox red list plus secret file names, decided
    /// in the same order as [`Self::classify_metadata`] and failing
    /// closed. Size, binary, lock-file, and user-exclusion rules stay
    /// code-index-only: a library legitimately holds large media and lock
    /// files, and `index-exclusions.txt` patterns are repository-relative.
    pub fn classify_protected(&self, root: &Path, rel_path: &str) -> Option<SkipReason> {
        let norm_rel = normalize_slashes(rel_path)
            .trim_start_matches("./")
            .to_owned();
        let abs_path = root.join(&norm_rel);
        let abs = normalize_slashes(&abs_path.to_string_lossy());
        let red_match = self.match_red_list(root, &norm_rel, &abs);
        if red_match == RedListMatch::CoreDenied {
            return Some(SkipReason::RedListed);
        }
        // The resolved spelling is judged too: a root reached through a
        // link must not hide a listed folder behind the link's name.
        if let Ok(canon_root) = root.canonicalize() {
            let canon_abs = canon_root.join(&norm_rel);
            let canon = normalize_slashes(&canon_abs.to_string_lossy());
            if canon != abs {
                let resolved = self.match_red_list(&canon_root, &norm_rel, &canon);
                if resolved == RedListMatch::CoreDenied {
                    return Some(SkipReason::RedListed);
                }
                if !self.is_excepted(&canon_abs) {
                    if self.matches_secret_name(&norm_rel) {
                        return Some(SkipReason::SecretName);
                    }
                    if resolved == RedListMatch::BroadDenied {
                        return Some(SkipReason::RedListed);
                    }
                }
            }
        }
        // The file's own resolved path counts too: a link inside the
        // root that leads to a listed folder is judged where it lands.
        if let Ok(canon_file) = abs_path.canonicalize()
            && canon_file != abs_path
        {
            let canon = normalize_slashes(&canon_file.to_string_lossy());
            let parent = canon_file.parent().unwrap_or(&canon_file);
            let resolved = self.match_red_list(parent, &norm_rel, &canon);
            if resolved == RedListMatch::CoreDenied {
                return Some(SkipReason::RedListed);
            }
            if !self.is_excepted(&canon_file) && resolved == RedListMatch::BroadDenied {
                return Some(SkipReason::RedListed);
            }
        }
        if self.is_excepted(&abs_path) {
            return None;
        }
        if self.matches_secret_name(&norm_rel) {
            return Some(SkipReason::SecretName);
        }
        if red_match == RedListMatch::BroadDenied {
            return Some(SkipReason::RedListed);
        }
        None
    }

    /// Written-path-only verdict for hot loops over many files (the
    /// review copy): no filesystem resolution per file. Callers that
    /// must judge a linked root pass its resolved spelling as a second
    /// root and ask twice.
    pub fn classify_protected_fast(&self, root: &Path, rel_path: &str) -> Option<SkipReason> {
        let norm_rel = normalize_slashes(rel_path)
            .trim_start_matches("./")
            .to_owned();
        let abs_path = root.join(&norm_rel);
        let abs = normalize_slashes(&abs_path.to_string_lossy());
        let red_match = self.match_red_list(root, &norm_rel, &abs);
        if red_match == RedListMatch::CoreDenied {
            return Some(SkipReason::RedListed);
        }
        if self.is_excepted(&abs_path) {
            return None;
        }
        if self.matches_secret_name(&norm_rel) {
            return Some(SkipReason::SecretName);
        }
        if red_match == RedListMatch::BroadDenied {
            return Some(SkipReason::RedListed);
        }
        None
    }

    /// Red-list-only verdict as the worker sandbox sees one tracked path: core and broad rules, never secret names.
    pub fn red_verdict(
        &self,
        root: &Path,
        canon_root: &Path,
        rel_path: &str,
    ) -> Option<RedListMatch> {
        if rel_path.is_empty() {
            return None;
        }
        let slashed = normalize_slashes(rel_path);
        let norm_rel = slashed.trim_start_matches("./").to_owned();
        for probe in [root, canon_root] {
            let abs = normalize_slashes(&probe.join(&norm_rel).to_string_lossy());
            let verdict = self.match_red_list(probe, &norm_rel, &abs);
            if verdict != RedListMatch::Allowed {
                return Some(verdict);
            }
        }
        if crosses_link(root, rel_path)
            && let Ok(landed) = root.join(&norm_rel).canonicalize()
        {
            let verdict =
                self.match_red_list(root, "", &normalize_slashes(&landed.to_string_lossy()));
            return (verdict != RedListMatch::Allowed).then_some(verdict);
        }
        None
    }

    /// Whether an absolute path may leave the disk. Used by doors that
    /// hold no root-relative path (`mod use`, review copies).
    pub fn is_protected_abs(&self, abs_path: &Path) -> bool {
        let abs = normalize_slashes(&abs_path.to_string_lossy());
        let parent = abs_path.parent().unwrap_or(abs_path);
        let name = abs_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if self.match_red_list(parent, &name, &abs) == RedListMatch::CoreDenied {
            return true;
        }
        if let Ok(canon) = abs_path.canonicalize() {
            let canon_text = normalize_slashes(&canon.to_string_lossy());
            if canon_text != abs
                && self.match_red_list(canon.parent().unwrap_or(&canon), &name, &canon_text)
                    == RedListMatch::CoreDenied
            {
                return true;
            }
        }
        if self.is_excepted(abs_path) {
            return false;
        }
        self.matches_secret_name(&name)
            || self.match_red_list(parent, &name, &abs) == RedListMatch::BroadDenied
    }

    /// The one door every text reader asks, at the moment text leaves
    /// the disk. `file` is the already-open handle (opened beneath its
    /// root with no links followed); the check reads that same handle,
    /// so what was checked is what will be read. A list that cannot be
    /// read never reaches here: compilation fails closed before it.
    pub fn may_leave_disk(&self, root: &Path, rel_path: &str, file: &fs::File) -> bool {
        let Ok(meta) = file.metadata() else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        self.classify_protected(root, rel_path).is_none()
    }

    fn is_excepted(&self, abs_path: &Path) -> bool {
        self.shared_red_list.is_excepted(abs_path).unwrap_or(false)
    }

    /// The scope root that stops the ancestor walk, if any. Only an
    /// active work folder below `@data/worktrees` or
    /// `@data/review-copies` is exempt from what stands above it; every
    /// other root is judged with all of its ancestors.
    fn seat_scope(&self, root: &Path) -> Option<PathBuf> {
        // One engine judges one root in practice; resolve it once.
        if let Some(cached) = self.seat_cache.get() {
            return cached.clone();
        }
        let computed = (|| {
            let data = self.data_dir.as_ref()?;
            let canon_data = data.canonicalize().unwrap_or_else(|_| data.clone());
            let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            for seat in ["worktrees", "review-copies"] {
                let base = canon_data.join(seat);
                if let Ok(rel) = canon_root.strip_prefix(&base)
                    && let Some(first) = rel.components().next()
                {
                    return Some(base.join(first.as_os_str()));
                }
            }
            None
        })();
        let _ = self.seat_cache.set(computed.clone());
        computed
    }

    /// Post-blob classification checking actual byte size, binary NUL probe, UTF-8 validity,
    /// and generated/vendored I0-only status.
    pub fn classify_content(&self, rel_path: &str, bytes: &[u8]) -> FileDisposition {
        if bytes.len() as u64 > MAX_INDEXED_FILE_BYTES {
            return FileDisposition::Skip(SkipReason::TooLarge);
        }
        let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
        if bytes[..probe_len].contains(&0) || std::str::from_utf8(bytes).is_err() {
            return FileDisposition::Skip(SkipReason::Binary);
        }
        if is_generated_or_vendored(rel_path, bytes) {
            return FileDisposition::IndexI0Only;
        }
        FileDisposition::IndexFull
    }

    fn match_red_list(&self, repo_root: &Path, norm_rel: &str, abs: &str) -> RedListMatch {
        if matches_exact(&self.red_exact_rel, norm_rel) || matches_exact(&self.red_exact_abs, abs) {
            return RedListMatch::CoreDenied;
        }
        let abs_probe = PathBuf::from(abs);
        // Every ancestor counts, the root itself included. Only an
        // active seat below the work or review-copy folders stops the
        // walk at its own folder; all other roots walk to `/`.
        let scope = self.seat_scope(repo_root);
        // Fail closed (`CoreDenied`) if a core-exception policy violation occurs during evaluation.
        let abs_res = self.walk_ancestors(&abs_probe, scope.as_deref());
        if abs_res == RedListMatch::CoreDenied {
            return RedListMatch::CoreDenied;
        }
        let rel_probe = PathBuf::from(format!("/{norm_rel}"));
        let rel_res = self.walk_ancestors(&rel_probe, Some(Path::new("/")));
        match (abs_res, rel_res) {
            (RedListMatch::CoreDenied, _) | (_, RedListMatch::CoreDenied) => {
                RedListMatch::CoreDenied
            }
            (RedListMatch::BroadDenied, _) | (_, RedListMatch::BroadDenied) => {
                RedListMatch::BroadDenied
            }
            (RedListMatch::Allowed, RedListMatch::Allowed) => RedListMatch::Allowed,
        }
    }

    /// `CompiledRedList::classify_with_ancestors` with a folder cache:
    /// the same verdict, paid once per folder per engine.
    fn walk_ancestors(&self, path: &Path, scope_root: Option<&Path>) -> RedListMatch {
        let mut worst = RedListMatch::Allowed;
        for ancestor in path.ancestors() {
            if let Some(root) = scope_root
                && ancestor == root
            {
                break;
            }
            if ancestor == Path::new("/") || ancestor.as_os_str().is_empty() {
                break;
            }
            let key = ancestor.to_string_lossy().into_owned();
            let verdict = self
                .ancestor_cache
                .lock()
                .ok()
                .and_then(|cache| cache.get(&key).copied())
                .unwrap_or_else(|| {
                    // Fail closed, as the shared walk does.
                    let verdict = self
                        .shared_red_list
                        .classify_path(ancestor)
                        .unwrap_or(RedListMatch::CoreDenied);
                    if let Ok(mut cache) = self.ancestor_cache.lock() {
                        cache.insert(key, verdict);
                    }
                    verdict
                });
            match verdict {
                RedListMatch::CoreDenied => return RedListMatch::CoreDenied,
                RedListMatch::BroadDenied => worst = RedListMatch::BroadDenied,
                RedListMatch::Allowed => {}
            }
        }
        worst
    }

    fn matches_secret_name(&self, norm_rel: &str) -> bool {
        let lower_rel = norm_rel.to_ascii_lowercase();
        let basename = lower_rel.rsplit('/').next().unwrap_or(&lower_rel);
        // A public key is not a private key.
        if basename.ends_with(".pub") {
            return false;
        }
        self.secret_globs.is_match(&lower_rel) || self.secret_globs.is_match(basename)
    }

    fn matches_user_exclusion(&self, norm_rel: &str) -> bool {
        let lower_rel = norm_rel.to_ascii_lowercase();
        let basename = lower_rel.rsplit('/').next().unwrap_or(&lower_rel);
        self.user_globs.is_match(&lower_rel) || self.user_globs.is_match(basename)
    }
}

fn matches_exact(rules: &[String], path: &str) -> bool {
    if rules.is_empty() {
        return false;
    }
    let folded;
    let path = if cfg!(windows) {
        folded = windows_red_path(path);
        &folded
    } else {
        path
    };
    rules.iter().any(|rule| {
        path.strip_prefix(rule.as_str())
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
    })
}

fn normalize_slashes(raw: &str) -> String {
    raw.replace('\\', "/").nfc().collect()
}

/// Whether any component of the path below the root is a link on disk.
fn crosses_link(root: &Path, rel_path: &str) -> bool {
    let mut cur = root.to_path_buf();
    Path::new(rel_path).components().any(|part| {
        cur.push(part.as_os_str());
        matches!(cur.symlink_metadata(), Ok(meta) if meta.file_type().is_symlink())
    })
}

fn is_lock_file(norm_rel: &str) -> bool {
    let base = norm_rel
        .rsplit('/')
        .next()
        .unwrap_or(norm_rel)
        .to_ascii_lowercase();
    LOCK_FILENAMES.contains(&base.as_str()) || base.ends_with(".lock")
}

fn cargo_output(lower: &str) -> bool {
    // src/target/ can be a source module. Only nested build profiles count.
    lower.starts_with("target/")
        || lower.contains("/target/debug/")
        || lower.contains("/target/release/")
}

pub(crate) fn is_cache_path(path: &str) -> bool {
    let lower = normalize_slashes(path).to_ascii_lowercase();
    cargo_output(&lower)
        || lower.split('/').any(|part| {
            matches!(
                part,
                "__pycache__"
                    | ".pytest_cache"
                    | ".mypy_cache"
                    | ".ruff_cache"
                    | ".gradle"
                    | "node_modules"
            )
        })
}

pub(crate) fn is_generated_or_vendored(rel_path: &str, bytes: &[u8]) -> bool {
    let lower = normalize_slashes(rel_path).to_ascii_lowercase();
    if cargo_output(&lower) {
        return true;
    }
    for seg in lower.split('/') {
        if VENDORED_OR_GENERATED_DIRS.contains(&seg) {
            return true;
        }
    }
    if GENERATED_SUFFIXES.iter().any(|s| lower.ends_with(s)) {
        return true;
    }
    // Check generated markers safely on a valid UTF-8 boundary (so a multi-byte char straddling
    // byte 512 never causes `from_utf8` to fail and skip marker detection).
    if let Ok(full_text) = std::str::from_utf8(bytes) {
        let mut header_end = full_text.len().min(512);
        while header_end > 0 && !full_text.is_char_boundary(header_end) {
            header_end -= 1;
        }
        let head_lower = full_text[..header_end].to_ascii_lowercase();
        if GENERATED_MARKERS.iter().any(|m| head_lower.contains(m)) {
            return true;
        }
    }
    false
}

fn add_pattern(
    builder: &mut GlobSetBuilder,
    pattern: &str,
    case_insensitive: bool,
) -> Result<(), WeftonError> {
    let norm = normalize_slashes(pattern);
    let pat = if norm.contains('/') {
        norm.trim_start_matches("./").to_owned()
    } else {
        format!("**/{norm}")
    };
    let glob = GlobBuilder::new(&pat)
        .case_insensitive(case_insensitive)
        .literal_separator(false)
        .build()
        .map_err(|e| {
            bilingual_error(
                ErrorCode::InvalidInput,
                "index_invalid_exclusion_pattern",
                &format!("invalid exclusion pattern `{pattern}`: {e}"),
                &format!("無效的排除規則 `{pattern}`：{e}"),
            )
        })?;
    builder.add(glob);
    if !norm.contains('/') {
        let bare = GlobBuilder::new(&norm)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|e| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "index_invalid_exclusion_pattern",
                    &format!("invalid exclusion pattern `{pattern}`: {e}"),
                    &format!("無效的排除規則 `{pattern}`：{e}"),
                )
            })?;
        builder.add(bare);
    }
    Ok(())
}

fn build_set(builder: GlobSetBuilder) -> Result<GlobSet, WeftonError> {
    builder.build().map_err(|e| {
        bilingual_error(
            ErrorCode::InvalidInput,
            "index_exclusion_compile_failed",
            &format!("cannot compile exclusion glob set: {e}"),
            &format!("無法編譯排除規則集合：{e}"),
        )
    })
}

#[test]
fn extra_red_paths_match_absolute_and_relative_descendants() {
    let (root, absolute, relative) = if cfg!(windows) {
        (r"\\?\c:\repo", r"C:\Repo\Absolute", r"Rel\Private")
    } else {
        ("/repo", "/repo/absolute", "REL/private")
    };
    let engine = ExclusionEngine::compile(&ExclusionConfig {
        extra_red_paths: vec![absolute.into(), relative.into()],
        ..Default::default()
    })
    .unwrap();
    for rel in ["absolute/child", "REL/private/child"] {
        assert_eq!(
            engine.classify_metadata(Path::new(root), rel, true, 1),
            Some(SkipReason::RedListed)
        );
    }
}

#[test]
fn perf_policy_fingerprint_sees_data_dir_location() {
    // Reverses the rule: red-list rules expand the data
    // dir, so a move changes the policy and must force a full rebuild. A
    // location-blind hash would reuse a stale generation and leave newly
    // allowed files unindexed (see policy_move_reindex).
    let config_a = ExclusionConfig {
        data_dir: Some(PathBuf::from("/tmp/perf-fp-a")),
        user_homes: vec!["/home/perf".to_owned()],
        ..Default::default()
    };
    let config_b = ExclusionConfig {
        data_dir: Some(PathBuf::from("/tmp/perf-fp-b")),
        ..config_a.clone()
    };
    let a = ExclusionEngine::compile(&config_a).unwrap();
    let b = ExclusionEngine::compile(&config_b).unwrap();
    assert_ne!(
        a.policy_fingerprint(),
        b.policy_fingerprint(),
        "moving the data dir changes the expanded rules, so it must force a full rebuild"
    );
}

#[test]
fn perf_policy_fingerprint_still_sees_policy_changes() {
    let base = ExclusionConfig {
        data_dir: Some(PathBuf::from("/tmp/perf-fp-a")),
        user_homes: vec!["/home/perf".to_owned()],
        ..Default::default()
    };
    let changed = ExclusionConfig {
        user_patterns: vec!["*.perf-test".to_owned()],
        ..base.clone()
    };
    let a = ExclusionEngine::compile(&base).unwrap();
    let b = ExclusionEngine::compile(&changed).unwrap();
    assert_ne!(
        a.policy_fingerprint(),
        b.policy_fingerprint(),
        "a changed policy must force a full rebuild"
    );
}

#[test]
fn protected_verdict_covers_red_list_and_secret_names_only() {
    // A data dir that holds no red-list.txt keeps the catalogue to built-ins;
    // the protected verdict comes from the extra paths below (no file I/O).
    let dir =
        std::env::temp_dir().join(format!("wefton-safelib-no-such-dir-{}", std::process::id()));
    let root = dir.join("root");
    let engine = ExclusionEngine::compile(&ExclusionConfig {
        data_dir: Some(dir),
        extra_red_paths: vec![
            root.join("abs-red.md").to_string_lossy().into_owned(),
            "customer-data.csv".to_owned(),
        ],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        engine.classify_protected(&root, "customer-data.csv"),
        Some(SkipReason::RedListed)
    );
    assert_eq!(
        engine.classify_protected(&root, "abs-red.md"),
        Some(SkipReason::RedListed)
    );
    assert_eq!(
        engine.classify_protected(&root, "my-credentials.md"),
        Some(SkipReason::SecretName)
    );
    assert_eq!(engine.classify_protected(&root, "note.md"), None);
    // Code-index-only rules never leak into the protection verdict.
    assert_eq!(engine.classify_protected(&root, "Cargo.lock"), None);
}

#[test]
fn safelib_guard_root_parent_symlink_exceptions_and_id_names() {
    let base = std::env::temp_dir().join(format!("wefton-safelib-guard-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let data = base.join("data");
    let home = base.join("home");
    let tax = base.join("tax-2025");
    fs::create_dir_all(tax.join("q1")).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(tax.join("return.md"), "secret").unwrap();
    let root = base.join("root");
    fs::write(
        data.join("red-list.txt"),
        format!(
            "{}\n!{}/public-cert.pem\n!{}/.env.example\n",
            tax.display(),
            root.display(),
            root.display()
        ),
    )
    .unwrap();
    fs::create_dir_all(&root).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&tax, base.join("sym-tax")).unwrap();
    let engine = ExclusionEngine::compile(&ExclusionConfig {
        data_dir: Some(data),
        user_homes: vec![home.to_string_lossy().into_owned()],
        ..Default::default()
    })
    .unwrap();
    // Listed folder as the root, and a root below it.
    assert_eq!(
        engine.classify_protected(&tax, "return.md"),
        Some(SkipReason::RedListed)
    );
    assert_eq!(
        engine.classify_protected(&tax.join("q1"), "ledger.md"),
        Some(SkipReason::RedListed)
    );
    // A linked root is judged on its resolved path.
    #[cfg(unix)]
    assert_eq!(
        engine.classify_protected(&base.join("sym-tax"), "return.md"),
        Some(SkipReason::RedListed)
    );
    // Honest names: docs, examples and public keys stay readable.
    assert_eq!(engine.classify_protected(&root, "id_design.md"), None);
    assert_eq!(engine.classify_protected(&root, ".env.example"), None);
    assert_eq!(engine.classify_protected(&root, "public-cert.pem"), None);
    assert_eq!(engine.classify_protected(&root, "id_rsa.pub"), None);
    // Private keys do not.
    assert_eq!(
        engine.classify_protected(&root, "id_rsa"),
        Some(SkipReason::RedListed)
    );
    assert_eq!(
        engine.classify_protected(&root, "credentials.md"),
        Some(SkipReason::SecretName)
    );
    let _ = fs::remove_dir_all(&base);
}

/// The shared secret-name matcher decides exactly as this engine's glob set
/// The document library trusts it, so any divergence turns red here.
#[test]
fn shared_secret_name_matcher_matches_the_code_map_globs() {
    let engine = ExclusionEngine::compile(&ExclusionConfig {
        data_dir: None,
        user_homes: vec!["/home/tester".to_owned()],
        ..Default::default()
    })
    .unwrap();
    let corpus = [
        ".env",
        ".env.local",
        "sub/.env.production",
        ".en",
        "a.envx",
        "env.txt",
        "id_rsa",
        "id_rsa.pub",
        "id_design.md",
        "id_ed25519",
        "sub/id_rsa",
        "id",
        "xid",
        "key.pem",
        "sub/key.PEM",
        "a/b/server.key",
        "cert.pfx",
        "vault.kdbx",
        "pem",
        "sub/valid.pem.txt",
        "my-credentials.json",
        "a/credentials/b",
        "CREDENTIALS",
        "notes.md",
        "src/main.rs",
        "sub\\windows\\id_rsa",
        "cafe\u{301}/id_rsa",
    ];
    for rel in corpus {
        let norm = normalize_slashes(rel);
        assert_eq!(
            engine.matches_secret_name(&norm),
            wefton_foundation::secret_names::is_secret_name(&norm),
            "{rel}"
        );
    }
}
