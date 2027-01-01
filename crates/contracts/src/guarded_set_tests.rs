use super::*;
use crate::host_files::host_place;
use crate::project_autorun::is_guarded;

fn counts(path: &str, link: bool) -> bool {
    host_place(path).is_some() || is_guarded(path, link)
}

fn found(files: &[(&str, &str)]) -> GuardedSet<'static> {
    let entries = files
        .iter()
        .map(|(path, text)| {
            let mode = if text.starts_with("->") {
                "120000"
            } else {
                "100644"
            };
            (path.to_string(), (mode.to_owned(), text.replace("->", "")))
        })
        .collect();
    let blob = |oid: &str| Some(oid.as_bytes().to_vec());
    let mut commit = Commit {
        entries,
        blob: &blob,
    };
    guarded_set(&mut commit, &counts).unwrap()
}

#[test]
fn what_stands_behind_a_link_is_read_at_the_place() {
    let set = found(&[
        (".vscode/tasks.json", "->../tools/tasks.json"),
        ("tools/tasks.json", "{}"),
        ("tools/other", "x"),
        (".husky", "->one"),
        ("one", "->two"),
        ("two", "->tools/husky"),
        ("tools/husky/pre-commit", "x"),
        ("sub/.GitHub", "->../gh"),
        ("gh/workflows", "->../ci"),
        ("ci/ci.yml", "x"),
        (".cargo", "->missing/cargo"),
        ("src/a", "->b"),
        ("src/b", "x"),
    ]);
    for (path, place) in [
        ("tools/tasks.json", ".vscode/tasks.json"),
        ("one", ".husky"),
        ("two", ".husky"),
        ("tools/husky/pre-commit", ".husky/pre-commit"),
        ("gh/anything", "sub/.GitHub/anything"),
        ("ci/ci.yml", "sub/.GitHub/workflows/ci.yml"),
        ("missing/cargo/config.toml", ".cargo/config.toml"),
    ] {
        assert_eq!(set.read_as(path), [place.to_owned()].into(), "{path}");
        assert!(set.contains(path, false), "{path}");
    }
    for path in ["tools/other", "src/a", "src/b", "cicd/x"] {
        assert!(!set.contains(path, false), "{path}");
    }
    assert!(set.is_on_the_way("one") && !set.is_on_the_way("tools/husky"));
    assert_eq!(set.out().count(), 0);
}

#[test]
fn converging_folder_links_keep_both_names_of_a_nested_link() {
    let set = found(&[
        (".github", "->a"),
        ("a/instructions", "->../b"),
        ("a/other", "->../b"),
        ("b/guide.md", "->../c/guide.md"),
        ("c/guide.md", "base"),
    ]);
    let names = set.read_as("c/guide.md");
    assert_eq!(
        names,
        [
            ".github/instructions/guide.md".into(),
            ".github/other/guide.md".into()
        ]
        .into()
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| crate::review_wait::is_instruction_path(name))
            .count(),
        1
    );
}

#[test]
fn nested_folder_aliases_stop_at_the_link_limit() {
    let mut entries = Entries::from([(".github".into(), ("120000".into(), "d0".into()))]);
    for index in 0..MAX_HOPS {
        entries.insert(
            format!("d{index}/next"),
            ("120000".into(), format!("../d{}", index + 1)),
        );
    }
    let mut commit = Commit {
        entries,
        blob: &|oid| Some(oid.as_bytes().to_vec()),
    };
    assert!(guarded_set(&mut commit, &counts).is_none());
    commit.entries.remove(&format!("d{}/next", MAX_HOPS - 1));
    assert!(guarded_set(&mut commit, &counts).is_some());
}

#[test]
fn a_link_to_the_root_a_circle_and_a_way_out_have_an_end() {
    let set = found(&[(".husky", "->."), ("src/a.rs", "x")]);
    assert_eq!(
        set.read_as("src/a.rs"),
        [".husky/src/a.rs".to_owned()].into()
    );
    let set = found(&[(".husky", "->a"), ("a/again", "->../a"), ("a/x", "x")]);
    assert!(set.contains("a/x", false));
    let set = found(&[
        (".husky", "->a"),
        ("a", "->b"),
        ("b", "->a"),
        (".envrc", "->../x"),
        (".cargo", "->/etc"),
        ("etc/c", "x"),
    ]);
    let out: Vec<&String> = set.out().collect();
    assert_eq!(out, [".cargo", ".envrc", ".husky"]);
    assert!(set.is_on_the_way("b") && !set.contains("etc/c", false));
}

#[test]
fn a_name_keeps_its_bytes() {
    assert_eq!(name_of("a/\u{e9}.md".as_bytes()), "a/\u{e9}.md");
    assert_ne!(name_of(b".claude/\xff"), name_of(b".claude/\xfe"));
    assert!(counts(&name_of(b".claude/\xff"), false));
    let hidden = name_of(b"\xff");
    assert_ne!(
        name_of(hidden.as_bytes()),
        hidden,
        "no name can pose as raw bytes"
    );
    let raw = [b"100644 blob 1\t".as_slice(), b"docs/\xff\tx\0"].concat();
    assert_eq!(entries(&raw).len(), 1);
}

/// The cost on 50,000 files, in questions to the tables: without a link, with links as a project
/// of many packages has them, and with more links to one folder than are looked through.
#[test]
fn fifty_thousand_files_need_a_few_questions_each() {
    let files: Vec<(String, String)> = (0..50_000)
        .map(|n| (format!("src/d{}/f{n}.rs", n % 500), "x".to_owned()))
        .collect();
    for links in [0, 100, 1_000] {
        let mut files = files.clone();
        for n in 0..links {
            files.push((format!("m{n}/.github"), "->../src".to_owned()));
        }
        let entries = files.iter().map(|(path, text)| {
            let mode = if text == "x" { "100644" } else { "120000" };
            (path.clone(), (mode.to_owned(), text.replace("->", "")))
        });
        let blob = |oid: &str| Some(oid.as_bytes().to_vec());
        let mut commit = Commit {
            entries: entries.collect(),
            blob: &blob,
        };
        let asked = std::cell::Cell::new(0_usize);
        let counting = |path: &str, link: bool| {
            asked.set(asked.get() + 1);
            counts(path, link)
        };
        let set = guarded_set(&mut commit, &counting).unwrap();
        assert!(
            asked.get() <= links,
            "only links are asked about: {}",
            asked.get()
        );
        let hits = files.iter().filter(|(path, _)| set.contains(path, true));
        assert_eq!(hits.count(), if links == 0 { 0 } else { files.len() });
        assert!(asked.get() <= 3 * files.len(), "{links}: {}", asked.get());
    }
}
