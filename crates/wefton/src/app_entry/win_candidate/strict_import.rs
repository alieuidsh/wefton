use super::{
    CandidateRequest, ErrorCode, MAX_BUNDLE_BYTES, VerifiedImport, WeftonError, index, refuse,
    valid_oid,
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Component, Path},
};

pub const MAX_IMPORT_TREE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TREE_ENTRIES: usize = 100_000;

pub struct StrictImportPlan {
    prefix: Vec<OsString>,
    reference: String,
    base: String,
    tip: String,
}

fn invalid() -> WeftonError {
    refuse(
        ErrorCode::IntegrityFailure,
        "win_candidate_strict_import_invalid",
    )
}

fn path_arg(prefix: &str, value: &Path) -> OsString {
    let mut arg = OsString::from(prefix);
    arg.push(value);
    arg
}

impl StrictImportPlan {
    pub fn build(
        request: &CandidateRequest<'_>,
        bare: &Path,
        empty_hooks: &Path,
    ) -> Result<Self, WeftonError> {
        request.validate()?;
        if ![bare, empty_hooks].into_iter().all(|p| {
            p.is_absolute()
                && !p.components().any(|c| c == Component::ParentDir)
                && !p.as_os_str().as_encoded_bytes().contains(&0)
        }) || bare.starts_with(empty_hooks)
            || empty_hooks.starts_with(bare)
        {
            return Err(invalid());
        }
        Ok(Self {
            prefix: vec![
                "--no-pager".into(),
                "--no-optional-locks".into(),
                "--no-replace-objects".into(),
                path_arg("--git-dir=", bare),
                "-c".into(),
                path_arg("core.hooksPath=", empty_hooks),
                "-c".into(),
                "protocol.allow=never".into(),
                "-c".into(),
                "submodule.recurse=false".into(),
                "-c".into(),
                "gc.auto=0".into(),
            ],
            reference: format!("refs/heads/{}", request.assigned_branch),
            base: request.expected_base.into(),
            tip: request.nominated_tip.into(),
        })
    }

    pub fn import_argv(&self) -> Vec<OsString> {
        self.prefix
            .iter()
            .cloned()
            .chain(["index-pack", "--strict", "--fix-thin", "--stdin"].map(OsString::from))
            .chain([format!("--max-input-size={MAX_BUNDLE_BYTES}").into()])
            .collect()
    }

    pub fn parents_argv(&self) -> Vec<OsString> {
        self.argv(&["rev-list", "--parents", "-n", "1", &self.tip])
    }

    pub fn tree_argv(&self) -> Vec<OsString> {
        self.argv(&["ls-tree", "-r", "-t", "-z", "--full-tree", &self.tip])
    }

    fn argv(&self, tail: &[&str]) -> Vec<OsString> {
        self.prefix
            .iter()
            .cloned()
            .chain(tail.iter().copied().map(OsString::from))
            .collect()
    }

    pub fn verify_outputs(
        &self,
        parents_stdout: &[u8],
        tree_stdout: &[u8],
    ) -> Result<VerifiedImport, WeftonError> {
        let line = parents_stdout
            .strip_suffix(b"\r\n")
            .or_else(|| parents_stdout.strip_suffix(b"\n"));
        if line != Some(format!("{} {}", self.tip, self.base).as_bytes()) {
            return Err(invalid());
        }
        verify_tree(tree_stdout)?;
        Ok(VerifiedImport {
            reference: self.reference.clone(),
            tip: self.tip.clone(),
            parents: vec![self.base.clone()],
        })
    }
}

fn verify_tree(bytes: &[u8]) -> Result<(), WeftonError> {
    if bytes.len() > MAX_IMPORT_TREE_BYTES {
        return Err(refuse(
            ErrorCode::LimitExceeded,
            "win_candidate_import_tree_limit",
        ));
    }
    if bytes.is_empty() {
        return Ok(());
    }
    let records = bytes.strip_suffix(&[0]).ok_or_else(invalid)?;
    let mut paths = BTreeMap::new();
    for record in records.split(|b| *b == 0) {
        if paths.len() == MAX_TREE_ENTRIES {
            return Err(refuse(
                ErrorCode::LimitExceeded,
                "win_candidate_import_tree_limit",
            ));
        }
        let record = std::str::from_utf8(record).map_err(|_| invalid())?;
        let (meta, path) = record.split_once('\t').ok_or_else(invalid)?;
        let (kind, oid) = meta.rsplit_once(' ').ok_or_else(invalid)?;
        if !valid_oid(oid) || path.len() > 32_767 || !path.split('/').all(index::valid_windows_part)
        {
            return Err(invalid());
        }
        let directory = match kind {
            "040000 tree" => true,
            "100644 blob" | "100755 blob" => false,
            _ => return Err(invalid()),
        };
        if paths
            .insert(path.to_lowercase(), (path, directory))
            .is_some()
        {
            return Err(invalid());
        }
    }
    for &(path, _) in paths.values() {
        if let Some((parent, _)) = path.rsplit_once('/')
            && paths.get(&parent.to_lowercase()) != Some(&(parent, true))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "1111111111111111111111111111111111111111";
    const TIP: &str = "2222222222222222222222222222222222222222";

    fn record(kind: &str, path: &str) -> Vec<u8> {
        format!("{kind} {OID}\t{path}\0").into_bytes()
    }

    #[test]
    fn tree_rejects_gitlink_and_symlink_even_if_git_fsck_accepts_them() {
        assert!(verify_tree(&record("100644 blob", "plain.txt")).is_ok());
        assert!(verify_tree(&record("160000 commit", "module")).is_err());
        assert!(verify_tree(&record("120000 blob", "symlink")).is_err());
    }

    #[test]
    fn tree_rejects_ambiguous_or_unbounded_paths() {
        let dir = record("040000 tree", "Dir");
        let blob = record("100755 blob", "Dir/hello.txt");
        assert!(verify_tree(&[dir.clone(), blob.clone()].concat()).is_ok());
        assert!(verify_tree(&[dir.clone(), record("040000 tree", "dir")].concat()).is_err());
        assert!(verify_tree(&[dir, record("100644 blob", "dir/hello.txt")].concat()).is_err());
        assert!(verify_tree(&blob[..blob.len() - 1]).is_err());
        assert!(verify_tree(&record("100644 blob", ".git/file")).is_err());
        assert!(verify_tree(&record("100644 blob", "file:hidden")).is_err());
        assert!(verify_tree(&vec![0; MAX_IMPORT_TREE_BYTES + 1]).is_err());
    }

    #[test]
    fn strict_import_requires_observed_exact_single_parent() {
        let request = CandidateRequest {
            project_id: "proj",
            agent_id: "agent",
            task_id: "task",
            report_revision: 1,
            assigned_branch: "wefton/proj/writer",
            expected_base: OID,
            nominated_tip: TIP,
        };
        let temp = std::env::temp_dir();
        let plan =
            StrictImportPlan::build(&request, &temp.join("stage"), &temp.join("hooks")).unwrap();
        assert!(plan.import_argv().iter().any(|arg| arg == "--strict"));
        let parents = format!("{TIP} {OID}\n");
        let tree = record("100644 blob", "plain.txt");
        assert_eq!(
            plan.verify_outputs(parents.as_bytes(), &tree)
                .unwrap()
                .parents,
            [OID]
        );
        assert!(
            plan.verify_outputs(format!("{TIP} {OID} {TIP}\n").as_bytes(), &tree)
                .is_err()
        );
        assert!(
            plan.verify_outputs(format!("{OID} {TIP}\n").as_bytes(), &tree)
                .is_err()
        );
    }
}
