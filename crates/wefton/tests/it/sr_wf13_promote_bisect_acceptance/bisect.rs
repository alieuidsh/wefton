#[cfg(target_os = "linux")]
mod bisect {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn configure(f: &Fixture, executable: &Path) {
        let config = json!({"kind":"container", "runtime":"bubblewrap", "executable":executable,
            "image":"wefton/agent:1", "network":"none"});
        fs::write(f.data.join("sandbox.json"), config.to_string()).unwrap();
        fs::create_dir_all(f.data.join("sandbox")).unwrap();
        fs::write(
            f.data.join("sandbox/authority.json"),
            json!({"backend":"bwrap", "binary":executable}).to_string(),
        )
        .unwrap();
        store(&f.data)
            .update("projects", &f.project_id, None, &mut |row| {
                row.fields.extend(fields(json!({"policy": {
                    "required_checks": ["batch"],
                    "sandbox_checks": {"batch": {"argv": ["sh", "gate.sh"], "wall_s": 20}},
                    "limits": {"runner": {"auto_start": false}}
                }})));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }

    fn stack(f: &Fixture, script: &str, n: usize) -> (String, Vec<String>) {
        fs::write(f.repo.join("gate.sh"), script).unwrap();
        let base = f.commit("gate");
        let members = (1..=n)
            .map(|i| {
                fs::write(f.repo.join(format!("marker-{i}")), format!("member {i}")).unwrap();
                f.commit(&format!("member {i}"))
            })
            .collect::<Vec<_>>();
        f.git(&["update-ref", INTEGRATION, members.last().unwrap()]);
        (base, members)
    }

    fn run(f: &Fixture, base: &str, members: &[String]) -> Output {
        f.command(
            "bisect",
            &[
                "--base",
                base,
                "--members",
                &members.join(","),
                "--integration-ref",
                INTEGRATION,
            ],
            HUMAN,
        )
        .output()
        .unwrap()
    }

    fn notice(f: &Fixture, reason: &str, dropped: &str, runs: u64, en: &str, zh: &str) {
        let rows = f.project.list("messages", &|_| true).unwrap();
        let [row] = rows.as_slice() else {
            panic!("expected exactly one leader notice")
        };
        assert_eq!(row.fields["to"], JsonValue::String(LEADER.into()));
        let body = serde_json::from_str::<Value>(&wefton_storage::st_audit_log::canonical_json(
            &row.fields["body"],
        ))
        .unwrap();
        assert_eq!(body["kind"], "batch_bisect");
        assert_eq!(body["reason"], reason);
        assert_eq!(body["dropped"], dropped);
        assert_eq!(body["gate_runs"], runs);
        let text = body["text"].as_str().unwrap();
        assert!(text.contains(en) && text.contains(zh), "{text}");
    }

    fn hold(f: &Fixture, output: &Output, refs: &str, reason: &str, runs: u64, en: &str, zh: &str) {
        expect(output, false, reason, en, zh);
        assert!(transcript(output).contains(&format!("gate_runs={runs}")));
        notice(f, reason, "none", runs, en, zh);
        assert_eq!(f.refs(), refs);
        f.main_is(&f.base);
    }

    #[test]
    fn real_iso_gittrust_bisect_runs_nothing_an_agent_left_in_the_persons_repository() {
        if skip_unmapped_root() {
            return;
        }
        let f = Fixture::new();
        configure(&f, Path::new("/usr/bin/bwrap"));
        let (base, members) = stack(&f, "test ! -f marker-2\n", 2);
        f.git(&["switch", "main"]);
        f.git(&["switch", "--detach", &base]);
        let outside = tempfile::tempdir().unwrap();
        let marker = plant_as_an_agent(&f.repo, outside.path());
        let out = run(&f, &base, &members);
        assert!(!marker.exists(), "ran on the host: {}", transcript(&out));
        expect(
            &out,
            true,
            "dropped",
            "Dropped the failing member",
            "已移除失敗成員",
        );
    }

    #[test]
    fn real_iso_n7_drops_only_member_five() {
        if skip_unmapped_root() {
            return;
        }
        let f = Fixture::new();
        configure(&f, Path::new("/usr/bin/bwrap"));
        let (base, members) = stack(&f, "test ! -f marker-5\n", 8);
        let out = run(&f, &base, &members);
        expect(
            &out,
            true,
            "dropped",
            "Dropped the failing member",
            "已移除失敗成員",
        );
        assert!(transcript(&out).contains("gate_runs=7"));
        notice(
            &f,
            "dropped",
            &members[4],
            7,
            "Dropped the failing member",
            "已移除失敗成員",
        );
        let tip = f.git(&["rev-parse", INTEGRATION]);
        f.git(&["merge-base", "--is-ancestor", &base, &tip]);
        let files = f.git(&["ls-tree", "--name-only", &tip]);
        for i in 1..=8 {
            assert_eq!(
                files.lines().any(|name| name == format!("marker-{i}")),
                i != 5
            );
        }
        f.git(&["switch", "--detach", &tip]);
        assert!(
            Command::new("sh")
                .arg("gate.sh")
                .current_dir(&f.repo)
                .status()
                .unwrap()
                .success()
        );
        f.main_is(&f.base);
    }

    /// A batch whose members hold merges: the failing one goes, the member
    /// with the merge stays, and nothing of the dropped work stays behind.
    #[test]
    fn real_iso_drops_a_member_beside_a_merge() {
        if skip_unmapped_root() {
            return;
        }
        for (bad, runs) in [("marker-1", 5), ("side", 6)] {
            let f = Fixture::new();
            configure(&f, Path::new("/usr/bin/bwrap"));
            let (base, mut members) = stack(&f, &format!("test ! -f {bad}\n"), 1);
            // The approved work left main before the first member was stacked.
            f.git(&["switch", "--detach", &base]);
            fs::write(f.repo.join("side"), "approved").unwrap();
            let side = f.commit("side");
            f.git(&["switch", "--detach", &members[0]]);
            f.git(&["merge", "--no-ff", "-m", "side", &side]);
            members.push(f.git(&["rev-parse", "HEAD"]));
            fs::write(f.repo.join("marker-3"), "member 3").unwrap();
            members.push(f.commit("member 3"));
            f.git(&["update-ref", INTEGRATION, &members[2]]);
            let out = run(&f, &base, &members);
            expect(
                &out,
                true,
                "dropped",
                "Dropped the failing member",
                "已移除失敗成員",
            );
            assert!(
                transcript(&out).contains(&format!("gate_runs={runs}")),
                "{}",
                transcript(&out)
            );
            let tip = f.git(&["rev-parse", INTEGRATION]);
            let files = f.git(&["ls-tree", "--name-only", &tip]);
            for file in ["marker-1", "side", "marker-3"] {
                assert_eq!(
                    files.lines().any(|name| name == file),
                    file != bad,
                    "{files}"
                );
            }
            let history = f.git(&["log", "--format=%H", &tip]);
            let dropped = if bad == "side" { &side } else { &members[0] };
            assert!(!history.contains(dropped.as_str()), "{history}");
            f.main_is(&f.base);
        }
    }

    #[test]
    fn real_iso_n8_holds_two_independent_failures() {
        if skip_unmapped_root() {
            return;
        }
        let f = Fixture::new();
        configure(&f, Path::new("/usr/bin/bwrap"));
        let (base, members) = stack(&f, "test ! -f marker-3 && test ! -f marker-6\n", 8);
        let refs = f.refs();
        hold(
            &f,
            &run(&f, &base, &members),
            &refs,
            "bisect_unresolved",
            7,
            "Rebuilt batch failed",
            "重建批次未通過檢查",
        );
    }

    #[test]
    fn real_iso_n9_holds_a_flaky_confirmation() {
        if skip_unmapped_root() {
            return;
        }
        let f = Fixture::new();
        let wrapper = f.data.join("fixture-bwrap");
        fs::write(&wrapper, r#"#!/bin/sh
previous=
source=
for arg do
    if [ "$arg" = /work ] && [ -n "$previous" ] && [ -f "$previous/marker-4" ] && [ ! -f "$previous/marker-5" ]; then
        source=$previous
    fi
    previous=$arg
done
if [ -n "$source" ]; then
    if [ -f "$0.seen" ]; then
        for arg do
            shift
            set -- "$@" "$arg"
            if [ "$arg" = --clearenv ]; then
                set -- "$@" --setenv FIXTURE_REPEAT 1
            fi
        done
        exec /usr/bin/bwrap "$@"
    fi
    : > "$0.seen"
fi
exec /usr/bin/bwrap "$@"
"#).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        configure(&f, &wrapper);
        let (base, members) = stack(
            &f,
            "test ! -f marker-4 || test \"$FIXTURE_REPEAT\" = 1\n",
            8,
        );
        let refs = f.refs();
        hold(
            &f,
            &run(&f, &base, &members),
            &refs,
            "bisect_nonmonotonic",
            6,
            "Confirmation passed",
            "確認檢查意外通過",
        );
    }

    #[test]
    fn real_iso_n10_base_failure_runs_once() {
        if skip_unmapped_root() {
            return;
        }
        let f = Fixture::new();
        configure(&f, Path::new("/usr/bin/bwrap"));
        let (base, members) = stack(&f, "exit 1\n", 1);
        let refs = f.refs();
        hold(
            &f,
            &run(&f, &base, &members),
            &refs,
            "bisect_base_failing",
            1,
            "Base failed",
            "基準提交未通過檢查",
        );
    }

    #[test]
    fn n10_invalid_stack_runs_nothing() {
        let f = Fixture::seeded(None);
        let (base, members) = stack(&f, "exit 0\n", 3);
        let refs = f.refs();
        let out = run(&f, &base, &members[1..]);
        expect(
            &out,
            false,
            "bisect_stack_invalid",
            "Invalid batch stack",
            "批次提交鏈無效",
        );
        assert!(transcript(&out).contains("gate_runs=0"));
        assert!(f.project.list("messages", &|_| true).unwrap().is_empty());
        assert_eq!(f.refs(), refs);
        f.main_is(&f.base);
    }

    #[test]
    fn real_iso_passing_batch_is_unchanged() {
        if skip_unmapped_root() {
            return;
        }
        let f = Fixture::new();
        configure(&f, Path::new("/usr/bin/bwrap"));
        let (base, members) = stack(&f, "exit 0\n", 1);
        let refs = f.refs();
        let out = run(&f, &base, &members);
        expect(&out, true, "gate_passed", "Batch passed", "批次已通過檢查");
        assert!(transcript(&out).contains("gate_runs=2"));
        notice(
            &f,
            "gate_passed",
            "none",
            2,
            "Batch passed",
            "批次已通過檢查",
        );
        assert_eq!(f.refs(), refs);
        f.main_is(&f.base);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn promote_imports_only_the_current_pass_from_the_assigned_private_branch() {
    let f = Fixture::seeded(None);
    let path = f.data.join("worktrees").join(&f.project_id).join("worker");
    let _ = fs::remove_dir_all(&path);
    let branch =
        wefton_projects::worktree_alloc::branch_name_for(Some("worker"), &f.project_id).unwrap();
    let name = format!("refs/heads/{branch}");
    f.git(&[
        "clone",
        "--no-local",
        f.repo.to_str().unwrap(),
        path.to_str().unwrap(),
    ]);
    let worker_git = |args: &[&str]| {
        let out = wefton_testkit::git::command()
            .current_dir(&path)
            .args([
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", transcript(&out));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    worker_git(&["checkout", "-b", &branch]);
    fs::write(path.join("answer"), "42").unwrap();
    worker_git(&["add", "answer"]);
    worker_git(&["commit", "-m", "answer"]);
    let tip = worker_git(&["rev-parse", "HEAD"]);
    f.project
        .update("agents", WORKER, None, &mut |row| {
            row.fields
                .extend(fields(json!({"worktree": path, "base": f.base})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    f.approve(TASK, None);
    f.project
        .update("tasks", TASK, None, &mut |row| {
            row.fields.extend(fields(json!({"tip": tip})));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let promote = || {
        f.promote(TASK, &name, &f.base, "human:operator")
            .output()
            .unwrap()
    };
    assert!(transcript(&promote()).contains("promote_review_mismatch"));
    f.approve(TASK, Some(&tip));
    worker_git(&["commit", "--allow-empty", "-m", "unreviewed"]);
    assert!(transcript(&promote()).contains("promote_review_mismatch"));
    assert_eq!(f.git(&["rev-parse", MAIN]), f.base);
    worker_git(&["reset", "--soft", &tip]);
    let output = promote();
    assert!(
        !output.status.success() && transcript(&output).contains("promote_review_mismatch"),
        "{}",
        transcript(&output)
    );
    assert_eq!(f.git(&["rev-parse", MAIN]), f.base);
}
