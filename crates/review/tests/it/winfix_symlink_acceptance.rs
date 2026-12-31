//! ACCEPTANCE:

use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::review_copy::create_review_copy;

use crate::review_copy_fakes::extra::{LIST_COPY_BYTES, NEXT_LINK_ERROR};
use crate::review_copy_fakes::{
    commit_index, copies_of, make_state, mkreq_bare, rm, setup_git_tree, stage_git_symlink,
};

#[test]
fn privilege_refusal_skips_link_on_windows() {
    let state = make_state();
    let (_base, data, work) = setup_git_tree(&[("target", "reviewed")]);
    stage_git_symlink(&work, "alias", "target");
    commit_index(&work, "link");
    NEXT_LINK_ERROR.with(|slot| {
        *slot.borrow_mut() = Some((
            ErrorCode::Forbidden,
            "symlink_privilege_missing".to_string(),
        ))
    });
    LIST_COPY_BYTES.with(|count| count.set(0));
    let result = create_review_copy(
        &copies_of(&state),
        &mkreq_bare(&data, &work, "winfix_privilege", "agent_r", 1, 1024 * 1024),
    );
    if cfg!(windows) {
        let copy = result.expect("privilege refusal degrades to a skipped link");
        assert_eq!(copy.skipped_symlinks, vec!["alias"]);
        assert_eq!(copy.copied_bytes, 8);
        assert!(!copy.dir.join("alias").exists());
        assert_eq!(std::fs::read(copy.dir.join("target")).unwrap(), b"reviewed");
    } else {
        let error = result.expect_err("privilege refusal propagates off Windows");
        assert_eq!(LIST_COPY_BYTES.with(|count| count.get()), 8);
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("symlink_privilege_missing".to_string()))
        );
    }
    rm(&data);
    rm(&work);
}
