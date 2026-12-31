use super::{fixture, git, never_unbuilt_or_panicking, open_args, stderr, with_flag};
use std::os::unix::ffi::OsStrExt;

#[test]
fn a_refused_open_of_a_second_repository_widens_no_approved_root() {
    let fixture = fixture();
    let other = tempfile::tempdir().unwrap();
    let second = other.path().canonicalize().unwrap().join("second");
    std::fs::create_dir(&second).unwrap();
    git(&second, &["init", "-q"]);
    std::fs::write(second.join("one.txt"), "one").unwrap();
    git(&second, &["add", "one.txt"]);
    git(&second, &["commit", "-qm", "one"]);
    let roots = || -> serde_json::Value {
        let bytes = std::fs::read(fixture.data.join("sandbox/approved-roots.json")).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    };
    let before = roots();
    let flags = with_flag(&fixture.flags(), "--repo", second.to_str().unwrap());
    let output = fixture.run(&open_args(&flags));
    never_unbuilt_or_panicking(&output);
    assert!(!output.status.success(), "{}", stderr(&output));
    assert_eq!(roots(), before);
}

#[test]
fn an_environment_value_that_is_not_text_does_not_crash_the_open() {
    let fixture = fixture();
    let output = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .current_dir(&fixture.repo)
        .env("UNRELATED_BYTES", std::ffi::OsStr::from_bytes(b"\xff\xfe"))
        .args(["project", "open", "--actor", "human:test", "--data-dir"])
        .arg(&fixture.data)
        .output()
        .unwrap();
    assert!(!stderr(&output).contains("panicked"), "{}", stderr(&output));
}

#[test]
fn repository_url_with_userinfo_is_refused_without_persisting_it() {
    fn scan(path: &std::path::Path, needle: &[u8]) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, needle);
            } else if path.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                assert!(
                    !bytes.windows(needle.len()).any(|part| part == needle),
                    "{}",
                    path.display()
                );
            }
        }
    }
    let fixture = fixture();
    let pw = "made-up-pw-4941";
    let repo = format!("https://test:{pw}@example.invalid/repo");
    let flags = with_flag(&fixture.flags(), "--repo", &repo);
    let output = fixture.run(&open_args(&flags));
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("credential helper"),
        "{}",
        stderr(&output)
    );
    scan(&fixture.data, pw.as_bytes());
}
