use super::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};

// Each request waits for the previous response. Reuse processes across
// history steps, never proposal IDs, ref snapshots or promotion results.
pub(super) struct HistoryStream {
    child: std::process::Child,
    lines: std::sync::mpsc::Receiver<String>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl HistoryStream {
    fn new(repo: &Path, args: &[&str]) -> Self {
        Self::spawn(git_command(repo).args(args))
    }

    fn spawn(command: &mut Command) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.stdout.take().unwrap();
        let (send, lines) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            reader: Some(reader),
        }
    }

    fn next(&self) -> String {
        self.lines
            .recv_timeout(Duration::from_secs(60))
            .expect("history command response")
    }

    pub(super) fn finish(mut self) {
        assert!(self.child.wait().unwrap().success());
    }

    pub(super) fn promotions(data: &Path) -> Self {
        Self::spawn(
            Fixture::installed()
                .args(["mcp", "--data-dir"])
                .arg(data)
                .env_remove("WEFTON_MCP_MAX_CALLS"),
        )
    }

    pub(super) fn dispatch(&mut self, step: usize, command: &Command) -> (bool, String) {
        let mut argv = command.get_args().map(|arg| arg.to_str().unwrap());
        let name = argv.next().unwrap();
        assert_eq!(name, "review");
        let request = json!({
            "jsonrpc": "2.0", "method": "tools/call", "id": step,
            "params": {"name": name, "arguments": {"args": argv.collect::<Vec<_>>()}},
        });
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let reply: Value = serde_json::from_str(&self.next()).unwrap();
        assert_eq!(reply["id"], step, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        let result = &reply["result"];
        let success = !result["isError"].as_bool().expect("command exit status");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("command output");
        (success, text.to_owned())
    }

    pub(super) fn proposals(repo: &Path) -> Self {
        Self::new(
            repo,
            &[
                "-c",
                "fastimport.unpackLimit=0",
                "fast-import",
                "--quiet",
                "--date-format=now",
                "--force",
            ],
        )
    }

    pub(super) fn proposal(&mut self, parent: &str, branch: &str, label: &str) -> String {
        assert!(matches!(branch, INTEGRATION | SECOND));
        writeln!(self.child.stdin.as_mut().unwrap(),
            "commit {branch}\nmark :1\ncommitter fixture <fixture@example.invalid> now\ndata {}\n{label}\nfrom {parent}\n\nget-mark :1\ncheckpoint\nprogress ready",
            label.len()).unwrap();
        let oid = self.next();
        assert_eq!(self.next(), "progress ready");
        oid
    }

    pub(super) fn observer(repo: &Path) -> Self {
        Self::new(
            repo,
            &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
        )
    }

    fn query(&mut self, name: &str) -> String {
        writeln!(self.child.stdin.as_mut().unwrap(), "{name}").unwrap();
        self.next()
    }

    pub(super) fn check_tips(
        &mut self,
        repo: &Path,
        main: &str,
        integration: &str,
        second: Option<&str>,
        previous: Option<&str>,
    ) -> BTreeMap<String, String> {
        // These fresh fixtures have only loose, direct refs. Enumerate the
        // entire namespace on every snapshot, including any unexpected refs.
        let dir = repo.join(".git");
        for name in ["packed-refs", "reftable"] {
            assert!(!dir.join(name).try_exists().unwrap(), "unexpected {name}");
        }
        let mut refs = BTreeMap::new();
        collect_refs(&dir, "refs", &mut refs);
        assert_eq!(refs.len(), 2 + usize::from(second.is_some()), "{refs:?}");
        for (name, oid) in [(MAIN, main), (INTEGRATION, integration)]
            .into_iter()
            .chain(second.map(|oid| (SECOND, oid)))
        {
            assert_eq!(refs[name], format!("{oid}\n"));
            assert_eq!(self.query(name), format!("{oid} commit"));
        }
        if let Some(old) = previous {
            assert_eq!(self.query(&format!("{MAIN}^1")), format!("{old} commit"));
            assert_eq!(
                self.query(&format!("{MAIN}^2")),
                format!("{MAIN}^2 missing")
            );
        }
        refs
    }
}

fn collect_refs(dir: &Path, prefix: &str, refs: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(dir.join(prefix)).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{prefix}/{}", entry.file_name().into_string().unwrap());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            collect_refs(dir, &name, refs);
        } else {
            assert!(kind.is_file());
            refs.insert(name, fs::read_to_string(entry.path()).unwrap());
        }
    }
}

impl Drop for HistoryStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.reader.take().unwrap().join().unwrap();
    }
}

// Only copy a quiescent Git fixture. Each race gets private objects, refs,
// reflogs and locks, with no alternates or linked worktrees.
fn copy_repo(source: &Path, dest: &Path) {
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir(&target).unwrap();
            copy_repo(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

impl Fixture {
    pub(super) fn seeded(template: Option<&Self>) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("wf13 測試 ")
            .tempdir()
            .unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = dir.path().to_path_buf();
        let data = root.join("data");
        let repo = root.join("repo");
        fs::create_dir_all(data.join("locks")).unwrap();
        fs::create_dir_all(data.join("budget")).unwrap();
        fs::create_dir(&repo).unwrap();
        let roots = data.join("sandbox/approved-roots.json");
        fs::create_dir_all(data.join("sandbox")).unwrap();
        fs::write(
            &roots,
            serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&roots, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();

        let base = if let Some(template) = template {
            copy_repo(&template.repo, &repo);
            template.base.clone()
        } else {
            let base = init_repo(&repo);
            git_in(&repo, &["switch", "--detach", &base]);
            base
        };
        let project_id = real_project_id();
        let project_path = data.join("projects").join(&project_id);
        fs::create_dir_all(project_path.join("locks")).unwrap();
        insert(
            &store(&data),
            "projects",
            &project_id,
            json!({
                "name": "WF-13 fixture", "openedBy": HUMAN, "repo": repo,
                // No background runner: the review children queue work,
                // which must not start a detached runner that outlives the
                // test's temp dir.
                "policy": {"limits": {"runner": {"auto_start": false}}},
                "policyRevision": 1, "messageSeq": 0,
                "createdAt": "2025-01-01T00:00:00.000Z"
            }),
        );
        Self::assemble(dir, data, repo, base, project_id)
    }

    // These proposals change only history. Keep HEAD detached and the index
    // untouched while constructing each sibling or descendant commit.
    pub(super) fn proposal(&self, parent: &str, branch: &str, label: &str) -> String {
        let tree = format!("{parent}^{{tree}}");
        let commit = self.git(&["commit-tree", &tree, "-p", parent, "-m", label]);
        self.git(&["update-ref", branch, &commit]);
        commit
    }

    pub(super) fn race(&self, old: &str, one: &str, two: &str) -> String {
        let launch = |task, branch| {
            self.promote(task, branch, old, "human:operator")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let a = launch(TASK, INTEGRATION);
        let b = launch(TASK_TWO, SECOND);
        let a = a.wait_with_output().unwrap();
        let b = b.wait_with_output().unwrap();
        assert_ne!(
            a.status.success(),
            b.status.success(),
            "{}\n{}",
            transcript(&a),
            transcript(&b)
        );
        let (win, lose, oid) = if a.status.success() {
            (a, b, one)
        } else {
            (b, a, two)
        };
        expect(
            &win,
            true,
            "promote_succeeded",
            "Promoted main",
            "已推進主分支",
        );
        expect(
            &lose,
            false,
            "promote_main_moved",
            "Main changed",
            "主分支已變動",
        );
        oid.into()
    }
}

#[cfg(target_os = "linux")]
#[test]
fn promotion_overlaps_independent_git_reads() {
    use std::sync::{Condvar, Mutex};
    use wefton_execution_ports::process::{GitRunOutput, GitRunPort};

    // Hold each read at the port until its peers arrive. This checks the
    // dependency graph without imposing a wall-clock budget on Git itself.
    #[derive(Default)]
    struct Reads {
        started: Mutex<Vec<String>>,
        changed: Condvar,
    }
    impl GitRunPort for Reads {
        fn run_git(
            &self,
            cwd: &Path,
            args: &[String],
            env: &wefton_contracts::child_env::ChildEnvironment,
            input: Option<&[u8]>,
            repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<GitRunOutput, wefton_foundation::core_error::WeftonError> {
            assert_ne!(args, ["rev-parse", "--show-prefix"], "redundant root query");
            let group = [
                "rev-parse",
                "check-ref-format",
                "for-each-ref",
                "worktree",
                "merge-base",
            ];
            if group.contains(&args[0].as_str()) {
                let mut started = self.started.lock().unwrap();
                started.push(args[0].clone());
                self.changed.notify_all();
                let (started, timeout) = self
                    .changed
                    .wait_timeout_while(started, Duration::from_secs(5), |calls| {
                        group
                            .iter()
                            .any(|name| !calls.iter().any(|call| call == name))
                    })
                    .unwrap();
                assert!(!timeout.timed_out(), "serialized Git reads: {started:?}");
            }
            wefton_process::worktree_git::GitRunAdapter.run_git(cwd, args, env, input, repo)
        }
    }

    let f = Fixture::seeded(None);
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: f.data.clone(),
        data_source: "flag".into(),
        actor: Some(HUMAN.into()),
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let mut main = f.base.clone();
    for layout in ["detached", "attached"] {
        if layout == "attached" {
            f.git(&["switch", "-c", "side"]);
        }
        let tip = f.proposal(&main, INTEGRATION, layout);
        f.approve(TASK, Some(&tip));
        // Every promote goes through the batch path: pass the live version.
        let version = f
            .project
            .get(
                "integration-batches",
                INTEGRATION.rsplit('/').next().unwrap(),
            )
            .unwrap()
            .map_or(0, |r| r.version)
            .to_string();
        let args = [
            "review",
            "promote",
            "--project",
            &f.project_id,
            "--task",
            TASK,
            "--integration-ref",
            INTEGRATION,
            "--version",
            &version,
            "--expect-main",
            &main,
        ]
        .map(str::to_owned);
        let reads = Reads::default();
        wefton::n01_commands::review_with_git(&args, &context, &mut Vec::new(), Some(&reads))
            .unwrap();
        f.main_is(&tip);
        main = tip;
    }
}
