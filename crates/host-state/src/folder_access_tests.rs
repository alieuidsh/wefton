use super::*;

/// Binary SID from its `S-R-A-S1-...` text.
fn sid(text: &str) -> Vec<u8> {
    let parts: Vec<u64> = text
        .strip_prefix("S-")
        .unwrap()
        .split('-')
        .map(|part| part.parse().unwrap())
        .collect();
    let mut bytes = vec![parts[0] as u8, (parts.len() - 2) as u8];
    bytes.extend_from_slice(&parts[1].to_be_bytes()[2..]);
    for sub in &parts[2..] {
        bytes.extend_from_slice(&(*sub as u32).to_le_bytes());
    }
    bytes
}

const ME: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";
/// The app capability SID found with full control on a real AppData folder.
const CAPABILITY: &str =
    "S-1-15-3-3557520199-3666692283-3112367039-3524159787-2791857073-3163583606-3692855932";
const PACKAGE: &str =
    "S-1-15-2-1111111111-2222222222-3333333333-4000000000-1555555555-1666666666-1777777777";
const FULL: u32 = 0x001F_01FF;
const MODIFY: u32 = 0x0013_01BF;
const READ_EXECUTE: u32 = 0x0012_00A9;

fn allow(who: &str, flags: u8, mask: u32) -> AccessEntry {
    AccessEntry {
        kind: 0,
        flags,
        mask,
        sid: sid(who),
        malformed: false,
    }
}

fn folder(entries: &[AccessEntry], is_root: bool) -> Option<FolderRefusal> {
    judge(&sid(ME), Some(entries), &sid(ME), is_root)
}

#[test]
fn sid_text_round_trips() {
    for text in [
        ME,
        CAPABILITY,
        PACKAGE,
        "S-1-1-0",
        "S-1-15-2-1",
        "S-1-5-32-545",
    ] {
        assert_eq!(sid_text(&sid(text)).as_deref(), Some(text));
    }
    assert_eq!(sid_text(&[1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0]), None);
    assert_eq!(sid_text(&[1]), None);
    assert!(
        sid_text(&sid(&app_sid(2, 14))).is_some(),
        "15 sub-authorities"
    );
    assert_eq!(sid_text(&sid(&app_sid(2, 15))), None, "16 sub-authorities");
}

/// `S-1-15-<base>` followed by `more` further RIDs.
fn app_sid(base: u32, more: usize) -> String {
    let mut text = format!("S-1-15-{base}");
    for index in 0..more {
        text.push_str(&format!("-{}", 1_000_000_001 + index as u32 * 7));
    }
    text
}

#[test]
fn app_package_and_capability_sids_grant_nothing_on_their_own() {
    let me = sid(ME);
    for text in [
        // App package SID: base RID 2 and seven RIDs.
        PACKAGE.to_string(),
        app_sid(2, 7),
        // Well-known app capability SIDs: base RID 3 and one RID.
        "S-1-15-3-1".to_string(),
        "S-1-15-3-12".to_string(),
        "S-1-15-3-4096".to_string(),
        // Capability form of a package SID (the AppData one): base RID 3 and seven RIDs.
        CAPABILITY.to_string(),
        app_sid(3, 7),
        // Capability derived from a name: base RID 3, RID 1024 and eight RIDs.
        "S-1-15-3-1024-1065365936-1281604716-3511738428-1654721687-432734479-3232135806-4053264122-3456934681".to_string(),
    ] {
        assert_eq!(
            classify(&sid(&text), &me),
            Trustee::AppContainerOnly,
            "{text}"
        );
    }
}

#[test]
fn app_sid_look_alikes_with_other_counts_are_refused() {
    let me = sid(ME);
    let with_1024 = |more: usize| format!("S-1-15-3-1024{}", &app_sid(0, more)["S-1-15-0".len()..]);
    let mut look_alikes = vec![
        // Built-in package SIDs: not one of the accepted forms.
        "S-1-15-2-1".to_string(),
        "S-1-15-2-2".to_string(),
        // Package SIDs with one RID too few or too many, and the twelve-RID child form.
        app_sid(2, 6),
        app_sid(2, 8),
        app_sid(2, 11),
        // Capability SIDs with counts that are none of the accepted forms.
        app_sid(3, 2),
        app_sid(3, 4),
        app_sid(3, 6),
        app_sid(3, 8),
        app_sid(3, 9),
        with_1024(7),
        with_1024(9),
        "S-1-15-3-65536-599108337-2355189375-1353122160-3480128286-3345335107-485756383-4087318168-230526575".to_string(),
        // The most sub-authorities a SID can have, with an app base RID.
        app_sid(2, 14),
        app_sid(3, 14),
    ];
    look_alikes.extend(["S-1-15-4-1", "S-1-15-1-5"].map(String::from));
    for text in &look_alikes {
        assert_eq!(classify(&sid(text), &me), Trustee::Other, "{text}");
        assert_eq!(
            folder(&[allow(text, 0, FULL)], false),
            Some(FolderRefusal::Grant {
                sid: sid(text),
                rights: ABOVE_ROOT_RIGHTS & FULL
            }),
            "{text}"
        );
    }
    // Sixteen sub-authorities, one more than a SID can have, with base RID 2 and 3.
    for base in [2, 3] {
        let long = sid(&app_sid(base, 15));
        assert_eq!(long[1], 16);
        assert_eq!(classify(&long, &me), Trustee::Other, "16 sub-authorities");
        let entry = AccessEntry {
            sid: long.clone(),
            ..allow(ME, 0, FULL)
        };
        assert!(folder(&[entry], false).is_some(), "16 sub-authorities");
    }
    // Truncated: an accepted form whose bytes stop short of its count, or carry an extra RID.
    for text in [PACKAGE, CAPABILITY] {
        let full = sid(text);
        let short = &full[..full.len() - 4];
        assert_eq!(classify(short, &me), Trustee::Other, "{text} truncated");
        assert_eq!(classify(&full[..full.len() - 1], &me), Trustee::Other);
        let mut long = full.clone();
        long.extend_from_slice(&[1, 0, 0, 0]);
        assert_eq!(classify(&long, &me), Trustee::Other, "{text} extra bytes");
        let mut revision = full.clone();
        revision[0] = 2;
        assert_eq!(
            classify(&revision, &me),
            Trustee::Other,
            "{text} revision 2"
        );
    }
}

#[test]
fn every_other_untrusted_sid_is_still_refused() {
    let me = sid(ME);
    for text in [
        "S-1-1-0",                                        // Everyone
        "S-1-5-11",                                       // Authenticated Users
        "S-1-5-32-545",                                   // Users
        "S-1-5-4",                                        // Interactive
        "S-1-5-21-1111111111-2222222222-3333333333-1003", // another local account
        "S-1-5-21-1-2-3-513",                             // a domain group
        "S-1-3-1",                                        // CREATOR GROUP
        "S-1-5-12",                                       // Restricted
        "S-1-16-8192",                                    // an integrity label
        "S-1-15-2",                                       // package authority without an id
        "S-1-15-3",                                       // capability authority without an id
        "S-1-15-4-1",                                     // another app authority RID
        "S-1-15-1-5",                                     // another app authority RID
        "S-1-5-2-1",                                      // base RID 2 under another authority
        "S-1-5-3-1",                                      // base RID 3 under another authority
    ] {
        assert_eq!(classify(&sid(text), &me), Trustee::Other, "{text}");
    }
    assert_eq!(classify(&[1, 1, 0, 0, 0, 0, 0, 15], &me), Trustee::Other);
    assert_eq!(classify(&[], &me), Trustee::Other);
}

#[test]
fn trusted_sids_are_unchanged() {
    let me = sid(ME);
    for text in [
        ME,
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    ] {
        assert_eq!(classify(&sid(text), &me), Trustee::Trusted, "{text}");
    }
}

#[test]
fn folder_with_capability_full_control_passes_like_the_appdata_folder() {
    let entries = [
        allow(CAPABILITY, 0, FULL),
        allow(CAPABILITY, 0x0b, FULL),
        allow(ME, 0x03, FULL),
        allow("S-1-5-18", 0x13, FULL),
        allow("S-1-5-32-544", 0x13, FULL),
        allow(
            "S-1-5-21-1111111111-2222222222-3333333333-1003",
            0x03,
            READ_EXECUTE,
        ),
        allow(PACKAGE, 0, 0x1000_0000),
        allow("S-1-15-3-1", 0, FULL),
        allow("S-1-15-2-1", 0x03, READ_EXECUTE),
    ];
    assert_eq!(folder(&entries, false), None);
    assert_eq!(folder(&entries, true), None);
}

#[test]
fn other_accounts_with_change_rights_are_refused_with_sid_and_rights() {
    for (who, mask, rights) in [
        ("S-1-1-0", MODIFY, 0x0001_0000),
        ("S-1-5-11", MODIFY, 0x0001_0000),
        ("S-1-5-32-545", FULL, 0x000d_0040),
        (
            "S-1-5-21-1111111111-2222222222-3333333333-1003",
            0x0004_0000,
            0x0004_0000,
        ),
        ("S-1-5-21-1-2-3-513", 0x1000_0000, 0x1000_0000),
        ("S-1-1-0", 0x40, 0x40),
    ] {
        let entries = [
            allow(ME, 0, FULL),
            allow(CAPABILITY, 0, FULL),
            allow(who, 0, mask),
        ];
        assert_eq!(
            folder(&entries, false),
            Some(FolderRefusal::Grant {
                sid: sid(who),
                rights
            }),
            "{who}"
        );
    }
}

#[test]
fn root_rule_and_skipped_entries_are_unchanged() {
    // Delete-child alone is watched above the root only.
    assert_eq!(folder(&[allow("S-1-1-0", 0, 0x40)], true), None);
    // Read and execute, inherit-only and deny entries never refuse.
    assert_eq!(
        folder(&[allow("S-1-5-32-545", 0x03, READ_EXECUTE)], false),
        None
    );
    assert_eq!(folder(&[allow("S-1-5-11", 0x0b, MODIFY)], false), None);
    let deny = AccessEntry {
        kind: 1,
        ..allow("S-1-1-0", 0, FULL)
    };
    assert_eq!(folder(&[deny], false), None);
}

#[test]
fn owner_missing_list_unknown_and_malformed_entries_are_refused() {
    let me = sid(ME);
    for owner in ["S-1-1-0", CAPABILITY, PACKAGE] {
        assert_eq!(
            judge(&sid(owner), Some(&[]), &me, false),
            Some(FolderRefusal::Owner { sid: sid(owner) }),
            "{owner}"
        );
    }
    assert_eq!(
        judge(&me, None, &me, false),
        Some(FolderRefusal::NoAccessList)
    );
    let object_entry = AccessEntry {
        kind: 5,
        ..allow("S-1-1-0", 0, FULL)
    };
    assert_eq!(
        folder(std::slice::from_ref(&object_entry), false),
        Some(FolderRefusal::UncheckedEntry { kind: 5 })
    );
    let inherit_only = AccessEntry {
        flags: 0x08,
        ..object_entry
    };
    assert_eq!(folder(&[inherit_only], false), None);
    let malformed = AccessEntry {
        malformed: true,
        sid: Vec::new(),
        ..allow("S-1-1-0", 0, 0)
    };
    assert_eq!(folder(&[malformed], false), Some(FolderRefusal::Unreadable));
}

#[test]
fn created_folders_are_private_to_the_user_system_and_administrators() {
    let me = sid(ME);
    let private = private_folder_entries(&me);
    let sids: Vec<Vec<u8>> = private.iter().map(|entry| entry.sid.clone()).collect();
    assert_eq!(sids, vec![me.clone(), sid("S-1-5-18"), sid("S-1-5-32-544")]);
    assert!(
        private
            .iter()
            .all(|entry| entry.kind == 0 && entry.flags == 0x03 && entry.mask == FULL)
    );
    assert_eq!(judge(&me, Some(&private), &me, false), None);
    assert_eq!(judge(&me, Some(&private), &me, true), None);
}

#[test]
fn every_watched_right_has_words_in_both_languages() {
    for bit in [0x1000_0000, 0x0001_0000, 0x0004_0000, 0x0008_0000, 0x40] {
        let (en, zh) = rights_words(bit);
        assert_eq!((en.len(), zh.len()), (1, 1), "{bit:#x}");
        assert!(zh[0].chars().any(|c| (c as u32) > 0x7F));
    }
    assert_eq!(rights_words(ABOVE_ROOT_RIGHTS).0.len(), 5);
    assert_eq!(rights_words(0x0012_00A9).0.len(), 0);
}

#[test]
fn refusal_error_names_folder_account_and_rights_in_both_languages() {
    let refused = RefusedFolder {
        folder: std::path::PathBuf::from(r"C:\Users\someone\AppData"),
        refusal: FolderRefusal::Grant {
            sid: sid("S-1-5-11"),
            rights: 0x0001_0040,
        },
    };
    let error = refusal_error(&refused, Some(r"NT AUTHORITY\Authenticated Users"));
    assert_eq!(error.code, ErrorCode::Forbidden);
    for needle in [
        r"C:\Users\someone\AppData",
        r"NT AUTHORITY\Authenticated Users (S-1-5-11)",
        "delete or rename it",
        "delete or rename anything inside it",
        "刪除或重新命名它",
        "資料資料夾遭拒",
        "--data-dir",
    ] {
        assert!(
            error.message.contains(needle),
            "{needle}: {}",
            error.message
        );
    }
    let detail = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("{key}: {other:?}"),
    };
    assert_eq!(detail("reason"), "data_dir_folder_unsafe");
    assert_eq!(detail("folder"), r"C:\Users\someone\AppData");
    assert_eq!(detail("sid"), "S-1-5-11");
    assert_eq!(detail("account"), r"NT AUTHORITY\Authenticated Users");
    assert!(detail("message_zh_tw").contains("其他帳號可以變更"));
    for refusal in [
        FolderRefusal::Owner {
            sid: sid("S-1-1-0"),
        },
        FolderRefusal::UncheckedEntry { kind: 9 },
        FolderRefusal::NoAccessList,
        FolderRefusal::Unreadable,
    ] {
        let (en, zh) = refusal_text(&refused.folder, &refusal, None);
        assert!(en.contains(r"C:\Users\someone\AppData"), "{en}");
        assert!(zh.contains(r"C:\Users\someone\AppData"), "{zh}");
        assert!(zh.chars().any(|c| (c as u32) > 0x7F), "{zh}");
    }
}

#[test]
fn pointer_note_names_the_pointer_file_in_both_languages() {
    let file = std::path::Path::new(r"C:\Users\someone\AppData\Roaming\wefton\config.json");
    let (en, zh) = pointer_note(file);
    assert!(
        en.contains(r"C:\Users\someone\AppData\Roaming\wefton\config.json"),
        "{en}"
    );
    assert!(
        zh.contains(r"C:\Users\someone\AppData\Roaming\wefton\config.json"),
        "{zh}"
    );
    assert!(en.contains("--data-dir") && zh.contains("--data-dir"));
    let refused = RefusedFolder {
        folder: std::path::PathBuf::from(r"D:\shared"),
        refusal: FolderRefusal::Grant {
            sid: sid("S-1-5-11"),
            rights: 0x0001_0000,
        },
    };
    let error = with_pointer_note(refusal_error(&refused, None), file);
    let zh_detail = match error.details.get("message_zh_tw") {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("{other:?}"),
    };
    assert!(
        error.message.ends_with(&format!(" / {zh_detail}")),
        "{}",
        error.message
    );
    for needle in [r"D:\shared", "S-1-5-11", "config.json", "此資料資料夾由"] {
        assert!(
            error.message.contains(needle),
            "{needle}: {}",
            error.message
        );
    }
    assert_eq!(
        error.details.get("set_by"),
        Some(&JsonValue::String(file.display().to_string()))
    );
    let other = WeftonError {
        code: ErrorCode::NotFound,
        message: "other".into(),
        details: Default::default(),
    };
    assert_eq!(
        with_pointer_note(other.clone(), file).message,
        other.message
    );
}

/// Native checks on real folders with real access lists.
#[cfg(windows)]
mod native {
    use super::{CAPABILITY, sid};
    use crate::folder_access::{
        AccessEntry, FolderRefusal, check_open_folder, private_folder_entries, read_folder,
        sid_text,
    };
    use std::path::{Path, PathBuf};

    fn icacls(path: &Path, args: &[&str]) {
        let output = std::process::Command::new("icacls.exe")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "icacls {args:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    fn me() -> String {
        sid_text(&user()).unwrap()
    }

    fn user() -> Vec<u8> {
        crate::file_credential_store::current_sid()
            .unwrap()
            .as_bytes()
            .to_vec()
    }

    /// Each folder is owned by the current user and holds exactly the private entries.
    fn assert_private(folders: &[PathBuf]) {
        let user = user();
        for folder in folders {
            let file = crate::fs_identity::open_no_follow(folder).unwrap();
            let (owner, entries) = read_folder(&file).unwrap();
            assert_eq!(owner, user, "{}", folder.display());
            assert_eq!(
                entries,
                Some(private_folder_entries(&user)),
                "{}",
                folder.display()
            );
        }
    }

    /// The refusal of a folder created the ordinary way, without a descriptor.
    fn ordinary_folder_refusal(folder: &Path) -> Option<FolderRefusal> {
        std::fs::create_dir(folder).unwrap();
        check_open_folder(&crate::fs_identity::open_no_follow(folder).unwrap(), false)
    }

    /// Runs `run` on this thread while it impersonates a copy of the process token whose
    /// default DACL is `default_dacl`. A folder created without a descriptor inside a folder
    /// that passes nothing on gets that default DACL.
    #[allow(unsafe_code)]
    fn with_default_dacl<T>(default_dacl: &[AccessEntry], run: impl FnOnce() -> T) -> T {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{
            ACL, DuplicateTokenEx, RevertToSelf, SecurityImpersonation, SetTokenInformation,
            TOKEN_ADJUST_DEFAULT, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
            TOKEN_QUERY, TokenDefaultDacl, TokenImpersonation,
        };
        use windows::Win32::System::Threading::{
            GetCurrentProcess, OpenProcessToken, SetThreadToken,
        };
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                // SAFETY: ends this thread's impersonation; no pointers are involved.
                unsafe {
                    let _ = RevertToSelf();
                }
            }
        }
        let mut acl = crate::data_root::private_chain::acl(default_dacl).unwrap();
        // SAFETY: both token handles are owned here and closed once; the default DACL and its
        // holder outlive SetTokenInformation, which copies them into the token.
        let revert = unsafe {
            let mut process = HANDLE(std::ptr::null_mut());
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY,
                &mut process,
            )
            .unwrap();
            let mut token = HANDLE(std::ptr::null_mut());
            DuplicateTokenEx(
                process,
                TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
                None,
                SecurityImpersonation,
                TokenImpersonation,
                &mut token,
            )
            .unwrap();
            let _ = CloseHandle(process);
            let default = TOKEN_DEFAULT_DACL {
                DefaultDacl: acl.as_mut_ptr().cast::<ACL>(),
            };
            SetTokenInformation(
                token,
                TokenDefaultDacl,
                (&default as *const TOKEN_DEFAULT_DACL).cast::<std::ffi::c_void>(),
                u32::try_from(std::mem::size_of::<TOKEN_DEFAULT_DACL>()).unwrap(),
            )
            .unwrap();
            SetThreadToken(None, Some(token)).unwrap();
            let _ = CloseHandle(token);
            Revert
        };
        let result = run();
        drop(revert);
        result
    }

    /// A folder shaped like a profile's AppData on a PC where an app added a full-control entry
    /// for its capability SID: private to the user, SYSTEM and Administrators, plus the
    /// capability entry (applied and inheritable) and a read entry for all app packages.
    fn app_data_like(base: &Path) -> std::path::PathBuf {
        let folder = base.join("AppData");
        std::fs::create_dir(&folder).unwrap();
        let me = format!("*{}:(OI)(CI)(F)", me());
        let capability = format!("*{CAPABILITY}:(F)");
        let inherited = format!("*{CAPABILITY}:(OI)(CI)(IO)(F)");
        icacls(
            &folder,
            &[
                "/inheritance:r",
                "/grant:r",
                &me,
                "*S-1-5-18:(OI)(CI)(F)",
                "*S-1-5-32-544:(OI)(CI)(F)",
                &capability,
                &inherited,
                "*S-1-15-2-1:(OI)(CI)(RX)",
            ],
        );
        folder
    }

    #[test]
    fn credential_store_opens_below_app_capability_full_control() {
        let base = tempfile::tempdir().unwrap();
        let app_data = app_data_like(base.path());
        let root = app_data.join("Local").join("wefton").join("data");
        assert_eq!(crate::data_root::would_refuse(&root), None);
        assert!(crate::data_root::create_data_root(&root).unwrap());
        // The protected entries keep the inheritable capability entry out of what is created.
        let local = app_data.join("Local");
        assert_private(&[local.clone(), local.join("wefton"), root.clone()]);
        assert_eq!(crate::data_root::refused_folder(&root), None);
        crate::file_credential_store::FileCredentialStore::open(&root).unwrap();
    }

    #[test]
    fn credential_store_still_refuses_other_accounts_and_names_them() {
        let base = tempfile::tempdir().unwrap();
        let app_data = app_data_like(base.path());
        let root = app_data.join("data");
        crate::data_root::create_data_root(&root).unwrap();
        crate::file_credential_store::FileCredentialStore::open(&root).unwrap();
        for (who, rights, words) in [
            ("S-1-1-0", "(M)", "delete or rename it"),
            ("S-1-5-11", "(M)", "delete or rename it"),
            ("S-1-5-32-545", "(F)", "change its permissions"),
            ("S-1-5-4", "(WDAC)", "change its permissions"),
            ("S-1-5-32-545", "(WO)", "take ownership of it"),
            ("S-1-1-0", "(DC)", "delete or rename anything inside it"),
        ] {
            let grant = format!("*{who}:{rights}");
            icacls(&app_data, &["/grant", &grant]);
            let error = crate::file_credential_store::FileCredentialStore::open(&root)
                .err()
                .unwrap_or_else(|| panic!("{who} {rights} must be refused"));
            assert_eq!(
                error.code,
                wefton_foundation::core_error::ErrorCode::Forbidden
            );
            for needle in [
                &app_data.display().to_string(),
                who,
                words,
                "資料資料夾遭拒",
            ] {
                assert!(
                    error.message.contains(needle),
                    "{needle}: {}",
                    error.message
                );
            }
            let refused = crate::data_root::refused_folder(&root).unwrap();
            assert_eq!(refused.folder, app_data, "{who} {rights}");
            assert!(
                matches!(&refused.refusal, FolderRefusal::Grant { sid: found, .. } if *found == sid(who)),
                "{who} {rights}: {refused:?}"
            );
            let revoke = format!("*{who}");
            icacls(&app_data, &["/remove:g", &revoke]);
            crate::file_credential_store::FileCredentialStore::open(&root).unwrap();
        }
    }

    #[test]
    fn missing_parents_are_created_private_where_nothing_is_inherited() {
        let base = tempfile::tempdir().unwrap();
        let bare = base.path().join("bare");
        std::fs::create_dir(&bare).unwrap();
        // Private to the user, SYSTEM and Administrators, and nothing a new folder inherits.
        let me_full = format!("*{}:(F)", me());
        icacls(
            &bare,
            &[
                "/inheritance:r",
                "/grant:r",
                &me_full,
                "*S-1-5-18:(F)",
                "*S-1-5-32-544:(F)",
            ],
        );
        let full = |sid: Vec<u8>| AccessEntry {
            kind: 0,
            flags: 0,
            mask: 0x1000_0000,
            sid,
            malformed: false,
        };
        let everyone_by_default = [full(sid("S-1-1-0")), full(user())];
        let root = bare.join("wefton").join("app").join("data");
        let (ordinary, predicted, created) = with_default_dacl(&everyone_by_default, || {
            (
                ordinary_folder_refusal(&bare.join("ordinary")),
                crate::data_root::would_refuse(&root),
                crate::data_root::create_data_root(&root).unwrap(),
            )
        });
        // Created the ordinary way, a folder here gets the token's default DACL, which lets
        // Everyone change it ...
        assert!(
            matches!(&ordinary, Some(FolderRefusal::Grant { sid: found, .. }) if *found == sid("S-1-1-0")),
            "{ordinary:?}"
        );
        // ... while every folder the data root creates gets the private entries, as predicted.
        assert_eq!(predicted, None);
        assert!(created);
        let wefton = bare.join("wefton");
        assert_private(&[wefton.clone(), wefton.join("app"), root.clone()]);
        assert_eq!(crate::data_root::refused_folder(&root), None);
        crate::file_credential_store::FileCredentialStore::open(&root).unwrap();
    }

    #[test]
    fn missing_parents_are_created_private_below_inheritable_access() {
        let base = tempfile::tempdir().unwrap();
        let open = base.path().join("open");
        std::fs::create_dir(&open).unwrap();
        icacls(&open, &["/grant", "*S-1-5-11:(OI)(CI)(IO)(M)"]);
        // Created the ordinary way, a folder here inherits Authenticated Users' change rights.
        assert_eq!(
            ordinary_folder_refusal(&open.join("ordinary")),
            Some(FolderRefusal::Grant {
                sid: sid("S-1-5-11"),
                rights: 0x0001_0000
            })
        );
        let root = open.join("wefton").join("data");
        assert_eq!(crate::data_root::would_refuse(&root), None);
        assert!(crate::data_root::create_data_root(&root).unwrap());
        assert_private(&[open.join("wefton"), root.clone()]);
        assert_eq!(crate::data_root::refused_folder(&root), None);
        crate::file_credential_store::FileCredentialStore::open(&root).unwrap();
    }

    #[test]
    fn data_root_creation_never_goes_through_a_link() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = base.path().join("link");
        let output = std::process::Command::new("cmd.exe")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let root = link.join("wefton").join("data");
        assert!(crate::data_root::would_refuse(&root).is_some());
        assert!(crate::data_root::create_data_root(&root).is_err());
        assert!(
            !target.join("wefton").exists(),
            "nothing is created through the link"
        );
    }
}
