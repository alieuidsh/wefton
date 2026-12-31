use std::{env, fs, path::Path, process::Command};

fn main() {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("Cargo supplies the manifest dir");
    let root = Path::new(&manifest).join("../..");
    emit_runtime_list(&root);
    if let Some((commit, describe, revision)) = checkout_identity(&root) {
        println!("cargo:rustc-env=WEFTON_BUILD_COMMIT={commit}");
        println!("cargo:rustc-env=WEFTON_BUILD_DESCRIBE={describe}");
        println!("cargo:rustc-env=WEFTON_BUILD_REVISION={revision}");
        for name in ["HEAD", "packed-refs", "refs/heads", "refs/tags"] {
            watch_git_path(&root, name);
        }
        if let Some(reference) = git(&root, &["symbolic-ref", "HEAD"]) {
            watch_git_path(&root, &reference);
        }
    } else {
        let archive = root.join("build-info.txt");
        if let Ok(text) = fs::read_to_string(&archive)
            && let Some(text) = single_line(&text)
        {
            println!("cargo:rerun-if-changed={}", archive.display());
            println!("cargo:rustc-env=WEFTON_BUILD_ARCHIVE={text}");
        }
    }
}

/// The short commit, `git describe` and the full commit of the checkout being built.
pub(crate) fn checkout_identity(root: &Path) -> Option<(String, String, String)> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(&top).canonicalize().ok()? != root.canonicalize().ok()? {
        return None;
    }
    let revision = git(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if !matches!(revision.len(), 40 | 64) || !revision.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let commit = revision[..12].to_owned();
    let describe =
        git(root, &["describe", "--always", "--tags", &revision]).unwrap_or_else(|| commit.clone());
    Some((commit, describe, revision.to_ascii_lowercase()))
}

fn watch_git_path(root: &Path, name: &str) {
    if let Some(path) = git(root, &["rev-parse", "--git-path", name]) {
        let path = root.join(path);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    single_line(std::str::from_utf8(&out.stdout).ok()?).map(str::to_owned)
}

fn single_line(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text)
}

fn emit_runtime_list(root: &Path) {
    let assets = root.join("assets");
    let asset = assets.join("runtime-list.envelope.json");
    let destination = Path::new(&env::var_os("OUT_DIR").expect("Cargo supplies OUT_DIR"))
        .join("runtime-list.envelope.json");
    let watched = match fs::copy(&asset, &destination) {
        Ok(_) => asset,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::write(destination, []).expect("runtime list output must be writable");
            // Cargo treats a missing path as always dirty. Watch for creation instead.
            assets
        }
        Err(error) => panic!("could not embed the runtime list: {error}"),
    };
    println!("cargo:rerun-if-changed={}", watched.display());
}
