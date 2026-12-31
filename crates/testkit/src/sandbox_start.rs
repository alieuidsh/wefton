//! A sandbox that a test starts itself.
//!
//! A test that expects a refusal needs a sandbox that really started: without
//! one nothing can be read or written either. So the guest says a word first,
//! and only what comes after that word is an answer.

use std::path::{Path, PathBuf};

/// The first word of a guest: the sandbox stands, its script runs.
pub const GUEST_WORD: &str = "wefton-guest-started";

/// What a guest writes to standard error when the view hides the plain file.
const VIEW_MISSING: &str = "wefton-view-does-not-reach-the-fixture";

/// A shell script that says [`GUEST_WORD`] first.
pub fn guest_script(script: &str) -> String {
    format!("echo {GUEST_WORD}; {script}")
}

/// What came out of a sandbox that really started: `streams` names the standard
/// output and error of `out`.
///
/// # Panics
/// With the launcher's last words when the guest never said its word, and when
/// the guest of an [`InView`] fixture could not read its plain file.
pub fn started<T>(streams: fn(&T) -> (&[u8], &[u8]), out: T) -> T {
    let (said, words) = streams(&out);
    let words = String::from_utf8_lossy(words);
    assert!(!words.contains(VIEW_MISSING), "{words}");
    assert!(
        said.starts_with(GUEST_WORD.as_bytes()),
        "the sandbox did not start: {words}"
    );
    out
}

/// The folder of a test whose guest must not reach a secret, where the view does
/// reach: the test shows the folder ([`InView::shown`]), a plain file lies beside
/// the secret, and a guest that cannot read that one fails the test. So a secret
/// is never out of reach for another reason than the one the test is about.
#[derive(Debug)]
pub struct InView {
    folder: PathBuf,
    plain: PathBuf,
    _held: tempfile::TempDir,
}

impl InView {
    /// A new folder beside the test program.
    ///
    /// # Panics
    /// When the folder cannot be made.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let program = std::env::current_exe().expect("the test program has a path");
        let beside = program.parent().expect("the test program lies in a folder");
        let held = tempfile::tempdir_in(beside).expect("a folder beside the test program");
        let folder = held.path().canonicalize().expect("the folder exists");
        let plain = folder.join("plain");
        std::fs::write(&plain, "plain\n").expect("the plain file is written");
        Self {
            folder,
            plain,
            _held: held,
        }
    }

    /// The folder, without links in its path.
    pub fn path(&self) -> &Path {
        &self.folder
    }

    /// The view entry that shows the folder.
    pub fn shown(&self) -> wefton_contracts::isolation_plan::MountPlanEntry {
        let path = self.folder.to_str().expect("the folder's path is text");
        wefton_contracts::isolation_plan::MountPlanEntry {
            source: path.to_owned(),
            target: format!("/host{path}"),
            access: wefton_contracts::isolation_plan::MountAccess::ReadOnly,
            alias: None,
        }
    }

    /// `script` for a guest with the host view: it says its word, reads the
    /// plain file, and only then goes on.
    pub fn script(&self, script: &str) -> String {
        guest_script(&format!(
            "cat '/host{}' >/dev/null || {{ echo {VIEW_MISSING} >&2; exit 97; }}; {script}",
            self.plain.display()
        ))
    }
}

/// The streams of a plain command, for [`started`].
pub fn output_streams(out: &std::process::Output) -> (&[u8], &[u8]) {
    (&out.stdout, &out.stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "the sandbox did not start: bwrap: Unknown option")]
    fn a_guest_that_says_nothing_is_no_refusal() {
        let out = (String::new(), "bwrap: Unknown option".to_owned());
        started(
            |out: &(String, String)| (out.0.as_bytes(), out.1.as_bytes()),
            out,
        );
    }

    /// The guest script of a fixture, run here with `/host` cut off or not.
    #[cfg(unix)]
    fn guest(view: &InView, reaches: bool) -> std::process::Output {
        let script = view.script("cat /no/secret");
        let script = script.replace("/host", if reaches { "" } else { "/no/host" });
        std::process::Command::new("sh")
            .args(["-c", &script])
            .output()
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_refusal_counts_where_the_view_reaches() {
        let view = InView::new();
        assert!(!view.path().starts_with("/tmp"), "{:?}", view.path());
        let out = started(output_streams, guest(&view, true));
        assert!(!out.status.success());
    }

    #[cfg(unix)]
    #[test]
    #[should_panic(expected = "wefton-view-does-not-reach-the-fixture")]
    fn a_secret_out_of_reach_anyway_proves_nothing() {
        let view = InView::new();
        started(output_streams, guest(&view, false));
    }

    #[test]
    fn the_word_comes_before_the_script() {
        assert_eq!(guest_script("exit 3"), "echo wefton-guest-started; exit 3");
    }
}
