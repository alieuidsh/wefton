//! Release notices and runtime-list notes. Nothing is installed by them.
use wefton_contracts::runtime_list::document::ListDocument;
use wefton_contracts::runtime_list::resolve::compare;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::leader_inbox::{Notice, enqueue};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StatePorts, StorePort};

const RUNNING: &str = env!("CARGO_PKG_VERSION");
const TOLD: &str = "runner-escalation";
const NAMED: usize = 8;
const RELEASE_STATE: &str = "runner-runtime-schedule";
const RELEASE_ID: &str = "wefton-release-observation";

#[cfg(target_os = "linux")]
enum ReleaseObservation {
    Version(String),
    NoRelease,
    Failed,
}

/// Called under the host maintenance lock; persist failure without surfacing it.
#[cfg(target_os = "linux")]
pub(crate) fn check_release(
    store: &dyn StorePort,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    // Test-runtime builds never contact the public release service: tests opt
    // into the loopback transfer fixture explicitly.
    #[cfg(all(debug_assertions, feature = "test-runtime"))]
    if std::env::var_os("WEFTON_TEST_SIGNED_FETCH_PORT").is_none() {
        return Ok(());
    }
    check_release_using(store, now, || {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(stage) = tempfile::Builder::new()
            .prefix("wefton-release-check-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
        else {
            return ReleaseObservation::Failed;
        };
        let result = match crate::update_command::release_asset(
            stage.path(),
            crate::update_command::SUMS,
            crate::update_command::SUMS_LIMIT,
            std::time::Duration::from_secs(3),
        ) {
            Ok(result) => result,
            Err(error) if crate::update_command::no_release(&error) => {
                return ReleaseObservation::NoRelease;
            }
            Err(_) => return ReleaseObservation::Failed,
        };
        let version = wefton_foundation::fs_probe::read_regular_file_bounded(
            &result.staged_path,
            crate::update_command::SUMS_LIMIT,
        )
        .ok()
        .and_then(|bytes| std::str::from_utf8(&bytes).ok().and_then(release_version));
        version.map_or(ReleaseObservation::Failed, ReleaseObservation::Version)
    })
}

#[cfg(target_os = "linux")]
fn check_release_using(
    store: &dyn StorePort,
    now: std::time::SystemTime,
    fetch: impl FnOnce() -> ReleaseObservation,
) -> Result<(), WeftonError> {
    let latest = fetch();
    let prior = store.get(RELEASE_STATE, RELEASE_ID)?;
    let mut fields = prior
        .as_ref()
        .map_or_else(Default::default, |row| row.fields.clone());
    fields.insert(
        "failed".into(),
        JsonValue::Bool(matches!(latest, ReleaseObservation::Failed)),
    );
    fields.insert(
        "no_release".into(),
        JsonValue::Bool(matches!(latest, ReleaseObservation::NoRelease)),
    );
    if !matches!(latest, ReleaseObservation::Failed) {
        let at = now
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        fields.insert(
            "checked_at".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(at)),
        );
    }
    match latest {
        ReleaseObservation::Version(version) => {
            fields.insert("latest".into(), JsonValue::String(version));
        }
        ReleaseObservation::NoRelease | ReleaseObservation::Failed => {
            fields.remove("latest");
        }
    }
    let change = match prior {
        Some(mut row) => {
            row.fields = fields;
            AuditedChange::Replace {
                collection: RELEASE_STATE.into(),
                record: row,
            }
        }
        None => AuditedChange::Insert {
            collection: RELEASE_STATE.into(),
            record: InsertRecord {
                id: RELEASE_ID.into(),
                fields,
            },
        },
    };
    store.commit_batch(&[change])?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn release_version(sums: &str) -> Option<String> {
    let (name, version) = crate::update_command::archive_version(sums)?;
    crate::update_command::expected_hash(sums, name).ok()?;
    crate::update_command::expected_hash(sums, crate::update_command::SCRIPT).ok()?;
    // The answer is data: it goes into notices, status and record ids.
    (version.len() <= 64).then(|| version.to_owned())
}

fn checked_release(store: &dyn StorePort) -> Option<Said> {
    let row = store.get(RELEASE_STATE, RELEASE_ID).ok()??;
    if row.fields.get("no_release") == Some(&JsonValue::Bool(true)) {
        return Some(Said {
            id: "wefton-release:none".into(),
            kind: "wefton_release",
            en: "no release published yet".into(),
            zh: "尚未發布任何版本".into(),
        });
    }
    let JsonValue::String(version) = row.fields.get("latest")? else {
        return None;
    };
    if wefton_contracts::runtime_list::resolve::parse_version(version).is_err() {
        return None;
    }
    newer_release(version, RUNNING)
}

fn release_enabled_for_any_project(store: &dyn StorePort) -> bool {
    let mut after = String::new();
    for _ in 0..100 {
        let Ok(rows) = store.list_page("projects", &after, 256) else {
            return false;
        };
        let count = rows.len();
        for row in rows {
            after = row.id.clone();
            if wefton_projects::project_store::effective_project_limits_of(&row)
                .is_ok_and(|limits| super::list_look::project_wefton_release_check_enabled(&limits))
            {
                return true;
            }
        }
        if count < 256 {
            return false;
        }
    }
    false
}

pub(crate) fn add_checked_release(value: &mut serde_json::Value, store: &dyn StorePort) {
    let Some(said) = checked_release(store) else {
        return;
    };
    if !release_enabled_for_any_project(store) {
        return;
    }
    let entry = serde_json::json!({"kind": said.kind, "message": said.en, "messageZh": said.zh});
    if !value["client"].is_array() {
        value["client"] = serde_json::json!([]);
    }
    if let Some(rows) = value["client"].as_array_mut() {
        rows.push(entry);
    }
}

pub(crate) fn add_check_diagnostic(value: &mut serde_json::Value, store: &dyn StorePort) {
    let Some(row) = store.get(RELEASE_STATE, RELEASE_ID).ok().flatten() else {
        return;
    };
    let no_release = row.fields.get("no_release") == Some(&JsonValue::Bool(true));
    if !no_release && row.fields.get("failed") != Some(&JsonValue::Bool(true)) {
        return;
    }
    if !release_enabled_for_any_project(store) {
        return;
    }
    let since = row.fields.get("checked_at").and_then(|v| match v {
        JsonValue::Number(n) => n.as_u64(),
        _ => None,
    });
    let (en, zh) = if no_release {
        (
            "no release published yet".to_owned(),
            "尚未發布任何版本".to_owned(),
        )
    } else if let Some(since) = since {
        let date = wefton_foundation::local_time::day_text(since / 86_400);
        (
            format!("Release not checked since {date} (UTC)."),
            format!("自 {date}（UTC）起，尚未能檢查發行版本。"),
        )
    } else {
        (
            "The release has not yet been checked successfully.".to_owned(),
            "尚未成功檢查發行版本。".to_owned(),
        )
    };
    value["releaseCheck"] = serde_json::json!({
        "lastCheckedUnixSeconds": since,
        "message": en,
        "messageZh": zh,
    });
}

#[cfg(target_os = "linux")]
pub(crate) fn tell_release(
    state: &dyn StatePorts,
    project: &str,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    tell_values(
        state,
        project,
        checked_release(state.store())
            .filter(|said| said.id != "wefton-release:none")
            .into_iter(),
        now,
    )
}

/// One thing to say. `id` changes exactly when what is said changes.
struct Said {
    id: String,
    kind: &'static str,
    en: String,
    zh: String,
}

fn newer_release(target: &str, running: &str) -> Option<Said> {
    if !compare(target, running).is_gt() {
        return None;
    }
    Some(Said {
        id: format!("wefton-release:{target}"),
        kind: "wefton_release",
        en: format!(
            "wefton {running} → {target}. End running work first, then follow https://github.com/alieuidsh/wefton#install."
        ),
        zh: format!(
            "wefton {running} → {target}。請先結束執行中的工作，再依照 https://github.com/alieuidsh/wefton#install 安裝。"
        ),
    })
}

/// The signed list's minimum is always said. Its `latest` is said only where
/// wefton does not look for releases itself.
fn list_release(list: &ListDocument, running: &str) -> Option<Said> {
    let client = list.client.as_ref()?;
    let newer = |version: &&str| compare(version, running).is_gt();
    let Some(min) = client.min.as_deref().filter(newer) else {
        let latest = client.latest.as_deref()?;
        return (!cfg!(target_os = "linux"))
            .then(|| newer_release(latest, running))
            .flatten();
    };
    Some(Said {
        id: format!("wefton-unsupported:{min}"),
        kind: "wefton_release",
        en: format!(
            "wefton versions below {min} are no longer supported (this is {running}). End running work first, then follow https://github.com/alieuidsh/wefton#install."
        ),
        zh: format!(
            "低於 {min} 的 wefton 版本已不再支援（目前為 {running}）。請先結束執行中的工作，再依照 https://github.com/alieuidsh/wefton#install 安裝。"
        ),
    })
}

fn notes(list: &ListDocument) -> Vec<Said> {
    let notes = list.client.iter().flat_map(|client| &client.notes);
    notes
        .map(|note| {
            let since = note.since.as_deref();
            let head = |open: &str, close: &str| {
                let day = since.map(|day| format!("{open}{day}{close}"));
                format!("{}{}", note.runtime_id, day.unwrap_or_default())
            };
            let en = format!("{}: {}", head(" (since ", ")"), note.en);
            let zh = format!("{}：{}", head("（自 ", " 起）"), note.zh);
            Said {
                id: format!("runtime-note:{}", digest(&format!("{en}\n{zh}"))),
                kind: "runtime_note",
                en,
                zh,
            }
        })
        .collect()
}

fn too_old(list: &ListDocument) -> Option<Said> {
    let count = list.skipped.len();
    if count == 0 {
        return None;
    }
    let mut names: Vec<String> = list.skipped.iter().map(|part| part.name()).collect();
    let id = format!("runtime-list-newer:{}", digest(&names.join("\n")));
    names.truncate(NAMED);
    let names = names.join(", ");
    let (more_en, more_zh) = match count.saturating_sub(NAMED) {
        0 => Default::default(),
        rest => (format!(" and {rest} more"), format!("，另有 {rest} 項")),
    };
    Some(Said {
        id,
        kind: "runtime_list_newer",
        en: format!(
            "this wefton is too old for {count} entries of the runtime list: {names}{more_en}. They are left out; the rest of the list is in use."
        ),
        zh: format!(
            "這個 wefton 太舊，無法讀取執行階段清單中的 {count} 個項目：{names}{more_zh}。這些項目已略過，清單其餘部分照常使用。"
        ),
    })
}

fn digest(text: &str) -> String {
    use sha2::Digest as _;
    wefton_contracts::runtime_list::hex(&sha2::Sha256::digest(text.as_bytes()))
}

/// Adds `client` to the `runtime_list` object of `status` and `doctor`, when
/// there is something to say.
pub(crate) fn add_json(value: &mut serde_json::Value, list: &ListDocument) {
    let said: Vec<serde_json::Value> = list_release(list, RUNNING)
        .into_iter()
        .chain(too_old(list))
        .chain(notes(list))
        .map(
            |said| serde_json::json!({"kind": said.kind, "message": said.en, "messageZh": said.zh}),
        )
        .collect();
    if !said.is_empty() {
        value["client"] = said.into();
    }
}

/// The same for `status --human`, one line each.
pub(crate) fn human(status: &serde_json::Value) -> String {
    let said = status["runtime_list"]["client"].as_array();
    said.into_iter()
        .flatten()
        .filter_map(|said| {
            let (en, zh) = (said["message"].as_str()?, said["messageZh"].as_str()?);
            if said["kind"] == "wefton_release"
                && status["leaderQueue"].as_array().is_some_and(|queue| {
                    queue
                        .iter()
                        .any(|item| item["text"].as_str().is_some_and(|text| text.contains(en)))
                })
            {
                return None;
            }
            Some(format!("\n{en} / {zh}"))
        })
        .collect()
}

/// After a maintenance pass for a project, by its runner or by a person: put
/// each new value into the leader's inbox once and into the log once. What
/// this wefton cannot read goes to the log only.
pub(crate) fn tell_leader(
    state: &dyn StatePorts,
    project: &str,
    list: &ListDocument,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    tell_values(
        state,
        project,
        list_release(list, RUNNING)
            .into_iter()
            .chain(notes(list))
            .chain(too_old(list)),
        now,
    )
}

fn tell_values(
    state: &dyn StatePorts,
    project: &str,
    values: impl Iterator<Item = Said>,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    for said in values {
        let record = format!("{project}:{}", said.id);
        if store.get(TOLD, &record)?.is_some() {
            continue;
        }
        let text = format!("{} / {}", said.en, said.zh);
        let mut changes = vec![AuditedChange::Insert {
            collection: TOLD.into(),
            record: InsertRecord {
                id: record,
                fields: [
                    ("reason".to_owned(), JsonValue::String(said.kind.into())),
                    ("text".to_owned(), JsonValue::String(text.clone())),
                ]
                .into(),
            },
        }];
        if said.kind != "runtime_list_newer" {
            let at_ms = now
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            changes.push(enqueue(
                store,
                project,
                Notice {
                    id: said.id,
                    kind: said.kind.into(),
                    agent: "system:runner".into(),
                    text: text.clone(),
                    at_ms: u64::try_from(at_ms.as_millis()).unwrap_or(u64::MAX),
                },
            )?);
        }
        match store.commit_batch(&changes) {
            Ok(_) => wefton_foundation::eprintln_clean!("{text}"),
            // Someone else wrote the inbox or this record: the next pass
            // finds the record or tells it then.
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use wefton_contracts::runtime_list::client::{ClientBlock, ClientNote, Skipped};
    use wefton_contracts::runtime_list::production_floor;
    use wefton_state_ports::leader_inbox::peek;

    fn list(latest: Option<&str>, min: Option<&str>) -> ListDocument {
        let mut list = production_floor().unwrap();
        list.client = Some(ClientBlock {
            latest: latest.map(str::to_owned),
            min: min.map(str::to_owned),
            notes: Vec::new(),
        });
        list
    }

    fn skipped(id: usize) -> Skipped {
        Skipped {
            runtime_id: format!("example.r{id}\u{202e}\u{1b}"),
            version: Some("1.0.0".into()),
            min_version: None,
            detail: "hostile\u{1b}[2J".into(),
        }
    }

    #[test]
    fn a_release_is_named_only_when_it_is_newer_than_this_one() {
        assert!(newer_release("1.0.0", "1.0.0").is_none());
        assert!(newer_release("0.9.0", "1.0.0").is_none());
        assert_eq!(
            newer_release("1.0.1", "1.0.0").unwrap().id,
            "wefton-release:1.0.1"
        );
    }

    #[test]
    fn a_version_below_the_list_minimum_is_still_told() {
        let mut value = serde_json::json!({});
        add_json(&mut value, &list(None, Some("900.0.0")));
        let message = value["client"][0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("900.0.0 are no longer supported"),
            "{value}"
        );
    }

    #[test]
    fn release_answer_must_name_one_valid_archive_checksum() {
        let line = |version: &str| {
            format!(
                "{}  wefton-{version}-x86_64-unknown-linux-gnu.tar.gz\n{}  install.sh\n",
                "a".repeat(64),
                "b".repeat(64)
            )
        };
        assert_eq!(release_version(&line("1.2.3")).as_deref(), Some("1.2.3"));
        assert_eq!(release_version(&line("broken")), None);
        assert_eq!(release_version("broken"), None);
        assert_eq!(release_version(line("1.2.3").lines().next().unwrap()), None);
        assert_eq!(
            release_version(&line("1.2.3").replace(&"a".repeat(64), "bad")),
            None
        );
        assert_eq!(release_version(&(line("1.2.3") + &line("1.2.4"))), None);
        let long = format!("999.0.0-{}", "a".repeat(2000));
        assert_eq!(release_version(&line(&long)), None, "a very long version");
    }

    #[cfg(feature = "test-runtime")]
    #[test]
    fn local_release_answers_and_offline_are_silent_when_not_newer() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };
        use std::time::{Duration, Instant};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store};

        let root = tempfile::tempdir().unwrap();
        let store = open_file_store(FileStoreOptions {
            dir: root.path().to_path_buf(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store
            .insert(
                "projects",
                &InsertRecord {
                    id: "project_00000000000000000000000000000001".into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let body = Arc::new(Mutex::new(String::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_body = body.clone();
        let worker_stop = stop.clone();
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !worker_stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut line = String::new();
                        let _ = BufReader::new((&mut stream).take(4096)).read_line(&mut line);
                        let body = worker_body.lock().unwrap().clone();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("local server: {e}"),
                }
            }
        });
        let fetch = || {
            use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
            use wefton_execution_ports::http::{HttpPort, HttpTransferRequest};
            let stage = tempfile::tempdir().ok()?;
            let request = HttpTransferRequest {
                source_ref: format!("http://127.0.0.1:{port}/SHA256SUMS"),
                staging_destination: stage.path().to_path_buf(),
                max_bytes: crate::update_command::SUMS_LIMIT,
                expected_sha512_sri: None,
                declared_redirect_host: None,
                deadline: PlatformDeadline {
                    operation_id: "test-release".into(),
                    phase: "fetch".into(),
                    remaining_ms: 2000,
                    absolute_not_after_utc: None,
                    clock_evidence: ClockEvidence::Unconfirmed,
                },
            };
            let result = wefton_artifacts::http_transfer::HttpAdapter
                .transfer_from_hosts(&request, &[format!("127.0.0.1:{port}")], None)
                .ok()?;
            let bytes = wefton_foundation::fs_probe::read_regular_file_bounded(
                &result.staged_path,
                crate::update_command::SUMS_LIMIT,
            )
            .ok()?;
            release_version(std::str::from_utf8(&bytes).ok()?)
        };
        let answer = |version: &str| {
            format!(
                "{}  wefton-{version}-x86_64-unknown-linux-gnu.tar.gz\n{}  install.sh\n",
                "a".repeat(64),
                "b".repeat(64)
            )
        };
        for (response, announced) in [
            (answer("999.0.0"), true),
            (answer(RUNNING), false),
            (answer("0.0.0"), false),
            ("broken".into(), false),
        ] {
            *body.lock().unwrap() = response;
            check_release_using(
                &store,
                std::time::UNIX_EPOCH + Duration::from_secs(100),
                || fetch().map_or(ReleaseObservation::Failed, ReleaseObservation::Version),
            )
            .unwrap();
            assert_eq!(checked_release(&store).is_some(), announced);
        }
        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
        check_release_using(
            &store,
            std::time::UNIX_EPOCH + Duration::from_secs(150),
            || ReleaseObservation::NoRelease,
        )
        .unwrap();
        assert_eq!(
            checked_release(&store).unwrap().en,
            "no release published yet"
        );
        let mut no_release_doctor = serde_json::json!({});
        add_check_diagnostic(&mut no_release_doctor, &store);
        assert_eq!(
            no_release_doctor["releaseCheck"]["message"],
            "no release published yet"
        );
        check_release_using(
            &store,
            std::time::UNIX_EPOCH + Duration::from_secs(200),
            || fetch().map_or(ReleaseObservation::Failed, ReleaseObservation::Version),
        )
        .unwrap();
        assert!(checked_release(&store).is_none());
        let mut doctor = serde_json::json!({});
        add_check_diagnostic(&mut doctor, &store);
        assert_eq!(doctor["releaseCheck"]["lastCheckedUnixSeconds"], 150);
        assert!(
            doctor["releaseCheck"]["message"]
                .as_str()
                .unwrap()
                .contains("not checked since 1970-01-01")
        );
    }

    #[test]
    fn too_new_entries_are_counted_and_named_without_their_raw_text() {
        let mut document = list(None, None);
        document.skipped = (0..11).map(skipped).collect();
        let said = too_old(&document).unwrap();
        assert!(said.en.contains("too old for 11 entries"), "{}", said.en);
        assert!(
            said.en.contains("example.r7 1.0.0 and 3 more"),
            "{}",
            said.en
        );
        assert!(said.zh.contains("11 個項目") && said.zh.contains("另有 3 項"));
        let shown = format!("{}{}", said.en, said.zh);
        assert!(!shown.contains(['\u{202e}', '\u{1b}']) && !shown.contains("hostile"));
        assert!(too_old(&list(None, None)).is_none());
    }

    #[test]
    fn the_leader_hears_each_new_value_once() {
        use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
        use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
        let root = tempfile::tempdir().unwrap();
        let base = root.path().to_path_buf();
        let wait = std::time::Duration::from_secs(5);
        let state = storage_state_ports(
            open_file_store(FileStoreOptions {
                dir: base.clone(),
                lock_timeout: wait,
                max_cache_bytes: 0,
            }),
            open_audit_log(AuditLogOptions {
                file: base.join("audit.log"),
                lock_timeout: wait,
                max_segment_bytes: 1024 * 1024,
            }),
            Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&base).unwrap()),
            Box::new(
                wefton_host_state::signin_store::host_credential_store(&base, vec![]).unwrap(),
            ),
        );
        let project = "project_0123456789abcdef0123456789abcdef";
        let row = InsertRecord {
            id: project.into(),
            fields: Default::default(),
        };
        state.store().insert("projects", &row).unwrap();
        let tell = |list: &ListDocument| {
            tell_leader(&state, project, list, std::time::SystemTime::now()).unwrap();
            let (pending, _) = peek(state.project_store(project).unwrap(), project);
            pending
                .into_iter()
                .map(|notice| notice.kind)
                .collect::<Vec<_>>()
        };
        let now = std::time::SystemTime::now();
        check_release_using(state.store(), now, || ReleaseObservation::NoRelease).unwrap();
        tell_release(&state, project, now).unwrap();
        assert!(
            peek(state.project_store(project).unwrap(), project)
                .0
                .is_empty()
        );
        let mut document = list(Some("900.0.0"), None);
        document.skipped = vec![skipped(1)];
        assert!(tell(&document).is_empty());
        assert!(tell(&document).is_empty());
        document.client.as_mut().unwrap().notes.push(ClientNote {
            runtime_id: "example.tool".into(),
            since: None,
            en: "a flag was renamed".into(),
            zh: "參數已改名".into(),
        });
        assert_eq!(tell(&document), ["runtime_note"]);
        document.client.as_mut().unwrap().latest = Some("900.0.1".into());
        let all = ["runtime_note"];
        assert_eq!(tell(&document), all);
        assert_eq!(tell(&document), all);
    }
}
