use super::*;

fn classify(rules: &CompiledRedList, path: &str) -> RedListMatch {
    rules
        .classify_with_ancestors(Path::new(path), None)
        .unwrap()
}

#[test]
fn windows_env_and_home_change_the_cached_policy_and_deny_descendants() {
    let compile = |home: &str, aws: &str| {
        CompiledRedList::compile_rules(
            PathStyle::Windows,
            &[home.into()],
            r"\\?\D:\Data",
            "",
            &|key| (key == "AWS_CONFIG_FILE").then(|| aws.to_owned()),
            &[],
        )
        .unwrap()
    };
    let initial = compile(r"C:\Other", "C:/Other/custom");
    let home = compile(r"\\?\C:\Repo", "C:/Other/custom");
    let env = compile("c:/repo", r"C:\REPO\Src\Custom");
    let child = r"C:\REPO\.AWS/custom";
    let config = "//?/c:/Repo/src/CUSTOM";
    assert_eq!(classify(&initial, child), RedListMatch::Allowed);
    assert_eq!(classify(&home, child), RedListMatch::CoreDenied);
    assert_eq!(classify(&home, config), RedListMatch::Allowed);
    assert_eq!(classify(&env, config), RedListMatch::CoreDenied);
    assert_eq!(classify(&env, "D:/repo/src/custom"), RedListMatch::Allowed);
    assert_eq!(classify(&env, "C:/repo/src/custom2"), RedListMatch::Allowed);
    assert_ne!(
        initial.expanded_policy_entries(),
        home.expanded_policy_entries()
    );
    assert_ne!(
        home.expanded_policy_entries(),
        env.expanded_policy_entries()
    );
    let equivalent = compile("C:/REPO", r"\\?\c:\Repo\//src/custom");
    assert_eq!(
        env.expanded_policy_entries(),
        equivalent.expanded_policy_entries()
    );
    assert_eq!(
        env.classify_with_ancestors(
            Path::new(r"D:\DATA\worktrees\repo\ok.rs"),
            Some(Path::new("//?/d:/data/WORKTREES/repo")),
        )
        .unwrap(),
        RedListMatch::Allowed
    );
    assert_eq!(
        classify(&env, "D:/data/worktrees/repo/ok.rs"),
        RedListMatch::CoreDenied
    );
}

#[test]
fn windows_extension_unc_xdg_and_multi_path_expansion() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Windows,
        &[],
        "D:/data",
        "%CUSTOM%/private/**\n**/report.txt\n",
        &|key| {
            Some(
                match key {
                    "CUSTOM" => r"\\?\UNC\Server\Share\Team",
                    "XDG_CONFIG_HOME" => r"C:\MÜLLER\cfg",
                    "KUBECONFIG" => r"C:\Repo\a;\\?\D:\Repo\b",
                    "AWS_CONFIG_FILE" => r"\\?\C:\repo\[test]\custom",
                    "CARGO_HOME" => r"\\server\share\cargo",
                    _ => return None,
                }
                .into(),
            )
        },
        &[],
    )
    .unwrap();
    for path in [
        r"\\SERVER\share\TEAM\Private\child",
        "c:/müller/Cfg/GH/child",
        "c:/repo/A",
        "d:/repo/B",
        "C:/repo/[test]/CUSTOM",
        r"\\?\UNC\Server\Share\Cargo\CONFIG.toml",
        "C:/repo/REPORT.TXT",
        "C:/repo/ID_ED25519_other",
    ] {
        assert_eq!(classify(&rules, path), RedListMatch::CoreDenied, "{path}");
    }
    assert_eq!(classify(&rules, "C:/repo/t/custom"), RedListMatch::Allowed);
}

#[test]
fn unix_paths_still_require_absolute_paths_and_exact_case() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Unix,
        &["/Repo".into()],
        "/data",
        "",
        &|key| {
            Some(
                match key {
                    "AWS_CONFIG_FILE" => "/Repo/Config",
                    "KUBECONFIG" => "/Repo/a:/Repo/b",
                    "AZURE_CONFIG_DIR" => "C:/Repo/other",
                    _ => return None,
                }
                .into(),
            )
        },
        &[],
    )
    .unwrap();
    for path in ["/Repo/Config", "/Repo/.aws/custom", "/Repo/a", "/Repo/b"] {
        assert_eq!(classify(&rules, path), RedListMatch::CoreDenied);
    }
    for path in ["/Repo/config", "/repo/.aws/custom", "C:/Repo/other"] {
        assert_eq!(classify(&rules, path), RedListMatch::Allowed);
    }
}

#[test]
fn windows_rejects_invalid_and_drive_relative_values() {
    for path in [
        "C:relative",
        "relative",
        r"C:\repo\..\other",
        "//server",
        "C:/bad\npath",
    ] {
        assert!(PathStyle::Windows.literal(path).is_none(), "{path}");
    }
}

#[test]
fn user_red_entry_wins_over_user_exception_for_same_path() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Unix,
        &[],
        "/data",
        "/projB/**\n!/projB/**\n",
        &|_| None,
        &[],
    )
    .unwrap();
    assert_eq!(
        classify(&rules, "/projB/readme.txt"),
        RedListMatch::CoreDenied
    );
    assert_eq!(classify(&rules, "/projB"), RedListMatch::CoreDenied);
    assert_eq!(classify(&rules, "/projC/readme.txt"), RedListMatch::Allowed);
}

#[test]
#[cfg(target_os = "linux")]
fn is_red_listed_answers_one_path_with_reason() {
    let dir = crate::test_scratch::Scratch::new("user-red-listed").unwrap();
    let data = dir.join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("red-list.txt"), "/projB/**\n").unwrap();
    assert_eq!(
        super::is_red_listed(&data, &[], Path::new("/projB/readme.txt")).unwrap(),
        (true, RedListMatch::CoreDenied)
    );
    assert_eq!(
        super::is_red_listed(&data, &[], Path::new("/projC/readme.txt")).unwrap(),
        (false, RedListMatch::Allowed)
    );
}

#[test]
fn windows_user_red_entry_wins_over_user_exception() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Windows,
        &[],
        "D:/data",
        "C:/projB/**\n!C:/projB/**\n",
        &|_| None,
        &[],
    )
    .unwrap();
    assert_eq!(
        classify(&rules, "C:/projB/readme.txt"),
        RedListMatch::CoreDenied
    );
    assert_eq!(
        classify(&rules, "C:/projC/readme.txt"),
        RedListMatch::Allowed
    );
}

#[test]
fn user_red_entry_without_exception_denies_descendants() {
    let rules =
        CompiledRedList::compile_rules(PathStyle::Unix, &[], "/data", "/projB\n", &|_| None, &[])
            .unwrap();
    assert_eq!(
        classify(&rules, "/projB/readme.txt"),
        RedListMatch::CoreDenied
    );
}

#[test]
fn builtin_core_match_with_user_exception_still_refuses() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Unix,
        &[],
        "/data",
        "!**/id_rsa\n",
        &|_| None,
        &[],
    )
    .unwrap();
    assert!(
        rules
            .classify_with_ancestors(Path::new("/tmp/id_rsa"), None)
            .is_err()
    );
    assert_eq!(classify(&rules, "/tmp/id_rsa.pub"), RedListMatch::Allowed);
}

#[test]
fn windows_exceptions_cannot_override_a_core_env_rule() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Windows,
        &[],
        "D:/data",
        "!**/CUSTOM.pem\n",
        &|key| (key == "AWS_CONFIG_FILE").then(|| "C:/repo/custom.PEM".into()),
        &[],
    )
    .unwrap();
    assert!(
        rules
            .classify_with_ancestors(Path::new(r"\\?\c:\REPO\Custom.pem"), None)
            .is_err()
    );
    assert_eq!(
        classify(&rules, "C:/other/custom.pem"),
        RedListMatch::Allowed
    );
    assert_eq!(
        classify(&rules, "C:/repo/other.PEM"),
        RedListMatch::BroadDenied
    );
}

#[test]
fn windows_direct_paths_and_walk_roots_are_plain_paths() {
    let rules = CompiledRedList::compile_rules(
        PathStyle::Windows,
        &[r"C:\Users\[me]".into()],
        "D:/data",
        "%VAULT%/notes.txt\n%VAULT%/keys/*/secret\n%VAULT%/deep/**/x\n**/anywhere\n",
        &|key| {
            Some(
                match key {
                    "VAULT" => r"D:\Vault",
                    "CARGO_HOME" => r"D:\cargo",
                    _ => return None,
                }
                .into(),
            )
        },
        &[],
    )
    .unwrap();
    let direct = rules.direct_paths();
    for path in ["c:/users/[me]/.ssh", "d:/vault/notes.txt", "d:/data/logins"] {
        assert!(
            direct.contains(&PathBuf::from(path)),
            "{path} in {direct:?}"
        );
    }
    assert!(
        !direct
            .iter()
            .any(|path| path.to_string_lossy().contains("anywhere"))
    );
    let roots = rules.walk_roots();
    for (root, depth) in [
        ("d:/vault/keys", Some(2)),
        ("d:/vault/deep", None),
        ("d:/cargo", Some(1)),
        ("c:/users/[me]/.cargo", Some(1)),
        ("c:/users/[me]/.ansible", None),
    ] {
        assert!(
            roots.contains(&(PathBuf::from(root), depth)),
            "{root} {depth:?} in {roots:?}"
        );
    }
    assert_eq!(
        rules
            .classify_path(Path::new(r"D:\Vault\Notes.txt"))
            .unwrap(),
        RedListMatch::CoreDenied
    );
    assert_eq!(
        rules.classify_path(Path::new(r"D:\Vault")).unwrap(),
        RedListMatch::Allowed
    );
}

#[test]
fn unix_drive_paths_match_without_regard_to_case() {
    let drives = [PathBuf::from("/mnt/d")];
    let rules = CompiledRedList::compile_rules(
        PathStyle::Unix,
        &[],
        "/data",
        "/MNT/D/Secret\n/mnt/d/keys/*.PEM\n",
        &|_| None,
        &drives,
    )
    .unwrap();
    for path in [
        "/mnt/d/secret",
        "/MNT/D/SECRET",
        "/mnt/d/Secret/file.txt",
        "/mnt/d/keys/a.pem",
        "/MNT/D/KEYS/A.PEM",
    ] {
        assert_eq!(classify(&rules, path), RedListMatch::CoreDenied, "{path}");
    }
    // Off the drive, Unix case still counts.
    for path in ["/mnt/d2/secret", "/home/secret", "/mnt/d/keys/a.txt"] {
        assert_eq!(classify(&rules, path), RedListMatch::Allowed, "{path}");
    }
    // Rules are stored folded, so traversal meets the same spelling.
    assert!(
        rules
            .expanded_policy_entries()
            .iter()
            .any(|entry| entry == "F:/mnt/d/secret"),
        "{:?}",
        rules.expanded_policy_entries()
    );
}

#[test]
fn unix_scope_root_stops_without_regard_to_case_on_drives() {
    let drives = [PathBuf::from("/mnt/d")];
    let rules = CompiledRedList::compile_rules(
        PathStyle::Unix,
        &[],
        "/data",
        "/mnt/d\n",
        &|_| None,
        &drives,
    )
    .unwrap();
    // The walk stops at the scope root however it is cased, so a rule
    // above the root never denies inside it.
    assert_eq!(
        rules
            .classify_with_ancestors(
                Path::new("/mnt/d/MyProj/file.txt"),
                Some(Path::new("/MNT/D/MYPROJ")),
            )
            .unwrap(),
        RedListMatch::Allowed
    );
    // Without the scope the same rule still denies.
    assert_eq!(
        rules
            .classify_with_ancestors(Path::new("/mnt/d/MyProj/file.txt"), None)
            .unwrap(),
        RedListMatch::CoreDenied
    );
    // A trailing slash on the scope root changes nothing.
    assert_eq!(
        rules
            .classify_with_ancestors(
                Path::new("/mnt/d/MyProj/file.txt"),
                Some(Path::new("/MNT/D/MYPROJ/")),
            )
            .unwrap(),
        RedListMatch::Allowed
    );
}

#[test]
fn unescape_literal_undoes_glob_escaping_only() {
    assert_eq!(
        unescape_literal(&globset::escape("c:/a [b] {c} *?")).as_deref(),
        Some("c:/a [b] {c} *?")
    );
    assert_eq!(unescape_literal("c:/a/*"), None);
    assert_eq!(unescape_literal("c:/a/[x"), None);
}

#[test]
fn refusal_sentences_name_no_reason_id_and_no_platform() {
    for (reason, line) in [
        ("red_list_extension_invalid", Some(3)),
        ("red_list_extension_unreadable", None),
    ] {
        let error = refused(reason, line);
        assert!(!error.message.contains(reason), "{}", error.message);
        assert!(!error.message.contains("Linux"), "{}", error.message);
        assert!(!error.message.contains('\n'), "{}", error.message);
        let (en, zh) = error.message.split_once(" / ").expect("English / 中文");
        assert!(en.is_ascii() && !zh.is_ascii(), "{}", error.message);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.into()))
        );
    }
}

#[test]
fn perf_shape_entries_normalize_the_data_folder() {
    let compile = |data: &str| {
        CompiledRedList::compile_rules(
            PathStyle::Unix,
            &["/home/perf".into()],
            data,
            "",
            &|_| None,
            &[],
        )
        .unwrap()
    };
    let a = compile("/tmp/perf-shape-a");
    let b = compile("/tmp/perf-shape-b");
    assert_ne!(
        a.expanded_policy_entries(),
        b.expanded_policy_entries(),
        "expanded entries stay absolute"
    );
    assert_eq!(
        a.policy_shape_entries(),
        b.policy_shape_entries(),
        "shapes ignore the data folder location"
    );
    assert!(
        a.policy_shape_entries()
            .iter()
            .any(|e| e.contains("@data/")),
        "shapes use the @data placeholder: {:?}",
        a.policy_shape_entries()
    );
}

// The first bytes that mark a private key, whatever the
// file is called. The headers are joined at run time so no single source
// line carries one (the leak scan refuses uploads that do).
// Blank lines (empty or whitespace-only) before the
// header are skipped, so a key file is still a key file past them. A
// space on the header line itself is not a blank line: real parsers
// reject it, and so does the matcher.
#[test]
fn key_header_covers_pem_openssh_putty_and_age() {
    const BEGIN: &str = "-----BEGIN ";
    const PRIVATE: &str = "PRIVATE KEY-----\n";
    let pem = |label: &str| format!("{BEGIN}{label}{PRIVATE}");
    let yes = [
        pem(""),
        pem("RSA "),
        pem("EC "),
        pem("DSA "),
        pem("OPENSSH "),
        pem("ENCRYPTED "),
        "PuTTY-User-Key-File-2: ssh-rsa\n".to_string(),
        "PuTTY-User-Key-File-3: ssh-ed25519\n".to_string(),
        "AGE-SECRET-KEY-1AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n".to_string(),
        format!("\n{BEGIN}{PRIVATE}"),
    ];
    for head in &yes {
        assert!(
            private_key_header(head.as_bytes()),
            "a key header hides: {head:?}"
        );
    }
    let no = [
        String::new(),
        "plain words\n".to_string(),
        "-----BEGIN CERTIFICATE-----\n".to_string(),
        format!("----BEGIN OPENSSH {PRIVATE}"),
        format!(" {BEGIN}{PRIVATE}"),
        "age1AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n".to_string(),
        "PuTTY-User-Key-File".to_string(),
    ];
    for head in &no {
        assert!(
            !private_key_header(head.as_bytes()),
            "not a key header: {head:?}"
        );
    }
}
