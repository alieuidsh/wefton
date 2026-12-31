//! ACCEPTANCE:

use wefton_isolation_rules::win_acl_plan::{
    AclPlanInput, AclRow, AclRowKind, AclTarget, AncestorState, InstallPrefix, RowOwner,
    StoreCatalogue, agent_rid, default_store_roots, login_rid, plan, refusal_text,
    sid_bytes_to_text, sid_text_to_bytes,
};

const DATA: &str = "C:\\Users\\owner\\AppData\\Local\\wefton";

fn env(name: &str) -> Option<String> {
    match name {
        "USERPROFILE" => Some("C:\\Users\\owner".into()),
        "APPDATA" => Some("C:\\Users\\owner\\AppData\\Roaming".into()),
        "LOCALAPPDATA" => Some("C:\\Users\\owner\\AppData\\Local".into()),
        "ProgramData" => Some("C:\\ProgramData".into()),
        _ => None,
    }
}

fn stores() -> StoreCatalogue {
    StoreCatalogue::new(default_store_roots(&env))
}

fn ancestors(data: &str) -> Vec<AncestorState> {
    let parts: Vec<&str> = data.split('\\').collect();
    (1..parts.len())
        .map(|n| {
            let path = if n == 1 {
                format!("{}\\", parts[0])
            } else {
                parts[..n].join("\\")
            };
            let listable = n <= 2;
            AncestorState { path, listable }
        })
        .collect()
}

fn file(path: &str) -> AclTarget {
    AclTarget::File(path.to_string())
}

fn row(
    target: AclTarget,
    kind: AclRowKind,
    rid: Option<u32>,
    mask: u32,
    inherit: u8,
    owner: RowOwner,
) -> AclRow {
    AclRow {
        target,
        kind,
        rid,
        mask,
        inherit,
        owner,
    }
}

#[test]
fn plan_golden_rows_masks_and_flags() {
    let ancestors = ancestors(DATA);
    let agents = vec![
        ("worker-2".to_string(), 100_001),
        ("leader".to_string(), 100_000),
    ];
    let logins = vec![("codex".to_string(), 2000)];
    let keys = vec![
        "Software\\OpenSSH\\Agent".to_string(),
        "Environment".to_string(),
    ];
    let stores = stores();
    let rows = plan(&AclPlanInput {
        data_dir: DATA,
        ancestors: &ancestors,
        agents: &agents,
        logins: &logins,
        registry_keys: &keys,
        stores: &stores,
    })
    .expect("plan");
    use AclRowKind::{Allow, Deny, Label, Protect};
    let i = RowOwner::Install;
    let expected = vec![
        row(file(DATA), Protect, None, 0x001f_01ff, 3, i.clone()),
        row(file(DATA), Allow, Some(1000), 0x0010_00a1, 0, i.clone()),
        row(
            file(&format!("{DATA}\\spaces")),
            Allow,
            Some(1000),
            0x0010_00a1,
            0,
            i.clone(),
        ),
        row(
            file("C:\\Users\\owner"),
            Allow,
            Some(1000),
            0x0010_00a0,
            0,
            i.clone(),
        ),
        row(
            file("C:\\Users\\owner\\AppData"),
            Allow,
            Some(1000),
            0x0010_00a0,
            0,
            i.clone(),
        ),
        row(
            file("C:\\Users\\owner\\AppData\\Local"),
            Allow,
            Some(1000),
            0x0010_00a0,
            0,
            i.clone(),
        ),
        row(
            file(&format!("{DATA}\\runtimes")),
            Allow,
            Some(1000),
            0x0012_00a9,
            3,
            i.clone(),
        ),
        row(
            file(&format!("{DATA}\\logins\\codex")),
            Allow,
            Some(2000),
            0x0013_01bf,
            3,
            RowOwner::Login("codex".into()),
        ),
        row(
            file(&format!("{DATA}\\logins\\codex")),
            Label,
            None,
            0x1,
            3,
            RowOwner::Login("codex".into()),
        ),
        row(
            file(&format!("{DATA}\\spaces\\leader")),
            Allow,
            Some(100_000),
            0x001f_01ff,
            3,
            RowOwner::Agent("leader".into()),
        ),
        row(
            file(&format!("{DATA}\\spaces\\leader")),
            Label,
            None,
            0x1,
            3,
            RowOwner::Agent("leader".into()),
        ),
        row(
            file(&format!("{DATA}\\spaces\\worker-2")),
            Allow,
            Some(100_001),
            0x001f_01ff,
            3,
            RowOwner::Agent("worker-2".into()),
        ),
        row(
            file(&format!("{DATA}\\spaces\\worker-2")),
            Label,
            None,
            0x1,
            3,
            RowOwner::Agent("worker-2".into()),
        ),
        row(
            AclTarget::RegistryKey("Environment".into()),
            Deny,
            Some(1000),
            0x000f_003f,
            2,
            i.clone(),
        ),
        row(
            AclTarget::RegistryKey("Software\\OpenSSH\\Agent".into()),
            Deny,
            Some(1000),
            0x000f_003f,
            2,
            i,
        ),
    ];
    assert_eq!(rows, expected);
    let kinds: Vec<&str> = rows.iter().map(AclRow::kind_name).collect();
    assert_eq!(kinds[0], "protect");
    assert_eq!(kinds[13], "deny-regkey");
    assert!(rows.iter().all(
        |r| !matches!(&r.target, AclTarget::File(p) if p.to_ascii_lowercase().contains("\\control"))
    ));
}

#[test]
fn plan_listable_root_and_no_ancestor_rows_when_all_listable() {
    let data = "D:\\wefton-data";
    let ancestors = vec![AncestorState {
        path: "D:\\".into(),
        listable: false,
    }];
    let stores = stores();
    let rows = plan(&AclPlanInput {
        data_dir: data,
        ancestors: &ancestors,
        agents: &[],
        logins: &[],
        registry_keys: &[],
        stores: &stores,
    })
    .expect("plan");
    assert_eq!(rows[3].target, AclTarget::File("D:\\".into()));
    assert_eq!((rows[3].mask, rows[3].inherit), (0x0010_00a0, 0));
    assert_eq!(rows.len(), 5);
}

#[test]
fn plan_never_puts_an_allow_row_on_or_under_or_above_a_store() {
    let stores = stores();
    for data in [
        "C:\\Users\\owner\\.codex\\wefton",
        "C:\\Users\\owner\\AppData\\Roaming\\Microsoft\\Protect\\x",
    ] {
        let ancestors = ancestors(data);
        let agents = vec![("a".to_string(), 100_000)];
        let refused = plan(&AclPlanInput {
            data_dir: data,
            ancestors: &ancestors,
            agents: &agents,
            logins: &[],
            registry_keys: &[],
            stores: &stores,
        })
        .expect_err("store refused");
        assert_eq!(refused.reason, "acl_plan_store_touched", "{data}");
    }
    let ancestors = ancestors(DATA);
    let agents = vec![("a".to_string(), 100_000)];
    let logins = vec![("codex".to_string(), 2000)];
    let rows = plan(&AclPlanInput {
        data_dir: DATA,
        ancestors: &ancestors,
        agents: &agents,
        logins: &logins,
        registry_keys: &[],
        stores: &stores,
    })
    .expect("plan");
    for r in rows.iter().filter(|r| r.kind == AclRowKind::Allow) {
        let AclTarget::File(path) = &r.target else {
            continue;
        };
        assert!(!stores.on_or_under(path), "{path}");
        assert!(r.inherit == 0 || !stores.any_under(path), "{path}");
    }
    assert!(stores.on_or_under("c:/users/OWNER/.ssh/id_ed25519"));
    assert!(!stores.on_or_under("C:\\Users\\owner\\.sshx"));
}

#[test]
fn plan_refuses_bad_ids_paths_and_keys() {
    let stores = stores();
    let case = |data: &str, agent: &str, key: &str| {
        let agents = vec![(agent.to_string(), 100_000)];
        let keys = vec![key.to_string()];
        plan(&AclPlanInput {
            data_dir: data,
            ancestors: &[],
            agents: &agents,
            logins: &[],
            registry_keys: &keys,
            stores: &stores,
        })
        .map(|_| ())
        .map_err(|r| r.reason)
    };
    assert_eq!(
        case("relative\\data", "a", "Environment"),
        Err("acl_plan_data_dir_invalid")
    );
    assert_eq!(
        case("C:\\d\\..\\e", "a", "Environment"),
        Err("acl_plan_data_dir_invalid")
    );
    assert_eq!(
        case(DATA, "..", "Environment"),
        Err("acl_plan_agent_invalid")
    );
    assert_eq!(
        case(DATA, "a\\b", "Environment"),
        Err("acl_plan_agent_invalid")
    );
    assert_eq!(
        case(DATA, "a", "\\Environment"),
        Err("acl_plan_regkey_invalid")
    );
    assert_eq!(case(DATA, "a", "Environment"), Ok(()));
}

#[test]
fn install_prefix_and_sid_encoding() {
    let prefix = InstallPrefix::new([11, 22, 4_000_000_000]).expect("prefix");
    assert_eq!(prefix.text(), "S-1-5-21-11-22-4000000000");
    assert_eq!(InstallPrefix::parse(&prefix.text()), Some(prefix));
    assert_eq!(InstallPrefix::parse("S-1-5-21-11-0-3"), None);
    assert_eq!(InstallPrefix::parse("S-1-5-21-11-22-33-44"), None);
    let e = prefix.sid_bytes(1000);
    assert_eq!(
        sid_bytes_to_text(&e).as_deref(),
        Some("S-1-5-21-11-22-4000000000-1000")
    );
    assert_eq!(
        sid_text_to_bytes("S-1-5-21-11-22-4000000000-1000"),
        Some(e.clone())
    );
    assert_eq!(prefix.rid_of(&e), Some(1000));
    let other = InstallPrefix::new([11, 22, 5]).expect("other");
    assert_eq!(other.rid_of(&e), None);
    assert_eq!(
        prefix.rid_of(&sid_text_to_bytes("S-1-5-12").expect("restricted")),
        None
    );
    assert_eq!(
        prefix.rid_of_text("S-1-5-21-11-22-4000000000-100003"),
        Some(100_003)
    );
    assert_eq!(agent_rid(0), Some(100_000));
    assert_eq!(login_rid(0), Some(2000));
    assert_eq!(login_rid(97_999), Some(99_999));
    assert_eq!(login_rid(98_000), None);
    let random = InstallPrefix::from_random([0; 12]);
    assert_eq!(random.parts(), [1, 1, 1]);
}

#[test]
fn every_plan_reason_has_english_and_chinese_text() {
    for reason in [
        "acl_plan_data_dir_invalid",
        "acl_plan_ancestor_invalid",
        "acl_plan_agent_invalid",
        "acl_plan_runtime_invalid",
        "acl_plan_rid_invalid",
        "acl_plan_regkey_invalid",
        "acl_plan_control_touched",
        "acl_plan_row_invalid",
        "acl_plan_store_touched",
    ] {
        let (en, zh) = refusal_text(reason);
        assert!(en.is_ascii() && !en.is_empty(), "{reason}");
        assert!(
            zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{reason}"
        );
        assert_ne!(
            refusal_text(reason).0,
            refusal_text("unknown").0,
            "{reason}"
        );
    }
}
