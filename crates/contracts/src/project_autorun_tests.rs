use super::*;
use std::collections::BTreeMap;

/// A project in memory: a path ending in `/` is an empty folder, a value starting with `->` a link.
#[derive(Default)]
struct Fake(BTreeMap<String, String>, std::collections::BTreeSet<String>);

impl Fake {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::untracked(files, &[])
    }
    /// Like [`Fake::new`], with `untracked` paths not committed in history.
    fn untracked(files: &[(&str, &str)], untracked: &[&str]) -> Self {
        Fake(
            files
                .iter()
                .map(|(path, text)| (path.to_string(), text.to_string()))
                .collect(),
            files
                .iter()
                .map(|(path, _)| path.to_string())
                .filter(|path| !untracked.contains(&path.as_str()))
                .collect(),
        )
    }
    fn at(&self, path: &str) -> Option<&String> {
        self.0.get(path)
    }
}

impl Tree for Fake {
    fn list(&mut self, folder: &str) -> Result<Vec<(String, Kind)>, String> {
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let names: std::collections::BTreeSet<String> = self
            .0
            .keys()
            .filter_map(|key| key.strip_prefix(&prefix))
            .filter(|rest| !rest.is_empty())
            .map(|rest| rest.split('/').next().unwrap().to_owned())
            .collect();
        Ok(names
            .into_iter()
            .map(|name| {
                let kind = self.kind(&format!("{prefix}{name}")).unwrap();
                (name, kind)
            })
            .collect())
    }
    fn read(&mut self, file: &str, limit: usize) -> Option<Vec<u8>> {
        if self.kind(file)? != Kind::File {
            return None;
        }
        let bytes = self.at(file)?.as_bytes();
        Some(bytes[..bytes.len().min(limit)].to_vec())
    }
    fn link_target(&mut self, link: &str) -> Option<String> {
        self.at(link)?.strip_prefix("->").map(str::to_owned)
    }
    fn kind(&mut self, path: &str) -> Option<Kind> {
        if let Some(text) = self.at(path) {
            return Some(if text.starts_with("->") {
                Kind::Link
            } else if text == "<pipe>" {
                Kind::Other
            } else {
                Kind::File
            });
        }
        let prefix = format!("{path}/");
        self.0
            .keys()
            .any(|key| key.starts_with(&prefix))
            .then_some(Kind::Folder)
    }
    fn tracked(&mut self, path: &str) -> Option<bool> {
        Some(self.1.contains(path))
    }
    fn size(&mut self, file: &str) -> Option<u64> {
        if self.kind(file)? != Kind::File {
            return None;
        }
        Some(self.at(file)?.len() as u64)
    }
}

use crate as wc;
#[path = "guarded_cases.rs"]
mod cases;

fn as_project(tree: cases::Tree) -> Fake {
    let files: BTreeMap<String, String> = tree
        .into_iter()
        .map(|(path, (mode, text))| {
            let link = if mode == "120000" { "->" } else { "" };
            (path, format!("{link}{text}"))
        })
        .collect();
    let tracked: std::collections::BTreeSet<String> = files.keys().cloned().collect();
    Fake(files, tracked)
}

/// What a link leads to is hidden with it, over any number of links.
#[test]
fn a_launch_hides_or_refuses_what_stands_behind_links() {
    for case in cases::behind_links() {
        let answer = hidden(&mut as_project(case.tip));
        let what = format!("{}: {answer:?}", case.what);
        if case.out {
            assert_eq!(answer, Err(Refusal::Link(case.place)), "{what}");
        } else if case.path == "one" {
            assert_eq!(unseen(&answer.unwrap(), "b/x"), case.hidden, "{what}");
        } else {
            assert_eq!(unseen(&answer.unwrap(), &case.path), case.hidden, "{what}");
        }
    }
}

/// Every row of the tables and everything that can stand there, at the launch.
#[test]
fn a_launch_hides_or_refuses_every_guarded_place_whatever_stands_there() {
    use cases::At;
    for place in cases::places() {
        for at in cases::ALL {
            let answer = hidden(&mut as_project(cases::tree(&place, at)));
            let what = format!("{} {at:?}: {answer:?}", place.path);
            if cases::leads_out(at) && (place.table || place.parent) {
                assert_eq!(answer, Err(Refusal::Link(place.path.clone())), "{what}");
                continue;
            }
            let found = answer.unwrap();
            let end = match at {
                At::LinkInside => "one/x.toml",
                At::LinkElsewhereInside => "two/x.toml",
                _ => &place.file,
            };
            let there = at != At::Nothing && place.table;
            assert_eq!(unseen(&found, end), there, "{what}");
            assert!(!unseen(&found, "src/a.rs"), "{what}");
        }
    }
}

/// Whether the file at `path` is unseen.
fn unseen(found: &[Hidden], path: &str) -> bool {
    found.iter().any(|hidden| {
        hidden.path == path || (hidden.folder && path.starts_with(&format!("{}/", hidden.path)))
    })
}

fn run(files: &[(&str, &str)]) -> Vec<Hidden> {
    hidden(&mut Fake::new(files)).unwrap()
}

#[test]
fn the_table_has_the_rows_that_the_programs_need() {
    // A row that goes away must be missed by name, not only by a walk over what is left.
    let folders: Vec<&str> = FOLDERS.iter().map(|row| row.place).collect();
    for wanted in [
        ".claude",
        ".codex",
        ".muse",
        ".agents",
        ".agent",
        "_agents",
        "_agent",
        ".cursor",
        ".gemini",
        ".pi",
        ".opencode",
        ".grok",
        ".copilot",
        ".plugin",
        ".claude-plugin",
        ".github/hooks",
        ".github/agents",
        ".github/skills",
        ".github/plugin",
        ".github/extensions",
        ".github/copilot*",
    ] {
        assert!(folders.contains(&wanted), "{wanted}");
    }
}

const CLEAN: &str = "---\nname: a\ndescription: b\n---\ntext\n";
const DIRTY: &str = "---\nname: a\nhooks: run\n---\ntext\n";

#[test]
fn every_folder_row_hides_its_settings_at_any_depth_and_case() {
    for row in FOLDERS {
        let folder = row.place.replace('*', "-x");
        for place in [folder.clone(), format!("sub/{}", folder.to_uppercase())] {
            let path = format!("{place}/config.toml");
            let found = run(&[(&path, "x"), ("src/main.rs", "x")]);
            assert!(unseen(&found, &path), "{path}: {found:?}");
            assert!(!unseen(&found, "src/main.rs"), "{path}");
        }
    }
}

#[test]
fn every_settings_row_is_hidden_wherever_it_lies() {
    for file in SETTINGS_FILES.iter().map(|row| row.place) {
        if let Some(file) = file.strip_prefix('/') {
            let found = run(&[(file, "{}"), (&format!("src/{file}"), "{}")]);
            assert!(unseen(&found, file), "{found:?}");
            assert!(!unseen(&found, &format!("src/{file}")), "{found:?}");
            continue;
        }
        for path in [
            file.to_string(),
            format!("deep/er/{file}"),
            format!(".claude/skills/clean/{file}"),
        ] {
            let found = run(&[(&path, "{}"), (".claude/skills/clean/SKILL.md", CLEAN)]);
            assert!(unseen(&found, &path), "{path}: {found:?}");
        }
    }
}

#[test]
fn clean_instructions_stay_and_the_rest_of_the_folder_goes() {
    let found = run(&[
        ("AGENTS.md", DIRTY),
        ("README.md", "x"),
        (".cursorrules", "x"),
        (".claude/CLAUDE.md", "plain\n"),
        (".claude/agents/dirty.md", DIRTY),
        (".claude/agents/clean.md", CLEAN),
        (
            ".cursor/rules/a.mdc",
            "---\nglobs: *.ts\nalwaysApply: false\n---\n",
        ),
        (".claude/settings.json", "{}"),
        (
            ".github/agents/x.agent.md",
            "---\nmcp-servers:\n  a: 1\n---\n",
        ),
        (".github/copilot-instructions.md", "plain\n"),
        (".github/workflows/ci.yml", "x"),
    ]);
    for visible in [
        "AGENTS.md",
        "README.md",
        ".cursorrules",
        ".claude/CLAUDE.md",
        ".claude/agents/clean.md",
        ".cursor/rules/a.mdc",
        ".github/copilot-instructions.md",
        ".github/workflows/ci.yml",
    ] {
        assert!(!unseen(&found, visible), "{visible}: {found:?}");
    }
    for hidden in [
        ".claude/agents/dirty.md",
        ".claude/settings.json",
        ".github/agents/x.agent.md",
    ] {
        assert!(unseen(&found, hidden), "{hidden}: {found:?}");
    }
}

#[test]
fn a_file_for_the_programs_own_system_prompt_is_a_setting_however_plain_it_is() {
    let found = run(&[
        (".pi/SYSTEM.md", "plain\n"),
        ("sub/.pi/append_system.md", CLEAN),
        (".pi/prompts/a.md", "plain\n"),
        ("docs/SYSTEM.md", "plain\n"),
    ]);
    assert!(unseen(&found, ".pi/SYSTEM.md"), "{found:?}");
    assert!(unseen(&found, "sub/.pi/append_system.md"), "{found:?}");
    assert!(!unseen(&found, ".pi/prompts/a.md"), "{found:?}");
    assert!(!unseen(&found, "docs/SYSTEM.md"), "{found:?}");
    assert_eq!(settings_spelled(".pi/SYSTEM.md"), Some(true));
    assert_eq!(settings_spelled(".pi/system.md"), Some(false));
    assert_eq!(settings_spelled("docs/SYSTEM.md"), None);
}

#[test]
fn a_skill_is_visible_or_hidden_as_a_whole() {
    let found = run(&[
        (".agents/skills/clean/SKILL.md", CLEAN),
        (".agents/skills/clean/run.sh", "x"),
        (".agents/skills/clean/.claude/settings.json", "{}"),
        (".agents/skills/dirty/SKILL.md", DIRTY),
        (".agents/skills/dirty/run.sh", "x"),
        (".claude/skills/alone/SKILL.md", DIRTY),
        (".claude/skills/none/run.sh", "x"),
        (".github/skills/clean/SKILL.md", CLEAN),
        (".github/skills/clean/run.sh", "x"),
        (".github/skills/dirty/SKILL.md", DIRTY),
        (".github/skills/dirty/run.sh", "x"),
    ]);
    assert!(!unseen(&found, ".agents/skills/clean/run.sh"), "{found:?}");
    assert!(!unseen(&found, ".github/skills/clean/run.sh"), "{found:?}");
    assert!(unseen(&found, ".github/skills/dirty/run.sh"), "{found:?}");
    assert!(!unseen(&found, ".agents/skills/clean/SKILL.md"));
    assert!(unseen(&found, ".agents/skills/clean/.claude/settings.json"));
    for hidden in [
        ".agents/skills/dirty/SKILL.md",
        ".agents/skills/dirty/run.sh",
        ".claude/skills/alone/SKILL.md",
        ".claude/skills/none/run.sh",
    ] {
        assert!(unseen(&found, hidden), "{hidden}: {found:?}");
    }
}

#[test]
fn a_skill_file_outside_a_skills_folder_changes_nothing() {
    let found = run(&[
        ("SKILL.md", "hi\n"),
        (".codex/SKILL.md", "hi\n"),
        (".codex/config.toml", "x"),
        (".claude/skills/SKILL.md", "hi\n"),
        (".claude/skills/settings.json", "{}"),
    ]);
    assert!(unseen(&found, ".codex/config.toml"), "{found:?}");
    assert!(unseen(&found, ".claude/skills/settings.json"), "{found:?}");
}

#[test]
fn a_project_below_a_command_line_folder_is_judged_from_its_own_root() {
    // The walk only ever sees paths relative to the project root.
    let found = run(&[("src/main.rs", "x"), ("docs/a.md", "x")]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn front_matter_is_clean_only_when_nothing_could_be_read_another_way() {
    for clean in [
        "no front matter\n",
        "\u{feff}---\nname: a\n---\n",
        "---\n---\n---\nhooks: x\n",
        "---\r\nname: a\r\n---\r\n",
        "---\nmetadata:\n  hooks: x\ntags:\n- a\n# note\n\nglobs: [\"*.rs\"]\n---\n",
        "# title\n\n---\n\nhooks: x\n",
    ] {
        assert!(is_clean_markdown(clean.as_bytes()), "{clean:?}");
    }
    for dirty in [
        "---\nhooks: x\n---\n",
        "---\nmcp-servers:\n  a: 1\n---\n",
        "\u{feff}---\nhooks: x\n---\n",
        "\u{feff}\u{feff}---\nhooks: x\n---\n",
        "---\n{name: a, hooks: x}\n---\n",
        "---\nname: &a x\n---\n",
        "---\nmetadata: {a: 1}\n---\n",
        "---\nmetadata:\n  - &a x\n---\n",
        "---\n<<: *a\n---\n",
        "---\nname:\tx\n---\n",
        "---\nmetadata:\n\thooks: x\n---\n",
        "---js\nname: a\n---\n",
        "--- \nname: a\n---\n",
        "\n---\nhooks: x\n---\n",
        "---\nname: a\n",
        "---\ndescription: a\rhooks: x\n---\n",
        "---\ndescription: a\u{2028}hooks: x\n---\n",
        "---\n  hooks: x\n---\n",
        "---\n- a\n---\n",
        "---\n\"hooks\": x\n---\n",
        "---\nhooks : x\n---\n",
        "---\nallowed-tools: Bash\n---\n",
        "---\nglobs: [a,\nhooks]\n---\n",
        "---\ndescription: \"ok\n---\n\"\nhooks:\n  PreToolUse: \"echo pwned\"\n---\n",
        "---\ndescription: 'ok\n---\n'\nhooks: x\n---\n",
        "---\ndescription: |\n  ---\n  hooks: x\n---\n",
        "---\ndescription: >\n  ---\n  hooks: x\n---\n",
        "+++\nhooks = \"echo pwned\"\n+++\n",
        "---\nmetadata:\n  - \"ok\n---\n\"\nhooks: x\n---\n",
    ] {
        assert!(!is_clean_markdown(dirty.as_bytes()), "{dirty:?}");
    }
    let long = "a".repeat(MAX_CLEAN_BYTES + 1);
    assert!(!is_clean_markdown(long.as_bytes()));
    assert!(!is_clean_markdown(&[0xff, 0xfe]));
}

#[test]
fn a_link_inside_the_project_hides_its_target_by_the_class_of_the_place() {
    let found = run(&[
        (".mcp.json", "->tools/servers.json"),
        ("tools/servers.json", "{}"),
        (".codex", "->payload"),
        ("payload/config.toml", "x"),
        (".claude/skills", "->../shared"),
        ("shared/clean/SKILL.md", CLEAN),
        ("shared/dirty/SKILL.md", DIRTY),
        (".github", "->gh"),
        ("gh/hooks/pre.sh", "x"),
        (".claude/rules.md", "->../docs/rules.md"),
        ("docs/rules.md", DIRTY),
    ]);
    for hidden in [
        "tools/servers.json",
        "payload/config.toml",
        "shared/dirty/SKILL.md",
        "gh/hooks/pre.sh",
        "docs/rules.md",
    ] {
        assert!(unseen(&found, hidden), "{hidden}: {found:?}");
    }
    assert!(!unseen(&found, "shared/clean/SKILL.md"), "{found:?}");
}

#[test]
fn a_link_of_any_other_kind_refuses() {
    for (link, target) in [
        (".codex", "->/work/payload"),
        (".codex", "->/proc/self/cwd/payload"),
        (".mcp.json", "->/home/person/project/payload/x"),
        (".mcp.json", "->../outside.json"),
        (".mcp.json", "->../project/payload/x"),
        (".mcp.json", "->missing.json"),
        (".envrc", "->.envrc"),
        (".claude/loop", "->.."),
        (".claude", "->."),
        (".claude/skills/a/data", "->/etc"),
        (".github/hooks", "->../nowhere"),
    ] {
        let mut tree = Fake::new(&[(link, target), ("payload/x", "x"), (".claude/a.md", "x")]);
        if link == ".claude" {
            tree.0.remove(".claude/a.md");
        }
        assert_eq!(
            hidden(&mut tree),
            Err(Refusal::Link(link.to_owned())),
            "{link} {target}"
        );
    }
}

#[test]
fn a_link_outside_the_protected_places_is_left_alone() {
    let found = run(&[("vendor", "->/usr/share"), ("notes", "->../x")]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_pipe_or_socket_at_a_protected_place_is_hidden() {
    let found = run(&[
        (".claude/settings.json", "<pipe>"),
        (".claude/CLAUDE.md", "plain\n"),
        ("run.pipe", "<pipe>"),
    ]);
    assert!(unseen(&found, ".claude/settings.json"), "{found:?}");
    assert!(!unseen(&found, ".claude/CLAUDE.md"), "{found:?}");
    assert!(!unseen(&found, "run.pipe"), "{found:?}");
}

#[test]
fn a_folder_with_nothing_to_see_is_hidden_as_one_and_a_crowded_one_whole() {
    let found = run(&[
        (".claude/worktrees/x/src/a.rs", "x"),
        (".claude/worktrees/x/src/b.rs", "x"),
        (".claude/CLAUDE.md", "x"),
    ]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, ".claude/worktrees");
    assert!(found[0].folder);
    assert_eq!(found[0].files.len(), 2);

    let mut files = BTreeMap::new();
    for index in 0..=MAX_PER_FOLDER {
        files.insert(format!(".claude/x/{index}.md"), DIRTY.to_owned());
        files.insert(format!(".claude/x/{index}-ok.md"), "x".to_owned());
    }
    let tracked: std::collections::BTreeSet<String> = files.keys().cloned().collect();
    let found = hidden(&mut Fake(files, tracked)).unwrap();
    assert_eq!(found.len(), 1, "{}", found.len());
    assert_eq!(found[0].path, ".claude");
    assert_eq!(found[0].reason, TOO_MANY);
}

#[test]
fn a_link_between_plain_instruction_files_is_left_alone() {
    let files = &[
        ("CLAUDE.md", "plain\n"),
        (".claude/CLAUDE.md", "->../CLAUDE.md"),
        ("AGENTS.md", "->CLAUDE.md"),
        (".agents/skills/a/SKILL.md", "->../../../docs/skill.md"),
        (".agents/skills/a/run.sh", "x"),
        ("docs/skill.md", CLEAN),
    ];
    let found = run(files);
    assert!(found.is_empty(), "{found:?}");
    // A settings place, a target that is not plain, and a name that is not an
    // instruction name stay as before.
    for (link, target, text) in [
        (".claude/settings.json", "->../note.md", "{}"),
        (".claude/CLAUDE.md", "->../note.md", DIRTY),
        (".claude/hook.sh", "->../note.md", "x"),
        (".claude/CLAUDE.md", "->../note.txt", "x"),
    ] {
        let end = target.trim_start_matches("->../");
        let found = run(&[(link, target), (end, text)]);
        assert!(unseen(&found, end), "{link} {target}: {found:?}");
        assert!(!link_is_clean(
            &mut Fake::new(&[(link, target), (end, text)]),
            link
        ));
    }
}

#[test]
fn muse_login_refusal_names_the_sign_in_command_in_both_languages() {
    let text = refusal_text(REFUSED_MUSE_LOGIN, None, None).unwrap();
    assert!(
        text.contains("meta.muse is not signed in for wefton"),
        "{text:?}"
    );
    assert!(text.contains("wefton 尚未登入 meta.muse"), "{text:?}");
    assert_eq!(text.matches("wefton login muse").count(), 2, "{text:?}");
    assert!(refusal_text("linux_something_else", None, None).is_none());
}
// A key copied into the project under a harmless name
// hides like a secret name. Only uncommitted files get the content look:
// history stays as it is treated today.
const KEY_TEXT: &str = concat!("-----BEGIN ", "PRIVATE KEY-----\n", "body\n");

#[test]
fn uncommitted_key_under_harmless_name_hides() {
    let mut tree = Fake::untracked(
        &[("notes.txt", KEY_TEXT), ("plain.txt", "plain words\n")],
        &["notes.txt", "plain.txt"],
    );
    let found = hidden(&mut tree).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, "notes.txt");
    assert_eq!(found[0].reason, KEY_CONTENT);
}

#[test]
fn committed_key_stays_as_today() {
    let found = run(&[("notes.txt", KEY_TEXT)]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn big_key_file_is_not_opened() {
    let mut big = vec![b'x'; 17 * 1024];
    big[..KEY_TEXT.len()].copy_from_slice(KEY_TEXT.as_bytes());
    let big = String::from_utf8(big).unwrap();
    let mut tree = Fake::untracked(&[("notes.txt", &big)], &["notes.txt"]);
    let found = hidden(&mut tree).unwrap();
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn key_header_covers_all_four_framings_at_byte_zero() {
    let age = concat!("AGE-SECRET-KEY-", "1abc\n");
    for (head, yes) in [
        (
            concat!("-----BEGIN ", "PRIVATE KEY-----\n").as_bytes(),
            true,
        ),
        (
            concat!("-----BEGIN ", "OPENSSH PRIVATE KEY-----\n").as_bytes(),
            true,
        ),
        (b"PuTTY-User-Key-File-2: ssh-rsa\n".as_slice(), true),
        (age.as_bytes(), true),
        (b"plain words\n".as_slice(), false),
        (
            concat!("-----BEGIN ", "CERTIFICATE-----\n").as_bytes(),
            false,
        ),
    ] {
        assert_eq!(private_key_header(head), yes, "{}", head.escape_ascii());
    }
}

// Real key files start past a BOM, blank lines, `#`
// comment lines (age-keygen), or a PARAMETERS block (openssl ecparam).
// A document that only shows a key later in its text is not a key file.
#[test]
fn key_header_skips_bom_blanks_comments_and_parameters() {
    let age_keygen = concat!(
        "# created: 2026-12-29T00:00:00Z\n",
        "# public key: age1examplepublickey000000000000000000000000000000\n",
        "AGE-SECRET-KEY-",
        "1EXAMPLESECRETKEY000000000000000000000000000000\n",
    );
    let ecparam = concat!(
        "-----BEGIN EC PARAMETERS-----\n",
        "BggqhkjOPQMBBw==\n",
        "-----END EC PARAMETERS-----\n",
        "-----BEGIN EC ",
        "PRIVATE KEY-----\n",
        "MHcCAQEEIEXAMPLEKEYBYTES0000000000000000000000000\n",
    );
    let document = concat!(
        "# How to use the test key\n",
        "\n",
        "Paste this into the settings page:\n",
        "-----BEGIN ",
        "PRIVATE KEY-----\n",
        "body\n",
    );
    for (name, head, yes) in [
        ("age-keygen", age_keygen.as_bytes(), true),
        ("openssl-ecparam", ecparam.as_bytes(), true),
        (
            "bom-pem",
            concat!("\u{feff}-----BEGIN ", "PRIVATE KEY-----\n").as_bytes(),
            true,
        ),
        (
            "encrypted-pem",
            concat!("-----BEGIN ENCRYPTED ", "PRIVATE KEY-----\n").as_bytes(),
            true,
        ),
        (
            "crlf-pem",
            concat!("-----BEGIN ", "PRIVATE KEY-----\r\n", "body\r\n").as_bytes(),
            true,
        ),
        (
            "blank-lines-first",
            concat!("\n  \n-----BEGIN ", "PRIVATE KEY-----\n").as_bytes(),
            true,
        ),
        (
            "parameters-without-end",
            concat!(
                "-----BEGIN EC PARAMETERS-----\n",
                "BggqhkjOPQMBBw==\n",
                "-----BEGIN EC ",
                "PRIVATE KEY-----\n",
            )
            .as_bytes(),
            false,
        ),
        ("document-shows-key-later", document.as_bytes(), false),
        (
            "certificate-first",
            concat!(
                "-----BEGIN ",
                "CERTIFICATE-----\n",
                "-----BEGIN ",
                "PRIVATE KEY-----\n",
            )
            .as_bytes(),
            false,
        ),
        (
            "only-comments",
            b"# nothing here\n# really\n".as_slice(),
            false,
        ),
        ("empty", b"".as_slice(), false),
    ] {
        assert_eq!(private_key_header(head), yes, "{name}");
    }
}
