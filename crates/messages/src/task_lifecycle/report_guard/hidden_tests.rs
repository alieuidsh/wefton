use super::*;
use wefton_contracts as wc;

#[path = "../../../../contracts/src/guarded_cases.rs"]
mod cases;
use cases::{ALL, At, BASE, TIP, is_link, leads_out, places, tree};

/// Every row of the tables and every way a path can change there, at the report.
#[test]
fn a_report_refuses_every_change_of_a_hidden_place_and_every_link_out_of_the_project() {
    let mut seen = 0;
    for place in places() {
        for before in ALL {
            for after in ALL {
                if before == after {
                    continue;
                }
                let (base, tip) = (tree(&place, before), tree(&place, after));
                let git = |_: &Path, args: &[&str]| {
                    cases::git(&base, &tip, args, None).ok_or_else(unconfirmed)
                };
                let answer = refused(&git, Path::new("/seat"), None, BASE, TIP);
                let guarded = place.table || place.parent;
                let wanted = guarded
                    && (is_link(before)
                        || leads_out(after)
                        || place.table && before != At::Nothing);
                let what = format!("{} {before:?} -> {after:?}: {answer:?}", place.path);
                match answer {
                    // The start commit itself holds a link out of the project.
                    Err(CheckError::Machine(error)) => panic!("no trouble: {error:?}"),
                    Err(CheckError::Refused(refusal)) => {
                        let error = refusal.into_error();
                        assert!(guarded && leads_out(before), "{what}");
                        assert!(error.message.contains(&place.path), "{what}");
                    }
                    Ok(paths) => {
                        assert!(!(guarded && leads_out(before)), "{what}");
                        assert_eq!(!paths.is_empty(), wanted, "{what}");
                        assert!(
                            paths
                                .iter()
                                .all(|path| *path == place.path || *path == place.file),
                            "{what}"
                        );
                    }
                }
                seen += 1;
            }
        }
    }
    assert!(seen > 1_500, "{seen}");
}

type Files<'a> = &'a [(&'a str, &'a str)];

fn answer(base: Files<'_>, tip: Files<'_>, repo: bool) -> Vec<String> {
    let commit = |files: Files<'_>| -> cases::Tree {
        files
            .iter()
            .map(|(path, text)| {
                let node = match text.strip_prefix("->") {
                    Some(target) => ("120000", target.to_owned()),
                    None => ("100644", (*text).to_owned()),
                };
                ((*path).to_owned(), node)
            })
            .collect()
    };
    let (base, tip) = (commit(base), commit(tip));
    let git = |_: &Path, args: &[&str]| cases::git(&base, &tip, args, None).ok_or_else(unconfirmed);
    // The project stands at the start commit: the stand-in answers `HEAD` with it.
    let repo = repo.then_some(Path::new("/repo"));
    match refused(&git, Path::new("/seat"), repo, BASE, TIP) {
        Ok(paths) => paths,
        Err(CheckError::Refused(refusal)) => vec![refusal.into_error().message],
        Err(CheckError::Machine(error)) => panic!("{error:?}"),
    }
}

/// The report refuses what the launch hides behind a link, whether or not the project is at hand.
#[test]
fn a_report_refuses_what_stands_behind_the_links_of_a_hidden_place() {
    for case in cases::behind_links() {
        let git = |_: &Path, args: &[&str]| {
            cases::git(&case.base, &case.tip, args, None).ok_or_else(unconfirmed)
        };
        for repo in [None, Some(Path::new("/repo"))] {
            let paths = refused(&git, Path::new("/seat"), repo, BASE, TIP).unwrap();
            let what = format!("{} {repo:?}: {paths:?}", case.what);
            assert_eq!(!paths.is_empty(), case.hidden, "{what}");
            assert!(
                paths
                    .iter()
                    .all(|path| *path == case.path || *path == case.place),
                "{what}"
            );
        }
    }
}

/// What changes behind a link counts like the link, whether or not the project is at hand.
#[test]
fn a_change_behind_a_link_of_a_guarded_place_is_refused() {
    const CLEAN: (&str, &str) = (".claude/CLAUDE.md", "->../CLAUDE.md");
    let dirty = "---\nhooks: evil\n---\n";
    for repo in [false, true] {
        let cases: &[(Files<'_>, Files<'_>, &str)] = &[
            // The file behind a clean link goes, or is no plain instruction any more.
            (&[CLEAN, ("CLAUDE.md", "x")], &[CLEAN], ".claude/CLAUDE.md"),
            (
                &[CLEAN, ("CLAUDE.md", "x")],
                &[CLEAN, ("CLAUDE.md", dirty)],
                ".claude/CLAUDE.md",
            ),
        ];
        for (base, tip, named) in cases {
            let paths = answer(base, tip, repo);
            assert!(
                paths.iter().any(|path| path == named),
                "{repo} {tip:?}: {paths:?}"
            );
        }
        // An ordinary edit of the file behind a clean link stays an ordinary change.
        let plain = answer(
            &[CLEAN, ("CLAUDE.md", "x")],
            &[CLEAN, ("CLAUDE.md", "y")],
            repo,
        );
        assert!(plain.is_empty(), "{plain:?}");
    }
}

/// A link whose name is no text, at a guarded place, that leads out of the project.
#[test]
fn a_name_that_is_no_text_counts_by_its_bytes() {
    let git = |_: &Path, args: &[&str]| -> Result<Vec<u8>, WeftonError> {
        Ok(match args {
            ["diff", ..] => b"A\0.claude/\xff\0".to_vec(),
            ["cat-file", ..] => b"/work/payload".to_vec(),
            _ if args.contains(&TIP) => b"120000 blob 1\t.claude/\xff\0".to_vec(),
            _ => Vec::new(),
        })
    };
    let paths = refused(&git, Path::new("/seat"), None, BASE, TIP).unwrap();
    assert_eq!(paths, [guarded_set::name_of(b".claude/\xff")]);
}

#[test]
fn sha256_base_oid_is_accepted_by_report_guard() {
    let sha256_base = "a".repeat(64);
    let sha256_tip = "b".repeat(64);
    assert!(
        super::super::oid(&sha256_base),
        "report_guard::oid must accept 64-char SHA-256 commits"
    );
    assert!(super::super::oid(&sha256_tip));
    assert!(!super::super::oid(&"a".repeat(39)));
    assert!(!super::super::oid(&"a".repeat(63)));
    assert!(!super::super::oid(&"g".repeat(64)));
}
