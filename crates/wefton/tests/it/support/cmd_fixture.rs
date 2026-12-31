use std::path::{Path, PathBuf};

pub struct Fixture {
    pub _temp: tempfile::TempDir,
    pub data: PathBuf,
    pub project: String,
}
pub fn git(repo: &Path, args: &[&str]) -> String {
    let output = wefton_testkit::git::command()
        .current_dir(repo)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
