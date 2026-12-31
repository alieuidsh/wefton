use super::*;
struct Repo(wefton_testkit::TempDir);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn new() -> Self {
        let repo = Self(wefton_testkit::TempDir::new("b107-git"));
        repo.git(&["init", "-b", "main"]);
        repo.git(&["config", "user.name", "Fixture"]);
        repo.git(&["config", "user.email", "fixture@example.invalid"]);
        repo.git(&["commit", "--allow-empty", "-m", "base"]);
        repo
    }
}
fn setup() -> (Harness, Repo) {
    let h = build_harness();
    prepare_copy(&h, WORKER, &h.target, "IDLE");
    retire(&h, WORKER);
    let repo = Repo::new();
    let base = repo.git(&["rev-parse", "HEAD"]);
    *h.git.real_git.lock().unwrap() = Some((repo.0.to_path_buf(), base));
    (h, repo)
}
fn assert_kept(h: &Harness, reason: &str) {
    let result = sweep(h, false);
    assert!(result.removed.is_empty(), "unretained work must survive");
    assert_eq!(result.kept[0].reason, reason);
    assert!(h.fs.present(&h.target));
}
#[test]
fn rv_b107_hidden_untracked_work_is_kept() {
    let (h, repo) = setup();
    repo.git(&["config", "status.showUntrackedFiles", "no"]);
    std::fs::write(repo.0.join("draft.txt"), "uncommitted work").unwrap();
    assert_kept(&h, "dirty");
}
#[test]
fn rv_b107_unpushed_other_branch_is_kept() {
    let (h, repo) = setup();
    repo.git(&["checkout", "-b", "unpublished"]);
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.git(&["checkout", "main"]);
    assert_kept(&h, "unpushed_ref:refs/heads/unpublished");
}
#[test]
fn rv_b107_unpushed_stash_is_kept() {
    let (h, repo) = setup();
    std::fs::write(repo.0.join("draft.txt"), "stashed work").unwrap();
    repo.git(&["stash", "push", "--include-untracked"]);
    assert_kept(&h, "unpushed_ref:refs/stash");
}

#[test]
fn real_git_clean_copy_is_removed() {
    let (h, _repo) = setup();
    let result = sweep(&h, false);
    assert_eq!(result.removed.len(), 1, "{:?}", result.kept);
}
#[test]
fn unpublished_tag_is_kept() {
    let (h, repo) = setup();
    repo.git(&["tag", "-a", "private-tag", "-m", "unpublished annotation"]);
    assert_kept(&h, "unpushed_ref:refs/tags/private-tag");
}
#[test]
fn detached_unpublished_head_is_kept() {
    let (h, repo) = setup();
    repo.git(&["checkout", "--detach"]);
    repo.git(&["commit", "--allow-empty", "-m", "detached work"]);
    assert_kept(&h, "unpushed_ref:HEAD");
}
#[test]
fn status_configuration_and_index_flags_cannot_hide_tracked_work() {
    let (h, repo) = setup();
    std::fs::write(repo.0.join("tracked.txt"), "original").unwrap();
    repo.git(&["add", "tracked.txt"]);
    repo.git(&["commit", "-m", "tracked baseline"]);
    h.git.real_git.lock().unwrap().as_mut().unwrap().1 = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["config", "core.fsmonitor", "true"]);
    repo.git(&["config", "core.untrackedCache", "true"]);
    repo.git(&["config", "core.ignoreStat", "true"]);
    repo.git(&["update-index", "--assume-unchanged", "tracked.txt"]);
    std::fs::write(repo.0.join("tracked.txt"), "valuable change").unwrap();
    assert_kept(&h, "dirty");
}
