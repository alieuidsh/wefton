//! The vendored engine tree: pristine hashes, our patches, and the test
//! that ties them together (see `vendor/README.md`).
//!
//! Only tests live here; the gates do not scan `vendor/` (check-src
//! covers only the crates of the crate map, and check-size skips the vendor
//! path), so this module is the one place that watches the tree.

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf()
    }

    fn vendor_dir() -> PathBuf {
        repo_root().join("vendor")
    }

    fn sha256(path: &Path) -> String {
        use sha2::Digest as _;
        use std::io::Read;
        let mut file = std::fs::File::open(path).unwrap();
        let mut hasher = sha2::Sha256::new();
        let mut buf = [0_u8; 1 << 16];
        loop {
            let n = file.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    struct Manifest {
        pristine: BTreeMap<String, String>,
        added: BTreeMap<String, String>,
        removed: BTreeSet<String>,
    }

    fn read_manifest() -> Manifest {
        let mut pristine = BTreeMap::new();
        let mut added = BTreeMap::new();
        let mut removed = BTreeSet::new();
        let text = std::fs::read_to_string(vendor_dir().join("pristine.sha256")).unwrap();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("A ") {
                let (hash, path) = rest.split_once("  ").unwrap();
                added.insert(path.to_owned(), hash.to_owned());
            } else if let Some(path) = line.strip_prefix("D ") {
                removed.insert(path.trim().to_owned());
            } else {
                let (hash, path) = line.split_once("  ").unwrap();
                pristine.insert(path.to_owned(), hash.to_owned());
            }
        }
        assert!(!pristine.is_empty(), "pristine.sha256 lists no files");
        assert!(
            !removed.is_empty(),
            "pristine.sha256 lists no left-out files"
        );
        Manifest {
            pristine,
            added,
            removed,
        }
    }

    fn patch_files() -> Vec<PathBuf> {
        let mut patches: Vec<PathBuf> = std::fs::read_dir(vendor_dir().join("patches"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "patch"))
            .collect();
        patches.sort();
        assert!(!patches.is_empty(), "no patches in vendor/patches");
        patches
    }

    fn walk_files(root: &Path) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.insert(
                        path.strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
        }
        out
    }

    fn copy_tree(from: &Path, to: &Path) {
        for entry in walk_files(from) {
            let target = to.join(&entry);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::copy(from.join(&entry), &target).unwrap();
        }
    }

    /// No library opens a path by itself: `usvg`'s default
    /// `<image href>` resolver reads local files, so every SVG parse in
    /// the engine goes through the one constructor
    /// (`obscura-render/src/svg_policy.rs`), whose resolvers answer
    /// through the one file rule. `usvg::Options::default()` anywhere
    /// else — including a test — fails this source rule.
    #[test]
    fn vendor_usvg_options_go_through_policy() {
        let tree = vendor_dir().join("obscura");
        let mut offenders = Vec::new();
        for entry in walk_files(&tree) {
            if !entry.ends_with(".rs") {
                continue;
            }
            if entry == "crates/obscura-render/src/svg_policy.rs" {
                continue;
            }
            let text = std::fs::read_to_string(tree.join(&entry)).unwrap();
            let names_usvg = text.contains("usvg::");
            for (number, line) in text.lines().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                if line.contains("usvg::Options::default()")
                    || (names_usvg && line.contains("Options::default()"))
                {
                    offenders.push(format!("{entry}:{}", number + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "usvg::Options::default() outside the one constructor (OBSCURA r15): {}",
            offenders.join(", ")
        );
        // The constructor itself exists and is the one site.
        let policy =
            std::fs::read_to_string(tree.join("crates/obscura-render/src/svg_policy.rs")).unwrap();
        assert!(
            policy.contains("usvg::Options::default()"),
            "the one constructor lost its Options::default()"
        );
    }

    /// Every patch is named in PATCHES.md with a reason.
    #[test]
    fn vendor_every_patch_has_a_reason() {
        let text = std::fs::read_to_string(vendor_dir().join("PATCHES.md")).unwrap();
        for patch in patch_files() {
            let name = patch.file_name().unwrap().to_string_lossy();
            let row = text
                .lines()
                .find(|line| line.contains(&format!("`{name}`")))
                .unwrap_or_else(|| panic!("{name} has no PATCHES.md row"));
            let reason = row.split('|').nth(2).unwrap_or("").trim();
            assert!(
                reason.len() > 40,
                "{name} has no reason in PATCHES.md: `{row}`"
            );
        }
    }

    /// The live tree is exactly the kept upstream scope plus our patches:
    /// with the patches reversed (and our added binaries set aside) every
    /// file matches `pristine.sha256`; the left-out files stay absent; and
    /// every live file is explained.
    #[test]
    fn vendor_tree_matches_pristine_plus_patches() {
        let manifest = read_manifest();
        let tree = vendor_dir().join("obscura");
        // Our added binaries are present with their recorded hashes.
        for (path, hash) in &manifest.added {
            assert_eq!(
                &sha256(&tree.join(path)),
                hash,
                "added file changed: {path}"
            );
        }
        // The left-out files stay absent from the tree.
        for path in &manifest.removed {
            assert!(
                !tree.join(path).exists(),
                "left-out upstream file is back in the tree: {path}"
            );
            assert!(
                manifest.pristine.contains_key(path),
                "left-out file has no pinned hash: {path}"
            );
        }
        // Every live file is either kept upstream, an added binary, or a
        // new file one patch creates.
        let kept: BTreeSet<&String> = manifest
            .pristine
            .keys()
            .filter(|path| !manifest.removed.contains(*path))
            .collect();
        let mut created = BTreeSet::new();
        for patch in patch_files() {
            let text = std::fs::read_to_string(&patch).unwrap();
            let mut deleted = false;
            for line in text.lines() {
                if let Some(path) = line.strip_prefix("rename to ") {
                    created.insert(path.trim().to_owned());
                } else if line.starts_with("--- ") {
                    deleted = line.trim() == "--- /dev/null";
                } else if line.starts_with("+++ b/") && deleted {
                    created.insert(line[6..].trim().to_owned());
                }
            }
        }
        for entry in walk_files(&tree) {
            assert!(
                kept.contains(&entry)
                    || manifest.added.contains_key(&entry)
                    || created.contains(&entry),
                "live file is neither kept upstream, an added binary, nor patch-created: {entry}"
            );
        }
        // Reverse-apply every patch onto a copy and compare with upstream.
        let scratch = std::env::temp_dir().join(format!("xtask-vendor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let copy = scratch.join("tree");
        std::fs::create_dir_all(&copy).unwrap();
        copy_tree(&tree, &copy);
        for path in manifest.added.keys() {
            std::fs::remove_file(copy.join(path)).unwrap();
        }
        let mut patches = patch_files();
        patches.reverse();
        for patch in &patches {
            let outcome = Command::new("git")
                .args(["apply", "-R", patch.to_string_lossy().as_ref()])
                .current_dir(&copy)
                .output()
                .unwrap();
            assert!(
                outcome.status.success(),
                "patch {} does not reverse-apply: {}",
                patch.display(),
                String::from_utf8_lossy(&outcome.stderr)
            );
        }
        let reversed = walk_files(&copy);
        let kept_names: BTreeSet<String> = kept.into_iter().cloned().collect();
        assert_eq!(
            reversed, kept_names,
            "reversed tree is not the kept upstream scope"
        );
        for path in &kept_names {
            assert_eq!(
                &sha256(&copy.join(path)),
                &manifest.pristine[path.as_str()],
                "reversed file differs: {path}"
            );
        }
        std::fs::remove_dir_all(&scratch).unwrap();
    }
}
