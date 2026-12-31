//! A private disk for just the log, or for the whole data folder.
//! bwrap itself makes the small tmpfs before the test runs; the test never
//! mounts anything, so no mount right is needed. No fixture ever fills a
//! host filesystem.
use super::*;
use std::fs;
use wefton_state_ports::store::{InsertRecord, StorePort};

const LEAD: &str = "agent_2123456789abcdef0123456789abcdef";
const WORKER: &str = "agent_3123456789abcdef0123456789abcdef";

struct Rig {
    root: PathBuf,
    data: PathBuf,
    project: String,
    disk: PathBuf,
}

impl Rig {
    fn cli(&self, args: &[&str]) -> Output {
        let mut full = args.to_vec();
        full.extend(["--data-dir", self.data.to_str().unwrap()]);
        if args[0] != "status" && !args.starts_with(&["project", "limits", "show"]) {
            full.extend(["--actor", "human:test"]);
        }
        if !matches!(args[0], "status" | "red-list") {
            full.extend(["--project", &self.project]);
        }
        run_cli(&self.root.join("home"), &self.root.join("repo"), &full)
    }

    fn ok(&self, args: &[&str]) -> Output {
        let out = self.cli(args);
        assert!(out.status.success(), "{args:?} {out:?}");
        out
    }

    fn project_dir(&self) -> PathBuf {
        self.data.join("projects").join(&self.project)
    }

    /// Put the whole data folder on the private disk: copy it there and use
    /// the copy from now on. No bind mount: the store opens every ancestor
    /// with `O_NOFOLLOW`, so the data folder itself must stay a real folder.
    fn place_data_on_disk(&mut self) {
        let copy = self.disk.join("copy");
        assert!(
            Command::new("cp")
                .arg("-a")
                .arg(&self.data)
                .arg(&copy)
                .status()
                .unwrap()
                .success()
        );
        self.data = copy;
    }

    /// Put one file (the audit log) on the private disk while the rest of
    /// the data folder stays on the host disk: copy it there and leave a
    /// symlink behind. The audit log is only ever opened plainly, so the
    /// link is transparent; no bind mount is needed.
    fn place_file_on_disk(&self, path: &Path) {
        let copy = self.disk.join("copy");
        assert!(
            Command::new("cp")
                .arg("-a")
                .arg(path)
                .arg(&copy)
                .status()
                .unwrap()
                .success()
        );
        assert!(path.is_file() && !path.is_symlink());
        std::fs::remove_file(path).unwrap();
        std::os::unix::fs::symlink(&copy, path).unwrap();
    }

    fn seed_sender(&self) {
        use wefton_foundation::core_error::JsonValue;
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: self.project_dir(),
                lock_timeout: std::time::Duration::from_secs(5),
                max_cache_bytes: 0,
            });
        let text = |s: &str| JsonValue::String(s.into());
        for (id, role) in [(LEAD, "leader"), (WORKER, "worker")] {
            store
                .insert(
                    "agents",
                    &InsertRecord {
                        id: id.into(),
                        fields: [
                            ("projectId".into(), text(&self.project)),
                            ("role".into(), text(role)),
                            ("name".into(), text(role)),
                            ("status".into(), text("IDLE")),
                            ("runtimePluginId".into(), text("openai.codex")),
                            ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                            (
                                "modelSelection".into(),
                                JsonValue::Object(
                                    [
                                        ("model".into(), text("explicit")),
                                        ("effort".into(), text("explicit")),
                                    ]
                                    .into(),
                                ),
                            ),
                        ]
                        .into(),
                    },
                )
                .unwrap();
        }
        self.ok(&["leader", "acquire", "--agent", LEAD]);
    }

    fn audit_pressure(&self, action: &str, args: &[&str]) {
        use wefton_foundation::core_error::JsonValue;
        use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};
        let path = self.data.join("audit.log");
        let log = wefton_storage::st_audit_log::open_audit_log(
            wefton_storage::st_audit_log::AuditLogOptions {
                file: path.clone(),
                lock_timeout: std::time::Duration::from_secs(5),
                max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
            },
        );
        let pad = |n| {
            let event = sanitize_audit_event(
                "human:test",
                "test.pad",
                &JsonValue::Null,
                &JsonValue::Null,
                &JsonValue::Object([("pad".into(), JsonValue::String("x".repeat(n)))].into()),
                &wefton_foundation::redact::held_value_registry(),
            )
            .unwrap();
            log.append(&event, &mut |_| {}).unwrap();
        };
        let len = || fs::metadata(&path).unwrap().len() as usize;
        let before = len();
        pad(0);
        let overhead = len() - before;
        pad(4096 - (len() + overhead + 96) % 4096);
        assert!(
            (1..=128).contains(&(4096 - len() % 4096)),
            "log size {}",
            len()
        );
        self.place_file_on_disk(&path);
        let filler = fill_to(&self.disk, 0);
        let out = self.ok(args);
        if action == "policy.limits_set" {
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(report["usage"]["extra_spend_cents"], 250, "{out:?}");
        } else {
            assert!(stderr_of(&out).contains("audit pending"), "{out:?}");
        }
        let store = if action.starts_with("red_list") || action == "policy.limits_set" {
            self.data.clone()
        } else {
            self.project_dir()
        };
        assert_eq!(pending_obligation_count(&store), 1);
        fs::remove_dir_all(filler).unwrap();
        self.ok(&["status"]);
        self.ok(&["status"]);
        assert_no_pending_obligations(&store);
        let log = fs::read_to_string(&path).unwrap();
        assert_eq!(
            log.lines()
                .filter(
                    |line| serde_json::from_str::<serde_json::Value>(line).unwrap()["action"]
                        == action
                )
                .count(),
            1,
            "{log}"
        );
    }
}

fn private_disk(name: &str, body: impl FnOnce(Rig)) {
    if !require_bwrap_or_skip(name) {
        return;
    }
    if let Some(root) = std::env::var_os("WEFTON_DISKFULL_PRIVATE_ROOT") {
        let root = PathBuf::from(root);
        let disk = root.join("disk");
        // bwrap made this tmpfs before the test ran (see below); the test
        // itself mounts nothing. The exact size proves this is our small
        // disk and not the host filesystem. bwrap takes only `--size`, so
        // the inode count is the host default (see real_iso_diskfull_inodes).
        let stat = rustix::fs::statvfs(&disk).unwrap();
        assert_eq!(stat.f_blocks * stat.f_frsize, 32 << 20);
        body(Rig {
            data: root.join("data"),
            root,
            disk,
            project: std::env::var("WEFTON_DISKFULL_PROJECT").unwrap(),
        });
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("disk")).unwrap();
    let repo = root.join("repo");
    init_git_repo(&repo);
    let project = setup_data_dir_and_project(&root.join("home"), &root.join("data"), &repo);
    // bwrap itself makes the small 32 MiB disk before the test runs, as
    // `on_tmpfs` does; the test inside mounts nothing and binds nothing, so
    // no mount right is needed anywhere and nothing is skipped.
    let disk = root.join("disk").to_str().unwrap().to_owned();
    let out = Command::new("/usr/bin/bwrap")
        .args([
            "--unshare-user",
            "--unshare-net",
            "--uid",
            "0",
            "--gid",
            "0",
        ])
        .args(["--dev-bind", "/", "/"])
        .args(["--size", "33554432", "--tmpfs", disk.as_str(), "--"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("diskfull_cures::pressure::{name}"),
            "--nocapture",
        ])
        .env("WEFTON_DISKFULL_PRIVATE_ROOT", root)
        .env("WEFTON_DISKFULL_PROJECT", project)
        .output()
        .unwrap();
    let stdout = stdout_of(&out);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{out:?}"
    );
}

#[test]
fn real_iso_diskfull_extra_spend_refuses_leader_and_rolls_back_on_audit_failure() {
    private_disk(
        "real_iso_diskfull_extra_spend_refuses_leader_and_rolls_back_on_audit_failure",
        |mut rig| {
            rig.seed_sender();
            rig.place_data_on_disk();
            let project = || {
                rusqlite::Connection::open(rig.data.join("wefton.db"))
                    .unwrap()
                    .query_row(
                        "SELECT version, body FROM records WHERE collection='projects' AND id=?1",
                        [&rig.project],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                    )
                    .unwrap()
            };
            let before = project();
            let set = ["project", "limits", "set", "usage.extra_spend_cents=250"];
            let filler = fill_to(&rig.disk, 0);
            let mut leader = crate::harness::mcp_cmd::isolated_command(&rig.root, &rig.data);
            leader
                .env("WEFTON_AGENT_ID", LEAD)
                .current_dir(rig.root.join("repo"))
                .args(set)
                .args(["--project", &rig.project]);
            let denied = crate::harness::ext::run_command_timeout(
                &mut leader,
                std::time::Duration::from_secs(60),
            )
            .unwrap();
            assert!(!denied.status.success(), "{denied:?}");
            assert!(
                stderr_of(&denied).contains("usage_extra_spend_human_required"),
                "{denied:?}"
            );
            fs::remove_dir_all(filler).unwrap();
            assert_eq!(project(), before);
            assert_no_pending_obligations(&rig.data);

            // Reject the audit row after the replacement has been staged.
            let sql = |ddl| {
                rusqlite::Connection::open(rig.data.join("wefton.db"))
                    .unwrap()
                    .execute_batch(ddl)
                    .unwrap()
            };
            sql(
                "CREATE TRIGGER hold_outbox BEFORE INSERT ON records WHEN NEW.collection='audit-obligations' BEGIN SELECT RAISE(ABORT, 'no room'); END;",
            );
            assert!(!rig.cli(&set).status.success());
            sql("DROP TRIGGER hold_outbox;");
            assert_eq!(project(), before);
            assert_no_pending_obligations(&rig.data);
            rig.ok(&set);
            assert_eq!(project().0, before.0 + 1);
            let audit = crate::harness::ext::command_output(
                fs::File::open(rig.data.join("audit.log")).unwrap(),
                1 << 20,
            );
            let mut events = std::str::from_utf8(&audit)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|event| event["action"] == "policy.limits_set");
            let event = events.next().unwrap();
            assert_eq!(event["actor"], "human:test");
            assert_eq!(
                event["data"]["changes"]["usage"]["after"]["extra_spend_cents"],
                250
            );
            assert!(events.next().is_none());
            assert_no_pending_obligations(&rig.data);
        },
    );
}

#[test]
fn real_iso_diskfull_extra_spend_replays_person_once() {
    private_disk("real_iso_diskfull_extra_spend_replays_person_once", |rig| {
        rig.audit_pressure(
            "policy.limits_set",
            &["project", "limits", "set", "usage.extra_spend_cents=250"],
        );
        let shown = rig.ok(&["project", "limits", "show"]);
        let report: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
        assert_eq!(report["usage"]["extra_spend_cents"], 250);
    });
}

#[test]
fn real_iso_diskfull_add() {
    private_disk("real_iso_diskfull_add", |rig| {
        rig.audit_pressure("red_list.added", &["red-list", "add", "**/example.txt"]);
        assert_eq!(
            fs::read_to_string(rig.data.join("red-list.txt")).unwrap(),
            "**/example.txt\n"
        );
    });
}

#[test]
fn real_iso_diskfull_remove() {
    private_disk("real_iso_diskfull_remove", |rig| {
        rig.ok(&["red-list", "add", "**/example.txt"]);
        rig.audit_pressure(
            "red_list.removed",
            &["red-list", "remove", "**/example.txt"],
        );
        assert_eq!(
            fs::read_to_string(rig.data.join("red-list.txt")).unwrap(),
            ""
        );
    });
}

#[test]
fn real_iso_diskfull_create() {
    private_disk("real_iso_diskfull_create", |rig| {
        fs::write(
            rig.root.join("repo/brief.md"),
            "goal: build\nacceptance: test\nconstraints: local\n",
        )
        .unwrap();
        let create = [
            "task",
            "create",
            "--brief-file",
            "brief.md",
            "--request-id",
            "once",
        ];
        rig.audit_pressure("task.create", &create);
        assert!(stdout_of(&rig.ok(&create)).contains("created=false"));
    });
}

#[test]
fn real_iso_diskfull_send() {
    private_disk("real_iso_diskfull_send", |rig| {
        rig.seed_sender();
        rig.audit_pressure(
            "message.send",
            &["message", "send", WORKER, "a question", "--wait", "0"],
        );
        let count: i64 = rusqlite::Connection::open(rig.project_dir().join("wefton.db"))
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM records WHERE collection='messages'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    });
}

/// A disk filled with files: bwrap's `--tmpfs` takes only `--size`, so no
/// inode limit can be set (the host default allows millions of inodes and
/// filling them is infeasible). The test fills the small disk with files
/// instead: one write is still absorbed, then the next write is refused
/// honestly, naming the disk.
#[test]
fn real_iso_diskfull_inodes() {
    private_disk("real_iso_diskfull_inodes", |mut rig| {
        rig.place_data_on_disk();
        // Fill the disk the way a real disk fills up, with files: bounded
        // (2048 files of 64 KiB would far overflow 32 MiB), then topped up
        // to exactly 0 bytes free. Ending below the bound proves the disk
        // itself refused more, not the bound.
        let fill = |prefix| {
            let mut made = 0;
            for n in 0..2048u32 {
                let path = rig.disk.join(format!("{prefix}-{n}"));
                let mut file = match fs::File::create_new(&path) {
                    Ok(file) => file,
                    Err(_) => break,
                };
                if std::io::Write::write_all(&mut file, &[0x5au8; 65536]).is_err() {
                    break;
                }
                made += 1;
            }
            assert!(made < 2048, "the disk took {made} files without refusal");
            fill_to(&rig.disk, 0);
        };
        fill("first");
        rig.ok(&["project", "limits", "set", "heartbeat_s=71"]);
        fill("second");
        rig.ok(&["status"]);
        fill("third");
        let out = rig.cli(&["project", "limits", "set", "heartbeat_s=72"]);
        assert!(
            !out.status.success()
                && out.status.code() != Some(101)
                && stderr_of(&out).contains("is full")
                && stderr_of(&out).contains(rig.data.to_str().unwrap()),
            "{out:?}"
        );
    });
}

#[test]
fn real_iso_diskfull_recovery_only() {
    private_disk("real_iso_diskfull_recovery_only", |mut rig| {
        rig.place_data_on_disk();
        fs::write(rig.data.join(".disk-reserve"), []).unwrap();
        rig.ok(&["status"]);
        assert!(fs::metadata(rig.data.join(".disk-reserve")).unwrap().len() > 0);
        fill_to(&rig.disk, 0);
        rig.ok(&["project", "limits", "set", "heartbeat_s=71"]);
        let recovery = rig.data.join(".disk-recovery");
        assert!(recovery.exists());
        fill_to(&rig.disk, 0);
        let out = rig.cli(&["project", "limits", "set", "heartbeat_s=72"]);
        assert!(
            !out.status.success() && out.status.code() != Some(101),
            "{out:?}"
        );
        assert!(recovery.exists());
        rig.ok(&["maintenance", "--only", "prune"]);
        assert!(!recovery.exists());
    });
}

#[test]
fn real_iso_diskfull_restart_between_red_list_rename_and_outbox() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = root.join("repo");
    init_git_repo(&repo);
    let data = root.join("data");
    let project = setup_data_dir_and_project(&root.join("home"), &data, &repo);
    let rig = Rig {
        root: root.into(),
        data,
        project,
        disk: root.join("unused"),
    };
    let sql = |statement| {
        rusqlite::Connection::open(rig.data.join("wefton.db"))
            .unwrap()
            .execute_batch(statement)
            .unwrap()
    };
    let add = ["red-list", "add", "**/keep-me"];
    sql(
        "CREATE TRIGGER hold_intent BEFORE INSERT ON records WHEN NEW.collection='red-list-intents' BEGIN SELECT RAISE(ABORT, 'no room'); END;",
    );
    assert_eq!(rig.cli(&add).status.code(), Some(1));
    assert!(!rig.data.join("red-list.txt").exists());
    sql("DROP TRIGGER hold_intent;");
    sql(
        "CREATE TRIGGER hold_outbox BEFORE INSERT ON records WHEN NEW.collection='audit-obligations' BEGIN SELECT RAISE(ABORT, 'no room'); END;",
    );
    let out = rig.ok(&add);
    assert!(stderr_of(&out).contains("audit pending"), "{out:?}");
    assert_eq!(
        fs::read_to_string(rig.data.join("red-list.txt")).unwrap(),
        "**/keep-me\n"
    );
    sql("DROP TRIGGER hold_outbox;");
    rig.ok(&["status"]);
    rig.ok(&add);
    let audit = fs::read_to_string(rig.data.join("audit.log")).unwrap();
    assert_eq!(audit.matches("red_list.added").count(), 1);
    assert_no_pending_obligations(&rig.data);
}

#[test]
fn real_iso_diskfull_rejected_audit_rolls_back_create_and_send() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let repo = root.join("repo");
    init_git_repo(&repo);
    let data = root.join("data");
    let project = setup_data_dir_and_project(&root.join("home"), &data, &repo);
    let rig = Rig {
        root: root.into(),
        data,
        project,
        disk: root.join("unused"),
    };
    rig.seed_sender();
    fs::write(
        repo.join("brief.md"),
        "goal: build\nacceptance: test\nconstraints: local\n",
    )
    .unwrap();
    let db = || rusqlite::Connection::open(rig.project_dir().join("wefton.db")).unwrap();
    db().execute_batch("CREATE TRIGGER hold_outbox BEFORE INSERT ON records WHEN NEW.collection='audit-obligations' BEGIN SELECT RAISE(ABORT, 'no room'); END;").unwrap();
    let create = ["task", "create", "--brief-file", "brief.md"];
    let send = ["message", "send", WORKER, "one message", "--wait", "0"];
    for args in [&create[..], &send[..]] {
        let result = rig.cli(args);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
    }
    let count = || {
        db().query_row("SELECT COUNT(*) FROM records WHERE collection IN ('tasks','messages','message-sequences')",[],|r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(count(), 0);
    db().execute_batch("DROP TRIGGER hold_outbox;").unwrap();
    rig.ok(&create);
    rig.ok(&send);
    assert_eq!(count(), 3);
}
