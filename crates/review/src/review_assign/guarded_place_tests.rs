//! The guarded places at the delivery and at a reviewer's repair.
use super::instructions;
use wefton_contracts as wc;

#[path = "../../../contracts/src/guarded_cases.rs"]
mod cases;
use cases::{ALL, BASE, TIP};

/// Every row of the tables and every way a path can change there: named at the delivery,
/// and nothing that a reviewer repairs.
#[test]
fn every_change_of_a_guarded_place_is_named_and_no_reviewers_repair() {
    for place in cases::places() {
        for path in [&place.path, &place.file] {
            assert!(super::super::repair_apply::protected(path, &[]), "{path}");
        }
        for before in ALL {
            for after in ALL {
                if before == after {
                    continue;
                }
                let (base, tip) = (cases::tree(&place, before), cases::tree(&place, after));
                let mut git = |args: &[&str], input: Option<&[u8]>| {
                    cases::git(&base, &tip, args, input).ok_or_else(instructions::refused)
                };
                let changes = instructions::guarded_changes(&mut git, Some(BASE), TIP).unwrap();
                let what = format!("{} {before:?} -> {after:?}: {changes:?}", place.path);
                assert!(
                    changes
                        .instructions
                        .iter()
                        .chain(changes.host.iter().map(|(path, _)| path))
                        .any(|path| *path == place.path || *path == place.file),
                    "{what}"
                );
                assert!(!changes.kept_names().is_empty(), "{what}");
            }
        }
    }
}

/// A change behind a link of such a place is named with the place, at both doors.
#[test]
fn a_change_behind_a_link_is_named_and_no_reviewers_repair() {
    for case in cases::behind_links() {
        let mut git = |args: &[&str], input: Option<&[u8]>| {
            cases::git(&case.base, &case.tip, args, input).ok_or_else(instructions::refused)
        };
        let changes = instructions::guarded_changes(&mut git, Some(BASE), TIP).unwrap();
        let name = wc::host_files::read_as(&case.path, &case.place);
        let mut names = changes
            .instructions
            .iter()
            .chain(changes.host.iter().map(|(name, _)| name));
        assert!(
            names.any(|kept| *kept == name),
            "{}: {changes:?}",
            case.what
        );
        let guarded = instructions::Guarded::load(&mut git, TIP).unwrap();
        assert!(guarded.contains(&case.path), "{}", case.what);
    }
}
