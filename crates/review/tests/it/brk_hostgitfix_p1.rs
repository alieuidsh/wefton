//! Repository tests pin the sealed
//! candidate parser's `--no-pager` skip (class 11). The parser itself is
//! `cfg(windows)`-only, so Linux pins the skip textually and the runtime
//! proof stays a Windows-CI job (see the report).
#![allow(missing_docs)]

const WINDOWS_CANDIDATE: &str = include_str!("../../src/review_copy/windows_candidate.rs");

/// P2 pin: `WindowsReviewGit` keeps skipping the one `--no-pager` word the
/// review argv adds before the sealed diff operation. Without the skip the
/// sealed name-list diff is refused on Windows; nothing on Linux trips it.
#[test]
fn brk_p1_class_11_windows_nopager_skip_pinned() {
    assert!(
        WINDOWS_CANDIDATE.contains("if words.first() == Some(&\"--no-pager\")"),
        "P2 pin broken: the --no-pager skip moved; update the test"
    );
}
