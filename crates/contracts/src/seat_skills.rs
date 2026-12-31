//! Where the approved skills of a turn stand: on the host, in every sandbox,
//! and in the folder the agent's program reads by itself.
use std::path::{Path, PathBuf};

/// The most skills picked for the program's own discovery folder.
pub const MAX: usize = 8;
/// Below the data folder: one folder per agent, filled for each turn.
pub const HOST_DIR: &str = "seat-skills";
/// The same folder, read-only, in the sandbox of every runtime.
pub const GUEST_DIR: &str = "/opt/wefton/skills";
/// Outside the program's discovery roots so only the picks load automatically.
pub const OTHER_GUEST_DIR: &str = "/opt/wefton/other-skills";
/// Antigravity's isolated, read-only skill workspace.
pub const AGY_WORKSPACE: &str = "/opt/wefton/agy-skills";

/// The folder on the host for `agent`, or none when the id is no plain name.
pub fn host_dir(data: &Path, agent: &str) -> Option<PathBuf> {
    let plain = !agent.is_empty()
        && agent.len() <= 128
        && agent
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    plain.then(|| data.join(HOST_DIR).join(agent))
}

/// Sibling of a host_dir. A dot cannot occur in an agent id.
pub fn other_dir(seat: &Path) -> PathBuf {
    seat.with_extension("other")
}

/// The folder below the seat's own home in which a program looks for skills.
/// A runtime without a row finds the names and paths in its pack:
/// - agy gets its own workspace with `--add-dir` while slash commands stay off;
/// - pi gets the folder by its `--skill` option in the runtime record;
/// - of a community program wefton knows no folder.
pub fn program_folder(runtime_id: &str) -> Option<&'static str> {
    match runtime_id {
        // Codex: its user folder. Muse 1.4.28 and Copilot 1.0.127 list a
        // skill that lies there.
        "openai.codex" | "meta.muse" | "github.copilot" => Some(".agents/skills"),
        // From Grok's own user guide (08-skills.md); GROK_HOME is `.grok`.
        "xai.grok" => Some(".grok/skills"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_id_never_leaves_the_folder() {
        let data = Path::new("/data");
        assert_eq!(
            host_dir(data, "a-1_b"),
            Some(PathBuf::from("/data/seat-skills/a-1_b"))
        );
        for bad in ["", "..", "../x", "a/b", "a b", &"a".repeat(129)] {
            assert_eq!(host_dir(data, bad), None, "{bad}");
        }
    }
}
