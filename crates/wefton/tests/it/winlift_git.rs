use wefton::app_entry::win_candidate::{CandidateRequest, CollectorPaths, CollectorPlan};

#[cfg_attr(not(windows), test)]
fn collector_plan_uses_only_fixed_argv_and_environment() {
    let root = std::env::temp_dir().join("winlift-git-plan");
    let git = root.join("installation").join("git.exe");
    let work = root.join("writer");
    let scratch = root.join("scratch");
    let system = root.join("system");
    let closure = [git.parent().unwrap().to_owned()];
    let request = CandidateRequest {
        project_id: "p1",
        agent_id: "agent_1",
        task_id: "task_1",
        report_revision: 7,
        assigned_branch: "wefton/p1/worker",
        expected_base: "1111111111111111111111111111111111111111",
        nominated_tip: "2222222222222222222222222222222222222222",
    };
    let mut paths = CollectorPaths {
        git: &git,
        git_dir: &scratch.join("git"),
        work_tree: &work,
        empty_hooks: &scratch.join("hooks"),
        empty_config: &scratch.join("empty"),
        scratch: &scratch,
        temp: &scratch.join("tmp"),
        system_root: &system,
        com_spec: &system.join("cmd.exe"),
        closure_path: &closure,
    };
    let plan = CollectorPlan::build(&request, &paths).unwrap();
    assert_eq!(plan.program, git.as_os_str());
    assert_eq!(
        plan.env.keys().copied().collect::<Vec<_>>(),
        [
            "APPDATA",
            "ComSpec",
            "GIT_ATTR_NOSYSTEM",
            "GIT_CEILING_DIRECTORIES",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_CONFIG_SYSTEM",
            "GIT_DIR",
            "GIT_OPTIONAL_LOCKS",
            "GIT_TERMINAL_PROMPT",
            "GIT_WORK_TREE",
            "HOME",
            "LOCALAPPDATA",
            "PATH",
            "PATHEXT",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "windir",
        ]
    );
    let expected = [
        vec!["symbolic-ref", "--quiet", "HEAD"],
        vec!["rev-parse", "--verify", "HEAD^{commit}"],
        vec![
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
        vec!["rev-list", "--parents", "-n", "1", request.nominated_tip],
        vec![
            "bundle",
            "create",
            "-",
            "refs/heads/wefton/p1/worker",
            "^1111111111111111111111111111111111111111",
        ],
    ];
    for (command, tail) in plan.commands.iter().zip(expected) {
        assert_eq!(&command[..20], &plan.commands[0][..20]);
        assert_eq!(command[20..], tail);
    }
    assert_eq!(
        plan.commands[0][5],
        format!("core.hooksPath={}", paths.empty_hooks.display()).as_str()
    );
    assert_eq!(plan.commands[0][7], "core.fsmonitor=false");
    assert_eq!(plan.commands[0][15], "protocol.allow=never");
    let wrong = scratch.join("wrong");
    paths.work_tree = &wrong;
    assert!(CollectorPlan::build(&request, &paths).is_err());
    paths.work_tree = &work;
    let escapes = scratch.join("..").join("writer").join(".git");
    paths.git_dir = &escapes;
    assert!(CollectorPlan::build(&request, &paths).is_err());
}

#[cfg(windows)]
fn vm_git() -> (std::path::PathBuf, std::path::PathBuf, u32) {
    use std::{os::windows::process::CommandExt, path::PathBuf};

    let creation_flags = 0x0800_0000 | 0x0000_4000; // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    let windows = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot on build VM"));
    assert!(windows.is_absolute());
    let locator = wefton_testkit::command_from(windows.join("System32").join("where.exe"))
        .args(["git.exe"])
        .creation_flags(creation_flags)
        .output()
        .unwrap();
    assert!(
        locator.status.success(),
        "Git for Windows absent from the build VM PATH"
    );
    let paths = String::from_utf8(locator.stdout).expect("Git installation path is UTF-8");
    let git = PathBuf::from(
        paths
            .lines()
            .next()
            .filter(|s| !s.is_empty())
            .expect("Git path"),
    )
    .canonicalize()
    .unwrap();
    assert!(git.is_absolute());
    (git, windows, creation_flags)
}

#[cfg(windows)]
#[test]
fn atomic_import_scope() {
    use sha2::{Digest, Sha256};
    use std::{fs, io::Read, os::windows::process::CommandExt};

    let (git, windows, creation_flags) = vm_git();
    let installed = git.parent().and_then(std::path::Path::parent).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let version = wefton_testkit::git::command_with(&git)
        .arg("--version")
        .current_dir(scratch.path())
        .env_clear()
        .env("SystemRoot", &windows)
        .env("windir", &windows)
        .env("PATH", git.parent().unwrap())
        .env("TEMP", scratch.path())
        .env("TMP", scratch.path())
        .creation_flags(creation_flags)
        .output()
        .unwrap();
    assert!(version.status.success());
    let version = String::from_utf8(version.stdout).unwrap();
    assert!(version.trim().starts_with("git version ") && version.contains(".windows."));
    let file_hash = |path: &std::path::Path| {
        let mut digest = Sha256::new();
        let mut file = fs::File::open(path).unwrap();
        let mut bytes = [0; 16 * 1024];
        loop {
            let n = file.read(&mut bytes).unwrap();
            if n == 0 {
                break;
            }
            digest.update(&bytes[..n]);
        }
        wefton_contracts::runtime_list::hex(&digest.finalize())
    };
    println!(
        "GIT-INVENTORY executable={} version={} sha256={}",
        git.display(),
        version.trim(),
        file_hash(&git)
    );
    let mut companions = Vec::new();
    for root in [
        "cmd",
        "ucrt64/bin",
        "ucrt64/libexec/git-core",
        "mingw64/bin",
        "mingw64/libexec/git-core",
        "usr/bin",
    ] {
        let dir = installed.join(root);
        if !dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path
                .extension()
                .is_some_and(|ext| matches!(ext.to_str(), Some("exe" | "dll")))
            {
                companions.push(path.strip_prefix(installed).unwrap().to_owned());
            }
        }
    }
    companions.sort();
    companions.dedup();
    assert!(!companions.is_empty(), "no candidate companions found");
    for path in companions {
        println!("GIT-COMPANION {}", path.display());
    }
    vm_binary_envelope_fixture(&git, &windows, creation_flags, FixtureCase::Atomic);
}

#[cfg(windows)]
#[test]
fn restricted_clean_export() {
    let (git, windows, flags) = vm_git();
    vm_binary_envelope_fixture(&git, &windows, flags, FixtureCase::Clean);
}

#[cfg(windows)]
#[test]
fn close_retry() {
    if std::env::var_os("WIN_GIT_APPC_ACCESS_PROBE").is_some() {
        return appcontainer::run_access_probe_spike();
    }
    appcontainer::run_access_probe_spike();
    use std::time::{Duration, Instant};
    use wefton_process::win_process::{JobLimits, create_job_with_limits, duplicate_job};

    let mut owner = create_job_with_limits(&JobLimits::retained_defaults()).unwrap();
    let mut duplicate = duplicate_job(&owner).unwrap();
    assert!(duplicate.bind_for_teardown().is_err());
    let id = owner.bind_for_teardown().unwrap();
    assert!(owner.bind_for_teardown().is_err());
    let deadline = Instant::now() + Duration::from_secs(60);
    assert!(duplicate.stop_for_teardown(deadline).is_err());
    let proof = owner.stop_for_teardown(deadline).unwrap();
    assert_eq!(proof.id(), id);
    assert!(proof.is_fresh());
}

#[cfg(windows)]
#[test]
fn dirty_branch_refused() {
    let (git, windows, flags) = vm_git();
    vm_binary_envelope_fixture(&git, &windows, flags, FixtureCase::Dirty);
}

#[cfg(windows)]
#[test]
fn untrusted_bundle_refused() {
    let (git, windows, flags) = vm_git();
    vm_binary_envelope_fixture(&git, &windows, flags, FixtureCase::Untrusted);
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum FixtureCase {
    Clean,
    Dirty,
    Untrusted,
    Atomic,
}

#[cfg(windows)]
fn vm_binary_envelope_fixture(
    git: &std::path::Path,
    windows: &std::path::Path,
    flags: u32,
    case: FixtureCase,
) {
    use std::{fs, io::Write, os::windows::process::CommandExt, process::Stdio};
    use std::{
        path::Path,
        time::{Duration, Instant},
    };
    use wefton::app_entry::win_candidate::{
        CandidateSeal, CollectorStep, GitCollectorJob, ObjectInventory, StrictImportPlan,
        candidate_pack_for_import, capture_candidate_step_with_diagnostic,
        check_candidate_pack_budget, prepare_candidate_admin, require_clean_candidate_status,
        verify_export_envelope,
    };
    use wefton_foundation::core_error::WeftonError;
    use wefton_isolation_backends::win_mxc_os::capture_identity;
    use wefton_state_ports::filesystem::{
        AcquisitionRequest, FilesystemBoundary, ListedEntry, PinnedEntry,
    };

    struct SmallFixtureInventory;
    impl ObjectInventory for SmallFixtureInventory {
        fn list(
            &self,
            source: &dyn FilesystemBoundary,
            relative: &Path,
            limit: usize,
            _: Instant,
        ) -> Result<Vec<ListedEntry>, WeftonError> {
            let entries = source.list_entries(relative)?;
            assert!(
                entries.len() <= limit,
                "trusted fixture is deliberately small"
            );
            Ok(entries)
        }
    }

    fn copy_fixture_tree(source: &Path, dest: &Path) {
        fs::create_dir(dest).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let target = dest.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_fixture_tree(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    fn boundary(path: &Path) -> Box<dyn FilesystemBoundary> {
        let path = path.canonicalize().unwrap();
        let identity = wefton_host_state::fs_identity::checked_path(&path, false)
            .unwrap()
            .identity()
            .unwrap();
        wefton_host_state::fs_boundary::acquire_filesystem_boundary(&AcquisitionRequest {
            registered_source: path,
            authorized_identity: identity,
        })
        .unwrap()
    }

    let root = tempfile::tempdir().unwrap();
    let scratch = root.path().join("scratch");
    let repository = root.path().join("trusted");
    let work = root.path().join("writer");
    let hooks = scratch.join("hooks");
    let empty = scratch.join("empty");
    let tmp = scratch.join("tmp");
    for dir in [&repository, &work, &hooks, &tmp] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(&empty, []).unwrap();
    fs::create_dir(work.join(".git")).unwrap();
    fs::write(
        work.join(".git/config"),
        b"[malformed config that must not be opened\n",
    )
    .unwrap();

    let fixture_git = |args: &[&str]| {
        wefton_testkit::git::command_with(git)
            .current_dir(&repository)
            .env_clear()
            .env("SystemRoot", windows)
            .env("windir", windows)
            .env("PATH", git.parent().unwrap())
            .env("HOME", &scratch)
            .env("USERPROFILE", &scratch)
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", &empty)
            .env("GIT_CONFIG_GLOBAL", &empty)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "-c",
                "user.name=S3 fixture",
                "-c",
                "user.email=s3@example.invalid",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .creation_flags(flags)
            .output()
            .unwrap()
    };
    let setup = |args: &[&str]| {
        let output = fixture_git(args);
        assert!(
            output.status.success(),
            "{:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let branch = "wefton/p1/worker";
    setup(&["init", "--template=", "--object-format=sha1", "-b", branch]);
    fs::write(repository.join("data.bin"), [0, 13, 10, 255]).unwrap();
    setup(&["add", "--", "data.bin"]);
    setup(&["commit", "-m", "fixture base"]);
    let base = setup(&["rev-parse", "HEAD"]);
    let payload = [13, 0, 255, 10, 128, 7];
    fs::write(repository.join("data.bin"), payload).unwrap();
    setup(&["add", "--", "data.bin"]);
    setup(&["commit", "-m", "nominated fixture"]);
    let tip = setup(&["rev-parse", "HEAD"]);
    let worker_admin = work.join(".git");
    for dir in ["objects", "refs"] {
        copy_fixture_tree(&repository.join(".git").join(dir), &worker_admin.join(dir));
    }
    fs::create_dir(worker_admin.join("info")).unwrap();
    for file in ["HEAD", "index"] {
        fs::copy(repository.join(".git").join(file), worker_admin.join(file)).unwrap();
    }
    fs::write(work.join("data.bin"), payload).unwrap();

    let request = CandidateRequest {
        project_id: "p1",
        agent_id: "agent_1",
        task_id: "task_1",
        report_revision: 1,
        assigned_branch: branch,
        expected_base: &base,
        nominated_tip: &tip,
    };
    fn sha1(bytes: &[u8]) -> [u8; 20] {
        ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, bytes)
            .as_ref()
            .try_into()
            .unwrap()
    }
    let clean_admin = scratch.join("clean-admin");
    fs::create_dir(&clean_admin).unwrap();
    let worker_boundary = boundary(&work);
    let admin_boundary = boundary(&clean_admin);
    let deadline = Instant::now() + Duration::from_secs(60);
    prepare_candidate_admin(
        &request,
        worker_boundary.as_ref(),
        admin_boundary.as_ref(),
        &SmallFixtureInventory,
        sha1,
        deadline,
    )
    .unwrap();
    assert!(
        !fs::read_to_string(clean_admin.join("config"))
            .unwrap()
            .contains("must not be opened")
    );

    let refused_admin = scratch.join("refused-admin");
    fs::create_dir(&refused_admin).unwrap();
    let refused_boundary = boundary(&refused_admin);
    fs::write(worker_admin.join("objects/info/alternates"), b"foreign\n").unwrap();
    assert!(
        prepare_candidate_admin(
            &request,
            worker_boundary.as_ref(),
            refused_boundary.as_ref(),
            &SmallFixtureInventory,
            sha1,
            deadline,
        )
        .is_err()
    );
    fs::remove_file(worker_admin.join("objects/info/alternates")).unwrap();
    let plan = CollectorPlan::build(
        &request,
        &CollectorPaths {
            git,
            git_dir: &clean_admin,
            work_tree: &work,
            empty_hooks: &hooks,
            empty_config: &empty,
            scratch: &scratch,
            temp: &tmp,
            system_root: windows,
            com_spec: &windows.join("System32/cmd.exe"),
            closure_path: &[git.parent().unwrap().to_owned()],
        },
    )
    .unwrap();
    let outputs = plan.commands.each_ref().map(|args| {
        let output = wefton_testkit::git::command_with(&plan.program)
            .current_dir(&scratch)
            .args(args)
            .env_clear()
            .envs(&plan.env)
            .creation_flags(flags)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    });
    assert_eq!(
        String::from_utf8_lossy(&outputs[0]).trim(),
        format!("refs/heads/{branch}")
    );
    assert_eq!(String::from_utf8_lossy(&outputs[1]).trim(), tip);
    assert!(outputs[2].is_empty());
    assert_eq!(
        String::from_utf8_lossy(&outputs[3]).trim(),
        format!("{tip} {base}")
    );
    verify_export_envelope(&request, &outputs[4]).unwrap();
    assert!(check_candidate_pack_budget(&request, &outputs[4], deadline).unwrap() > 0);
    if matches!(case, FixtureCase::Clean | FixtureCase::Dirty) {
        let _turn = super::win_sandbox_install::SessionTurn::take();
        let data = root.path().canonicalize().unwrap();
        let worker_path = work.canonicalize().unwrap();
        let scratch_path = scratch.canonicalize().unwrap();
        let closure = [git.parent().unwrap().to_owned()];
        let tag = format!(
            "wefton-git-s3-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        );
        let key = format!("Software\\{tag}");
        let home = data.join("home");
        fs::create_dir_all(&home).unwrap();
        let setup = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .args(["sandbox", "setup", "--registry-key", &key, "--data-dir"])
            .arg(&data)
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", home.join("AppData").join("Local"))
            .output()
            .unwrap();
        assert!(setup.status.success(), "sandbox setup: {setup:?}");
        let preserved = root.keep();
        let outcome: Result<(), WeftonError> = (|| {
            let mut owner = GitCollectorJob::acquire(&data, &worker_path, &scratch_path, &[],std::time::Instant::now()+std::time::Duration::from_secs(60))
            .inspect_err(|error| {
                let ancestor_failure = data
                    .ancestors()
                    .enumerate()
                    .find_map(|(depth, path)| capture_identity(path).err().map(|e| (depth, e)));
                eprintln!(
                    "GIT-DIAGNOSTIC grant_refusal={error:?} ancestor_failure_from_data_root={ancestor_failure:?}"
                );
            })?;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let paths = CollectorPaths {
                    git,
                    git_dir: &scratch_path.join("clean-admin"),
                    work_tree: &worker_path,
                    empty_hooks: &scratch_path.join("hooks"),
                    empty_config: &scratch_path.join("empty"),
                    scratch: &scratch_path,
                    temp: &scratch_path.join("tmp"),
                    system_root: windows,
                    com_spec: &windows.join("System32/cmd.exe"),
                    closure_path: &closure,
                };
                let bound = Instant::now() + Duration::from_secs(60);
                let mut capture = |step| {
                    capture_candidate_step_with_diagnostic(
                        &request,
                        &paths,
                        &mut owner,
                        step,
                        bound,
                        |stderr| {
                            println!(
                                "GIT-DIAGNOSTIC restricted {step:?} stderr={:?}",
                                appcontainer::redact_fixture_paths(stderr, &data, git, windows)
                            );
                        },
                    )
                };
                for (step, expected) in [
                    (CollectorStep::Branch, &outputs[0]),
                    (CollectorStep::Tip, &outputs[1]),
                    (CollectorStep::Clean, &outputs[2]),
                    (CollectorStep::Parent, &outputs[3]),
                ] {
                    assert_eq!(&capture(step)?, expected);
                }
                if case == FixtureCase::Dirty {
                    fs::write(work.join("data.bin"), [0, 0, 0, 0]).unwrap();
                    let dirty = capture(CollectorStep::Clean)?;
                    assert!(dirty.ends_with(&[0]));
                    assert!(require_clean_candidate_status(&dirty).is_err());
                    println!("GIT-DIAGNOSTIC dirty_status_bytes={}", dirty.len());
                } else {
                    let bundle = capture(CollectorStep::Bundle)?;
                    assert!(bundle.contains(&0));
                    assert!(check_candidate_pack_budget(&request, &bundle, bound)? > 0);
                    println!("GIT-DIAGNOSTIC restricted_capture_bytes={}", bundle.len());
                }
                Ok::<_, WeftonError>(())
            }));
            owner.close(Instant::now() + Duration::from_secs(60))?;
            wefton_isolation_backends::win_rt_acl::ops::revoke_all(
                &data,
                std::slice::from_ref(&key),
            )?;
            fs::remove_dir_all(&preserved).unwrap();
            println!("GIT-DIAGNOSTIC restricted_owned_job_cleanup=confirmed");
            match result {
                Ok(result) => {
                    result.unwrap_or_else(|error| {
                        panic!("collector command refused after confirmed teardown ({error:?})")
                    });
                    Ok(())
                }
                Err(payload) => std::panic::resume_unwind(payload),
            }
        })();
        if let Err(error) = outcome {
            let removed = fs::remove_dir_all(&preserved);
            panic!("collector refused ({error:?}); fixture removal {removed:?}");
        }
        return;
    }
    let mut host_env = plan.env.clone();
    for key in ["GIT_CEILING_DIRECTORIES", "GIT_DIR", "GIT_WORK_TREE"] {
        host_env.remove(key);
    }
    let isolated_clone = root.path().join("isolated-clone");
    fs::create_dir(&isolated_clone).unwrap();
    let clone = wefton_projects::worktree_alloc::win_private_writer::PrivateWriterPlan::build(
        &wefton_projects::worktree_alloc::win_private_writer::PrivateWriterPaths {
            source_git_dir: &repository.join(".git"),
            destination: &isolated_clone,
            empty_hooks: &hooks,
            empty_config: &empty,
        },
        branch,
        &base,
        None,
    )
    .unwrap();
    let clone_output = clone
        .commands
        .iter()
        .map(|args| {
            let output = wefton_testkit::git::command_with(git)
                .current_dir(&clone.cwd)
                .env_clear()
                .envs(&host_env)
                .args(args)
                .creation_flags(flags)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "private plan Git: {:?}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(clone_output[3], format!("refs/heads/{branch}"));
    assert_eq!(clone_output[4], base);
    assert_eq!(
        fs::read(isolated_clone.join("data.bin")).unwrap(),
        [0, 13, 10, 255]
    );
    assert!(!isolated_clone.join(".git/objects/info/alternates").exists());
    let clone_config = fs::read_to_string(isolated_clone.join(".git/config")).unwrap();
    assert!(!clone_config.contains("[remote "));
    assert_eq!(setup(&["rev-parse", "HEAD"]), tip);
    println!("GIT-DIAGNOSTIC independent_owned_fetch_plan pinned_base={base}");

    let verified_repo = scratch.join("verified");
    let staging_arg = format!("--git-dir={}", verified_repo.display());
    setup(&[
        &staging_arg,
        "init",
        "--bare",
        "--template=",
        "--object-format=sha1",
    ]);
    let seed = format!("{base}:refs/wefton/fixture-base");
    setup(&[
        &staging_arg,
        "-c",
        "protocol.file.allow=always",
        "fetch",
        "--no-tags",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
        "--",
        repository.to_str().unwrap(),
        &seed,
    ]);
    assert!(
        !fixture_git(&[&staging_arg, "cat-file", "-e", &tip])
            .status
            .success()
    );
    let (pack, decoded) = candidate_pack_for_import(&request, &outputs[4], deadline).unwrap();
    let import_plan = StrictImportPlan::build(&request, &verified_repo, &hooks).unwrap();
    let import = |pack: &[u8]| {
        let mut child = wefton_testkit::git::command_with(git)
            .current_dir(&scratch)
            .env_clear()
            .envs(&host_env)
            .args(import_plan.import_argv())
            .creation_flags(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(pack).unwrap();
        child.wait_with_output().unwrap()
    };
    let mut corrupt = pack.to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(!import(&corrupt).status.success());
    assert!(
        !fixture_git(&[&staging_arg, "cat-file", "-e", &tip])
            .status
            .success()
    );
    if case == FixtureCase::Untrusted {
        corrupt.truncate(corrupt.len() - 20);
        assert!(!import(&corrupt).status.success());
        return;
    }
    let checked = import(pack);
    assert!(
        checked.status.success(),
        "strict import: {:?}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let read_import = |args: Vec<std::ffi::OsString>| {
        let result = wefton_testkit::git::command_with(git)
            .args(args)
            .current_dir(&scratch)
            .env_clear()
            .envs(&host_env)
            .creation_flags(flags)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{:?}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let mut imported = import_plan
        .verify_outputs(
            &read_import(import_plan.parents_argv()),
            &read_import(import_plan.tree_argv()),
        )
        .unwrap();
    println!("GIT-DIAGNOSTIC strict_pack_decoded_bytes={decoded} rejected_corrupt_trailer=yes");

    let identity = wefton_host_state::fs_identity::checked_path(&repository, false)
        .unwrap()
        .identity()
        .unwrap();
    imported.parents = vec![tip.clone()];
    assert!(CandidateSeal::prepare(&request, &identity, &identity, &imported).is_err());
    imported.parents = vec![base.clone()];
    let seal = CandidateSeal::prepare(&request, &identity, &identity, &imported).unwrap();
    let candidate_commit = format!("{}^{{commit}}", seal.reference());
    assert!(
        !fixture_git(&["rev-parse", "--verify", &candidate_commit])
            .status
            .success()
    );
    let absence = fixture_git(&seal.existence_probe()).status.code().unwrap();
    let argv = seal.argv(&identity, absence).unwrap();
    setup(&argv);
    assert!(
        !fixture_git(&argv).status.success(),
        "a second CAS must not replace an existing ref"
    );
    assert_eq!(setup(&["rev-parse", "--verify", &candidate_commit]), tip);
    assert_eq!(setup(&["rev-parse", "HEAD"]), tip);
    let next = CandidateRequest {
        report_revision: 2,
        ..request
    };
    let next = CandidateSeal::prepare(&next, &identity, &identity, &imported).unwrap();
    let dangling_target = "refs/heads/should-stay-absent";
    setup(&["symbolic-ref", next.reference(), dangling_target]);
    let dangling = fixture_git(&next.existence_probe()).status.code().unwrap();
    assert_eq!(
        dangling, 0,
        "raw ref lookup must detect a dangling symbolic ref"
    );
    assert!(next.argv(&identity, dangling).is_err());
    assert_eq!(
        setup(&["symbolic-ref", "--quiet", next.reference()]),
        dangling_target
    );
    assert!(
        !fixture_git(&["rev-parse", "--verify", dangling_target])
            .status
            .success()
    );

    assert!(outputs[4].contains(&0));
    println!(
        "GIT-DIAGNOSTIC binary_stdout_bytes={} exact_fixture_tip={tip}",
        outputs[4].len()
    );
}

#[cfg(windows)]
#[path = "winlift_git/appcontainer.rs"]
mod appcontainer;

#[cfg(windows)]
#[test]
fn restricted_commit() {
    appcontainer::run_writer_spike();
}

#[cfg(windows)]
#[test]
fn private_clone() {
    use std::{fs, path::Path, sync::Arc};
    use wefton_host_state::fs_boundary::host_filesystem_adapter;
    use wefton_process::{tree_supervision::native_tree_supervisor, worktree_git::GitRunAdapter};
    use wefton_projects::worktree_alloc::{
        WriterWorktreeRequest, ensure_writer_worktree, undo_writer_worktree, writer_worktree_alloc,
    };

    collector_plan_uses_only_fixed_argv_and_environment();
    let (git, _windows, _) = vm_git();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    let run = |dir: &Path, args: &[&str]| {
        let out = wefton_testkit::git::command_with(&git)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&repo, &["init", "--template=", "--object-format=sha1"]);
    fs::write(repo.join("proof"), b"private writer").unwrap();
    run(&repo, &["add", "proof"]);
    run(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "base",
        ],
    );
    let base = run(&repo, &["rev-parse", "HEAD"]);
    let target = root.join("writer");
    let mut env: wefton_contracts::child_env::ChildEnvironment = std::env::vars().collect();
    env.retain(|name, _| !name.eq_ignore_ascii_case("PATH"));
    env.insert(
        "PATH".into(),
        git.parent()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_start_matches(r"\?")
            .into(),
    );
    let alloc = writer_worktree_alloc(
        Arc::new(native_tree_supervisor(false)),
        Arc::new(host_filesystem_adapter(&root).unwrap()),
        env,
        "win32",
        Arc::new(GitRunAdapter),
    );
    let record = ensure_writer_worktree(
        &alloc,
        &WriterWorktreeRequest {
            repo: Some(repo.to_str().unwrap().into()),
            worktree: target.to_str().unwrap().into(),
            name: Some("fixture".into()),
            project_id: "project".into(),
            verified_git_folder: None,
        },
    )
    .unwrap();
    let branch = record.branch.as_deref().unwrap();
    assert!(target.join(".git").is_dir());
    assert!(!target.join(".git/objects/info/alternates").exists());
    assert_eq!(run(&target, &["rev-parse", "HEAD"]), base);
    assert_eq!(run(&target, &["branch", "--show-current"]), branch);
    assert!(run(&repo, &["branch", "--list", branch]).is_empty());
    assert!(!repo.join(".git/worktrees").exists());
    undo_writer_worktree(&alloc, repo.to_str().unwrap(), &record).unwrap();
    assert!(!target.exists());
    assert_eq!(run(&repo, &["rev-parse", "HEAD"]), base);
}
