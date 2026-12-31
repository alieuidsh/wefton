use super::*;
use std::collections::BTreeSet;
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use wefton_contracts::usage_records::UsageTurn;

const ENVIRONMENT: &str = "S-1-5-21-424242-424242-7000-1000";

fn agent_sid() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "S-1-5-21-424242-424242-7000-{}",
        150_000 + NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn restricting(agent: &str) -> Vec<String> {
    [agent, ENVIRONMENT, "S-1-5-12", "S-1-5-32-545", "S-1-1-0"]
        .iter()
        .map(|sid| (*sid).to_owned())
        .collect()
}

/// A fresh folder next to the test binary whose DACL gives the owner full control and the
/// environment SID read access (inherited), so the agent token can read it wherever the build
/// folder lives.
pub(crate) struct Fixture {
    root: PathBuf,
    agent: String,
}

impl Fixture {
    pub(crate) fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let exe = std::env::current_exe().expect("test binary path");
        let root = exe
            .parent()
            .and_then(Path::parent)
            .expect("build folder")
            .join("win-red-list-tests")
            .join(format!(
                "{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture root");
        native::set_dacl_sddl(
            &root,
            &format!(
                "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;{ENVIRONMENT})",
                native::own_user_sid()
            ),
        );
        Self {
            root,
            agent: agent_sid(),
        }
    }

    pub(crate) fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("fixture folder");
        std::fs::write(&path, text).expect("fixture file");
        path
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.root.join(relative);
        std::fs::create_dir_all(&path).expect("fixture folder");
        path
    }

    pub(crate) fn launch(&self, scope: &[PathBuf]) -> RedListLaunch {
        RedListLaunch {
            data_root: self.root.join("data"),
            homes: Vec::new(),
            scope_roots: scope.to_vec(),
            granted: Vec::new(),
            agent_sid: self.agent.clone(),
            restricting_sids: restricting(&self.agent),
        }
    }

    /// The red list with every catalogue variable pointed at a missing folder in the fixture,
    /// so the test never reaches this machine's real tool folders.
    pub(crate) fn red(&self, extension: &str) -> std::sync::Arc<CompiledRedList> {
        let data = self.dir("data");
        if !extension.is_empty() {
            std::fs::write(data.join("red-list.txt"), extension).expect("extension");
        }
        let unset = self.root.join("unset-env").to_string_lossy().into_owned();
        let mut overrides = BTreeMap::new();
        for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            overrides.insert(name.to_owned(), unset.clone());
        }
        for line in crate::red_list_rules::CATALOGUE.lines() {
            if let Some(rest) = line.split_once(" $").map(|(_, rest)| rest) {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                overrides.insert(name, unset.clone());
            }
        }
        CompiledRedList::compile(&[], Some(&data), Some(&overrides)).expect("red list compiles")
    }

    fn probe(&self) -> native::AgentProbe {
        native::AgentProbe::new(&restricting(&self.agent)).expect("agent probe")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn dacl(path: &Path) -> String {
    let native::Opened::Found(handle) = native::open(path, native::READ_ACCESS) else {
        panic!("open {}", path.display());
    };
    native::dacl_text(&handle).expect("dacl text")
}

fn all_objects(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    if root.is_dir() {
        for entry in std::fs::read_dir(root).expect("list").flatten() {
            out.extend(all_objects(&entry.path()));
        }
    }
    out
}

fn reason(error: &WeftonError) -> String {
    reason_of(error)
}

#[test]
fn enforce_hides_red_objects_from_the_agent_token_and_release_restores_every_dacl() {
    let fx = Fixture::new("enforce");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let inner = fx.file("project/vault/inner.txt", "fixture secret");
    let deep = fx.file("project/vault/sub/deep.txt", "fixture secret");
    let code = fx.file("project/src/main.rs", "fn main() {}");
    let vault = project.join("vault");
    let red = fx.red("**/vault\n");
    let probe = fx.probe();
    let objects = all_objects(&project);
    let before: Vec<String> = objects.iter().map(|path| dacl(path)).collect();
    for path in [&env, &inner, &deep, &code, &vault] {
        assert!(
            probe.path_readable(path).unwrap(),
            "fixture readable: {}",
            path.display()
        );
    }

    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    let hidden: BTreeSet<String> = hold.hidden().iter().map(|path| key(path)).collect();
    assert!(hidden.contains(&key(&vault)), "{hidden:?}");
    assert!(hidden.contains(&key(&env)), "{hidden:?}");
    assert!(!hidden.iter().any(|path| path.ends_with("main.rs")));
    // vault, vault/sub, inner, deep, .env, and the data folder's red-list.txt (readable here
    // because the fixture lets the agent read the whole fixture, data folder included).
    assert_eq!(hold.objects_written(), 6);
    assert!(
        hidden.contains(&key(&fx.root.join("data/red-list.txt"))),
        "{hidden:?}"
    );
    for path in [&env, &inner, &deep, &vault, &vault.join("sub")] {
        assert!(
            !probe.path_readable(path).unwrap(),
            "hidden: {}",
            path.display()
        );
    }
    assert!(probe.path_readable(&code).unwrap());
    assert!(probe.path_readable(&project.join("src")).unwrap());
    for path in [&env, &inner, &deep, &code] {
        assert!(
            std::fs::read(path).is_ok(),
            "the owner keeps access: {}",
            path.display()
        );
    }
    assert!(hold.record_path().is_file(), "write-ahead record exists");

    let record = hold.record_path();
    let removed = hold.release().expect("release");
    assert_eq!(removed, 6);
    assert!(!record.exists(), "record removed after release");
    let after: Vec<String> = objects.iter().map(|path| dacl(path)).collect();
    assert_eq!(before, after, "every DACL is back byte for byte");
    for path in [&env, &inner, &deep, &code] {
        assert!(probe.path_readable(path).unwrap());
    }
}

/// Objects created inside a held folder during the run get the folder's entry by inheritance
/// and lose it on release. `auto_inherited` picks a tree whose access lists carry the inherited
/// mark (a drive's default) or one whose do not (the system then copies entries unmarked).
fn created_during_the_run_are_hidden_then_cleaned(auto_inherited: bool) {
    let fx = Fixture::new(if auto_inherited { "later-ai" } else { "later" });
    let project = fx.dir("project");
    if auto_inherited {
        native::set_dacl_sddl(
            &project,
            &format!(
                "D:PAI(A;OICI;FA;;;{})(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;{ENVIRONMENT})",
                native::own_user_sid()
            ),
        );
    }
    fx.file("project/vault/inner.txt", "fixture");
    let red = fx.red("**/vault\n");
    let objects = all_objects(&project);
    let before: Vec<String> = objects.iter().map(|path| dacl(path)).collect();
    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    let later = fx.file("project/vault/later.txt", "created during the run");
    let later_dir = fx.dir("project/vault/new-folder");
    let nested = fx.file(
        "project/vault/new-folder/nested.txt",
        "created during the run",
    );
    let probe = fx.probe();
    for path in [&later, &later_dir, &nested] {
        assert!(!probe.path_readable(path).unwrap(), "{}", path.display());
    }
    hold.release().expect("release");
    for path in [&later, &later_dir, &nested] {
        assert!(probe.path_readable(path).unwrap(), "{}", path.display());
    }
    for path in all_objects(&project) {
        assert!(
            !dacl(&path).contains(&fx.agent),
            "no entry for the agent SID left on {}",
            path.display()
        );
    }
    let after: Vec<String> = objects.iter().map(|path| dacl(path)).collect();
    assert_eq!(
        before, after,
        "objects that existed before are back byte for byte"
    );
}

#[test]
fn objects_created_inside_a_hidden_folder_during_the_run_are_hidden_then_cleaned() {
    created_during_the_run_are_hidden_then_cleaned(false);
}

#[test]
fn objects_created_inside_a_hidden_auto_inherited_folder_are_hidden_then_cleaned() {
    created_during_the_run_are_hidden_then_cleaned(true);
}

/// Points the record's owner at a process that does not exist, as if the owner had died.
fn kill_owner(record: &Path) {
    let text = std::fs::read_to_string(record).expect("record");
    let (header, rest) = text.split_once('\n').expect("header line");
    let mut value: serde_json::Value = serde_json::from_str(header).expect("header json");
    value["pid"] = serde_json::json!(u32::MAX - 3);
    std::fs::write(record, format!("{value}\n{rest}")).expect("rewrite record");
}

fn records(fx: &Fixture) -> Vec<Record> {
    read_records(&fx.root.join("data").join(LEDGER_DIR)).expect("ledger readable")
}

fn path_of(error: &WeftonError) -> String {
    match error.details.get("path") {
        Some(JsonValue::String(path)) => path.clone(),
        other => panic!("refusal names no path: {other:?} ({})", error.message),
    }
}

#[test]
fn a_launch_that_ended_without_release_is_repaired_by_reconcile() {
    let fx = Fixture::new("crash");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let before = dacl(&env);
    let red = fx.red("");
    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    let record = hold.record_path();
    // The owner dies without releasing, as a crash would.
    kill_owner(&record);
    std::mem::forget(hold);
    assert!(!fx.probe().path_readable(&env).unwrap(), "still hidden");

    let report = reconcile(&fx.root.join("data")).expect("reconcile");
    assert_eq!(
        report,
        ReconcileReport {
            repaired: 1,
            transferred: 0,
            kept: 0,
            failed: 0
        }
    );
    assert!(!record.exists());
    assert_eq!(dacl(&env), before, "the crash left nothing behind");
    assert!(fx.probe().path_readable(&env).unwrap());
}

#[test]
fn reconcile_leaves_a_running_launch_alone_and_the_next_launch_repairs_a_dead_one() {
    let fx = Fixture::new("live");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let before = dacl(&env);
    let red = fx.red("");
    let launch = fx.launch(std::slice::from_ref(&project));
    let hold = enforce(&launch, &red).expect("enforce");
    let report = reconcile(&fx.root.join("data")).expect("reconcile");
    assert_eq!(report.kept, 1);
    assert_eq!(report.repaired, 0);
    assert!(
        !fx.probe().path_readable(&env).unwrap(),
        "a live launch keeps its entries"
    );

    // Same agent, second launch while the first runs: nothing is readable to it, so it writes
    // nothing; when the first ends, its entries pass to the second instead of being removed.
    let second = enforce(&launch, &red).expect("second launch of the same agent");
    assert_eq!(second.objects_written(), 0, "already hidden");
    assert_eq!(hold.release().expect("first release"), 0, "handed over");
    assert!(
        !fx.probe().path_readable(&env).unwrap(),
        "still held by the second launch"
    );
    let third_record = {
        let third = enforce(&launch, &red).expect("third launch");
        let path = third.record_path();
        kill_owner(&path);
        std::mem::forget(third);
        path
    };
    // The next launch repairs the dead one: its entries (none) pass to the running second.
    let fourth = enforce(&launch, &red).expect("fourth launch repairs the dead third");
    assert!(!third_record.exists());
    fourth.release().expect("fourth release");
    second.release().expect("second release");
    assert!(fx.probe().path_readable(&env).unwrap());
    assert_eq!(dacl(&env), before);
}

#[test]
fn a_red_folder_holding_the_active_space_hides_only_its_other_entries() {
    let fx = Fixture::new("space");
    let active = fx.dir("data/worktrees/active/files");
    let mine = fx.file("data/worktrees/active/files/lib.rs", "pub fn f() {}");
    let my_env = fx.file("data/worktrees/active/files/.env", "TOKEN=fixture");
    let other = fx.file("data/worktrees/other/files/lib.rs", "pub fn g() {}");
    let review = fx.file("data/review-copies/r1/brief.md", "brief");
    let red = fx.red("");
    let probe = fx.probe();
    let (plan, ..) = plan_with(
        &fx.launch(std::slice::from_ref(&active)),
        &red,
        &probe,
        None,
        None,
    )
    .expect("plan");
    let hidden: BTreeSet<String> = plan
        .objects
        .iter()
        .map(|object| key(&object.path))
        .collect();
    let worktrees = fx.root.join("data/worktrees");
    assert!(!hidden.contains(&key(&worktrees)), "{hidden:?}");
    assert!(!hidden.contains(&key(&active)), "{hidden:?}");
    assert!(
        !hidden.iter().any(|path| under(&key(&mine), path)),
        "{hidden:?}"
    );
    assert!(
        hidden.iter().any(|path| under(&key(&my_env), path)),
        "{hidden:?}"
    );
    assert!(
        hidden.iter().any(|path| under(&key(&other), path)),
        "{hidden:?}"
    );
    assert!(
        hidden.iter().any(|path| under(&key(&review), path)),
        "{hidden:?}"
    );
}

#[test]
fn red_objects_the_agent_cannot_read_get_no_entry() {
    let fx = Fixture::new("unreadable");
    let project = fx.dir("project");
    let private = fx.file("project/credentials.json", "{}");
    native::set_dacl_sddl(
        &private,
        &format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", native::own_user_sid()),
    );
    let before = dacl(&private);
    let red = fx.red("");
    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    assert_eq!(hold.objects_written(), 0);
    assert!(
        hold.hidden().iter().any(|path| key(path) == key(&private)),
        "a red root is kept even when the agent cannot read it: {:?}",
        hold.hidden()
    );
    assert_eq!(
        dacl(&private),
        before,
        "no write on an object the agent cannot read"
    );
    hold.release().expect("release");
}

#[test]
fn a_readable_object_that_cannot_take_the_entry_refuses_and_leaves_nothing_behind() {
    let fx = Fixture::new("nulldacl");
    let project = fx.dir("project");
    let open_env = fx.file("project/a/.env", "TOKEN=fixture");
    let null_env = fx.file("project/b/.env", "TOKEN=fixture");
    let before = dacl(&open_env);
    // A NULL DACL lets everyone in; a deny-only DACL would lock everyone out, so it is refused.
    native::set_dacl_sddl(&null_env, "D:NO_ACCESS_CONTROL");
    let red = fx.red("");
    let error = enforce(&fx.launch(std::slice::from_ref(&project)), &red).unwrap_err();
    assert_eq!(reason(&error), "red_list_unenforceable");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(error.message.contains("no agent was started"));
    // One line for people, English then Traditional Chinese; the reason id only in details.
    assert!(
        !error.message.contains("red_list_unenforceable"),
        "{}",
        error.message
    );
    assert!(!error.message.contains('\n'), "{}", error.message);
    assert!(error.message.contains(". / 無法對"), "{}", error.message);
    assert_eq!(key(Path::new(&path_of(&error))), key(&null_env));
    assert_eq!(dacl(&open_env), before, "the other object was rolled back");
    assert!(records(&fx).is_empty(), "no record left");
}

#[test]
fn the_deny_sid_must_be_a_restricting_sid_the_owner_does_not_carry() {
    let fx = Fixture::new("sid");
    let project = fx.dir("project");
    let red = fx.red("");
    let mut launch = fx.launch(std::slice::from_ref(&project));
    launch.agent_sid = native::own_user_sid();
    launch.restricting_sids.push(launch.agent_sid.clone());
    assert_eq!(
        reason(&enforce(&launch, &red).unwrap_err()),
        "red_list_sid_owned"
    );
    launch.agent_sid = "S-1-1-0".into();
    assert_eq!(
        reason(&enforce(&launch, &red).unwrap_err()),
        "red_list_sid_owned"
    );
    launch.agent_sid = "S-1-5-21-424242-424242-7000-199999".into();
    assert_eq!(
        reason(&enforce(&launch, &red).unwrap_err()),
        "red_list_sid_not_restricting"
    );
}

#[test]
fn broad_key_rules_hide_only_real_private_keys() {
    let fx = Fixture::new("keys");
    let project = fx.dir("project");
    let public = fx.file("project/certs/ca.pem", "-----BEGIN CERTIFICATE-----\nx\n");
    let private = fx.file(
        "project/certs/user.key",
        "----\x2dBEGIN RSA PRIVATE KEY-----\r\nx\n",
    );
    // The broad `.pem`/`.key`/`.asc` rules consult the
    // one header matcher, so a key renamed under those extensions hides
    // like under any other name. Split: no whole key header stands here.
    let age = fx.file(
        "project/certs/backup.key",
        "# created: 2026-12-29T00:00:00Z\nAGE-SECRET-KEY-1EXAMPLE0000000000000000000000000000000000000000\n",
    );
    let bom = fx.file(
        "project/certs/bom.pem",
        "\u{feff}----\x2dBEGIN PRIVATE KEY-----\nx\n",
    );
    let putty = fx.file(
        "project/certs/putty.key",
        "PuTTY-User-Key-File-2: ssh-rsa\nEncryption: none\n",
    );
    let red = fx.red("");
    let probe = fx.probe();
    let (plan, ..) = plan_with(
        &fx.launch(std::slice::from_ref(&project)),
        &red,
        &probe,
        None,
        None,
    )
    .expect("plan");
    let hidden: Vec<String> = plan
        .objects
        .iter()
        .map(|object| key(&object.path))
        .collect();
    assert!(hidden.contains(&key(&private)), "{hidden:?}");
    assert!(hidden.contains(&key(&age)), "{hidden:?}");
    assert!(hidden.contains(&key(&bom)), "{hidden:?}");
    assert!(hidden.contains(&key(&putty)), "{hidden:?}");
    assert!(!hidden.contains(&key(&public)), "{hidden:?}");
}

// Ledger location: created owner-only in one step; anything else at that place refuses.

#[test]
fn the_ledger_folder_is_created_owner_only() {
    let fx = Fixture::new("ledger-new");
    let project = fx.dir("project");
    fx.file("project/.env", "TOKEN=fixture");
    let red = fx.red("");
    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    let user = native::own_user_sid();
    assert_eq!(
        dacl(&fx.root.join("data").join(LEDGER_DIR)),
        format!("D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)")
    );
    hold.release().expect("release");
}

#[test]
fn an_existing_ledger_folder_that_is_not_owner_only_refuses_the_launch() {
    let fx = Fixture::new("ledger-open");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let before = dacl(&env);
    let red = fx.red("");
    // Created ahead of wefton with the inherited (agent-readable) access list.
    let ledger = fx.dir("data/red-list-acl");
    let error = enforce(&fx.launch(std::slice::from_ref(&project)), &red).unwrap_err();
    assert_eq!(reason(&error), "red_list_ledger_untrusted");
    assert_eq!(key(Path::new(&path_of(&error))), key(&ledger));
    assert_eq!(dacl(&env), before, "nothing written");
    let audit = audit(&fx.root.join("data")).expect("audit");
    assert_eq!(audit.untrusted.as_deref().map(key), Some(key(&ledger)));
}

#[test]
fn a_ledger_folder_that_is_a_link_refuses_the_launch() {
    let fx = Fixture::new("ledger-link");
    let project = fx.dir("project");
    fx.file("project/.env", "TOKEN=fixture");
    let red = fx.red("");
    let elsewhere = fx.dir("elsewhere");
    // An exact owner-only access list on the target, so only the link itself is wrong.
    native::set_dacl_sddl(
        &elsewhere,
        &format!(
            "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)",
            native::own_user_sid()
        ),
    );
    let ledger = fx.root.join("data").join(LEDGER_DIR);
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&ledger)
        .arg(&elsewhere)
        .output()
        .expect("mklink runs");
    assert!(made.status.success(), "junction: {made:?}");
    let error = enforce(&fx.launch(std::slice::from_ref(&project)), &red).unwrap_err();
    assert_eq!(reason(&error), "red_list_ledger_untrusted");
    assert_eq!(key(Path::new(&path_of(&error))), key(&ledger));
    assert_eq!(
        std::fs::read_dir(&elsewhere).expect("target").count(),
        0,
        "nothing written through the link"
    );
}

#[test]
fn a_damaged_record_refuses_the_launch_and_doctor_reports_it() {
    let fx = Fixture::new("ledger-damaged");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let red = fx.red("");
    let launch = fx.launch(std::slice::from_ref(&project));
    enforce(&launch, &red)
        .expect("first launch creates the ledger")
        .release()
        .expect("release");
    let before = dacl(&env);
    let ledger = fx.root.join("data").join(LEDGER_DIR);
    for (name, text) in [
        ("12-34-0.jsonl", "{not json\n"),
        ("notes.txt", "stray file\n"),
    ] {
        let bad = ledger.join(name);
        std::fs::write(&bad, text).expect("damaged record");
        let error = enforce(&launch, &red).unwrap_err();
        assert_eq!(reason(&error), "red_list_ledger_damaged", "{name}");
        assert_eq!(key(Path::new(&path_of(&error))), key(&bad), "{name}");
        assert_eq!(dacl(&env), before, "nothing written: {name}");
        let audit = audit(&fx.root.join("data")).expect("audit");
        assert_eq!(
            audit
                .damaged
                .iter()
                .map(|path| key(path))
                .collect::<Vec<_>>(),
            vec![key(&bad)]
        );
        assert_eq!(
            reason(&reconcile(&fx.root.join("data")).unwrap_err()),
            "red_list_ledger_damaged"
        );
        std::fs::remove_file(&bad).expect("remove damaged record");
    }
    // A last line cut short by a crash (no newline) is not damage: nothing followed it.
    let hold = enforce(&launch, &red).expect("enforce");
    let record = hold.record_path();
    kill_owner(&record);
    std::mem::forget(hold);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&record)
        .expect("record");
    file.write_all(b"{\"path\":\"C:\\\\cut").expect("torn line");
    drop(file);
    assert_eq!(
        reconcile(&fx.root.join("data"))
            .expect("reconcile")
            .repaired,
        1
    );
    assert_eq!(dacl(&env), before);
}

// Release removes only what the hold added.

#[test]
fn release_leaves_equal_entries_the_owner_made_before_the_hold() {
    let fx = Fixture::new("preexisting");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let vault = fx.dir("project/vault");
    let inner = fx.file("project/vault/inner.txt", "fixture");
    let red = fx.red("**/vault\n");
    let user = native::own_user_sid();
    let agent = fx.agent.clone();
    // Entries equal to wefton's (same type, mask and SID) that the owner placed after an allow
    // entry, so the agent still reads the objects: the hold must add its own and, on release,
    // remove only that one. The folder's has other flags (no inheritance) than wefton's.
    native::set_dacl_sddl(
        &env,
        &format!(
            "D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;0x1200a9;;;{ENVIRONMENT})(D;;0xd017f;;;{agent})"
        ),
    );
    native::set_dacl_sddl(
        &vault,
        &format!(
            "D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;{ENVIRONMENT})(D;;0xd017f;;;{agent})"
        ),
    );
    let probe = fx.probe();
    assert!(probe.path_readable(&env).unwrap(), "fixture readable");
    assert!(probe.path_readable(&vault).unwrap(), "fixture readable");
    let objects = [env.clone(), vault.clone(), inner.clone()];
    let before: Vec<String> = objects.iter().map(|path| dacl(path)).collect();
    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    for path in &objects {
        assert!(!probe.path_readable(path).unwrap(), "{}", path.display());
    }
    hold.release().expect("release");
    let after: Vec<String> = objects.iter().map(|path| dacl(path)).collect();
    assert_eq!(before, after, "the owner's own entries are still there");
}

// Coverage: a red folder the agent cannot list still has its readable children covered.

#[test]
fn a_readable_child_of_a_red_folder_the_agent_cannot_list_is_hidden() {
    let fx = Fixture::new("unlisted");
    let project = fx.dir("project");
    let vault = fx.dir("project/vault");
    let child = fx.file("project/vault/key.txt", "fixture secret");
    let user = native::own_user_sid();
    // The agent may pass through the folder but not list it, and may read the child by name.
    native::set_dacl_sddl(
        &child,
        &format!("D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;0x1200a9;;;{ENVIRONMENT})"),
    );
    native::set_dacl_sddl(
        &vault,
        &format!("D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;;0x100020;;;{ENVIRONMENT})"),
    );
    let probe = fx.probe();
    assert!(!probe.path_readable(&vault).unwrap(), "folder not listable");
    assert!(probe.path_readable(&child).unwrap(), "child readable");
    let before = [dacl(&vault), dacl(&child)];
    let red = fx.red("**/vault\n");
    let hold = enforce(&fx.launch(std::slice::from_ref(&project)), &red).expect("enforce");
    assert!(!probe.path_readable(&child).unwrap(), "child hidden");
    // The child and the data folder's `red-list.txt` (the fixture lets the agent read it).
    assert_eq!(hold.objects_written(), 2);
    hold.release().expect("release");
    assert!(probe.path_readable(&child).unwrap());
    assert_eq!([dacl(&vault), dacl(&child)], before);
}

#[test]
fn a_red_folder_the_owner_cannot_list_refuses_the_launch_naming_it() {
    let fx = Fixture::new("ownerlist");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let vault = fx.dir("project/vault");
    fx.file("project/vault/inner.txt", "fixture");
    // The owner keeps only read-attributes, read-permissions and change-permissions here.
    native::set_dacl_sddl(&vault, "D:P(A;;0x160080;;;OW)(A;OICI;FA;;;SY)");
    let before = dacl(&env);
    let red = fx.red("**/vault\n");
    let error = enforce(&fx.launch(std::slice::from_ref(&project)), &red).unwrap_err();
    native::set_dacl_sddl(
        &vault,
        &format!(
            "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)",
            native::own_user_sid()
        ),
    );
    assert_eq!(reason(&error), "red_list_scan_failed");
    assert_eq!(key(Path::new(&path_of(&error))), key(&vault));
    assert_eq!(dacl(&env), before, "nothing written");
    assert!(records(&fx).is_empty());
}

// An object inside a red root whose security the owner cannot read refuses the launch.

#[test]
fn an_object_whose_security_the_owner_cannot_read_refuses_the_launch_naming_it() {
    let fx = Fixture::new("ownerrc");
    let project = fx.dir("project");
    let env = fx.file("project/.env", "TOKEN=fixture");
    let locked = fx.file("project/vault/locked.txt", "fixture");
    // Users (the owner and the agent alike) may read the data; the owner has lost its implied
    // right to read the permissions.
    native::set_dacl_sddl(
        &locked,
        "D:P(A;;FA;;;SY)(A;;0x100001;;;BU)(A;;0x40000;;;OW)",
    );
    let before = dacl(&env);
    let red = fx.red("**/vault\n");
    let error = enforce(&fx.launch(std::slice::from_ref(&project)), &red).unwrap_err();
    native::set_dacl_sddl(
        &locked,
        &format!("D:P(A;;FA;;;{})(A;;FA;;;SY)", native::own_user_sid()),
    );
    assert_eq!(reason(&error), "red_list_owner_cannot_read");
    assert_eq!(key(Path::new(&path_of(&error))), key(&locked));
    assert_eq!(dacl(&env), before, "nothing written");
    assert!(records(&fx).is_empty());
}

// The ledger lock is taken before planning.

#[test]
fn a_launch_waits_for_the_ledger_lock_before_it_plans() {
    let fx = Fixture::new("lock");
    let project = fx.dir("project");
    fx.file("project/.env", "TOKEN=fixture");
    let vault = fx.dir("project/vault");
    let red = fx.red("**/vault\n");
    let launch = fx.launch(std::slice::from_ref(&project));
    plan(&launch, &red).expect("plan creates the ledger");
    // A folder planning would refuse on: if planning ran before the lock, the refusal would be
    // about this folder, not about the lock.
    native::set_dacl_sddl(&vault, "D:P(A;;0x160080;;;OW)(A;OICI;FA;;;SY)");
    let ledger = fx.root.join("data").join(LEDGER_DIR);
    let held = lock(&ledger).expect("another launch holds the lock");
    let error = enforce(&launch, &red).unwrap_err();
    drop(held);
    native::set_dacl_sddl(
        &vault,
        &format!(
            "D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)",
            native::own_user_sid()
        ),
    );
    assert_eq!(reason(&error), "red_list_ledger_busy");
    assert_eq!(key(Path::new(&path_of(&error))), key(&ledger));
}

// Limits are checked before the first write; network paths and other file systems refuse.

#[test]
fn the_object_limit_refuses_before_anything_is_written() {
    let fx = Fixture::new("limit");
    let project = fx.dir("project");
    let files: Vec<PathBuf> = ["a", "b", "c"]
        .iter()
        .map(|dir| fx.file(&format!("project/{dir}/.env"), "TOKEN=fixture"))
        .collect();
    let before: Vec<String> = files.iter().map(|path| dacl(path)).collect();
    let red = fx.red("");
    OBJECT_LIMIT.with(|limit| limit.set(2));
    let result = enforce(&fx.launch(std::slice::from_ref(&project)), &red);
    OBJECT_LIMIT.with(|limit| limit.set(MAX_OBJECTS));
    let error = result.unwrap_err();
    assert_eq!(reason(&error), "red_list_mask_limit");
    path_of(&error);
    let after: Vec<String> = files.iter().map(|path| dacl(path)).collect();
    assert_eq!(before, after, "nothing was written");
    assert!(records(&fx).is_empty());
}

#[test]
fn network_paths_and_volumes_without_access_lists_are_refused() {
    assert_eq!(
        native::volume_refusal(r"\\?\UNC\server\share\project\.env", "NTFS"),
        Some("red_list_network_path")
    );
    assert_eq!(
        native::volume_refusal(r"\\server\share\.env", "NTFS"),
        Some("red_list_network_path")
    );
    for file_system in ["FAT32", "exFAT", "FAT", ""] {
        assert_eq!(
            native::volume_refusal(r"\\?\E:\project\.env", file_system),
            Some("red_list_volume_unsupported"),
            "{file_system}"
        );
    }
    for file_system in ["NTFS", "ReFS"] {
        assert_eq!(
            native::volume_refusal(r"\\?\D:\project\.env", file_system),
            None
        );
    }
    let fx = Fixture::new("volume");
    let env = fx.file(".env", "TOKEN=fixture");
    let native::Opened::Found(handle) = native::open(&env, native::READ_ACCESS) else {
        panic!("open fixture");
    };
    assert_eq!(
        native::volume_check(&handle),
        Ok(()),
        "the build volume is NTFS"
    );
}

#[test]
fn keys_and_containment_follow_windows_spelling() {
    assert_eq!(key(Path::new(r"\\?\D:\Data\X\")), "d:/data/x");
    assert_eq!(key(Path::new(r"D:\")), "d:/");
    assert!(under("d:/data/x/y", "d:/data/x"));
    assert!(under("d:/data/x", "d:/data/x"));
    assert!(!under("d:/data/xy", "d:/data/x"));
    assert!(under("d:/data", "d:/"));
}

#[test]
fn nothing_below_a_granted_folder_is_hidden() {
    let fx = Fixture::new("granted");
    let project = fx.dir("project");
    let login = fx.dir("project/login");
    let own = fx.file("project/login/auth.json", "{}");
    let other = fx.file("project/other/auth.json", "{}");
    let red = fx.red("");
    let probe = fx.probe();
    let mut launch = fx.launch(std::slice::from_ref(&project));
    launch.granted.push(login.clone());
    let (plan, ..) = plan_with(&launch, &red, &probe, None, None).expect("plan");
    let hidden: Vec<String> = plan
        .objects
        .iter()
        .map(|object| key(&object.path))
        .collect();
    assert!(
        !hidden.iter().any(|path| under(&key(&own), path)),
        "{hidden:?}"
    );
    assert!(hidden.contains(&key(&other)), "{hidden:?}");
}

#[test]
fn shared_and_new_roots_count_towards_one_scan_limit() {
    let fx = Fixture::new("scan");
    let roots = ["first", "second"].map(|name| RedObject {
        path: fx.dir(name),
        directory: true,
    });
    fx.file("first/entry", "first");
    let (reading, scanned) = read_roots(&roots[..1], None, 2, None).expect("first root");
    assert_eq!(scanned, 2);
    let (reading, scanned) = read_roots(&roots, Some(reading), 3, None).expect("both roots");
    assert_eq!(reading.shared_roots, 1);
    assert_eq!(scanned, 1);
    let error = read_roots(&roots, Some(reading), 2, None)
        .err()
        .expect("limit");
    assert_eq!(reason_of(&error), "red_list_scan_limit");
}

#[test]
fn a_turn_start_reads_the_red_roots_once_and_each_launch_writes_its_own_entries() {
    let fx = Fixture::new("turn");
    let project = fx.dir("project");
    let inner = fx.file("project/vault/inner.txt", "fixture secret");
    let red = fx.red("**/vault\n");
    let mut opening = fx.launch(std::slice::from_ref(&project));
    let mut launch = fx.launch(std::slice::from_ref(&project));
    launch.data_root = opening.data_root.canonicalize().unwrap();
    opening.data_root = PathBuf::from(crate::win_mxc_plan::strip_verbatim_prefix(
        launch.data_root.to_str().unwrap(),
    ));
    assert_ne!(opening.data_root, launch.data_root);
    launch.agent_sid = agent_sid();
    launch.restricting_sids = restricting(&launch.agent_sid);
    let probe = native::AgentProbe::new(&launch.restricting_sids).expect("probe");
    let only_launch = fx.file("project/vault/launch.txt", "launch");
    native::set_dacl_sddl(
        &only_launch,
        &format!(
            "D:P(A;;FA;;;{})(A;;FA;;;SY)(A;;0x1200a9;;;{})",
            native::own_user_sid(),
            launch.agent_sid
        ),
    );
    assert!(!fx.probe().path_readable(&only_launch).unwrap());
    assert!(probe.path_readable(&only_launch).unwrap());
    let id = UsageTurn {
        agent_id: "a".into(),
        turn_id: "t1".into(),
    };
    let written = |sid: &str| {
        let rows = records(&fx);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].sid, sid);
        rows[0]
            .held
            .iter()
            .map(|object| key(&object.path))
            .collect::<BTreeSet<_>>()
    };
    let mut expected = BTreeSet::from([
        key(&fx.root.join("data/red-list.txt")),
        key(&project.join("vault")),
        key(&inner),
    ]);
    let open = || {
        let hold = enforce_turn(&opening, &red, TurnStart::Opens(&id)).expect("opening launch");
        assert_eq!(hold.shared_roots(), 0);
        assert_eq!(written(&opening.agent_sid), expected);
        assert_eq!(hold.objects_written(), expected.len());
        assert!(!fx.probe().path_readable(&inner).unwrap());
        hold.release().expect("release");
        assert!(fx.probe().path_readable(&inner).unwrap());
    };
    let run = |turn: Option<&UsageTurn>| {
        enforce_turn(&launch, &red, TurnStart::Launches(turn)).expect("launch")
    };
    for other in [
        Some(UsageTurn {
            agent_id: "b".into(),
            ..id.clone()
        }),
        Some(UsageTurn {
            turn_id: "t2".into(),
            ..id.clone()
        }),
        None,
    ] {
        open();
        let separate = run(other.as_ref());
        assert_eq!(separate.shared_roots(), 0);
        separate.release().expect("release");
    }
    open();
    let mut separate = fx.launch(std::slice::from_ref(&project));
    separate.data_root = fx.dir("other-data");
    let other = enforce_turn(&separate, &red, TurnStart::Launches(Some(&id)))
        .expect("different data folder");
    assert_eq!(other.shared_roots(), 0);
    other.release().expect("release");
    open();
    let turn = run(Some(&id));
    assert!(turn.shared_roots() > 0, "the turn uses its opening reading");
    expected.insert(key(&only_launch));
    assert_eq!(written(&launch.agent_sid), expected);
    assert_eq!(turn.objects_written(), expected.len());
    assert!(!probe.path_readable(&only_launch).unwrap());
    assert!(!probe.path_readable(&inner).unwrap());
    assert!(!probe.path_readable(&project.join("vault")).unwrap());
    turn.release().expect("release");
    assert!(probe.path_readable(&inner).unwrap());
    assert!(probe.path_readable(&only_launch).unwrap());
    let again = run(Some(&id));
    assert_eq!(again.shared_roots(), 0, "a reading serves one launch");
    again.release().expect("release");
}

#[test]
fn expired_walk_stops_discovery_and_parallel_readers_before_any_write() {
    let fx = Fixture::new("deadline");
    let file = fx.file("data/vault/entry", "test");
    let red = fx.red("**/vault\n");
    let launch = fx.launch(&[]);
    let before = dacl(&file);
    let end = Some(std::time::Instant::now());
    let error = plan_with(&launch, &red, &fx.probe(), None, end)
        .err()
        .unwrap();
    assert_eq!(reason(&error), "launch_deadline");
    let roots = plan(&launch, &red).unwrap().objects;
    assert!(!roots.is_empty());
    let error = read_roots(&roots, None, MAX_ENTRIES, end).err().unwrap();
    assert_eq!(reason(&error), "launch_deadline");
    assert_eq!(dacl(&file), before);
}

#[test]
fn probe_reports_write_reach_beside_read_reach() {
    let fx = Fixture::new("write-reach");
    let owner = native::own_user_sid();
    // Read-only for the agent: read reach, no write reach.
    let readable = fx.file("readable.txt", "fixture");
    native::set_dacl_sddl(
        &readable,
        &format!(
            "D:P(A;;FA;;;{owner})(A;;FA;;;SY)(A;;0x1200a9;;;{})",
            fx.agent
        ),
    );
    // Nothing granted to the agent at all: neither reach.
    let sealed = fx.file("sealed.txt", "fixture");
    native::set_dacl_sddl(&sealed, &format!("D:P(A;;FA;;;{owner})(A;;FA;;;SY)"));
    let probe = fx.probe();
    assert!(probe.path_readable(&readable).unwrap());
    assert!(
        !probe.path_writable(&readable).unwrap(),
        "a read-only grant must not count as write reach"
    );
    assert!(!probe.path_readable(&sealed).unwrap());
    assert!(!probe.path_writable(&sealed).unwrap());
    let missing = fx.root.join("missing.txt");
    assert!(!probe.path_readable(&missing).unwrap());
    assert!(!probe.path_writable(&missing).unwrap());
    // The handle checks agree with the path checks.
    for path in [&readable, &sealed] {
        let native::Opened::Found(handle) = native::open(path, native::READ_ACCESS) else {
            panic!("open {}", path.display());
        };
        assert_eq!(
            probe.readable(&handle).unwrap(),
            probe.path_readable(path).unwrap()
        );
        assert_eq!(
            probe.writable(&handle).unwrap(),
            probe.path_writable(path).unwrap()
        );
    }
}
