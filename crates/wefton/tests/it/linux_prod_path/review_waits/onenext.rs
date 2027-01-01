use super::*;

const AGY: &str = "google.agy";

// Extend only this private rehearsal with the print-protocol stand-in.
fn add_agy(run: &Run) {
    use base64::Engine as _;
    use wefton_contracts::runtime_list::document::*;
    let program = include_str!("../../fixtures/onevendor2_standin.py")
        .replace("VENDOR_OVERRIDE = None", "VENDOR_OVERRIDE = 'antigravity'")
        .replace(
            "target = \"deliverable_%s.txt\" % VENDOR_NAME",
            "target = next((p for p in os.listdir('.') if p.startswith('textkit_')), 'missing')",
        );
    let bin = run.root.join("runtimes/agy/bin/antigravity");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    wefton_testkit::exec_fixture::write_executable(&bin, program.as_bytes(), 0o700).unwrap();
    let digest = digest_bytes(program.as_bytes());
    let version = "1.5.30";
    let registry = run.root.join("runtimes/registry.json");
    let mut rows: Value = serde_json::from_slice(&fs::read(&registry).unwrap()).unwrap();
    rows["runtimes"].as_array_mut().unwrap().push(json!({"id":AGY,"state":"READY","path":bin,"plugin_version":version,"digest":digest,"schema_hash":format!("sha256:{digest}")}));
    fs::write(registry, rows.to_string()).unwrap();
    let path = run.root.join("list.json");
    let mut list: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let codec = base64::engine::general_purpose::STANDARD;
    let mut doc =
        parse_document(&codec.decode(list["payload"].as_str().unwrap()).unwrap()).unwrap();
    let block = doc.clis.iter_mut().find(|b| b.runtime_id == AGY).unwrap();
    block.versions.retain(|row| row.version != version);
    let sri = matches!(
        block.vendor_evidence_kind,
        EvidenceKind::HttpsArchiveSha512 | EvidenceKind::HttpsBinarySha512
    );
    block.versions.push(VersionRow {
        version: version.into(),
        admission: "signed".into(),
        platforms: vec![PlatformRow {
            download: None,
            os: "linux".into(),
            arch: std::env::consts::ARCH.into(),
            npm_platform_version: None,
            archive_sri: sri.then(|| format!("sha512-{}", codec.encode([0u8; 64]))),
            package_root: None,
            manifest_sha256: None,
            manifest_url: None,
            executable: FileEntry {
                relpath: "antigravity".into(),
                sha256: digest,
            },
            helpers: vec![],
            egress_hosts: vec![],
            fallback_models: None,
            replaces: None,
        }],
    });
    let payload = render_document(&doc);
    parse_document(&payload).unwrap();
    let signer = ring::signature::Ed25519KeyPair::from_seed_unchecked(&LIST_SEED).unwrap();
    list["payload"] = json!(codec.encode(&payload));
    list["signature"] = json!(codec.encode(signer.sign(&payload).as_ref()));
    fs::write(path, list.to_string()).unwrap();
    let fixture = run.root.join("logins/google.agy");
    fs::create_dir(&fixture).unwrap();
    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700)).unwrap();
    let empty = fixture.join("antigravity-oauth-token-unified");
    fs::write(&empty, "{}").unwrap();
    fs::set_permissions(empty, fs::Permissions::from_mode(0o600)).unwrap();
    let mut set = compose(&run.root);
    set.state_inputs()
        .unwrap()
        .state
        .store()
        .update("model-policy", "policy", None, &mut |row| {
            let Some(JsonValue::Array(entries)) = row.fields.get_mut("catalog") else {
                panic!()
            };
            entries.push(object([
                ("model", text("gemini-4-neon")),
                ("cli", text(AGY)),
                ("cliId", text("gemini-4-neon")),
                ("efforts", JsonValue::Array(vec![text("high")])),
            ]));
            Ok(None)
        })
        .unwrap();
    close(&mut set);
}

#[test]
fn real_iso_onenext_one_seat_for_both_reports() {
    eprintln!("ONENEXT program {}", env!("CARGO_BIN_EXE_wefton"));
    let mut run = start();
    add_agy(&run);
    let actor = leader(&mut run);
    let who = ["--project", PROJECT, "--actor", &actor, "--from", &run.lead];
    let first = seat(&run, &who, ["first", "worker", RUNTIME, MODEL, "medium"]);
    let second = seat(&run, &who, ["second", "worker", MUSE, MUSE_MODEL, "high"]);
    lift(&run, &actor);
    run.typed(&[
        "settings",
        "set",
        "review.diversity",
        "auto",
        "--project",
        PROJECT,
        "--actor",
        &actor,
    ]);
    let a = reported(&run, &actor, &first);
    let other = run.root.join("other.md");
    fs::write(&other, "TIER: T2\nGOAL: Add length.\nENTRIES: textkit/length.py\nCHECKS: the file is committed.\nLIMITS: change only textkit.\nREPORT: what changed and the commit id.\n").unwrap();
    let b = id_in(
        &run.typed(&[
            "task",
            "create",
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--brief-file",
            other.to_str().unwrap(),
            "--tier",
            "T2",
        ]),
        "task_",
    );
    run.typed(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        &second,
        "--task",
        &b,
    ]);
    run.until_set(&b, "reviewSeatWait");
    let scoped =
        |words: &[&str]| run.typed(&[words, &["--project", PROJECT, "--actor", &actor]].concat());
    let inbox = scoped(&["inbox"]);
    let command = backticked(&inbox, "wefton agent spawn ");
    assert!(command.contains("--runtime google.agy "), "{inbox}");
    assert!(
        inbox.contains("system:wefton") && !inbox.contains("Answer with"),
        "{inbox}"
    );
    for task in [&a, &b] {
        let id = wefton_contracts::review_choice::tell_key(
            task,
            1,
            wefton_contracts::review_choice::TellKind::Seat,
            "google",
        );
        assert_eq!(
            run.field("messages", &id, "from").as_deref(),
            Some("system:wefton")
        );
        let notice = scoped(&["message", "show", &id]);
        assert!(
            notice.contains(&command) && !notice.contains("Answer with"),
            "{notice}"
        );
    }
    let (ok, guide) = run.command_with(&["guide"], |cmd| {
        cmd.env("WEFTON_PROJECT", PROJECT);
    });
    assert!(ok, "{guide}");
    let (ok, review) = run.command_with(&["guide", "review"], |cmd| {
        cmd.env("WEFTON_PROJECT", PROJECT);
    });
    assert!(ok, "{review}");
    assert!(guide.contains("Only if no suitable reviewer seat is idle or on its way"));
    for output in [
        inbox,
        scoped(&["task", "show", &a]),
        scoped(&["task", "show", &b]),
        scoped(&["runner", "status"]),
        scoped(&["wait", "--timeout", "1"]),
        guide,
        review,
    ] {
        assert!(
            output.contains(&command) && !output.contains("wefton review assign"),
            "expected {command} in {output}"
        );
        for other in output
            .split('`')
            .filter(|s| s.starts_with("wefton agent spawn ") && s.contains("--role reviewer"))
        {
            // The first-run guide also carries a conditional single-vendor example.
            if other
                == "wefton agent spawn --role reviewer --runtime openai.codex --name checker --seat --project <id> --actor agent:<agent-id>"
                && output.contains("Only if no suitable reviewer seat is idle or on its way")
            {
                continue;
            }
            assert_eq!(other, command, "{output}");
        }
    }
    // Run::typed supplies these exact final two arguments.
    let suffix = format!(
        " --data-dir {}",
        wefton_foundation::next_command::quote(run.root.to_str().unwrap())
    );
    let printed = command
        .strip_suffix(&suffix)
        .expect("the printed data directory");
    let reviewer = id_in(&paste(&run, printed), "agent_");
    assert_eq!(
        run.field("agents", &reviewer, "modelId").as_deref(),
        Some("gemini-4-neon")
    );
    for task in [&a, &b] {
        run.passed(task);
        assert_eq!(
            run.field("tasks", task, "independence").as_deref(),
            Some("cross_vendor")
        );
        assert_eq!(
            run.field("tasks", task, "reviewerAgentId").as_deref(),
            Some(reviewer.as_str())
        );
    }
}
