//! Rehearse published commands against the installed entry point.

use std::io::{Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::docs_common as docs;

struct Walk {
    _scratch: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    bin: PathBuf,
    repo: PathBuf,
}

/// The program in a network of its own. A system that lets no unprivileged
/// user namespace be made (Ubuntu 24.04) runs it as it is: the walk needs no
/// network, and its environment lets it reach no download address.
fn without_network(program: &str) -> Command {
    static OWN_NETWORK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let unshare = ["--user", "--map-current-user", "--net", "--"];
    let own = *OWN_NETWORK.get_or_init(|| {
        Command::new("/usr/bin/unshare")
            .args(unshare)
            .arg("/bin/true")
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    if own {
        let mut command = Command::new("/usr/bin/unshare");
        command.args(unshare).arg(program);
        return command;
    }
    wefton_testkit::wefton_command_from(program)
}

impl Walk {
    fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let data = home.join(".local/share/wefton");
        let bin = scratch.path().join("bin");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let codex = bin.join("codex");
        std::fs::write(&codex, "#!/bin/sh\nprintf '%s\\n' 0.171.0\n").unwrap();
        std::fs::set_permissions(codex, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = scratch.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let walk = Self {
            _scratch: scratch,
            home,
            data,
            bin,
            repo,
        };
        for args in [
            &["init", "--quiet", "--template=", "-b", "main"][..],
            &["commit", "--quiet", "--allow-empty", "-m", "Fixture"][..],
        ] {
            let (code, text) = walk.run("/usr/bin/git", args);
            assert_eq!(code, 0, "git {args:?}: {text}");
        }
        walk
    }

    fn run(&self, program: &str, args: &[&str]) -> (i32, String) {
        // Use the same open file for capture and reading. A pipe to a
        // descendant must not extend this command's deadline.
        let mut output = tempfile::tempfile().unwrap();
        let mut command = without_network(program);
        command
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
            .env("HOME", &self.home)
            .env("WEFTON_DATA_DIR", &self.data)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_FETCH_TABLE", "loopback-only")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Docs fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Docs fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output.try_clone().unwrap());
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(75);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                assert!(child.id() > 1);
                let _ = child.kill();
                let _ = child.wait();
                panic!("{program} {args:?} exceeded its deadline");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        output.rewind().unwrap();
        let mut bytes = Vec::new();
        output.take(256 * 1024).read_to_end(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let code = status.code().expect("wefton exited normally");
        println!("WALK {program} {} | exit={code}", args.join(" "));
        (code, text)
    }

    fn command(&self, args: &[&str]) -> (i32, String) {
        self.run(env!("CARGO_BIN_EXE_wefton"), args)
    }
}

fn published_setup(file: &str) -> Vec<String> {
    let list: Vec<_> = docs::runnable_commands()
        .into_iter()
        .filter(|command| command.file == file && command.fenced)
        .filter(|command| command.raw.starts_with("wefton setup"))
        .collect();
    assert_eq!(list.len(), 1, "{file} must have one setup command block");
    docs::tokenize(&list[0].raw)
}

#[test]
fn real_iso_readme_setup_walk_with_stubs() {
    for page in ["README.md", "README.zh-TW.md"] {
        let command = published_setup(page);
        assert_eq!(command, ["wefton", "setup"], "{page}");
        let args: Vec<_> = command[1..].iter().map(String::as_str).collect();
        let walk = Walk::new();
        let (_, text) = walk.command(&args);
        assert!(text.contains("setup") || text.contains("設定"), "{text}");
        assert!(!text.contains("Usage: wefton"), "{text}");
    }
}

#[test]
fn real_iso_install_setup_prefix_walk_with_stubs() {
    let command = published_setup("INSTALL_FOR_AGENTS.md");
    assert_eq!(command, ["wefton", "setup", "--json"]);
    let args: Vec<_> = command[1..].iter().map(String::as_str).collect();
    let walk = Walk::new();
    let (_, text) = walk.command(&args);
    let report = text
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .unwrap_or_else(|| panic!("setup did not emit a JSON result: {text}"));
    assert!(report.get("steps").is_some(), "{report}");
    assert!(report.get("platform_faults").is_some(), "{report}");
    assert_eq!(
        report.get("ok").and_then(serde_json::Value::as_bool),
        Some(false),
        "{report}"
    );
    let (_, text) = walk.command(&["status", "--json"]);
    assert!(text.contains("ready"), "{text}");
}

const FEATURES: [&str; 2] = [
    include_str!("../../../../docs/features.md"),
    include_str!("../../../../docs/features.zh-TW.md"),
];
const SETTINGS: [&str; 2] = [
    include_str!("../../../../docs/settings.md"),
    include_str!("../../../../docs/settings.zh-TW.md"),
];
const PROJECT: &str = "proj_11111111111111111111111111111111";
const TASK: &str = "task_22222222222222222222222222222222";

fn inline<'a>(page: &'a str, prefix: &str) -> &'a str {
    page.lines()
        .flat_map(|line| line.split('`').skip(1).step_by(2))
        .find(|s| s.starts_with(prefix))
        .unwrap_or_else(|| panic!("missing example: {prefix}"))
}

impl Walk {
    // Keep the host environment empty. A saved project or actor would hide
    // missing inputs in examples that should work from a fresh terminal.
    fn project() -> (Self, crate::harness::Prod) {
        let mut walk = Self::new();
        let prod = crate::harness::Prod::new();
        prod.seed_project(PROJECT);
        walk.data = prod.data_dir().to_owned();
        std::fs::create_dir_all(walk.data.join("projects").join(PROJECT)).unwrap();
        (walk, prod)
    }

    fn example(&self, line: &str) -> String {
        let words = docs::tokenize(line.strip_prefix("wefton ").unwrap_or(line));
        let args: Vec<_> = words
            .iter()
            .map(|word| match word.as_str() {
                "<id>" => PROJECT,
                "<task-id>" => TASK,
                "<actor>" => "human:you",
                "<text>" => "Use ISO dates.",
                "<folder>" => "./skills/pdf-tables",
                other => other,
            })
            .collect();
        let (code, text) = self.command(&args);
        assert_eq!(code, 0, "{line}: {text}");
        text
    }

    fn with_env(&self, setting: &str, args: &[&str]) -> String {
        let mut command = vec![setting, env!("CARGO_BIN_EXE_wefton")];
        command.extend_from_slice(args);
        let (code, text) = self.run("/usr/bin/env", &command);
        assert_eq!(code, 0, "{setting} {args:?}: {text}");
        text
    }
}

#[test]
fn real_iso_docs_read_an_existing_report() {
    let (walk, prod) = Walk::project();
    prod.seed_review_task(
        PROJECT,
        TASK,
        "agent_33333333333333333333333333333333",
        "agent_44444444444444444444444444444444",
        "agent_55555555555555555555555555555555",
    );
    for page in [
        include_str!("../../../../docs/review.md"),
        include_str!("../../../../docs/review.zh-TW.md"),
        include_str!("../../../../docs/usage.md"),
        include_str!("../../../../docs/usage.zh-TW.md"),
    ] {
        let text = walk.example(inline(page, "wefton task show "));
        assert!(text.contains("original report"), "{text}");
    }
    for (page, topics) in FEATURES.into_iter().zip([
        ["outside the brief", "AI instructions"],
        ["沒列的檔案", "AI 指示檔"],
    ]) {
        for topic in topics {
            let question = page
                .lines()
                .find(|s| s.starts_with("**") && s.contains(topic))
                .unwrap();
            let text = walk.example(inline(question, "task "));
            assert!(text.contains("original report"), "{text}");
        }
    }
}

#[test]
fn real_iso_docs_project_notes() {
    for page in FEATURES {
        let (walk, _prod) = Walk::project();
        walk.example(inline(page, "project memory add "));
        let notes = walk.example("project memory list --project <id>");
        assert!(notes.contains("Use ISO dates."), "{notes}");
    }
}

#[test]
fn real_iso_docs_restore_builtin_mod() {
    let (walk, _prod) = Walk::project();
    let page = include_str!("../../../../docs/extending/mod.md");
    for prefix in [
        "wefton mod copy ",
        "wefton mod check ",
        "wefton mod use my-mod ",
    ] {
        walk.example(inline(page, prefix));
    }
    let list = inline(page, "wefton mod list ");
    assert!(walk.example(list).contains("mod my-mod "));
    walk.example(inline(page, "wefton mod use builtin "));
    assert!(walk.example(list).contains("mod builtin "));
}

#[test]
fn real_iso_docs_approve_preview_then_remove() {
    for (page, features) in [
        include_str!("../../../../docs/skills.md"),
        include_str!("../../../../docs/skills.zh-TW.md"),
    ]
    .into_iter()
    .zip(FEATURES)
    {
        let (walk, _prod) = Walk::project();
        let folder = walk.repo.join("skills/pdf-tables");
        std::fs::create_dir_all(&folder).unwrap();
        let skill = "---\nname: pdf-tables\ndescription: Extract tables from PDFs.\n---\nRead each header first.\n";
        std::fs::write(folder.join("SKILL.md"), skill).unwrap();
        let commands = page.lines().filter(|s| s.starts_with("wefton skill "));
        walk.example(inline(features, "skill add "));
        let mut previewed = false;
        for command in commands {
            let result = walk.example(command);
            if command.starts_with("wefton skill route ") {
                assert!(result.contains("pdf-tables |"), "{result}");
                previewed = true;
            }
        }
        assert!(previewed);
        let after = walk.example("skill list --project <id>");
        assert!(!after.contains("pdf-tables"), "{after}");
    }
}

#[test]
fn real_iso_docs_terminal_settings() {
    let (walk, _prod) = Walk::project();
    for page in SETTINGS {
        let actor = page
            .lines()
            .find(|s| s.starts_with("| `WEFTON_ACTOR`"))
            .unwrap();
        let default = inline(actor, "human:").replace("<name>", "you");
        walk.with_env(&format!("WEFTON_ACTOR={default}"), &["settings", "show"]);
        assert!(actor.contains("`--actor agent:<agent-id>`"), "{actor}");
        let global = page
            .lines()
            .find(|s| s.contains("`search.meaning`") && s.contains("`runner.start_at_login`"))
            .unwrap();
        let command = inline(global, "wefton settings set ")
            .replace("<key> <value>", "search.meaning off")
            .replace("<name>", "you");
        assert!(walk.example(&command).contains("search.meaning"));
    }
}

#[test]
fn real_iso_docs_guide_headings() {
    let walk = Walk::new();
    for lang in ["en", "zh-TW"] {
        let text = walk.with_env(&format!("WEFTON_LANG={lang}"), &["guide"]);
        let heading = text.lines().find_map(|s| s.strip_prefix("## ")).unwrap();
        for page in FEATURES {
            let hint = page
                .lines()
                .find(|s| s.contains("`task create --help`"))
                .unwrap();
            assert!(hint.contains(heading), "{heading}: {hint}");
        }
    }
}

#[test]
fn real_iso_docs_check_installed_skill_paths() {
    use std::os::unix::fs::DirBuilderExt;
    let (walk, _prod) = Walk::project();
    let target = walk.home.join(".example/skills");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&target)
        .unwrap();
    let path = target.to_str().unwrap();
    let copy = inline(SETTINGS[0], "wefton setup --operation skills-copy ");
    assert_eq!(
        copy,
        inline(SETTINGS[1], "wefton setup --operation skills-copy ")
    );
    walk.example(&copy.replace("<dir>", &format!("\"{path}\"")));
    for name in [
        "wefton",
        "wefton-leader",
        "wefton-dispatch",
        "wefton-handover",
    ] {
        assert!(target.join(name).join("SKILL.md").is_file(), "{name}");
        for page in SETTINGS {
            assert!(page.contains(&format!("`{name}/`")), "{name}");
        }
    }

    // Rehearse the contributor's comparison with a tier already shipped.
    let page = include_str!("../../../../docs/extending/skill.md");
    assert!(page.contains("`wefton-leader/references/`"));
    assert!(target.join("wefton-leader/references").is_dir());
    let cmp = page.lines().find(|s| s.starts_with("cmp ")).unwrap();
    let args = docs::tokenize(&cmp.replace("wefton-example", "wefton-dispatch"));
    assert_eq!(
        args,
        [
            "cmp",
            "assets/skills/wefton-dispatch/SKILL.md",
            "$TARGET/wefton-dispatch/SKILL.md"
        ]
    );
    let source = docs::repo_root().join(&args[1]);
    let (code, text) = walk.run(
        "/usr/bin/cmp",
        &[source.to_str().unwrap(), &args[2].replace("$TARGET", path)],
    );
    assert_eq!(code, 0, "{cmp}: {text}");
}
