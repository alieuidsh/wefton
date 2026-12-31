//! Guest-visible paths the Linux launcher binds for the per-turn
//! worker channel. Both ends (launcher and guest) share these so a
//! drift breaks the build instead of the sandbox.

/// Guest path of the per-turn channel socket.
pub const WORKER_CHANNEL_SOCKET: &str = "/run/wefton-worker/cli.sock";

/// Guest path of the channel helper binary.
pub const WORKER_CHANNEL_CLI: &str = "/run/wefton-worker/bin/wefton";

/// Guest path of wefton's own sandbox mark: a read-only mount every
/// sandbox wefton builds carries, and nothing else may provide. The
/// person-or-agent wall believes the kernel signs first and this mark
/// second (plus the channel, the index mount, and the `WEFTON_`
/// sandbox/binding variables), never the general look of the machine
/// (a tmpfs root, `/host`, `/work`).
pub const SANDBOX_MARK: &str = "/run/wefton-sandbox";

/// The four bubblewrap words of the mark: a read-only mount at the fixed
/// path. The process inside cannot take it away (read-only, and unmounting
/// needs a privilege the sandbox never grants).
pub fn sandbox_mark_argv() -> [String; 4] {
    ["--tmpfs", SANDBOX_MARK, "--remount-ro", SANDBOX_MARK].map(str::to_owned)
}

/// The first bubblewrap words of every sandbox: it ends with wefton, has
/// namespaces and a session of its own and no capability, stands on an empty
/// root (or on a check's image), and carries the mark. A start adds only its
/// mounts, its environment and its program after them. No other place in
/// wefton spells these words.
pub fn sandbox_base(network: bool, image: Option<&str>) -> Vec<String> {
    let mut words: Vec<String> = [
        "--die-with-parent",
        "--new-session",
        "--unshare-user",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--cap-drop",
        "ALL",
    ]
    .map(str::to_owned)
    .to_vec();
    if !network {
        words.push("--unshare-net".into());
    }
    match image {
        Some(image) => words.extend(["--ro-bind", image, "/"].map(str::to_owned)),
        None => words.extend(["--tmpfs", "/"].map(str::to_owned)),
    }
    words.extend(sandbox_mark_argv());
    words
}

/// The system folders, `/proc`, `/dev` and an empty `/tmp`: all that a fixed
/// program (a probe, a relay, the parser) needs besides itself.
pub fn sandbox_system() -> Vec<String> {
    let folders = ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64"];
    folders
        .iter()
        .flat_map(|folder| ["--ro-bind-try", folder, folder])
        .chain(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
        .map(str::to_owned)
        .collect()
}

/// Roles the product launches agents with. The host binds one of these
/// words to the turn's own channel endpoint at launch; the decision
/// table over them lives with the host dispatch.
pub const LAUNCH_ROLES: &[&str] = &["worker", "engineer", "reviewer", "researcher", "dispatcher"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandbox_stands_on_an_empty_root_or_an_image_and_ends_with_the_mark() {
        for (network, image, root) in [
            (true, None, ["--tmpfs", "/"].as_slice()),
            (false, Some("/image"), &["--ro-bind", "/image", "/"]),
        ] {
            let words = sandbox_base(network, image);
            assert_eq!(!network, words.iter().any(|word| word == "--unshare-net"));
            // A cover of the root after the mark would hide the mark.
            let (before, mark) = words.split_at(words.len() - 4);
            assert_eq!(mark, sandbox_mark_argv());
            assert!(
                before.ends_with(&root.iter().map(|word| word.to_string()).collect::<Vec<_>>())
            );
        }
    }
}
