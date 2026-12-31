use super::{Fixture, MAIN, PathBuf, git_in};
use std::collections::BTreeSet;

/// Keep a pristine initialized fixture and give each race a private copy.
pub(super) struct Seed {
    template: Fixture,
    roots: BTreeSet<PathBuf>,
}

impl Seed {
    pub(super) fn new() -> Self {
        Self {
            template: Fixture::seeded(None),
            roots: BTreeSet::new(),
        }
    }

    pub(super) fn fixture(&mut self) -> Fixture {
        let fixture = Fixture::seeded(Some(&self.template));
        let root = fixture.repo.canonicalize().unwrap();
        assert!(
            self.roots.insert(root.clone()),
            "reused repository: {root:?}"
        );
        eprintln!("race repository: {root:?}");
        assert_eq!(
            git_in(&fixture.repo, &["rev-parse", "HEAD"]),
            self.template.base
        );
        fixture
    }

    pub(super) fn check(&self, count: usize) {
        assert_eq!(self.roots.len(), count);
        assert_eq!(
            git_in(&self.template.repo, &["show-ref"]),
            format!("{} {MAIN}", self.template.base)
        );
        assert!(git_in(&self.template.repo, &["status", "--porcelain"]).is_empty());
    }
}
