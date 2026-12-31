//! First-party skill source embedded in the installed executable.
//!
//! The `wefton setup --operation skills-copy` command installs the
//! first-party `wefton` skill whose bytes ship inside the exe. This module
//! validates those bytes with N07 (`normalize` + `version_hash`) and
//! materializes them into a fresh directory under the bound data dir
//! (`<data>/skill-source/<version_hash>/wefton`), created private, replaced
//! atomically, and reused by hash. It runs only on the skills-copy path, so
//! idle runs write nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort, publish_setup,
};

/// First-party skill bytes embedded in the installed exe. The integration
/// seam [`materialize_bytes`] takes explicit bytes so tests can inject a
/// corrupt tree without touching the executable.
pub const WEFTON_SKILL_MD: &str = include_str!("../../../../assets/skills/wefton/SKILL.md");

const WEFTON_SKILL_DIR: &str = "wefton";
const SKILL_MD_NAME: &str = "SKILL.md";
const STAGE_PREFIX: &str = ".wefton-skill-source.";
const STAGE_SUFFIX: &str = ".tmp";
const STATE_DIR_NAME: &str = ".publish-state";
const STAGE_RECORD_MAGIC: &str = "wefton-skill-stage-record v1";
const STAGE_RECORD_PENDING: &str = "pending";
const RECORD_MAX_BYTES: usize = 1024;
const SOURCE_NOT_IN_FIRST_RELEASE: &str = "setup_skill_source_not_in_first_release";
const SOURCE_INVALID: &str = "setup_skill_source_invalid";
const DATA_DIR_UNWRITABLE: &str = "setup_skill_data_dir_unwritable";
const PRIVATE_DIR_UNAVAILABLE: &str = "setup_skill_private_dir_unavailable";
const SWEEP_OWNERSHIP: &str = "skill-source-sweep";

fn refusal(code: ErrorCode, en: &str, zh: &str, reason: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    wefton_error(
        code,
        &format!("{en} / {zh}"),
        &details,
        &held_value_registry(),
    )
}

fn missing_embedded() -> WeftonError {
    refusal(
        ErrorCode::Unsupported,
        "The packaged skill source is not available in this release",
        "此版本未提供封裝的技能來源",
        SOURCE_NOT_IN_FIRST_RELEASE,
    )
}

pub(super) fn invalid_source() -> WeftonError {
    refusal(
        ErrorCode::InvalidInput,
        "The packaged skill source is invalid; no skill was written",
        "封裝的技能來源無效；未寫入任何內容",
        SOURCE_INVALID,
    )
}

fn unwritable_data_dir() -> WeftonError {
    refusal(
        ErrorCode::IoError,
        "The skill copy data directory is not writable; no skill was written",
        "技能複製資料目錄無法寫入；未寫入任何內容",
        DATA_DIR_UNWRITABLE,
    )
}

fn private_dir_unavailable() -> WeftonError {
    refusal(
        ErrorCode::IoError,
        "The skill copy data directory cannot create a private directory; no skill was written",
        "技能複製資料目錄無法建立專用目錄；未寫入任何內容",
        PRIVATE_DIR_UNAVAILABLE,
    )
}

fn typed(error: &WeftonError) -> bool {
    error.details.contains_key("reason")
}

fn or_unwritable(error: WeftonError) -> WeftonError {
    if typed(&error) {
        error
    } else {
        unwritable_data_dir()
    }
}

pub(super) fn validation_error(error: WeftonError) -> WeftonError {
    // The boundary reports an unsafe cached tree (a link, a special file, a
    // multi-link entry, or an entry changed under us) as Forbidden; that is a
    // damaged cache, refused with the bilingual invalid-source reason.
    if error.code == ErrorCode::Forbidden {
        invalid_source()
    } else {
        or_unwritable(error)
    }
}

fn publish_error(error: WeftonError) -> WeftonError {
    // A conflicting entry at our reserved stage/record name is an unexpected
    // file, refused as an invalid source; anything else keeps the unwritable
    // mapping. Creation is create-new, so the conflicting file is untouched.
    if error.code == ErrorCode::Conflict {
        invalid_source()
    } else {
        or_unwritable(error)
    }
}

pub(super) fn boundary_for(
    fs: &dyn FilesystemPort,
    dir: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    let pinned = fs.checked_path(dir, false).map_err(or_unwritable)?;
    let opened = (|| {
        pinned.check().map_err(or_unwritable)?;
        pinned.check_parents().map_err(or_unwritable)?;
        let identity = pinned.identity().ok_or_else(unwritable_data_dir)?;
        if identity.kind != EntryKind::Directory {
            return Err(unwritable_data_dir());
        }
        fs.acquire(&AcquisitionRequest {
            registered_source: dir.to_path_buf(),
            authorized_identity: identity,
        })
        .map_err(or_unwritable)
    })();
    let closed = pinned.close();
    let boundary = opened?;
    closed.map_err(or_unwritable)?;
    Ok(boundary)
}

pub(super) fn ensure_level(
    fs: &dyn FilesystemPort,
    parent: &dyn FilesystemBoundary,
    parent_abs: &Path,
    name: &str,
) -> Result<(), WeftonError> {
    match parent.stat(Path::new(name)).map_err(or_unwritable)? {
        Some(identity) => {
            if identity.kind != EntryKind::Directory {
                return Err(unwritable_data_dir());
            }
            Ok(())
        }
        None => {
            // Fail closed: no fallback to ordinary creation. A directory whose
            // privacy cannot be established refuses with its own reason.
            parent
                .create_private_directory(Path::new(name))
                .map_err(|_| private_dir_unavailable())?;
            let _ = boundary_for(fs, &parent_abs.join(name))?;
            Ok(())
        }
    }
}

pub(super) fn link_target(
    boundary: &dyn FilesystemBoundary,
    name: &str,
) -> Result<Option<PathBuf>, WeftonError> {
    // A missing entry is not a link; anything else unreadable fails closed.
    match boundary.read_link(Path::new(name)) {
        Ok(target) => Ok(target),
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(validation_error(error)),
    }
}

/// A stage-area name this publish mechanism may have created: our reserved
/// prefix and suffix. Anything else in the stage area is never a sweep
/// candidate and falls through to tree validation, which refuses it.
fn stage_name_is_ours(name: &str) -> bool {
    name.starts_with(STAGE_PREFIX) && name.ends_with(STAGE_SUFFIX)
}

/// A stage ownership record as read back from the private state dir: either
/// still pending (the record was written before the stage file existed, so
/// no identity could be stored yet) or complete with the stage entry's file
/// identity. A pending record never matches a live entry.
enum StageRecord {
    Pending,
    Complete {
        device: u64,
        inode: u64,
        size: u64,
        modified_secs: u64,
        modified_nanos: u64,
    },
}

fn pending_record_bytes(version_hash: &str) -> Vec<u8> {
    format!("{STAGE_RECORD_MAGIC}\n{version_hash}\n{STAGE_RECORD_PENDING}\n").into_bytes()
}

fn parse_record_u64(text: &[u8]) -> Option<u64> {
    std::str::from_utf8(text).ok()?.parse::<u64>().ok()
}

fn parse_stage_record(record: &[u8], version_hash: &str) -> Option<StageRecord> {
    if record.len() > RECORD_MAX_BYTES {
        return None;
    }
    let mut lines = record.split(|byte| *byte == b'\n');
    let (magic, hash) = (lines.next()?, lines.next()?);
    if magic != STAGE_RECORD_MAGIC.as_bytes() || hash != version_hash.as_bytes() {
        return None;
    }
    let third = lines.next()?;
    if third == STAGE_RECORD_PENDING.as_bytes() {
        return match (lines.next(), lines.next()) {
            (Some([]), None) => Some(StageRecord::Pending),
            _ => None,
        };
    }
    let device = parse_record_u64(third)?;
    let inode = parse_record_u64(lines.next()?)?;
    let size = parse_record_u64(lines.next()?)?;
    let modified_secs = parse_record_u64(lines.next()?)?;
    let modified_nanos = parse_record_u64(lines.next()?)?;
    match (lines.next(), lines.next()) {
        (Some([]), None) => Some(StageRecord::Complete {
            device,
            inode,
            size,
            modified_secs,
            modified_nanos,
        }),
        _ => None,
    }
}

/// Owner-and-mode evidence for a record on Unix: a regular file readable
/// and writable by its owner only, owned by this process's user. The publish
/// path creates records `0o600`; anything else is kept, never trusted.
#[cfg(unix)]
fn record_owner_verified(fs: &dyn FilesystemPort, record_abs: &Path) -> bool {
    match fs.credential_file_metadata(record_abs) {
        Ok(metadata) => metadata.mode == 0o100600 && metadata.owner_uid == metadata.effective_uid,
        Err(_) => false,
    }
}

/// The stage ownership record for `name`, if one verifies: a non-link
/// regular file in the private state dir with link count 1, owner-verified
/// on Unix, whose bounded content parses with this run's version hash.
/// Returns the parsed record with the record file's pinned identity, so the
/// caller deletes only the inode it verified. Anything else — missing,
/// foreign, malformed, oversize, unreadable — is `Ok(None)`, and the caller
/// leaves the stage entry for validation to refuse. State-side errors never
/// fail the run: a broken state dir must not brick a valid cached skill.
fn verified_stage_record(
    state: &dyn FilesystemBoundary,
    state_abs: &Path,
    record_rel: &Path,
    version_hash: &str,
    fs: &dyn FilesystemPort,
) -> Result<Option<(StageRecord, EntryIdentity)>, WeftonError> {
    match state.read_link(record_rel) {
        Ok(None) => {}
        _ => return Ok(None),
    }
    let identity = match state.stat(record_rel) {
        Ok(Some(identity)) if identity.kind == EntryKind::File => identity,
        _ => return Ok(None),
    };
    match fs.entry_stat(&state_abs.join(record_rel)) {
        Ok(stat) if stat.link_count == 1 => {}
        _ => return Ok(None),
    }
    // Windows has no owner/mode primitive that boundary-created files can
    // satisfy (the host adapter ignores file permissions at creation,
    // restricts nothing for private directories, and its credential
    // metadata demands an owner-only DACL), so there is no owner/mode gate
    // on Windows: ownership evidence there is the record's presence in the
    // identity-pinned private state dir plus the exact file-index, volume
    // and size match. Any doubt keeps the entry.
    #[cfg(unix)]
    if !record_owner_verified(fs, &state_abs.join(record_rel)) {
        return Ok(None);
    }
    // One byte past the cap: an oversize record reads long and fails the
    // parse below instead of loading an unbounded foreign file.
    let record = match state.read_bounded(record_rel, RECORD_MAX_BYTES + 1) {
        Ok(record) => record,
        Err(_) => return Ok(None),
    };
    Ok(parse_stage_record(&record, version_hash).map(|parsed| (parsed, identity)))
}

/// Live file identity against the record: device + inode + size everywhere,
/// plus modification time on Unix. Windows binds the file index, the volume
/// serial and the size only, since modification times are unreliable on
/// non-NTFS volumes. A pending record never matches.
#[cfg_attr(windows, allow(unused_variables))]
fn stage_identity_matches(
    identity: &EntryIdentity,
    live_len: u64,
    live_modified: std::time::SystemTime,
    record: &StageRecord,
) -> bool {
    let StageRecord::Complete {
        device,
        inode,
        size,
        modified_secs,
        modified_nanos,
    } = record
    else {
        return false;
    };
    if identity.device != *device || identity.inode != *inode || live_len != *size {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(elapsed) = live_modified.duration_since(std::time::UNIX_EPOCH) else {
            return false;
        };
        if elapsed.as_secs() != *modified_secs
            || u64::from(elapsed.subsec_nanos()) != *modified_nanos
        {
            return false;
        }
    }
    true
}

/// Open the private state dir for a sweep, if one exists. Any failure —
/// missing, foreign, unreadable — is `None`: with no records no entry can
/// be proven ours, so every candidate is kept for validation to refuse.
fn open_state_for_sweep(
    version: &dyn FilesystemBoundary,
    state_abs: &Path,
    fs: &dyn FilesystemPort,
) -> Option<Box<dyn FilesystemBoundary>> {
    match version.stat(Path::new(STATE_DIR_NAME)) {
        Ok(Some(identity)) if identity.kind == EntryKind::Directory => {}
        _ => return None,
    }
    boundary_for(fs, state_abs).ok()
}

pub(super) fn sweep_stage(
    skill: &dyn FilesystemBoundary,
    version: &dyn FilesystemBoundary,
    skill_abs: &Path,
    state_abs: &Path,
    version_hash: &str,
    fs: &dyn FilesystemPort,
) -> Result<(), WeftonError> {
    // Ownership-safe stage cleanup: nothing found in the stage area is ever
    // trusted as proof of ownership. A leftover from an earlier run is
    // removed only when a record for it exists in the private owner-only
    // state dir and the entry's live file identity matches that record. Any
    // other entry is kept for tree validation to refuse, and a foreign file
    // is preserved and reported, never swept.
    let mut names = skill_names(skill)?;
    names.sort();
    if !names.iter().any(|name| {
        name.to_str()
            .is_some_and(|text| text != SKILL_MD_NAME && stage_name_is_ours(text))
    }) {
        return Ok(());
    }
    let Some(state) = open_state_for_sweep(version, state_abs, fs) else {
        return Ok(());
    };
    for name in &names {
        let Some(text) = name.to_str() else {
            continue;
        };
        // SKILL.md is the validated artifact, never a sweep candidate.
        if text == SKILL_MD_NAME || !stage_name_is_ours(text) {
            continue;
        }
        sweep_candidate(
            skill,
            state.as_ref(),
            skill_abs,
            state_abs,
            text,
            version_hash,
            fs,
        )?;
    }
    Ok(())
}

fn sweep_candidate(
    skill: &dyn FilesystemBoundary,
    state: &dyn FilesystemBoundary,
    skill_abs: &Path,
    state_abs: &Path,
    name: &str,
    version_hash: &str,
    fs: &dyn FilesystemPort,
) -> Result<(), WeftonError> {
    // A link, a non-file, or a multi-link entry is never ours: kept.
    if link_target(skill, name)?.is_some() {
        return Ok(());
    }
    let Some(identity) = skill.stat(Path::new(name)).map_err(validation_error)? else {
        // Vanished under us: nothing to sweep; validation re-lists.
        return Ok(());
    };
    if identity.kind != EntryKind::File {
        return Ok(());
    }
    let record_rel = Path::new(name);
    let Some((record, record_identity)) =
        verified_stage_record(state, state_abs, record_rel, version_hash, fs)?
    else {
        return Ok(());
    };
    let (live, live_len) = match fs.entry_stat_with_len(&skill_abs.join(name)) {
        Ok(found) if found.0.link_count == 1 => found,
        _ => return Ok(()),
    };
    if !stage_identity_matches(&identity, live_len, live.modified, &record) {
        return Ok(());
    }
    match skill.acquire_owned(Path::new(name), &identity, SWEEP_OWNERSHIP) {
        Ok(owned) => {
            // The stage entry goes first, and the record is dropped only
            // when that removal succeeds: a failed removal keeps the pair
            // for the next sweep to retry, while a crash between leaves an
            // orphan record, which names no entry and blocks nothing.
            // Removing the record first would orphan the stage entry, which
            // no sweep may touch without its record.
            if owned.remove().is_ok() {
                let record_owned = state.stat(record_rel).ok().flatten().and_then(|current| {
                    // Delete only the inode verified above: a swapped
                    // record is left behind, harmless and orphaned.
                    if current == record_identity {
                        state
                            .acquire_owned(record_rel, &current, SWEEP_OWNERSHIP)
                            .ok()
                    } else {
                        None
                    }
                });
                if let Some(record_owned) = record_owned {
                    let _ = record_owned.remove();
                }
            }
            Ok(())
        }
        Err(_) => Ok(()),
    }
}

fn validated_version_hash(skill_md: &[u8]) -> Result<String, WeftonError> {
    if skill_md.is_empty() {
        return Err(missing_embedded());
    }
    let registry =
        wefton_skill_rules::format::embedded_field_registry().map_err(|_| invalid_source())?;
    let tree = wefton_skill_rules::format::SkillTree {
        directory_name: WEFTON_SKILL_DIR.to_string(),
        skill_md: skill_md.to_vec(),
        resources: Vec::new(),
        source_revision: "embedded".to_string(),
    };
    let normalized =
        wefton_skill_rules::format::normalize(&tree, &registry).map_err(|_| invalid_source())?;
    if normalized.frontmatter.name != WEFTON_SKILL_DIR {
        return Err(invalid_source());
    }
    Ok(normalized.version_hash)
}

/// Materialize `skill_md` under `<data_dir>/skill-source/<hash>/wefton` and
/// return the skill directory plus its version hash. An existing directory
/// whose `SKILL.md` already holds these bytes is reused; a stale stage file
/// from an interrupted run is removed only when a record for it in the
/// private state dir matches its file identity, and anything else is kept
/// for validation to refuse. The `skill_md` parameter is the seam tests use
/// to inject a corrupt tree.
pub fn materialize_bytes(
    skill_md: &[u8],
    data_dir: &Path,
    fs: &dyn FilesystemPort,
) -> Result<(PathBuf, String), WeftonError> {
    materialize_bundle(skill_md, &[], data_dir, fs)
}

fn materialize_bundle(
    skill_md: &[u8],
    tiers: &[super::embedded_tiers::ShippedLeaderTier],
    data_dir: &Path,
    fs: &dyn FilesystemPort,
) -> Result<(PathBuf, String), WeftonError> {
    let base_hash = validated_version_hash(skill_md)?;
    let version_hash = super::embedded_tiers::validated_tier_hashes(&base_hash, tiers)?;
    let root_abs = data_dir.join("skill-source");
    let version_abs = root_abs.join(&version_hash);
    let skill_abs = version_abs.join(WEFTON_SKILL_DIR);
    let state_abs = version_abs.join(STATE_DIR_NAME);

    let data_boundary = boundary_for(fs, data_dir)?;
    ensure_level(fs, data_boundary.as_ref(), data_dir, "skill-source")?;
    let root_boundary = boundary_for(fs, &root_abs)?;
    ensure_level(fs, root_boundary.as_ref(), &root_abs, &version_hash)?;
    let version_boundary = boundary_for(fs, &version_abs)?;
    ensure_level(
        fs,
        version_boundary.as_ref(),
        &version_abs,
        WEFTON_SKILL_DIR,
    )?;
    let skill_boundary = boundary_for(fs, &skill_abs)?;

    sweep_stage(
        skill_boundary.as_ref(),
        version_boundary.as_ref(),
        &skill_abs,
        &state_abs,
        &version_hash,
        fs,
    )?;
    // The cached tree must match the embedded artifact completely before
    // copy.rs installs anything: SKILL.md (plus any shipped leader tier dirs),
    // non-link regular files with link count 1 holding these exact bytes.
    let mut names = skill_names(skill_boundary.as_ref())?;
    names.sort();
    let expected_top = super::embedded_tiers::expected_top_entries(tiers);
    if names.iter().any(|name| !expected_top.contains(name)) {
        return Err(invalid_source());
    }
    // An interrupted publisher leaves a private record bound to both
    // this version and this exact cache directory. A partial tree alone
    // is never sufficient authority to fill in missing tiers.
    let id = skill_boundary.identity();
    let tag = wefton_foundation::sha256_hex(
        format!("bundle/{version_hash}/{}/{}", id.device, id.inode).as_bytes(),
    );
    let marker = Path::new("bundle.pending");
    let mut pending = None;
    if !tiers.is_empty()
        && let Some(state) = open_state_for_sweep(version_boundary.as_ref(), &state_abs, fs)
        && let Some((StageRecord::Pending, identity)) =
            verified_stage_record(state.as_ref(), &state_abs, marker, &tag, fs)?
    {
        pending = Some(
            state
                .acquire_owned(marker, &identity, SWEEP_OWNERSHIP)
                .map_err(validation_error)?,
        );
    }
    if names.is_empty() {
        let state = open_state(fs, version_boundary.as_ref(), &version_abs, &state_abs)?;
        if !tiers.is_empty() && pending.is_none() {
            let mut dest = state.new_child_destination(marker).map_err(publish_error)?;
            pending = Some(
                publish_setup(
                    state.as_ref(),
                    Path::new(""),
                    &pending_record_bytes(&tag),
                    dest.as_mut(),
                )
                .map_err(publish_error)?,
            );
        }
        publish(
            version_boundary.as_ref(),
            skill_boundary.as_ref(),
            Path::new(WEFTON_SKILL_DIR),
            SKILL_MD_NAME,
            skill_md,
        )?;
    } else if names != expected_top && pending.is_none() {
        return Err(invalid_source());
    }
    if link_target(skill_boundary.as_ref(), SKILL_MD_NAME)?.is_some() {
        return Err(invalid_source());
    }
    match skill_boundary
        .stat(Path::new(SKILL_MD_NAME))
        .map_err(validation_error)?
    {
        Some(identity) if identity.kind == EntryKind::File => {}
        _ => return Err(invalid_source()),
    }
    match fs.entry_stat(&skill_abs.join(SKILL_MD_NAME)) {
        Ok(stat) if stat.link_count == 1 => {}
        Ok(_) => return Err(invalid_source()),
        Err(error) if error.code == ErrorCode::NotFound => return Err(invalid_source()),
        Err(error) => return Err(validation_error(error)),
    }
    let live = match skill_boundary.read_bounded(Path::new(SKILL_MD_NAME), 8 * 1024 * 1024) {
        Ok(bytes) => bytes,
        // Listed but vanished under us: changed cache, refused like damage.
        Err(error) if error.code == ErrorCode::NotFound => return Err(invalid_source()),
        Err(error) => return Err(validation_error(error)),
    };
    if live != skill_md {
        return Err(invalid_source());
    }
    super::embedded_tiers::ensure_tier_dirs(
        skill_boundary.as_ref(),
        version_boundary.as_ref(),
        &super::embedded_tiers::TierBundleContext {
            skill_abs: &skill_abs,
            version_abs: &version_abs,
            state_abs: &state_abs,
            version_hash: &version_hash,
            publishing: pending.is_some(),
        },
        tiers,
        fs,
    )?;
    if let Some(record) = pending {
        record.remove().map_err(or_unwritable)?;
    }
    Ok((skill_abs, version_hash))
}

/// Open the private owner-only state dir for a publish, creating it when
/// missing. Creation fails closed like every other private level: no
/// fallback to ordinary creation.
pub(super) fn open_state(
    fs: &dyn FilesystemPort,
    version: &dyn FilesystemBoundary,
    version_abs: &Path,
    state_abs: &Path,
) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
    ensure_level(fs, version, version_abs, STATE_DIR_NAME)?;
    boundary_for(fs, state_abs)
}

/// Keep every partial write outside the validated source tree. A crash
/// can never leave a file there without a matching ownership record.
pub(super) fn publish(
    version: &dyn FilesystemBoundary,
    skill: &dyn FilesystemBoundary,
    relative: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<(), WeftonError> {
    let mut dest = version
        .new_rename_destination(&relative.join(name))
        .map_err(publish_error)?;
    if version.stat(relative)? != Some(skill.identity()) {
        return Err(invalid_source());
    }
    publish_setup(version, Path::new(STATE_DIR_NAME), bytes, dest.as_mut())
        .map(drop)
        .map_err(publish_error)
}

/// Resolve the installed first-party source for `skills-copy`: validate the
/// embedded bytes and materialize them under the bound data dir. A build that
/// embeds nothing keeps the first-release refusal.
pub(crate) fn ensure_embedded_source(
    data_dir: Option<&Path>,
    fs: &dyn FilesystemPort,
) -> Result<(PathBuf, String), WeftonError> {
    if WEFTON_SKILL_MD.is_empty() {
        return Err(missing_embedded());
    }
    let Some(data_dir) = data_dir else {
        return Err(missing_embedded());
    };
    materialize_bundle(
        WEFTON_SKILL_MD.as_bytes(),
        super::embedded_tiers::SHIPPED_LEADER_TIERS,
        data_dir,
        fs,
    )
}

pub(super) fn skill_names(dir: &dyn FilesystemBoundary) -> Result<Vec<PathBuf>, WeftonError> {
    Ok(dir
        .list_entries_bounded(Path::new(""), 1024, 256 * 1024)
        .map_err(validation_error)?
        .into_iter()
        .map(|entry| entry.name)
        .collect())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_skill_does_not_forbid_the_fetch_command() {
        // Keep nonexistent examples out of the installed instructions,
        // even as warnings. Fetch is a real command and must stay usable.
        for obsolete in ["setup detect", "setup skill", "models facts"] {
            assert!(!WEFTON_SKILL_MD.contains(obsolete), "{obsolete}");
        }
        assert!(!WEFTON_SKILL_MD.lines().any(|line| {
            line.contains("no such commands exist") && line.contains("setup fetch")
        }));
        assert!(
            WEFTON_SKILL_MD.contains("wefton setup fetch --runtime <id>"),
            "the fetch form is documented"
        );
    }
}
