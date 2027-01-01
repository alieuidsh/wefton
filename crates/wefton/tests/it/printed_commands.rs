//! Every command line wefton prints must run.
//!
//! The help of every route, the refusals, the notices, the skills, the
//! README files and the docs all print `wefton ...` command lines. This
//! test collects them from the sources that print them, fills every
//! `<value>` with a real one from a made-up project, and runs each line:
//! the command must be known, its flags must be known, and nothing may be
//! missing. Any other outcome (a refusal with a reason, a conflict, a
//! missing repo) is the product answering, and passes. A new wrong text
//! turns this test red: an unknown placeholder fails the fill, and a wrong
//! command fails the parse check.
//!
//! Commands that cannot run in a test stand in [`SKIP`] with the reason.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use wefton_testkit::ForceTempDir;

/// A command containing one of these markers cannot run in a test.
const SKIP: &[(&str, &str)] = &[
    ("wefton uninstall", "removes the install"),
    (
        "wefton runner start",
        "blocks; the `--once` form is covered",
    ),
    ("wefton desktop start", "needs a display server"),
    ("wefton mcp", "speaks MCP on stdio"),
    ("wefton session run", "starts a live turn"),
    ("wefton task ask", "only an agent inside its turn runs it"),
    (
        "wefton login revoke codex",
        "revokes the vendor approval; the golden pins the refusal",
    ),
    ("--daemon", "leaves a background process"),
    (
        "wefton setup fetch --runtime",
        "downloads a vendor CLI over the network; the `--check` form runs",
    ),
    (
        "wefton home open",
        "names no actor; the reader opens as themselves",
    ),
];

/// Windows-only routes: the Linux build does not route the group at all,
/// and its own help never lists them. They run on Windows.
#[cfg(not(windows))]
fn skip_platform(command: &str) -> bool {
    command == "wefton sandbox"
        || command.starts_with("wefton sandbox ")
        || command == "wefton doctor --fix"
}

#[cfg(windows)]
fn skip_platform(_command: &str) -> bool {
    false
}

/// Output text that proves the command line itself is wrong. A bare route
/// (`wefton status`) only proves it names a known command: the product
/// answering "missing input" is correct there, because the printed line
/// never carried the value. A full line with flags must also carry every
/// value: "missing" answers mean the printed line is incomplete.
const UNKNOWN_RED: &[&str] = &[
    "unknown command",
    "unknown subcommand",
    "unknown option",
    "unknown setup option",
    "unknown setup flag",
    "unknown setup fetch flag",
    "unknown setup operation",
    "unknown option for ",
    "unknown flag",
    "unknown argument",
    "unknown mcp argument",
    "unknown skill subcommand",
    "unknown leader subcommand",
    "unknown library command",
    "takes no arguments",
    "needs a verb",
    "needs an action",
    "expected a review operation",
    "error: usage:",
];
const MISSING_RED: &[&str] = &[
    "unknown or missing",
    "missing input",
    "missing required",
    "requires --",
];

fn sources() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|parent| parent.parent())
        .expect("workspace root")
        .to_path_buf();
    let mut out = vec![
        root.join("assets/skills/wefton/SKILL.md"),
        root.join("assets/skills/wefton-leader/SKILL.md"),
        root.join("assets/skills/wefton-handover/SKILL.md"),
        root.join("assets/skills/wefton-dispatch/SKILL.md"),
        root.join("README.md"),
        root.join("README.zh-TW.md"),
        root.join("INSTALL_FOR_AGENTS.md"),
        root.join("SECURITY.md"),
        root.join("crates/cli/src/help_detail.rs"),
    ];
    let mut dirs = vec![root.join("docs")];
    let mut entries = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            entries += 1;
            assert!(entries <= 10_000, "too many entries under docs");
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "md") {
                out.push(entry.path());
            }
        }
    }
    let locale_text = root.join("assets/locales/text");
    if let Ok(entries) = std::fs::read_dir(&locale_text) {
        let mut names: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        names.sort();
        out.extend(
            names
                .into_iter()
                .filter(|path| path.extension().is_some_and(|ext| ext == "json")),
        );
    }
    let recovery = root.join("assets/locales/recovery.json");
    if recovery.is_file() {
        out.push(recovery);
    }
    let crates = root.join("crates");
    collect_rs_sources(&crates, &mut out);
    out.sort();
    out.dedup();
    out
}

fn collect_rs_sources(dir: &PathBuf, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if name == "tests" || name == "benches" || name == "examples" {
                continue;
            }
            collect_rs_sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !name.ends_with("_tests.rs")
            && name != "tests.rs"
            && path.components().any(|c| c.as_os_str() == "src")
        {
            out.push(path);
        }
    }
}

/// Strip `#[cfg(test)]` trailing module so test fixtures don't pollute the corpus.
fn production_rs_prefix(text: &str) -> &str {
    for marker in ["\n#[cfg(test)]", "\n#[cfg(all(test,"] {
        if let Some(pos) = text.find(marker) {
            return &text[..pos];
        }
    }
    text
}

/// Extract backticked `` `wefton ...` `` spans from Rust source string literals
/// (ignoring format-interpolated `{...}` placeholders).
fn rs_commands(text: &str) -> Vec<String> {
    let body = production_rs_prefix(text);
    let code_lines: String = body
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut commands = Vec::new();
    for cmd in md_commands(&code_lines) {
        if cmd.contains(['{', '}', '\\', '"']) {
            continue;
        }
        commands.push(cmd);
    }
    commands
}

/// Backtick spans that are one printed command, in file order.
fn md_commands(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else { break };
        let span = after[..close].trim().to_string();
        rest = &after[close + 1..];
        if span.contains('\n') {
            continue;
        }
        let Some(command) = span.strip_prefix("wefton ") else {
            continue;
        };
        if command.contains(['$', '|']) {
            // Shell plumbing, not one plain command line. A `>` is a
            // `<placeholder>` instead: it is filled below and runs.
            continue;
        }
        commands.push(format!("wefton {command}"));
    }
    commands
}

/// `example:` / `next_cmd:` literals in `help_detail.rs`, unescaped.
fn help_detail_commands(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(literal) = line
            .strip_prefix("example: \"")
            .or_else(|| line.strip_prefix("next_cmd: \""))
            .and_then(|rest| rest.strip_suffix("\","))
        else {
            continue;
        };
        let command = literal.replace("\\\"", "\"");
        if command.starts_with("wefton ") {
            commands.push(command);
        }
    }
    commands
}

fn collect_commands() -> Vec<(String, String)> {
    let mut collected = Vec::new();
    for path in sources() {
        use std::io::Read;
        let mut text = String::new();
        std::fs::File::open(&path)
            .and_then(|file| file.take(2 << 20).read_to_string(&mut text))
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        assert!(text.len() < 2 << 20, "oversized source: {}", path.display());
        let commands = if path
            .file_name()
            .is_some_and(|name| name == "help_detail.rs")
        {
            help_detail_commands(&text)
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            rs_commands(&text)
        } else {
            md_commands(&text)
        };
        let name = path.display().to_string();
        for command in commands {
            collected.push((name.clone(), command));
        }
    }
    collected
}

/// Split like a shell for double quotes; single quotes stay literal.
fn split(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for byte in command.bytes() {
        match byte {
            b'"' => quoted = !quoted,
            b' ' | b'\t' if !quoted => {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(byte as char),
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Seeded agent ids. The key is the id; `name` is what printed commands use.
const LEAD: &str = "agent_00000000000000000000000000000101";
const WORKER: &str = "agent_00000000000000000000000000000102";
const REVIEWER: &str = "agent_00000000000000000000000000000103";

struct Fixture {
    _dir: ForceTempDir,
    data: PathBuf,
    brief: PathBuf,
    repo: PathBuf,
    project: String,
    task: String,
    #[cfg(unix)]
    home: PathBuf,
    #[cfg(unix)]
    bin: PathBuf,
}

fn fields(
    value: serde_json::Value,
) -> std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue> {
    match wefton_storage::st_state_files::parse_json_text(&value.to_string()).unwrap() {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => panic!("fixture must be an object"),
    }
}

fn insert(
    store: &wefton_storage::st_store::FileStore,
    collection: &str,
    id: &str,
    value: serde_json::Value,
) {
    use wefton_state_ports::store::{InsertRecord, StorePort};
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields(value),
            },
        )
        .unwrap();
}

impl Fixture {
    fn setup() -> Self {
        // The test runtime permits Git without bubblewrap under /tmp only
        // for this CLI layout. A caller's TMPDIR can be anywhere.
        #[cfg(target_os = "linux")]
        let dir = ForceTempDir::new_in(std::path::Path::new("/tmp")).unwrap();
        #[cfg(not(target_os = "linux"))]
        let dir = ForceTempDir::new().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir(&data).unwrap();
        // The printed lines run with the fixture's own empty home and an
        // empty executable search, never the person's: a live turn would
        // otherwise copy the person's installed codex (690 MB) into the
        // data dir. Unix only: the Windows search reads the person's own
        // profile folders, which this fixture leaves alone.
        #[cfg(unix)]
        let home = dir.path().join("home");
        #[cfg(unix)]
        let bin = dir.path().join("bin");
        #[cfg(unix)]
        {
            std::fs::create_dir(&home).unwrap();
            std::fs::create_dir(&bin).unwrap();
            // The printed lines shell out to the system's git for the
            // project checks; it is linked by name into the fixture's
            // search, so the person's installs (~/bin) stay out of
            // reach on every host.
            if let Some(path) = find_on_path("git") {
                std::os::unix::fs::symlink(&path, bin.join("git")).unwrap();
            }
        }
        let brief = data.join("brief.txt");
        std::fs::write(
            &brief,
            "goal: settle the queue\nacceptance: the queue is settled\nconstraints: change only the queue\n",
        )
        .unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        git(&repo, &["config", "user.name", "test"]);
        std::fs::write(repo.join("work.txt"), "work").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "base"]);
        let _main = git_rev(&repo);
        // One repository, no setup-time widening: approved roots plus no
        // recorded setup repo, exactly like the promote-acceptance fixtures.
        // Seating a leader through the CLI would queue a turn and needs a
        // READY runtime, which this sandbox never has, so the project row,
        // the agents and the lease are seeded the same way those fixtures
        // seed them; the commands under test still run through the real CLI.
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(data.join("locks")).unwrap();
        std::fs::create_dir_all(data.join("budget")).unwrap();
        std::fs::create_dir_all(data.join("sandbox")).unwrap();
        let roots = data.join("sandbox/approved-roots.json");
        std::fs::write(
            &roots,
            serde_json::json!({"write": [root.to_str().unwrap()]}).to_string(),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        std::fs::write(data.join("sandbox/git-metadata.json"), br#"{"git":false}"#).unwrap();
        let project = wefton_foundation::core_ids::opaque_id_text(
            &wefton_foundation::core_ids::new_id("proj").expect("mint"),
        )
        .to_string();
        let project_path = data.join("projects").join(&project);
        std::fs::create_dir_all(project_path.join("locks")).unwrap();
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: data.clone(),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 0,
            });
        insert(
            &store,
            "projects",
            &project,
            serde_json::json!({
                "name": "demo", "openedBy": "model:tester", "repo": repo,
                // No background runner: review children queue work, which
                // must not start a detached runner that outlives the temp dir.
                "policy": {"limits": {"runner": {"auto_start": false}}},
                "policyRevision": 1, "messageSeq": 0,
                "createdAt": "2025-01-01T00:00:00.000Z"
            }),
        );
        let project_store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: project_path,
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 0,
            });
        for (id, role, name) in [
            (LEAD, "leader", "lead"),
            (WORKER, "worker", "worker-1"),
            (REVIEWER, "reviewer", "reviewer1"),
        ] {
            insert(
                &project_store,
                "agents",
                id,
                serde_json::json!({
                    "projectId": project, "role": role, "status": "IDLE", "name": name,
                    "runtimePluginId": "openai.codex", "modelId": "gpt-5.6-terra",
                    "effort": "high", "createdAt": "2025-01-01T00:00:00.000Z",
                    "modelSelection": {"model": "explicit", "effort": "explicit"},
                    "worktree": repo
                }),
            );
        }
        insert(
            &project_store,
            "leases",
            &project,
            serde_json::json!({
                "leaderId": LEAD, "epoch": 1, "expiresAt": "2099-01-01T00:00:00.000Z"
            }),
        );
        let mut fx = Self {
            _dir: dir,
            data,
            brief,
            repo,
            project,
            task: String::new(),
            #[cfg(unix)]
            home,
            #[cfg(unix)]
            bin,
        };
        // The printed accept flow, in order; the person creates the task.
        let out = fx.must(&[
            "task",
            "create",
            "--brief-file",
            fx.brief_str(),
            "--project",
            fx.project_str(),
            "--actor",
            "human:tester",
            "--json",
        ]);
        let created: serde_json::Value = serde_json::from_str(&out).expect("task create JSON");
        fx.task = created["taskId"].as_str().expect("task id").to_string();
        // No `agent ask` here: handing over the brief queues a turn, and
        // turns need a READY runtime. The printed ask lines still run in
        // the loop below; here only the refusal is the product answering.
        fx
    }

    /// Give a printed wait a real event to return. Keep the printed
    /// actor, agent filter and timeout exactly as supplied by the source.
    fn queue_notice(&self, words: &[&str], index: usize) {
        use wefton_state_ports::leader_inbox::{Notice, enqueue};
        use wefton_state_ports::store::StorePort;
        let store =
            wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
                dir: self.data.join("projects").join(&self.project),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 0,
            });
        let agent = words
            .windows(2)
            .find(|pair| pair[0] == "--agent")
            .map_or(WORKER, |pair| pair[1]);
        let notice = Notice {
            id: format!("printed-wait-{index}"),
            kind: "info".into(),
            agent: agent.into(),
            text: "Printed command fixture is ready".into(),
            at_ms: 1,
        };
        store
            .commit_batch(&[enqueue(&store, &self.project, notice).unwrap()])
            .unwrap();
    }

    fn project_str(&self) -> &str {
        self.project.as_str()
    }

    fn brief_str(&self) -> &str {
        self.brief.to_str().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = crate::harness::ext::wefton_command();
        // Run the line exactly as printed: the made-up data folder arrives
        // through the environment, never as an injected flag the printed
        // line never carried (bare `wefton guide` takes no flags at all).
        // Relative paths in a printed line (like `mod copy builtin
        // ./mymod`) resolve inside the fixture, never in the checkout.
        command.args(args);
        command.current_dir(self._dir.path());
        // Explicit resume scans every project, including ones opened by
        // earlier examples. Parse and run it with no runners to restart.
        if args.starts_with(&["runner", "resume"]) {
            let resume = self._dir.path().join("resume");
            std::fs::create_dir_all(&resume).unwrap();
            command.env("WEFTON_DATA_DIR", resume);
        } else {
            command.env("WEFTON_DATA_DIR", &self.data);
        }
        #[cfg(unix)]
        {
            command.env("HOME", &self.home);
            command.env("PATH", &self.bin);
        }
        command.stdin(std::process::Stdio::null());
        for name in [
            "WEFTON_ACTOR",
            "WEFTON_AGENT",
            "WEFTON_AGENT_ID",
            "WEFTON_PRINCIPAL",
            "WEFTON_PROJECT",
            "WEFTON_PROJECT_ID",
        ] {
            command.env_remove(name);
        }
        command
    }

    fn run(&self, args: &[&str], timeout: Duration) -> (bool, String) {
        let output = run_printed(self.command(args), timeout);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (output.status.success(), text)
    }

    fn must(&self, args: &[&str]) -> String {
        let output = run_printed(self.command(args), Duration::from_secs(25));
        assert!(
            output.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("command response is UTF-8")
    }

    /// Like [`command`], but with the guide's contract context: the leader
    /// exports WEFTON_ACTOR (a person or a model) and WEFTON_PROJECT before
    /// running anything, so a repaired line that stays silent about ambient
    /// values runs here the way it runs for a reader who followed the guide.
    /// Explicit flags still win over the environment.
    fn command_contract(&self, args: &[String]) -> Command {
        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut command = self.command(&borrowed);
        command.env("WEFTON_ACTOR", "human:tester");
        command.env("WEFTON_PROJECT", &self.project);
        command
    }

    /// Fill every `<placeholder>`; a new one fails loudly.
    fn fill(&self, words: &[String], source: &str) -> Vec<String> {
        let mut filled = Vec::with_capacity(words.len());
        let mut i = 0;
        while i < words.len() {
            let mut word = words[i].clone();
            i += 1;
            while word
                .rfind('<')
                .is_some_and(|open| !word[open..].contains('>'))
                && i < words.len()
            {
                word.push(' ');
                word.push_str(&words[i]);
                i += 1;
            }
            // Whole-token demo literals become fixture values.
            if word == "task-7" {
                word = self.task.clone();
            }
            if word == "demo" && filled.last().is_some_and(|last| *last == "--project") {
                word = self.project.clone();
            }
            loop {
                let start = word.find('<');
                let Some(start) = start else { break };
                let Some(len) = word[start..].find('>') else {
                    panic!("unclosed placeholder in {word:?} from {source}");
                };
                let name = word[start + 1..start + len].to_string();
                let previous = filled.last().map(String::as_str).unwrap_or("");
                let value = self.value(&name, previous, source);
                word.replace_range(start..start + len + 1, &value);
            }
            filled.push(word);
        }
        filled
    }

    fn value(&self, name: &str, previous: &str, source: &str) -> String {
        // Remote base trees have carried zh docs with UTF-8 bytes misread as
        // latin-1 (README.zh-TW.md); recover the text so a
        // corrupt tree fills the same values as a fresh checkout.
        let fixed;
        let mut name = name;
        if let Some(recovered) = unmojibake(name) {
            fixed = recovered;
            name = &fixed;
        }
        match (previous, name) {
            ("--project", "demo") => self.project.clone(),
            ("--project", "id") => self.project.clone(),
            ("--batch", "id") => self.task.clone(),
            ("--agent", "you") => "lead".into(),
            ("--base" | "--expect-tip" | "--members", "oid") => git_rev(&self.repo),
            (_, "you" | "\u{60a8}") => "tester".into(),
            (_, "worker") => "worker-1".into(),
            (_, "reviewer") => "reviewer1".into(),
            (_, "title") => "T1".into(),
            (_, "brief" | "text" | "\u{6587}\u{5b57}" | "query" | "summary" | "note") => {
                "Settle the queue.".into()
            }
            // The checks definition path is deliberately missing so the
            // command can answer that it cannot read the definitions.
            ("--file", "file") => "checks.json".into(),
            (
                _,
                "path"
                | "\u{8def}\u{5f91}"
                | "file"
                | "program"
                | "full path"
                | "\u{5b8c}\u{6574}\u{8def}\u{5f91}",
            ) => self.brief_str().to_string(),
            (_, "hash") => "0".repeat(64),
            (_, "dir") => self.data.to_str().unwrap().to_string(),
            // Spelled as escapes: identical strings, but the source stays pure
            // ASCII so no text path can reshape it (see unmojibake).
            (_, "folder" | "\u{8cc7}\u{6599}\u{593e}" | "your data folder") => {
                self.data.to_str().unwrap().to_string()
            }
            ("login", "name" | "\u{540d}\u{7a31}") => "grok".into(),
            (_, "name" | "\u{540d}\u{7a31}") => "worker-1".into(),
            (_, "agent" | "another-agent") => "worker-1".into(),
            (_, "agent-id") => "worker-1".into(),
            (_, "actor" | "your actor" | "\u{4f60}\u{7684}\u{8eab}\u{5206}") => {
                "human:tester".into()
            }
            (_, "leader" | "leader-id" | "\u{8ca0}\u{8cac}\u{4eba}") => format!("agent:{LEAD}"),
            (_, "message-id") => "msg-1".into(),
            (_, "model" | "\u{6a21}\u{578b}") => "tester".into(),
            (_, "effort") => "high".into(),
            (_, "task-id" | "\u{4efb}\u{52d9}") => self.task.clone(),
            ("--owner-epoch", "epoch" | "\u{4e16}\u{4ee3}") => "1".into(),
            (_, "commit" | "\u{63d0}\u{4ea4}") => "0".repeat(40),
            (_, "result" | "\u{7d50}\u{679c}") => "done".into(),
            (_, "worker-branch") => "refs/heads/worker-1".into(),
            (_, "main-oid") => "0".repeat(40),
            (_, "pool") => "p".into(),
            (_, "group") => "g".into(),
            (_, "command") => "status".into(),
            (_, "key") => "review.mode".into(),
            (_, "value") => "standard".into(),
            (_, "ceiling" | "\u{4e0a}\u{9650}") => "1000".into(),
            (_, "n" | "\u{6b21}\u{6578}") => "5".into(),
            (_, "runtime" | "runtime-id") => "openai.codex".into(),
            (_, "tool") => "codex".into(),
            (_, "signed-list") => self.brief_str().to_string(),
            (_, "id") if previous == "--task" => self.task.clone(),
            (_, "id") if previous == "--space" => "worker-1".into(),
            (_, "id") if previous == "--repo" => "repo-1".into(),
            (_, "id") if previous == "--runtime" => "openai.codex".into(),
            (_, "id") => self.task.clone(),
            _ => panic!("unknown placeholder <{name}> after {previous:?} from {source}"),
        }
    }
}

/// TMPLEFT guard: the fixture's data dir never holds the person's
/// installed programs (a 690 MB runtime snapshot). Past 50 MiB the test
/// turns red here instead of filling the disk. Unix only, like the
/// fixture's empty home and executable search above.
#[cfg(unix)]
impl Drop for Fixture {
    fn drop(&mut self) {
        const CAP: u64 = 50 * 1024 * 1024;
        let bytes = wefton_testkit::tree_bytes_capped(&self.data, CAP);
        if bytes > CAP {
            let message = format!(
                "TMPLEFT: the fixture data dir holds {bytes} bytes (over 50 MiB); the test must not copy installed programs"
            );
            if std::thread::panicking() {
                eprintln!("WEFTON-TEST-LEAK: {message}");
            } else {
                panic!("{message}");
            }
        }
    }
}

/// Recover text whose UTF-8 bytes were misread as latin-1 (one byte per
/// char, re-encoded as UTF-8). Returns `None` when the text is not such
/// mojibake; pure ASCII round-trips to itself and is filtered out, and real
/// non-ASCII text never fits in latin-1, so applying this blindly is safe.
fn unmojibake(text: &str) -> Option<String> {
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| u8::try_from(c as u32).ok())
        .collect::<Option<Vec<u8>>>()?;
    let fixed = String::from_utf8(bytes).ok()?;
    (fixed != text).then_some(fixed)
}

/// The test runner's own `tool`, resolved through its PATH: the fixture
/// links it into the children's empty search by name.
#[cfg(unix)]
fn find_on_path(tool: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(tool))
        .find(|candidate| {
            candidate.is_file()
                && std::fs::metadata(candidate)
                    .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
        })
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(output.status.success(), "{args:?}");
}

fn git_rev(dir: &std::path::Path) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Run every printed command line against one made-up project.
/// Takes over 10 s: each different line starts the installed program, one
/// after the other, and each start writes and syncs the project's files.
/// The same line printed in several places runs once: whether a command and
/// its flags are known does not depend on the lines run before it.
#[cfg(unix)]
#[test]
fn printed_commands_hostile_branch_round_trips_through_shell() {
    let fx = Fixture::setup();
    for branch in ["a;b", "$(x)", "it's"] {
        let (_, text) = fx.run(
            &[
                "project",
                "open",
                "--repo",
                fx.repo.to_str().unwrap(),
                "--main-branch",
                branch,
                "--actor",
                "human:tester",
            ],
            Duration::from_secs(25),
        );
        let command = text
            .split("to change it: ")
            .nth(1)
            .expect("project reopen prints a change command")
            .split(" / ")
            .next()
            .unwrap();
        let script = format!("printf '%s\\n' {command}");
        let output = Command::new("sh").args(["-c", &script]).output().unwrap();
        assert!(output.status.success(), "{text}");
        let words = String::from_utf8(output.stdout).unwrap();
        assert_eq!(
            words.lines().collect::<Vec<_>>(),
            vec![
                "wefton",
                "project",
                "set-main-branch",
                branch,
                "--project",
                fx.project_str(),
                "--actor",
                "human:tester",
                "--data-dir",
                fx.data.to_str().unwrap(),
            ],
            "{text}"
        );
    }
}

/// Printed-command workers: each owns its fixture (its own data dir,
/// task and project), so the corpus runs in parallel with no shared
/// state between commands.
const PRINTED_WORKERS: usize = 6;

/// One worker's share: the commands it ran, whether a wait delivered,
/// the bare mentions it skipped, and every command that did not parse.
fn run_printed_shard(shard: &[(String, Vec<String>)]) -> (usize, bool, usize, Vec<String>) {
    let fx = Fixture::setup();
    let mut checked = 0;
    let mut delivered = false;
    let mut skipped = 0;
    let mut errors = Vec::new();
    for (source, words) in shard {
        let filled = fx.fill(&words[1..], source);
        let mut bad = Vec::new();
        for word in &filled {
            if word.contains('<') {
                bad.push(format!("unfilled value in {word:?} from {source}"));
            }
        }
        if !bad.is_empty() {
            errors.extend(bad);
            continue;
        }
        // A bare group mention (`wefton library` in prose) is not a command:
        // only a bare catalog route (`wefton setup`) runs. This is the same
        // rule the help tests use for skill spans.
        if filled.len() == 1 && wefton_feature_ports::commands::catalog::route(&filled[0]).is_none()
        {
            skipped += 1;
            continue;
        }
        let filled_ref: Vec<&str> = filled.iter().map(String::as_str).collect();
        let waiting = filled_ref.first() == Some(&"wait");
        if waiting {
            fx.queue_notice(&filled_ref, checked);
        }
        let timeout = Duration::from_secs(if waiting { 10 } else { 25 });
        // The return to builtin in the mod walkthrough relies on an
        // already selected actor. Exercise that line with the guide defaults.
        let in_project_hint = (std::path::Path::new(source).ends_with("docs/extending/mod.md")
            && filled_ref.starts_with(&["mod", "use", "builtin"]))
            || source.contains("/assets/locales/")
            || (source.contains("/crates/") && !source.ends_with("crates/cli/src/help_detail.rs"));
        let (ok, text) = if in_project_hint {
            let output = run_printed(fx.command_contract(&filled), timeout);
            (
                output.status.success(),
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ),
            )
        } else {
            fx.run(&filled_ref, timeout)
        };
        if waiting {
            delivered |= ok && text.contains("Printed command fixture is ready");
        }
        if !ok && waiting && text.to_lowercase().contains("timeout") && !text.contains("usage:") {
            // `wait` outliving the cap proves it listened; nothing to do.
            checked += 1;
            continue;
        }
        // A bare catalog route may answer with its own usage. A line
        // with flags must also carry every value the route needs.
        let route = filled_ref.join(" ");
        let bare_usage = wefton_feature_ports::commands::catalog::route(&route).is_some()
            && text
                .trim_start()
                .starts_with(&format!("error: usage: wefton {route} "));
        let full = filled_ref.iter().skip(1).any(|word| word.starts_with("--"));
        let red = UNKNOWN_RED
            .iter()
            .any(|&mark| (mark != "error: usage:" || !bare_usage) && text.contains(mark))
            || (full && MISSING_RED.iter().any(|mark| text.contains(mark)));
        if red {
            errors.push(format!(
                "{:?} from {source} does not parse:\n{text}",
                words.join(" ")
            ));
        } else {
            checked += 1;
        }
    }
    eprintln!(
        "printed shard: checked {checked}, skipped {skipped}, red {}",
        errors.len()
    );
    (checked, delivered, skipped, errors)
}

#[test]
fn printed_commands_run_with_filled_values() {
    let collected = collect_commands();
    assert!(!collected.is_empty(), "no printed commands found");
    // Single-threaded prep: skip and dedup. Filling needs the worker's
    // own fixture, so it runs in the worker; dedup on the unfilled words
    // is the same set (one fixture fills one line one way).
    let mut skipped = 0;
    let mut seen = std::collections::BTreeSet::new();
    let mut shards: Vec<Vec<(String, Vec<String>)>> =
        (0..PRINTED_WORKERS).map(|_| Vec::new()).collect();
    for (source, command) in &collected {
        if skip_platform(command)
            || SKIP.iter().any(|(prefix, _)| {
                command == *prefix
                    || command.starts_with(&format!("{prefix} "))
                    || command.contains(prefix)
            })
        {
            skipped += 1;
            continue;
        }
        let words = split(command);
        assert!(
            words.first().is_some_and(|first| first == "wefton"),
            "{command:?} from {source}"
        );
        if !seen.insert(words.clone()) {
            continue;
        }
        let at = (seen.len() - 1) % shards.len();
        shards[at].push((source.clone(), words));
    }
    let (mut checked, mut delivered, mut errors) = (0, false, Vec::new());
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for shard in &shards {
            workers.push(scope.spawn(|| run_printed_shard(shard)));
        }
        for worker in workers {
            match worker.join() {
                Ok((shard_checked, shard_delivered, shard_skipped, mut shard_errors)) => {
                    checked += shard_checked;
                    delivered |= shard_delivered;
                    skipped += shard_skipped;
                    errors.append(&mut shard_errors);
                }
                Err(payload) => {
                    let message = payload
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
                        .unwrap_or_else(|| "printed worker panicked".to_string());
                    errors.push(message);
                }
            }
        }
    });
    assert!(
        errors.is_empty(),
        "printed commands that do not parse:\n{}",
        errors.join("\n")
    );
    assert!(delivered, "no printed wait delivered its notice");
    assert!(checked > 50, "only {checked} commands checked");
    eprintln!("checked {checked} printed commands, skipped {skipped}");
}

/// A refusal names its repair command; running it must parse too.
#[test]
fn refusal_repair_commands_parse() {
    let fx = Fixture::setup();
    // The live leader holds this seat. The worker can ask that leader to promote.
    let (ok, text) = fx.run(
        &[
            "review",
            "promote",
            "--task",
            fx.task.as_str(),
            "--project",
            fx.project_str(),
            "--actor",
            "agent:worker-1",
            "--integration-ref",
            "refs/heads/worker-1",
            "--expect-main",
            &"0".repeat(40),
        ],
        Duration::from_secs(25),
    );
    assert!(!ok, "a worker must not promote");
    assert!(text.contains("promote_actor_forbidden"), "{text}");
    let repair = take_after(&text, "ask with").unwrap_or_else(|| panic!("{text}"));
    assert_eq!(&repair[..3], &["message", "send", LEAD]);
    let repair: Vec<String> = fx.fill(&repair, "promote_actor_forbidden");
    let repair_ref: Vec<&str> = repair.iter().map(String::as_str).collect();
    let (ok, text) = fx.run(&repair_ref, Duration::from_secs(25));
    let red = UNKNOWN_RED
        .iter()
        .chain(MISSING_RED.iter())
        .any(|mark| text.contains(mark));
    assert!(!red, "{repair:?} does not parse:\n{text}");
    let _ = ok;
}

fn take_after(text: &str, mark: &str) -> Option<Vec<String>> {
    let start = text.find(mark)? + mark.len();
    let rest = text[start..].trim_start().trim_start_matches('`');
    let mut end = rest.len();
    for delimiter in [", then", " / ", ")", "\n"] {
        if let Some(position) = rest.find(delimiter) {
            end = end.min(position);
        }
    }
    let words = split(&rest[..end]);
    if words.first().is_some_and(|first| first == "wefton") {
        Some(
            words[1..]
                .iter()
                .map(|word| word.trim_matches([',', ')', '.', '`']).to_string())
                .collect(),
        )
    } else {
        None
    }
}

/// Runtime repair commands added later (leader spawn and power,
/// one vendor, no-human authority, review converge, ACP launch), each filled
/// the way its site fills it: ids and numbers from the running state, the
/// reader's own values where only the reader knows them. Every one must
/// parse; the product answering (a refusal, a not-found, a usage line) is
/// correct, an unknown command or flag or a missing value is not. The
/// guide's contract context stands in for the reader's own environment.
#[test]
fn new_runtime_repair_commands_run_as_filled() {
    let fx = Fixture::setup();
    let task = fx.task.clone();
    let project = fx.project.clone();
    let repo = fx.repo.to_str().unwrap().to_owned();
    let lead = format!("agent:{LEAD}");
    // Use the emitted lines, including their quoting. Only the actor is
    // for the reader to choose.
    let set_model =
        wefton_contracts::launch_answer::set_model_repair(WORKER, Some("gpt-5.6-terra"), None);
    let effort = wefton_contracts::acp_live_facts::no_effort_sentence("grok");
    let repair = effort.split('`').nth(1).expect("effort repair command");
    for line in [set_model.as_str(), repair] {
        let mut words = shlex::split(line).expect("quoted repair");
        assert_eq!(words.first().map(String::as_str), Some("wefton"), "{line}");
        let actor = words
            .iter_mut()
            .find(|word| {
                matches!(
                    word.as_str(),
                    wefton_contracts::launch_answer::REPAIR_ACTOR | "human:<name>"
                )
            })
            .expect("repair actor");
        *actor = "human:tester".into();
        run_contract_case(&fx, &words[1..], line, false);
    }
    let cases: &[(&str, Vec<String>)] = &[
        (
            "waiting review assigns without naming a reviewer",
            vec!["review".into(), "assign".into(), task.clone()],
        ),
        (
            "converge names its task",
            vec!["task".into(), "show".into(), task.clone()],
        ),
        (
            "wait names its task and actor",
            vec![
                "task".into(),
                "show".into(),
                task.clone(),
                "--actor".into(),
                lead.clone(),
            ],
        ),
        (
            "blocker records its verdict",
            vec![
                "review".into(),
                "record".into(),
                "--task".into(),
                task.clone(),
                "--verdict".into(),
                "PASS".into(),
                "--reviewer".into(),
                REVIEWER.into(),
                "--request".into(),
                "req_missing".into(),
            ],
        ),
        (
            "failed message retries by id",
            vec!["message".into(), "retry".into(), "msg_missing".into()],
        ),
        (
            "ask-leader names leader, text and actor",
            vec![
                "message".into(),
                "send".into(),
                "lead".into(),
                "Settle the queue.".into(),
                "--actor".into(),
                "human:tester".into(),
            ],
        ),
        (
            "answer names worker, task and actor",
            vec![
                "message".into(),
                "send".into(),
                WORKER.into(),
                "done".into(),
                "--task".into(),
                task.clone(),
                "--actor".into(),
                lead.clone(),
            ],
        ),
        (
            "seat names agent and person",
            vec![
                "leader".into(),
                "acquire".into(),
                "--agent".into(),
                "lead".into(),
                "--actor".into(),
                "human:tester".into(),
            ],
        ),
        (
            "launch seats under a project",
            vec![
                "leader".into(),
                "acquire".into(),
                "--project".into(),
                project.clone(),
                "--actor".into(),
                "human:tester".into(),
            ],
        ),
        (
            "expired lease renews by holder",
            vec![
                "leader".into(),
                "renew".into(),
                "--agent".into(),
                lead.clone(),
                "--actor".into(),
                lead.clone(),
                "--project".into(),
                project.clone(),
            ],
        ),
        ("catalog sync runs bare", vec!["maintenance".into()]),
        (
            "home opens under a project",
            vec![
                "home".into(),
                "open".into(),
                repo.clone(),
                "--project".into(),
                project.clone(),
            ],
        ),
        (
            "memory lists under a project",
            vec!["project".into(), "memory".into(), "list".into()],
        ),
        (
            "runner status reports json",
            vec!["runner".into(), "status".into(), "--json".into()],
        ),
        ("status runs bare", vec!["status".into()]),
        (
            "sign-in runs by runtime",
            vec!["login".into(), "codex".into()],
        ),
        (
            "stuck turn frees by agent and actor",
            vec![
                "session".into(),
                "stop".into(),
                "--agent".into(),
                WORKER.into(),
                "--actor".into(),
                lead.clone(),
                "--project".into(),
                project.clone(),
            ],
        ),
        (
            "vendor advice sets its mode",
            vec![
                "settings".into(),
                "set".into(),
                "review.mode".into(),
                "standard".into(),
                "--project".into(),
                project.clone(),
            ],
        ),
        (
            "copy refusal raises its number",
            vec![
                "project".into(),
                "limits".into(),
                "set".into(),
                "review.copy_max_bytes=99999999".into(),
                "--project".into(),
                project.clone(),
            ],
        ),
        (
            "tier gate raises its number",
            vec![
                "project".into(),
                "limits".into(),
                "set".into(),
                "library.model_turns_per_run=5".into(),
                "--project".into(),
                project.clone(),
            ],
        ),
        (
            "next step spawns its worker",
            vec![
                "agent".into(),
                "spawn".into(),
                "--name".into(),
                "worker1".into(),
                "--task-title".into(),
                "T1".into(),
            ],
        ),
        (
            "missing project opens it",
            vec!["project".into(), "open".into()],
        ),
        (
            "person opens in a repo",
            vec![
                "project".into(),
                "open".into(),
                "--repo".into(),
                repo.clone(),
                "--actor".into(),
                "human:tester".into(),
            ],
        ),
        (
            "same commit tells worker and task",
            vec![
                "message".into(),
                "send".into(),
                "worker-1".into(),
                "change this".into(),
                "--task".into(),
                task.clone(),
            ],
        ),
        (
            "setup defaults rerun parses",
            vec![
                "setup".into(),
                "--runtime".into(),
                "xai.grok".into(),
                "--defaults".into(),
                "--confirm".into(),
            ],
        ),
        (
            "converge returns its task",
            vec![
                "task".into(),
                "return".into(),
                task.clone(),
                "--reason".into(),
                "stale".into(),
            ],
        ),
    ];
    // Repairs whose old shape also parsed: the new shape must run through.
    let must_succeed = [
        "catalog sync runs bare",
        "copy refusal raises its number",
        "tier gate raises its number",
    ];
    for (source, words) in cases {
        run_contract_case(&fx, words, source, must_succeed.contains(source));
    }
}

/// Run one filled repair line under the contract context and apply the same
/// red rules as [`run_case`]: unknown commands, flags and values fail, and
/// so does a missing value on a line that carries flags.
fn run_contract_case(fx: &Fixture, words: &[String], source: &str, must_succeed: bool) {
    let output = run_printed(fx.command_contract(words), Duration::from_secs(10));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if must_succeed {
        assert!(
            output.status.success(),
            "{source}: {} failed: {text}",
            words.join(" ")
        );
    }
    let full = words.iter().any(|word| word.starts_with("--"));
    for mark in UNKNOWN_RED {
        assert!(
            !text.contains(mark),
            "{source}: {} answered {mark}: {text}",
            words.join(" ")
        );
    }
    if full {
        for mark in MISSING_RED {
            assert!(
                !text.contains(mark),
                "{source}: {} answered {mark}: {text}",
                words.join(" ")
            );
        }
    }
}

/// A long help page may fill a pipe before the child can exit. Capture
/// both streams independently, including the beginning of diagnostics.
fn run_printed(mut command: Command, timeout: Duration) -> std::process::Output {
    use crate::harness::ext::{command_output, wait_for_command};

    let stdout = tempfile::tempfile().unwrap();
    let stderr = tempfile::tempfile().unwrap();
    let child = command
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .expect("spawn");
    let (status, timed_out) = wait_for_command(child, timeout);
    if timed_out {
        assert_eq!(
            command.get_args().next(),
            Some(std::ffi::OsStr::new("wait")),
            "printed command timed out: {:?}",
            command.get_args()
        );
    }
    std::process::Output {
        status,
        stdout: command_output(stdout, 8 << 20),
        stderr: command_output(stderr, 8 << 20),
    }
}

/// A help page bigger than a pipe must reach the last parse check.
#[cfg(target_os = "linux")]
#[test]
fn printed_command_reads_past_a_full_pipe() {
    let mut command = wefton_testkit::command_from(std::env::current_exe().unwrap());
    command.arg("--list");
    let output = run_printed(command, Duration::from_secs(10));
    assert!(output.status.success());
    let list = String::from_utf8(output.stdout).unwrap();
    assert!(list.len() > 64 * 1024);
    assert!(list.contains("printed_commands::printed_command_reads_past_a_full_pipe: test"));
    assert!(list.trim_end().ends_with("benchmarks"));
}

#[cfg(target_os = "linux")]
#[test]
fn printed_command_deadline_reaps_the_timed_out_child() {
    use std::os::unix::process::ExitStatusExt;
    let child = wefton_testkit::command_from("/bin/sleep")
        .arg("120")
        .spawn()
        .unwrap();
    let (status, timed_out) =
        crate::harness::ext::wait_for_command(child, Duration::from_millis(100));
    assert!(timed_out);
    assert_eq!(status.signal(), Some(libc::SIGKILL));
}

/// The corpus must keep covering the printed sources.
#[test]
fn printed_command_sources_are_covered() {
    let collected = collect_commands();
    assert!(
        collected.iter().any(|(path, command)| {
            std::path::Path::new(path).ends_with("docs/extending/command.md")
                && command == "wefton optimize --help"
        }),
        "missing command from nested docs"
    );
    let mut per_source: BTreeMap<String, usize> = BTreeMap::new();
    for (source, _) in &collected {
        *per_source.entry(source.clone()).or_insert(0) += 1;
    }
    for (source, count) in &per_source {
        eprintln!("{count:4}  {source}");
    }
    assert!(collected.len() > 100, "only {} commands", collected.len());
}

/// Mojibake recovery: leaves clean text alone, fixes double-encoded text.
#[test]
fn unmojibake_recovers_latin1_misread_utf8() {
    assert_eq!(unmojibake("tester"), None);
    assert_eq!(unmojibake("\u{540d}\u{7a31}"), None);
    assert_eq!(
        unmojibake("\u{e5}\u{90}\u{8d}\u{e7}\u{a8}\u{b1}"),
        Some("\u{540d}\u{7a31}".to_string())
    );
}

#[test]
fn printed_commands_host_service_help_entry() {
    let fx = Fixture::setup();
    let (ok, text) = fx.run(&["help", "host-service"], Duration::from_secs(25));
    assert!(ok, "help host-service: {text}");
    assert!(
        text.contains("host-service <serve|supervise|health|status|trees|relaunch|stop>"),
        "{text}"
    );
}

mod guide_map;
