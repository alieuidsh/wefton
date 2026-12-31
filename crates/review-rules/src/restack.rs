//! Scoped restack review.
//!
//! A restacked revision is reviewed against its own verified delta only:
//! the canonical `RestackScope` binds both ranges, target ancestry proof,
//! changed files, and changed/dropped patches via one digest shared across
//! report, assignment, partition, and settlement.

pub use wefton_contracts::restack_scope::{RESTACK_MAX_FILES, RESTACK_MAX_PATCHES, RestackScope};

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> RestackScope {
        RestackScope::new(
            "0".repeat(40),
            "1".repeat(40),
            "2".repeat(40),
            "3".repeat(40),
            true,
            vec!["src/lib.rs".into()],
            vec!["a".repeat(40)],
            vec!["b".repeat(40)],
        )
    }

    #[test]
    fn bound_scope_verifies_and_tampering_fails() {
        let s = scope();
        assert!(s.verify());
        let roundtrip = RestackScope::from_json(&s.to_json()).expect("roundtrip");
        assert_eq!(roundtrip, s);
        assert!(roundtrip.verify());

        let mut tampered = s.clone();
        tampered.new_tip = "4".repeat(40);
        assert!(!tampered.verify());

        let mut unverified_ancestry = s.clone();
        unverified_ancestry.target_ancestor_verified = false;
        assert!(!unverified_ancestry.verify());

        let mut dropped_tamper = s.clone();
        dropped_tamper.dropped_patches.clear();
        assert!(!dropped_tamper.verify());

        let mut short = s;
        short.old_base = "abc".to_string();
        assert!(!short.verify());
    }

    #[test]
    fn unchanged_old_tip_does_not_verify() {
        let s = RestackScope::new(
            "0".repeat(40),
            "1".repeat(40),
            "2".repeat(40),
            "1".repeat(40),
            true,
            vec![],
            vec![],
            vec![],
        );
        assert!(!s.verify());
    }
}
