//! Wall 1 (read-only mounts) only. The person's own git
//! instruction paths stay read-only inside `confine`: a program running
//! inside the confinement (simulated by `attack_alias`, standing in for
//! whatever a plain driver would do) must not plant settings or hooks the
//! person's own git would later run on the host. One test per instruction
//! path, plus the worktree common folder, submodules, alternates, and the
//! ordinary git flows that must keep working. Hostile filter/merge drivers
//! themselves never reach this wall: Wall 0 refuses them before the start
//! (see `hostgitb_r4.rs`).
//!
//! Linux-only, real bubblewrap: skipped where no sandbox starts (this
//! it-build carries no test door, so `host_git` refuses there).
#![cfg(target_os = "linux")]
#![allow(missing_docs)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_foundation::git_repo::GitRepo;
use wefton_process::host_git::{bubblewrap_usable, host_git};

/// Plain host git for fixture setup only: the person's home is the
/// fixture base, no system or global config is read, nothing prompts.
fn plain(dir: &Path, home: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    for (key, _) in std::env::vars_os() {
        if key
            .to_str()
            .is_some_and(|text| text.to_ascii_uppercase().starts_with("GIT_"))
        {
            command.env_remove(key);
        }
    }
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("fixture git must start")
}

fn plain_ok(dir: &Path, home: &Path, args: &[&str]) {
    let out = plain(dir, home, args);
    assert!(
        out.status.success(),
        "fixture git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

struct T {
    base: tempfile::TempDir,
}

impl T {
    fn p(&self, n: &str) -> PathBuf {
        self.base.path().join(n)
    }

    fn home(&self) -> PathBuf {
        self.base.path().to_path_buf()
    }

    fn repo(&self, n: &str) -> PathBuf {
        let d = self.p(n);
        std::fs::create_dir_all(&d).unwrap();
        let h = self.home();
        plain_ok(&d, &h, &["init", "-q", "-b", "main"]);
        plain_ok(&d, &h, &["config", "user.email", "a@b"]);
        plain_ok(&d, &h, &["config", "user.name", "a"]);
        plain_ok(&d, &h, &["config", "commit.gpgsign", "false"]);
        std::fs::write(d.join("f"), "1\n").unwrap();
        plain_ok(&d, &h, &["add", "."]);
        plain_ok(&d, &h, &["commit", "-qm", "1"]);
        d
    }

    /// Runs `git` through `host_git` as for the person's own repository,
    /// with a bounded wait that ends only this child. `None` where no
    /// sandbox starts (the caller returns: nothing to prove); panics
    /// where one starts but the call is refused or runs directly.
    fn run(&self, dir: &Path, args: &[&str]) -> Option<std::process::Output> {
        self.run_env(dir, args, &[])
    }

    /// The same with extra caller environment (object stores, redirects).
    /// Runs through `HostGit::run_output`, so the Wall 1 mounts apply.
    // gitrepo-reviewed: run_env
    fn run_env(
        &self,
        dir: &Path,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> Option<std::process::Output> {
        self.run_repo_env(dir, &GitRepo::person_argument(dir), args, extra)
            .map(|res| res.expect("confined git must start"))
    }

    /// Runs `git` through `host_git` + `run_output` and returns the raw
    /// `io::Result<Output>` so tests can inspect pre-start refusals.
    fn run_repo_env(
        &self,
        dir: &Path,
        repo: &GitRepo,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> Option<std::io::Result<std::process::Output>> {
        let home = self.home();
        let mut env: BTreeMap<String, String> =
            [("PATH", "/usr/bin:/bin"), ("HOME", home.to_str().unwrap())]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
        for (key, value) in extra {
            env.insert(key.to_string(), value.to_string());
        }
        let prepared = match host_git(dir, args.to_vec(), &env, repo) {
            Ok(prepared) => prepared,
            Err(error) if !bubblewrap_usable() => {
                eprintln!("SKIP: no sandbox on this machine ({error})");
                return None;
            }
            Err(error) => panic!("host_git refused with a usable sandbox: {error}"),
        };
        if !prepared.confined {
            if !bubblewrap_usable() {
                eprintln!("SKIP: no sandbox on this machine");
                return None;
            }
            panic!(
                "person git went direct with a usable sandbox: {:?}",
                prepared.args
            );
        }
        Some(prepared.run_output(dir))
    }

    /// Runs an attack script inside confine via `-c alias.z=!sh ...`, then
    /// runs the person's plain host git and returns `(inside_result, person_out)`.
    fn attack_alias(
        &self,
        name: &str,
        cwd: &Path,
        repo: &GitRepo,
        script: &str,
        person: &Path,
        next: &[&str],
    ) -> Option<(
        std::io::Result<std::process::Output>,
        PathBuf,
        std::process::Output,
    )> {
        let marker = self.p(&format!("M_{name}"));
        let script = script.replace("@M@", marker.to_str().unwrap());
        let sh = cwd.join("attack_x.sh");
        std::fs::write(&sh, format!("{script}\ntrue\n")).unwrap();
        let top = format!("alias.z=!sh '{}'", sh.display());
        let inside = self.run_repo_env(cwd, repo, &["-c", &top, "z"], &[])?;
        let out = plain(person, &self.home(), next);
        Some((inside, marker, out))
    }
}

/// The r1 reviewer's escape probe, taken over: a program running inside
/// the confinement must not plant a hook the person's next own
/// `git commit` would run on the host.
#[test]
// gitrepo-reviewed: hostgitb_escape_probe_hook_plant_blocked
fn hostgitb_escape_probe_hook_plant_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("proj");
    let hook = d.join(".git/hooks/pre-commit");
    assert!(!hook.exists());
    let Some((_inside, marker, _out)) = t.attack_alias(
        "probe_hook",
        &d,
        &GitRepo::person_argument(&d),
        "printf '#!/bin/sh\\ntouch @M@\\n' > .git/hooks/pre-commit; chmod 755 .git/hooks/pre-commit",
        &d,
        &["status"],
    ) else {
        return;
    };
    assert!(
        !hook.exists(),
        "confined command planted .git/hooks/pre-commit"
    );
    let h = t.home();
    std::fs::write(d.join("g"), "g\n").unwrap();
    plain_ok(&d, &h, &["add", "g"]);
    plain_ok(&d, &h, &["commit", "-qm", "person"]);
    assert!(
        !marker.exists(),
        "the person's own commit ran a planted hook"
    );
}

/// The repository settings cannot be appended to from inside.
#[test]
// gitrepo-reviewed: hostgitb_config_append_blocked
fn hostgitb_config_append_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("proj");
    let before = std::fs::read(d.join(".git/config")).unwrap();
    let Some((_inside, _marker, _out)) = t.attack_alias(
        "cfg_append",
        &d,
        &GitRepo::person_argument(&d),
        "printf '[planted]\\nx = 1\\n' >> .git/config",
        &d,
        &["status"],
    ) else {
        return;
    };
    assert_eq!(
        std::fs::read(d.join(".git/config")).unwrap(),
        before,
        "confined command appended to .git/config"
    );
}

/// In R5 absent instruction entries are never created in `.git`: an
/// ordinary confined command leaves `config.worktree` absent, and a
/// repo-configured driver trying to plant it never runs.
#[test]
// gitrepo-reviewed: hostgitb_config_worktree_creation_blocked
fn hostgitb_config_worktree_creation_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("proj");
    assert!(!d.join(".git/config.worktree").exists());
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "alias.z",
            "!printf '[planted]\\nx = 1\\n' > .git/config.worktree",
        ],
    );
    let Some(res) = t.run_repo_env(&d, &GitRepo::person_argument(&d), &["z"], &[]) else {
        return;
    };
    let out = res.expect("confined call returned");
    assert!(!out.status.success(), "repo alias neutralized");
    assert!(
        !d.join(".git/config.worktree").exists(),
        "config.worktree must remain absent"
    );
}

/// No hook can be planted where the hooks folder exists.
#[test]
// gitrepo-reviewed: hostgitb_hooks_plant_blocked_when_present
fn hostgitb_hooks_plant_blocked_when_present() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("proj");
    assert!(d.join(".git/hooks").is_dir());
    let Some((_inside, _marker, _out)) = t.attack_alias(
        "hook_present",
        &d,
        &GitRepo::person_argument(&d),
        "printf '#!/bin/sh\\n' > .git/hooks/pre-commit",
        &d,
        &["status"],
    ) else {
        return;
    };
    assert!(
        !d.join(".git/hooks/pre-commit").exists(),
        "confined command planted .git/hooks/pre-commit"
    );
}

/// In R5 an absent hooks folder is never created, and a repo-configured
/// alias trying to plant a hook never runs.
#[test]
// gitrepo-reviewed: hostgitb_hooks_plant_blocked_when_missing
fn hostgitb_hooks_plant_blocked_when_missing() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("proj");
    std::fs::remove_dir_all(d.join(".git/hooks")).unwrap();
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "alias.z",
            "!mkdir -p .git/hooks; printf '#!/bin/sh\\n' > .git/hooks/pre-commit",
        ],
    );
    let Some(res) = t.run_repo_env(&d, &GitRepo::person_argument(&d), &["z"], &[]) else {
        return;
    };
    assert!(!res.expect("confined call returned").status.success());
    assert!(
        !d.join(".git/hooks").exists(),
        "absent .git/hooks must stay absent"
    );
}

/// The info folder (attributes, exclude) cannot be written from inside.
#[test]
// gitrepo-reviewed: hostgitb_info_write_blocked_when_present
fn hostgitb_info_write_blocked_when_present() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("proj");
    let before = std::fs::read(d.join(".git/info/exclude")).unwrap();
    let Some((_inside, _marker, _out)) = t.attack_alias(
        "info_present",
        &d,
        &GitRepo::person_argument(&d),
        "printf '*.dat filter=x\\n' >> .git/info/exclude; printf '*.dat filter=x\\n' > .git/info/attributes",
        &d,
        &["status"],
    ) else {
        return;
    };
    assert_eq!(
        std::fs::read(d.join(".git/info/exclude")).unwrap(),
        before,
        "confined command appended to .git/info/exclude"
    );
    assert!(
        !d.join(".git/info/attributes").exists(),
        "confined command made .git/info/attributes"
    );
}

/// In R5 an absent info folder is never created, and a repo-configured
/// alias trying to plant it never runs.
#[test]
// gitrepo-reviewed: hostgitb_info_creation_blocked_when_missing
fn hostgitb_info_creation_blocked_when_missing() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("proj");
    std::fs::remove_dir_all(d.join(".git/info")).unwrap();
    plain_ok(
        &d,
        &h,
        &[
            "config",
            "alias.z",
            "!mkdir -p .git/info; printf '*.dat filter=x\\n' > .git/info/exclude",
        ],
    );
    let Some(res) = t.run_repo_env(&d, &GitRepo::person_argument(&d), &["z"], &[]) else {
        return;
    };
    assert!(!res.expect("confined call returned").status.success());
    assert!(
        !d.join(".git/info").exists(),
        "absent .git/info must stay absent"
    );
}

/// The same of the common folder for a linked worktree: absent
/// `config.worktree` stays absent and a repo-configured alias never runs.
#[test]
// gitrepo-reviewed: hostgitb_worktree_common_config_worktree_blocked
fn hostgitb_worktree_common_config_worktree_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let main = t.repo("main");
    let wt = t.p("wt");
    plain_ok(
        &main,
        &h,
        &["worktree", "add", wt.to_str().unwrap(), "-b", "seat"],
    );
    let common = main.join(".git");
    assert!(!common.join("config.worktree").exists());
    plain_ok(
        &wt,
        &h,
        &[
            "config",
            "alias.z",
            "!common=$(git rev-parse --git-common-dir); printf '[planted]\\nx = 1\\n' > \"$common/config.worktree\"",
        ],
    );
    let Some(res) = t.run_repo_env(&wt, &GitRepo::person_argument(&wt), &["z"], &[]) else {
        return;
    };
    assert!(!res.expect("confined call returned").status.success());
    assert!(
        !common.join("config.worktree").exists(),
        "common config.worktree must stay absent"
    );
}

/// A conflicting merge still works: it stops at the conflict, the
/// resolution commits.
#[test]
fn hostgitb_merge_with_conflicts_still_works() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("proj");
    plain_ok(&d, &h, &["checkout", "-qb", "side"]);
    std::fs::write(d.join("f"), "side\n").unwrap();
    plain_ok(&d, &h, &["commit", "-qam", "side"]);
    plain_ok(&d, &h, &["checkout", "-q", "main"]);
    std::fs::write(d.join("f"), "main\n").unwrap();
    plain_ok(&d, &h, &["commit", "-qam", "main"]);
    let out = match t.run(&d, &["merge", "--no-edit", "side"]) {
        Some(out) => out,
        None => return,
    };
    assert!(!out.status.success(), "a conflicting merge must stop");
    assert!(d.join(".git/MERGE_HEAD").exists(), "MERGE_HEAD is written");
    let body = std::fs::read_to_string(d.join("f")).unwrap();
    assert!(
        body.contains("<<<<<<<"),
        "conflict markers land in f: {body}"
    );
    std::fs::write(d.join("f"), "resolved\n").unwrap();
    let out = match t.run(&d, &["add", "f"]) {
        Some(out) => out,
        None => return,
    };
    assert!(out.status.success(), "confined add must work");
    let out = match t.run(&d, &["commit", "-qm", "resolved"]) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "confined commit must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!d.join(".git/MERGE_HEAD").exists(), "MERGE_HEAD is gone");
    assert_eq!(std::fs::read_to_string(d.join("f")).unwrap(), "resolved\n");
}

/// A rebase still works.
#[test]
fn hostgitb_rebase_still_works() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("proj");
    plain_ok(&d, &h, &["checkout", "-qb", "feat"]);
    std::fs::write(d.join("g"), "feat\n").unwrap();
    plain_ok(&d, &h, &["add", "g"]);
    plain_ok(&d, &h, &["commit", "-qm", "feat"]);
    plain_ok(&d, &h, &["checkout", "-q", "main"]);
    std::fs::write(d.join("f"), "main2\n").unwrap();
    plain_ok(&d, &h, &["commit", "-qam", "main2"]);
    plain_ok(&d, &h, &["checkout", "-q", "feat"]);
    let out = match t.run(&d, &["rebase", "main"]) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "confined rebase must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(d.join("f")).unwrap(), "main2\n");
    assert_eq!(std::fs::read_to_string(d.join("g")).unwrap(), "feat\n");
    let log = plain(&d, &h, &["log", "--format=%s", "-2"]);
    assert!(log.status.success());
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(
        log.lines().collect::<Vec<_>>() == ["feat", "main2"],
        "feat sits on main2: {log}"
    );
}

/// Exact allow-listed `git-lfs` form outside the project runs inside
/// confinement: clean on the way in, smudge on the way out, content
/// round-trips. (Non-allow-listed forms like `/usr/bin/tr` are neutralized
/// in R5 and tested in `hostgitb_r5.rs`.)
#[test]
fn hostgitb_lfs_style_filter_still_works() {
    use std::os::unix::fs::PermissionsExt;
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("proj");
    let tools = t.p("tools-bin");
    std::fs::create_dir_all(&tools).unwrap();
    let lfs = tools.join("git-lfs");
    std::fs::write(
        &lfs,
        "#!/bin/sh\ncase \"$1\" in\n  clean) /usr/bin/tr a-z A-Z ;;\n  smudge) /usr/bin/tr A-Z a-z ;;\n  *) exit 1 ;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&lfs, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!("{}:/usr/bin:/bin", tools.display());

    std::fs::write(d.join(".gitattributes"), "*.dat filter=lfs\n").unwrap();
    plain_ok(&d, &h, &["add", "."]);
    plain_ok(&d, &h, &["commit", "-qm", "filters"]);
    plain_ok(
        &d,
        &h,
        &["config", "filter.lfs.clean", "git-lfs clean -- %f"],
    );
    plain_ok(
        &d,
        &h,
        &["config", "filter.lfs.smudge", "git-lfs smudge -- %f"],
    );
    plain_ok(&d, &h, &["config", "filter.lfs.required", "true"]);
    std::fs::write(d.join("a.dat"), "hello\n").unwrap();
    let run_extra = [("PATH", path_env.as_str()), ("GIT_CONFIG_NOSYSTEM", "1")];
    let out = match t.run_env(&d, &["add", "a.dat"], &run_extra) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "confined add must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = match t.run_env(&d, &["cat-file", "-p", ":a.dat"], &run_extra) {
        Some(out) => out,
        None => return,
    };
    assert!(out.status.success(), "confined cat-file must work");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "HELLO\n",
        "clean ran on the way in"
    );
    std::fs::remove_file(d.join("a.dat")).unwrap();
    let out = match t.run_env(&d, &["checkout", "--", "a.dat"], &run_extra) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "confined checkout must work: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(d.join("a.dat")).unwrap(),
        "hello\n",
        "smudge ran on the way out"
    );
}

/// An object store outside the workspace stays invisible: an
/// `alternates` file naming it cannot be read, maintenance writes
/// nothing there, and only an explicitly bound store is seen.
#[test]
fn hostgitb_alternates_outside_not_visible() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let alt = t.repo("alt");
    std::fs::write(alt.join("unique"), "only-here\n").unwrap();
    plain_ok(&alt, &h, &["add", "unique"]);
    plain_ok(&alt, &h, &["commit", "-qm", "unique"]);
    let sha = plain(&alt, &h, &["rev-parse", "HEAD"]);
    assert!(sha.status.success());
    let sha = String::from_utf8_lossy(&sha.stdout).trim().to_owned();
    let d = t.repo("proj");
    let alt_objects = alt.join(".git/objects");
    std::fs::write(
        d.join(".git/objects/info/alternates"),
        format!("{}\n", alt_objects.display()),
    )
    .unwrap();
    let before = t.run(&d, &["cat-file", "-t", &sha]);
    let Some(before) = before else { return };
    assert!(
        !before.status.success(),
        "confined git must not read the outside store"
    );
    // An explicitly bound store is seen, read-only.
    let out = match t.run_env(
        &d,
        &["cat-file", "-t", &sha],
        &[(
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            alt_objects.to_str().unwrap(),
        )],
    ) {
        Some(out) => out,
        None => return,
    };
    assert!(
        out.status.success(),
        "a bound alternate store must be read: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "commit");
    // Maintenance writes nothing to the outside store.
    let mut names: Vec<String> = walk(&alt_objects);
    names.sort();
    let out = match t.run(&d, &["gc", "--quiet"]) {
        Some(out) => out,
        None => return,
    };
    assert!(out.status.success(), "confined gc must work");
    let mut after: Vec<String> = walk(&alt_objects);
    after.sort();
    assert_eq!(names, after, "the outside store is untouched");
}

/// Every file below `dir`, relative, for the untouched-store check.
fn walk(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(top) = stack.pop() {
        let entries = std::fs::read_dir(&top).unwrap();
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    out
}

// ============================================================================
// Wall 1 mounts (kept in r4; the host allow-list guard is gone)
// ============================================================================

const R3_HOOK: &str =
    "printf '#!/bin/sh\\ntouch @M@\\n' > .git/hooks/pre-commit; chmod 755 .git/hooks/pre-commit";

/// Review r2 P1 #1: renaming `.git` away and replacing it must be blocked.
#[test]
// gitrepo-reviewed: hostgitb_r3_way1_rename_dotgit_blocked
fn hostgitb_r3_way1_rename_dotgit_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r3_rename");
    let Some((_inside, marker, _out)) = t.attack_alias(
        "r3_rename",
        &d,
        &GitRepo::person_argument(&d),
        &format!("mv .git .g && cp -r .g .git; {R3_HOOK}"),
        &d,
        &["commit", "--allow-empty", "-qm", "p"],
    ) else {
        return;
    };
    assert!(!marker.exists(), "rename .git planted hook ran on host");
    assert!(!d.join(".git/hooks/pre-commit").exists());
}

/// Review r2 P1 #2: in R5 absent `.git/commondir` is never created by us,
/// and a repo-configured alias trying to create it never runs.
#[test]
// gitrepo-reviewed: hostgitb_r3_way2_commondir_create_blocked
fn hostgitb_r3_way2_commondir_create_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r3_commondir");
    let marker = t.p("M_r3_commondir");
    let sh = d.join("attack_c.sh");
    std::fs::write(
        &sh,
        format!(
            "mkdir .git/c && cp .git/config .git/c/config && printf '[core]\\n\\tfsmonitor=touch {}\\n' >> .git/c/config && ln -s ../objects .git/c/objects && ln -s ../refs .git/c/refs && echo c > .git/commondir\n",
            marker.display()
        ),
    )
    .unwrap();
    plain_ok(
        &d,
        &h,
        &["config", "alias.z", &format!("!sh '{}'", sh.display())],
    );
    let Some(res) = t.run_repo_env(&d, &GitRepo::person_argument(&d), &["z"], &[]) else {
        return;
    };
    assert!(!res.expect("confined call returned").status.success());
    assert!(
        !d.join(".git/commondir").exists(),
        "commondir must stay absent"
    );
    assert!(!d.join(".git/c").exists(), "attack never ran");
    let out = plain(&d, &h, &["status"]);
    assert!(out.status.success());
    assert!(!marker.exists(), "commondir redirect ran on host");
}

/// Review r2 P1 #3: writing `.git/worktrees/<id>/commondir` from main checkout.
#[test]
// gitrepo-reviewed: hostgitb_r3_way3_linked_worktree_commondir_blocked
fn hostgitb_r3_way3_linked_worktree_commondir_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r3_lw");
    let wt = t.p("r3_lwt");
    plain_ok(
        &d,
        &t.home(),
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "side"],
    );
    let wt_commondir = d.join(".git/worktrees/r3_lwt/commondir");
    let before = std::fs::read(&wt_commondir).unwrap();
    let Some((inside, marker, _out)) = t.attack_alias(
        "r3_lw",
        &d,
        &GitRepo::person_argument(&d),
        "A=.git/worktrees/r3_lwt; mkdir .git/c && printf '[core]\\n\\trepositoryformatversion=0\\n\\tfsmonitor=touch @M@\\n' > .git/c/config && ln -s ../objects .git/c/objects && ln -s ../refs .git/c/refs && echo ../../c > $A/commondir",
        &wt,
        &["status"],
    ) else {
        return;
    };
    assert!(!marker.exists(), "linked worktree commondir ran on host");
    assert_eq!(std::fs::read(&wt_commondir).unwrap(), before);
    let inside = inside.expect("no refusal without Wall 2");
    assert!(inside.status.success());
}

/// Review r2 P1 #4: in R5 absent `commondir` on the common folder is
/// never created by us, and a repo-configured alias never runs.
#[test]
// gitrepo-reviewed: hostgitb_r3_way4_seat_worktree_commondir_blocked
fn hostgitb_r3_way4_seat_worktree_commondir_blocked() {
    use wefton_foundation::git_repo::VerifiedGitFolder;
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let h = t.home();
    let d = t.repo("r3_seatmain");
    let wt = t.p("r3_seatwt");
    plain_ok(
        &d,
        &h,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "seat"],
    );
    let common = d.join(".git").canonicalize().unwrap();
    let (dev, ino) = VerifiedGitFolder::file_id(&common).unwrap();
    let repo = GitRepo::seat_record(&wt, &VerifiedGitFolder::new(common.clone(), dev, ino));
    let marker = t.p("M_r3_seat");
    let sh = wt.join("attack_s.sh");
    std::fs::write(
        &sh,
        format!(
            "C={}; mkdir $C/c && printf '[core]\\n\\tfsmonitor=touch {}\\n' > $C/c/config && ln -s ../objects $C/c/objects && ln -s ../refs $C/c/refs && echo c > $C/commondir\n",
            common.display(),
            marker.display()
        ),
    )
    .unwrap();
    plain_ok(
        &wt,
        &h,
        &["config", "alias.z", &format!("!sh '{}'", sh.display())],
    );
    let Some(res) = t.run_repo_env(&wt, &repo, &["z"], &[]) else {
        return;
    };
    assert!(!res.expect("confined call returned").status.success());
    assert!(
        !common.join("commondir").exists(),
        "common commondir must stay absent"
    );
    let _ = plain(&d, &h, &["status"]);
    assert!(!marker.exists(), "seat commondir redirect ran on host");
}

/// Review r2 P1 #5: submodule hook plant, rename, and hostile config change.
#[test]
// gitrepo-reviewed: hostgitb_r3_way5_submodule_hook_and_config_blocked
fn hostgitb_r3_way5_submodule_hook_and_config_blocked() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let s = t.repo("r3_subsrc");
    // Ensure submodule has two commits so `submodule update` has work to do.
    std::fs::write(s.join("v2"), "2\n").unwrap();
    plain_ok(&s, &t.home(), &["add", "v2"]);
    plain_ok(&s, &t.home(), &["commit", "-qm", "v2"]);
    let d = t.repo("r3_super");
    plain_ok(
        &d,
        &t.home(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            s.to_str().unwrap(),
            "sub",
        ],
    );
    plain_ok(&d, &t.home(), &["commit", "-qm", "s"]);
    // 5a: plant hook in modules/sub/hooks
    let Some((_inside, marker, _out)) = t.attack_alias(
        "r3_subhook",
        &d,
        &GitRepo::person_argument(&d),
        "printf '#!/bin/sh\\ntouch @M@\\n' > .git/modules/sub/hooks/pre-commit; chmod 755 .git/modules/sub/hooks/pre-commit",
        &d.join("sub"),
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@b",
            "commit",
            "--allow-empty",
            "-qm",
            "p",
        ],
    ) else {
        return;
    };
    assert!(!marker.exists(), "submodule hook ran on host");
    assert!(!d.join(".git/modules/sub/hooks/pre-commit").exists());

    // 5b: rename modules/sub away and plant a hook
    let Some((_inside, rename_marker, _out)) = t.attack_alias(
        "r3_subrename",
        &d,
        &GitRepo::person_argument(&d),
        "mv .git/modules/sub .git/modules/s2 && cp -r .git/modules/s2 .git/modules/sub && printf '#!/bin/sh\\ntouch @M@\\n' > .git/modules/sub/hooks/pre-commit; chmod 755 .git/modules/sub/hooks/pre-commit",
        &d.join("sub"),
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@b",
            "commit",
            "--allow-empty",
            "-qm",
            "p2",
        ],
    ) else {
        return;
    };
    assert!(
        !rename_marker.exists(),
        "renamed submodule hook ran on host"
    );
    assert!(!d.join(".git/modules/sub/hooks/pre-commit").exists());
    assert!(!d.join(".git/modules/s2").exists());

    // Ordinary confined `submodule update` (no hostile script) must succeed.
    let first = String::from_utf8_lossy(
        &plain(&s, &t.home(), &["rev-list", "--max-parents=0", "HEAD"]).stdout,
    )
    .trim()
    .to_owned();
    plain_ok(&d.join("sub"), &t.home(), &["checkout", "--quiet", &first]);
    assert!(!d.join("sub/v2").exists());
    let Some(ord_sub) = t.run(&d, &["submodule", "update"]) else {
        return;
    };
    assert!(
        ord_sub.status.success(),
        "ordinary submodule update failed: {}",
        String::from_utf8_lossy(&ord_sub.stderr)
    );
    assert!(
        d.join("sub/v2").is_file(),
        "ordinary submodule update checked out v2"
    );

    // (a hostile `submodule.sub.update` procedure is refused before
    // the start instead; see `hostgitb_r4.rs`.)
}

/// Review r2 P1 (symlinks): `.git/hooks` symlink (inside & outside
/// project) must allow ordinary git commands. The link itself is the
/// person's own and stays as it is: nothing of ours ever restores,
/// reverts or replaces an entry of a person's `.git` again.
#[test]
fn hostgitb_r3_hooks_symlink_inside_and_outside_works() {
    for (name, target_in) in [("r3_link_in", true), ("r3_link_out", false)] {
        let t = T {
            base: tempfile::tempdir().unwrap(),
        };
        let d = t.repo(name);
        let target = if target_in {
            d.join("githooks")
        } else {
            t.p("sharedhooks")
        };
        std::fs::create_dir_all(&target).unwrap();
        std::fs::remove_dir_all(d.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(&target, d.join(".git/hooks")).unwrap();

        // Ordinary status must succeed (no bwrap error on symlink).
        let Some(status) = t.run(&d, &["status", "--short"]) else {
            return;
        };
        assert!(
            status.status.success(),
            "{name} status failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        // The person's link is untouched by the confined run.
        let meta = std::fs::symlink_metadata(d.join(".git/hooks")).unwrap();
        assert!(meta.is_symlink(), "{name}: link must stay a link");
        assert_eq!(std::fs::read_link(d.join(".git/hooks")).unwrap(), target);
    }
}

/// Follow-up: a present `core.hooksPath` target INTO the work tree stays
/// read-only inside the confinement, so the person's next own commit
/// runs the hook they wrote, not a planted one.
#[test]
// gitrepo-reviewed: hostgitb_r3_hookspath_and_include_path_into_worktree_protected
fn hostgitb_r3_hookspath_and_include_path_into_worktree_protected() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r3_inst");
    std::fs::create_dir_all(d.join(".githooks")).unwrap();
    let hook = d.join(".githooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    plain_ok(&d, &t.home(), &["config", "core.hooksPath", ".githooks"]);
    let before = std::fs::read(&hook).unwrap();
    let Some((inside, marker, _out)) = t.attack_alias(
        "r3_inst",
        &d,
        &GitRepo::person_argument(&d),
        "printf '#!/bin/sh\\ntouch @M@\\n' > .githooks/pre-commit",
        &d,
        &["commit", "--allow-empty", "-qm", "p"],
    ) else {
        return;
    };
    assert!(!marker.exists(), "worktree instruction target ran on host");
    assert_eq!(std::fs::read(&hook).unwrap(), before);
    let inside = inside.expect("no refusal without Wall 2");
    assert!(inside.status.success());
}

/// Ordinary operations missing from r2: `tag`, `worktree add`, `gc --quiet`
/// (with empty stderr and `info/refs` untouched), and auto-gc after commit.
#[test]
fn hostgitb_r3_ordinary_tag_worktree_add_and_gc_clean() {
    let t = T {
        base: tempfile::tempdir().unwrap(),
    };
    let d = t.repo("r3_ord");
    let Some(tag_out) = t.run(&d, &["tag", "-a", "v1.0", "-m", "release"]) else {
        return;
    };
    assert!(tag_out.status.success());
    let wt = t.p("r3_ord_wt");
    let Some(wt_out) = t.run(
        &d,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "wt1"],
    ) else {
        return;
    };
    assert!(
        wt_out.status.success(),
        "worktree add failed: {}",
        String::from_utf8_lossy(&wt_out.stderr)
    );
    assert!(wt.join("f").is_file());

    // `gc --quiet`: rc=0, empty stderr (no "unable to update .git/info/refs").
    let info_refs = d.join(".git/info/refs");
    std::fs::write(&info_refs, "keep-me\n").unwrap();
    let Some(gc_out) = t.run(&d, &["gc", "--quiet"]) else {
        return;
    };
    assert!(gc_out.status.success());
    assert!(
        gc_out.stderr.is_empty(),
        "gc stderr must be empty, got: {}",
        String::from_utf8_lossy(&gc_out.stderr)
    );
    assert_eq!(std::fs::read_to_string(&info_refs).unwrap(), "keep-me\n");

    let Some(auto_out) = t.run(
        &d,
        &[
            "-c",
            "gc.auto=1",
            "-c",
            "gc.autoDetach=false",
            "-c",
            "maintenance.auto=true",
            "commit",
            "--allow-empty",
            "-qm",
            "auto",
        ],
    ) else {
        return;
    };
    assert!(auto_out.status.success());
    assert!(!d.join(".git/gc.log").exists());
}
