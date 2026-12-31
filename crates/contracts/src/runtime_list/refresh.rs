use super::document::{ListDocument, parse_document, utc_seconds};
use super::verify::{ListKey, open_envelope};
use super::{LIST_EXPIRING, LIST_OFFLINE, LIST_REJECTED, LIST_WARNING_DAYS, ListError};
use base64::Engine as _;

pub(super) const SEQUENCE_LIMIT: &str = "List sequence cannot increase by more than 1000 or reach the maximum / 清單序號每次最多增加 1000，且不得達到最大值";
pub(super) const LIFETIME_LIMIT: &str =
    "List validity must be positive and at most 90 days / 清單有效期必須大於零且不得超過 90 天";
pub(super) const ISSUE_LIMIT: &str =
    "List issue time is more than 24 hours ahead / 清單核發時間比目前時間晚超過 24 小時";
pub(super) const EXPIRY_LIMIT: &str =
    "List expires more than 90 days from now / 清單到期時間距今超過 90 天";

fn check_advance(sequence: u64, accepted: u64) -> Result<(), &'static str> {
    if sequence.saturating_sub(accepted) > 1000 {
        return Err(SEQUENCE_LIMIT);
    }
    Ok(())
}

pub const CACHE_ROLLBACK: &str = "cached runtime list is below the sequence watermark";
pub const CACHE_INVALID: &str = "cached runtime list is unverifiable";
pub const NO_SOURCE: &str = "no list source configured";
/// The cached list is served without fetching because a look just happened:
/// the pass replays the stored list instead of repeating the fetch.
pub const REPLAYED_RECENT: &str = "list replayed from the last look";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSource {
    Floor,
    Cached,
    Embedded,
    Fetched,
    Rejected,
}

impl ListSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Cached => "cached",
            Self::Embedded => "embedded",
            Self::Fetched => "fetched",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    NoSource,
    Failed(String),
    Bytes(Vec<u8>),
    Explicit(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshOutcome {
    pub source: ListSource,
    pub document: Option<ListDocument>,
    pub write: Option<Vec<u8>>,
    pub notice: Option<(&'static str, String)>,
    pub replayed: bool,
}

pub fn load_envelope(
    floor: &ListDocument,
    keys: &[ListKey],
    envelope: &[u8],
) -> Result<ListDocument, ListError> {
    verified_document(floor, open_envelope(envelope, keys)?).map(|(document, _)| document)
}

pub(super) fn verified_document(
    _floor: &ListDocument,
    payload: Vec<u8>,
) -> Result<(ListDocument, Vec<u8>), ListError> {
    let document = parse_document(&payload)?;
    // The compiled floor has no renewal deadline. Only signed documents
    // need a bounded lifetime and room for a successor.
    if document.sequence == u64::MAX {
        return Err(ListError::rejected(SEQUENCE_LIMIT));
    }
    let window = utc_seconds(&document.expires_at).zip(utc_seconds(&document.issued_at));
    if !window.is_some_and(|(end, start)| (1..=90 * 86_400).contains(&(end - start))) {
        return Err(ListError::rejected(LIFETIME_LIMIT));
    }
    // A list is refused only for its signature, sequence, date or
    // form. What the floor pins but the list lacks or lowers is a
    // merge concern, not a refusal: the merge keeps the floor row
    // and skips below-floor rows by name.
    Ok((document, payload))
}

/// Return the exact signed bytes after the same signature and floor checks
/// as refresh. Renewal must also work for an already expired predecessor.
pub fn verified_payload(
    floor: &ListDocument,
    keys: &[ListKey],
    envelope: &[u8],
) -> Result<Vec<u8>, ListError> {
    verified_document(floor, open_envelope(envelope, keys)?).map(|(_, bytes)| bytes)
}

pub fn check_release_list(
    floor: &ListDocument,
    keys: &[ListKey],
    envelope: &[u8],
    now: std::time::SystemTime,
) -> Result<ListDocument, &'static str> {
    let document = load_envelope(floor, keys, envelope).map_err(|error| {
        super::verify::public_verification_detail(&error.detail).unwrap_or(LIST_REJECTED)
    })?;
    // Old programs leave out what they do not know. The program that a list
    // is signed or packed with must know all of it.
    if !document.skipped.is_empty() {
        return Err(LIST_REJECTED);
    }
    // A fresh install has only the compiled floor as a starting point.
    check_advance(document.sequence, floor.sequence)?;
    check_time_limits(&document, now)?;
    if seconds_remaining(&document, now)
        .and_then(|seconds| u64::try_from(seconds).ok())
        .is_none_or(|seconds| seconds <= LIST_WARNING_DAYS * 86_400)
    {
        return Err(LIST_EXPIRING);
    }
    Ok(document)
}

/// For display only. This sequence has not been authenticated.
pub fn sequence_hint(envelope: &[u8]) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_slice(envelope).ok()?;
    let payload = base64::engine::general_purpose::STANDARD
        .decode(value.get("payload")?.as_str()?)
        .ok()?;
    let document: serde_json::Value = serde_json::from_slice(&payload).ok()?;
    document.get("sequence")?.as_u64()
}

/// Whether the envelope names a rehearsal stand-in row: a platform row
/// whose manifest URL starts with [`super::document::REHEARSAL_MANIFEST_PREFIX`].
/// For gate use only. Like [`sequence_hint`], this reads the envelope
/// without authenticating it; the release check calls it before
/// verification so the refusal names the row however it is signed. A
/// malformed envelope reads as `false` and fails on its signature.
pub fn rehearsal_hint(envelope: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(envelope) else {
        return false;
    };
    let Some(payload) = value.get("payload").and_then(|payload| payload.as_str()) else {
        return false;
    };
    let Ok(payload) = base64::engine::general_purpose::STANDARD.decode(payload) else {
        return false;
    };
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(&payload) else {
        return false;
    };
    document
        .get("clis")
        .and_then(|blocks| blocks.as_array())
        .is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block
                    .get("versions")
                    .and_then(|versions| versions.as_array())
                    .is_some_and(|versions| {
                        versions.iter().any(|version| {
                            version
                                .get("platforms")
                                .and_then(|platforms| platforms.as_array())
                                .is_some_and(|platforms| {
                                    platforms.iter().any(|platform| {
                                        platform
                                            .get("manifest_url")
                                            .and_then(|url| url.as_str())
                                            .is_some_and(|url| {
                                                url.starts_with(
                                                    super::document::REHEARSAL_MANIFEST_PREFIX,
                                                )
                                            })
                                    })
                                })
                        })
                    })
            })
        })
}

pub fn decide_at_durable(
    floor: &ListDocument,
    keys: &[ListKey],
    previous: Option<&[u8]>,
    fetched: Fetched,
    now: std::time::SystemTime,
    new_admission: bool,
    durable_sequence: Option<u64>,
) -> RefreshOutcome {
    decide_with_previous(
        floor,
        keys,
        fetched,
        now,
        new_admission,
        PreviousList {
            envelope: previous,
            sequence: durable_sequence,
            transactional: false,
        },
    )
}

pub struct PreviousList<'a> {
    pub envelope: Option<&'a [u8]>,
    pub sequence: Option<u64>,
    pub transactional: bool,
}

pub fn seconds_remaining(document: &ListDocument, now: std::time::SystemTime) -> Option<i64> {
    seconds_until(&document.expires_at, now)
}

fn seconds_until(timestamp: &str, now: std::time::SystemTime) -> Option<i64> {
    let now_seconds = match now.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(error) => {
            let duration = error.duration();
            -i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
                - i64::from(duration.subsec_nanos() != 0)
        }
    };
    utc_seconds(timestamp).map(|seconds| seconds.saturating_sub(now_seconds))
}

fn check_time_limits(
    document: &ListDocument,
    now: std::time::SystemTime,
) -> Result<(), &'static str> {
    if seconds_until(&document.issued_at, now).is_none_or(|seconds| seconds > 86_400) {
        return Err(ISSUE_LIMIT);
    }
    if seconds_remaining(document, now).is_none_or(|seconds| seconds > 90 * 86_400) {
        return Err(EXPIRY_LIMIT);
    }
    Ok(())
}

pub fn decide_with_previous(
    floor: &ListDocument,
    keys: &[ListKey],
    fetched: Fetched,
    now: std::time::SystemTime,
    new_admission: bool,
    previous: PreviousList<'_>,
) -> RefreshOutcome {
    decide_with_embedded(floor, keys, fetched, now, new_admission, previous, None)
}

pub fn decide_with_embedded(
    floor: &ListDocument,
    keys: &[ListKey],
    fetched: Fetched,
    now: std::time::SystemTime,
    new_admission: bool,
    previous: PreviousList<'_>,
    embedded: Option<&[u8]>,
) -> RefreshOutcome {
    select(
        floor.sequence,
        |bytes| load_envelope(floor, keys, bytes),
        fetched,
        now,
        new_admission,
        previous,
        embedded,
    )
}

pub(super) fn select(
    floor_sequence: u64,
    load: impl Fn(&[u8]) -> Result<ListDocument, ListError>,
    fetched: Fetched,
    now: std::time::SystemTime,
    new_admission: bool,
    previous: PreviousList<'_>,
    embedded: Option<&[u8]>,
) -> RefreshOutcome {
    let PreviousList {
        envelope: previous,
        sequence: durable_sequence,
        transactional,
    } = previous;
    let load_bounded = |bytes: &[u8], accepted: Option<u64>| -> Result<_, ListError> {
        let document = load(bytes)?;
        if let Some(mark) = accepted {
            check_advance(document.sequence, mark).map_err(ListError::rejected)?;
        }
        check_time_limits(&document, now).map_err(ListError::rejected)?;
        Ok(document)
    };
    // A cache without a separate watermark is itself the previous acceptance.
    // When both exist, a mismatched cache cannot jump past the durable limit.
    let (cached, cache_error) = match previous.map(|bytes| load_bounded(bytes, durable_sequence)) {
        Some(Ok(document)) => (Some(document), None),
        Some(Err(error)) => (None, Some(error)),
        None => (None, None),
    };
    let corrupt_previous = cache_error.is_some();
    // A hint from an unverifiable envelope cannot authorize a larger jump
    // or prevent recovery above a durable watermark.
    let high_water = cached
        .as_ref()
        .map(|doc| doc.sequence)
        .max(durable_sequence);
    let valid = |document: &ListDocument| {
        seconds_remaining(document, now).is_some_and(|seconds| seconds > 0)
    };
    let rejected = |notice: (&'static str, String)| RefreshOutcome {
        source: ListSource::Rejected,
        document: None,
        write: None,
        notice: Some(notice),
        replayed: false,
    };
    // A mismatched or unverifiable stored envelope is unusable as a fallback.
    // A fresh signature may still recover it above the durable high-water mark.
    let withheld = (transactional
        && cached.as_ref().map(|document| document.sequence) != durable_sequence)
        || corrupt_previous
        || (previous.is_none() && durable_sequence.is_some())
        || cached
            .as_ref()
            .zip(durable_sequence)
            .is_some_and(|(doc, mark)| doc.sequence < mark);
    let lowers_minimum = |old: &ListDocument, candidate: &ListDocument| {
        old.minimums().any(|(runtime_id, minimum)| {
            candidate
                .minimums()
                .find(|(id, _)| *id == runtime_id)
                .is_none_or(|(_, next)| {
                    super::resolve::compare_for(runtime_id, next, minimum).is_lt()
                })
        })
    };
    // Once accepted, denial rules must survive later signed lists, including
    // an embedded fallback, so a revoked floor cannot reappear offline.
    let loses_denials = |old: &ListDocument, candidate: &ListDocument| {
        old.deny.iter().any(|rule| !candidate.deny.contains(rule))
    };
    let embedded_document =
        embedded.map(|bytes| load_bounded(bytes, high_water.or(Some(floor_sequence))));
    let shipped = embedded_document
        .as_ref()
        .and_then(|result| result.as_ref().ok());
    let already_cached = !withheld && embedded.is_some() && previous == embedded;
    let use_embedded = already_cached
        || shipped.is_some_and(|document| {
            (!corrupt_previous || durable_sequence.is_some())
                && (valid(document) || withheld || cached.as_ref().is_none_or(|doc| !valid(doc)))
                && high_water.is_none_or(|mark| document.sequence > mark)
                && cached.as_ref().is_none_or(|old| {
                    !lowers_minimum(old, document) && !loses_denials(old, document)
                })
        });
    let (baseline, source, baseline_bytes) = if use_embedded {
        (shipped, ListSource::Embedded, embedded)
    } else {
        (cached.as_ref(), ListSource::Cached, previous)
    };
    let high_water = high_water
        .into_iter()
        .chain(
            baseline
                .filter(|document| valid(document))
                .map(|document| document.sequence),
        )
        .max();
    let baseline_withheld = withheld && !use_embedded;
    let usable = baseline.filter(|doc| !new_admission || valid(doc));
    let kept = |notice: (&'static str, String)| {
        if baseline_withheld {
            // Keep the reason the fallback was withheld. A missing source
            // must not disguise a rollback as a connectivity failure. Never
            // echo arbitrary fields from an untrusted envelope.
            let detail = match &cache_error {
                Some(error)
                    if error.detail == "envelope: the signature does not verify"
                        || super::verify::public_verification_detail(&error.detail).is_some() =>
                {
                    error.detail.clone()
                }
                Some(_) => CACHE_INVALID.into(),
                None if cached
                    .as_ref()
                    .zip(durable_sequence)
                    .is_some_and(|(doc, mark)| doc.sequence < mark) =>
                {
                    CACHE_ROLLBACK.into()
                }
                None => notice.1,
            };
            return rejected((LIST_REJECTED, detail));
        }
        if new_admission && baseline.is_some() && usable.is_none() {
            return rejected(notice);
        }
        let notice = match (&embedded_document, notice) {
            (_, (LIST_OFFLINE, _)) if use_embedded => None,
            (Some(Err(error)), (LIST_OFFLINE, _)) if usable.is_none() => {
                Some((error.reason, error.detail.clone()))
            }
            (_, notice) => Some(notice),
        };
        RefreshOutcome {
            source: if usable.is_some() {
                source
            } else {
                ListSource::Floor
            },
            document: usable.cloned(),
            write: (use_embedded && !already_cached && usable.is_some_and(valid))
                .then(|| embedded.unwrap().to_vec()),
            notice,
            replayed: false,
        }
    };
    let explicit = matches!(&fetched, Fetched::Explicit(_));
    match fetched {
        Fetched::NoSource | Fetched::Failed(_) if cached.is_some() && usable.is_none() => {
            kept((LIST_OFFLINE, "cached runtime list expired".into()))
        }
        Fetched::NoSource => kept((LIST_OFFLINE, NO_SOURCE.into())),
        Fetched::Failed(detail) => kept((LIST_OFFLINE, detail)),
        Fetched::Bytes(bytes) | Fetched::Explicit(bytes) => {
            if !baseline_withheld
                && baseline_bytes == Some(bytes.as_slice())
                && let Some(document) = usable
                && (!new_admission || valid(document))
            {
                let mut outcome = kept((LIST_OFFLINE, NO_SOURCE.into()));
                outcome.notice = None;
                outcome.replayed = true;
                return outcome;
            }
            match load_bounded(&bytes, high_water.or(Some(floor_sequence))) {
                Ok(document) => {
                    if corrupt_previous && durable_sequence.is_none() {
                        return rejected((LIST_REJECTED, CACHE_INVALID.into()));
                    }
                    if high_water.is_some_and(|mark| document.sequence <= mark) {
                        return kept((LIST_REJECTED, "list sequence must increase".into()));
                    }
                    if baseline.is_some_and(|old| lowers_minimum(old, &document)) {
                        return kept((LIST_REJECTED, "list lowers a cached minimum".into()));
                    }
                    if baseline.is_some_and(|old| loses_denials(old, &document)) {
                        return kept((LIST_REJECTED, "list removes a cached denial".into()));
                    }
                    if !valid(&document) {
                        if !new_admission && !baseline_withheld && (explicit || usable.is_none()) {
                            return RefreshOutcome {
                                source: ListSource::Fetched,
                                notice: None,
                                document: Some(document),
                                write: None,
                                replayed: false,
                            };
                        }
                        return kept((LIST_OFFLINE, "fetched runtime list expired".into()));
                    }
                    RefreshOutcome {
                        source: ListSource::Fetched,
                        document: Some(document),
                        write: Some(bytes),
                        notice: None,
                        replayed: false,
                    }
                }
                Err(error) => kept((error.reason, error.detail)),
            }
        }
    }
}

/// A fresh, signature-verified runtime list suitable for authorizing an
/// acquisition. This value alone does not authorize a particular host, path,
/// executable or version transition; those checks belong to the installer.
#[derive(Debug)]
pub struct VerifiedDownloadList {
    document: ListDocument,
}

impl VerifiedDownloadList {
    pub fn document(&self) -> &ListDocument {
        &self.document
    }
}

fn verified_download_list_with_keys(
    floor: &ListDocument,
    keys: &[ListKey],
    envelope: &[u8],
    watermark: u64,
    now: std::time::SystemTime,
) -> Result<VerifiedDownloadList, ListError> {
    let document = load_envelope(floor, keys, envelope)?;
    if document.sequence < watermark {
        return Err(ListError::rejected(CACHE_ROLLBACK));
    }
    check_advance(document.sequence, watermark).map_err(ListError::rejected)?;
    check_time_limits(&document, now).map_err(ListError::rejected)?;
    if seconds_remaining(&document, now).is_none_or(|seconds| seconds <= 0) {
        return Err(ListError::rejected("runtime list expired"));
    }
    Ok(VerifiedDownloadList { document })
}

/// Only the GitHub workflow keyless signature is accepted. `watermark` must
/// come from the durable list sequence store; losing it is not a safe reset.
pub fn verified_download_list(
    envelope: &[u8],
    watermark: u64,
    now: std::time::SystemTime,
) -> Result<VerifiedDownloadList, ListError> {
    verified_download_list_with_keys(&super::production_floor()?, &[], envelope, watermark, now)
}

/// Verify an injected fixture envelope and its watermark in debug tests.
#[cfg(any(test, debug_assertions))]
pub fn verified_download_list_for_test(
    floor: &ListDocument,
    keys: &[ListKey],
    envelope: &[u8],
    watermark: u64,
    now: std::time::SystemTime,
) -> Result<VerifiedDownloadList, ListError> {
    verified_download_list_with_keys(floor, keys, envelope, watermark, now)
}

/// How the plan's bytes install: an npm tarball, a compressed archive
/// with one entry, or one raw binary placed as is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadKind {
    NpmTarball,
    HttpsArchive,
    HttpsBinary,
}

/// Download metadata bound to one verified signed row. It does not grant
/// authority to overwrite an existing installation or to execute the result.
#[derive(Debug)]
pub struct SignedDownloadPlan {
    os: String,
    arch: String,
    url: String,
    size: u64,
    archive_sri: String,
    kind: DownloadKind,
    entry: String,
    redirect_host: Option<String>,
    identity: super::resolve::ResolvedIdentity,
}

impl SignedDownloadPlan {
    pub fn os(&self) -> &str {
        &self.os
    }
    pub fn arch(&self) -> &str {
        &self.arch
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn archive_sri(&self) -> &str {
        &self.archive_sri
    }
    pub fn kind(&self) -> DownloadKind {
        self.kind
    }
    pub fn entry(&self) -> &str {
        &self.entry
    }
    pub fn redirect_host(&self) -> Option<&str> {
        self.redirect_host.as_deref()
    }
    pub fn identity(&self) -> &super::resolve::ResolvedIdentity {
        &self.identity
    }
    /// The fetch the plan authorizes, as plain data for the fetcher.
    /// `None` re-refuses a plan whose fields no longer parse.
    pub fn fetch_spec(&self) -> Option<PlannedFetch> {
        let host = self
            .url
            .strip_prefix("https://")
            .and_then(|rest| rest.split('/').next())
            .filter(|host| !host.is_empty())?;
        if self.size == 0 || self.version().is_empty() {
            return None;
        }
        Some(PlannedFetch {
            version: self.version().to_owned(),
            url: self.url.clone(),
            host: host.to_owned(),
            sri: self.archive_sri.clone(),
            max_bytes: self.size,
            entry: self.entry.clone(),
            kind: self.kind,
            redirect_host: self.redirect_host.clone(),
        })
    }
    fn version(&self) -> &str {
        &self.identity.version
    }
}

/// One authorized fetch: the exact address, size, hash and layout the
/// signed row pins. The fetcher verifies all of them again on the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFetch {
    pub version: String,
    pub url: String,
    pub host: String,
    pub sri: String,
    pub max_bytes: u64,
    pub entry: String,
    pub kind: DownloadKind,
    pub redirect_host: Option<String>,
}

/// How one signed row installs: the fetch kind plus the entry inside.
/// npm entries join the package root with the executable path; raw
/// binaries place one bare file; archives extract one member.
pub(crate) fn download_layout(
    runtime_id: &str,
    block: &super::document::CliBlock,
    row: &super::document::PlatformRow,
) -> Option<(DownloadKind, String)> {
    let kind = if row.npm_platform_version.is_some() {
        DownloadKind::NpmTarball
    } else if block.vendor_evidence_kind == super::document::EvidenceKind::MetaManifestSha256 {
        DownloadKind::HttpsBinary
    } else if runtime_id == "xai.grok" {
        // Grok ships one raw binary though its bytes are proved
        // archive-grade; every other archive row extracts one entry.
        DownloadKind::HttpsBinary
    } else {
        DownloadKind::HttpsArchive
    };
    let entry = match kind {
        DownloadKind::NpmTarball => {
            let root = row.package_root.as_deref()?;
            let rel = row.executable.relpath.as_str();
            if root == "package" {
                rel.to_owned()
            } else {
                let rest = root.strip_prefix("package/")?;
                format!("{rest}/{rel}")
            }
        }
        _ => row.executable.relpath.clone(),
    };
    if entry
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':']))
        || (kind == DownloadKind::HttpsBinary && entry.contains('/'))
    {
        return None;
    }
    Some((kind, entry))
}

/// The installable platform row of an admitted version: the head of a
/// replaces chain (no row supersedes it), else the first match, mirroring
/// the list reader so the walk fetches current bytes while the old row
/// still admits.
fn signed_platform_row<'a>(
    block: &'a super::document::CliBlock,
    version: &str,
    os: &str,
    arch: &str,
) -> Option<&'a super::document::PlatformRow> {
    let version = block.versions.iter().find(|v| {
        super::resolve::same_version_for(&block.runtime_id, &v.version, version)
            && v.admission == "signed"
    })?;
    let matches: Vec<&super::document::PlatformRow> = version
        .platforms
        .iter()
        .filter(|p| p.os == os && p.arch == arch)
        .collect();
    matches
        .iter()
        .find(|row| {
            !matches
                .iter()
                .any(|other| other.replaces.as_deref() == Some(row.executable.sha256.as_str()))
        })
        .copied()
        .or(matches.into_iter().next())
}

/// Newest-first install candidates from a verified signed list: one plan
/// attempt per admitted version with a platform row for the target,
/// newest version first. The caller passes the document of a list the
/// refresh already verified; a floor fallback never reaches this. A
/// version that fails the update path's own checks comes back as its
/// error so the caller can say why the newest version was not installed.
pub fn plan_signed_install(
    document: &super::document::ListDocument,
    target: &super::resolve::Target<'_>,
    has_codec: &dyn Fn(&str) -> bool,
) -> Vec<(String, Result<SignedDownloadPlan, ListError>)> {
    use super::resolve::compare_for;
    let mut versions: Vec<&super::document::VersionRow> = document
        .block(target.runtime_id)
        .map(|block| {
            block
                .versions
                .iter()
                .filter(|v| v.admission == "signed")
                .filter(|v| {
                    v.platforms
                        .iter()
                        .any(|p| p.os == target.os && p.arch == target.arch)
                })
                .collect()
        })
        .unwrap_or_default();
    versions.sort_by(|a, b| compare_for(target.runtime_id, &b.version, &a.version));
    versions
        .into_iter()
        .map(|row| {
            let version = row.version.clone();
            let plan = plan_signed_version(document, target, &version, has_codec);
            (version, plan)
        })
        .collect()
}

pub fn plan_signed_download(
    verified: &VerifiedDownloadList,
    target: &super::resolve::Target<'_>,
    current_version: &str,
    version: &str,
    has_codec: &dyn Fn(&str) -> bool,
) -> Result<SignedDownloadPlan, ListError> {
    use super::resolve::{compare_for, parse_version};
    let invalid = || ListError::rejected("download candidate not authorized");
    if parse_version(current_version).is_err()
        || parse_version(version).is_err()
        || !compare_for(target.runtime_id, version, current_version).is_gt()
    {
        return Err(invalid());
    }
    plan_signed_version(verified.document(), target, version, has_codec)
}

/// Authorize the head of a signed replacement chain for the installed bytes.
pub fn plan_signed_replacement(
    verified: &VerifiedDownloadList,
    target: &super::resolve::Target<'_>,
    version: &str,
    installed_sha256: &str,
    has_codec: &dyn Fn(&str) -> bool,
) -> Result<SignedDownloadPlan, ListError> {
    let document = verified.document();
    let invalid = || ListError::rejected("download candidate not authorized");
    let block = document.block(target.runtime_id).ok_or_else(invalid)?;
    if !replaces_installed(block, target, version, installed_sha256) {
        return Err(invalid());
    }
    plan_signed_version(document, target, version, has_codec)
}

/// Whether the platform head supersedes these exact installed bytes.
pub fn replaces_installed(
    block: &super::document::CliBlock,
    target: &super::resolve::Target<'_>,
    version: &str,
    installed_sha256: &str,
) -> bool {
    let Some(version_row) = block.row_version(version) else {
        return false;
    };
    let Some(mut row) = block.row(version, target.os, target.arch) else {
        return false;
    };
    for _ in 0..version_row.platforms.len() {
        let Some(previous) = row.replaces.as_deref() else {
            return false;
        };
        if previous == installed_sha256 {
            return true;
        }
        let Some(ancestor) = version_row.platforms.iter().find(|p| {
            p.os == target.os && p.arch == target.arch && p.executable.sha256 == previous
        }) else {
            return false;
        };
        row = ancestor;
    }
    false
}

fn plan_signed_version(
    document: &super::document::ListDocument,
    target: &super::resolve::Target<'_>,
    version: &str,
    has_codec: &dyn Fn(&str) -> bool,
) -> Result<SignedDownloadPlan, ListError> {
    use super::resolve::resolve_launch;
    let invalid = || ListError::rejected("download candidate not authorized");
    let block = document.block(target.runtime_id).ok_or_else(invalid)?;
    let row = signed_platform_row(block, version, target.os, target.arch).ok_or_else(invalid)?;
    let download = row.download.as_ref().ok_or_else(invalid)?;
    let sri = row
        .archive_sri
        .as_ref()
        .filter(|s| super::document::valid_archive_sri(s))
        .ok_or_else(invalid)?;
    let host = download
        .url
        .strip_prefix("https://")
        .and_then(|s| s.split('/').next())
        .ok_or_else(invalid)?;
    let expected = match target.runtime_id {
        "openai.codex" | "github.copilot" => "registry.npmjs.org",
        "meta.muse" => "lookaside.facebook.com",
        "google.agy" => "storage.googleapis.com",
        "xai.grok" => "x.ai",
        "pi.pi" => "github.com",
        _ => return Err(invalid()),
    };
    if host != expected {
        return Err(invalid());
    }
    let identity = resolve_launch(
        document,
        &[],
        &[],
        "",
        None,
        target,
        &row.executable.sha256,
        has_codec,
    )
    .map_err(|_| invalid())?;
    if identity.version != version {
        return Err(invalid());
    }
    let (kind, entry) = download_layout(target.runtime_id, block, row).ok_or_else(invalid)?;
    // GitHub release downloads answer from its asset host; every other
    // vendor serves the signed address itself.
    let redirect_host = match target.runtime_id {
        "pi.pi" => Some("release-assets.githubusercontent.com".to_owned()),
        _ => None,
    };
    Ok(SignedDownloadPlan {
        os: target.os.to_owned(),
        arch: target.arch.to_owned(),
        url: download.url.clone(),
        size: download.size,
        archive_sri: sri.clone(),
        kind,
        entry,
        redirect_host,
        identity,
    })
}
