//! ACCEPTANCE:

#[cfg(unix)]
#[test]
fn non_utf8_copy_path_is_not_the_same_as_replacement_character() {
    use super::review_copy_fakes::*;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::PathBuf;
    use wefton_review::review_copy::{CopyRemovalReason, remove_review_copy};

    let state = make_state();
    let (base, _, work) = setup_tree(&[("review.md", "reviewed")]);
    let data = base.join("data-�");
    let mut copy = create_ok(&state, &data, &work, "task_nonutf", "agent_r", 1);
    let mut bytes = copy.dir.as_os_str().as_bytes().to_vec();
    let pos = bytes.windows(3).position(|w| w == "�".as_bytes()).unwrap();
    bytes.splice(pos..pos + 3, [0xff]);
    copy.dir = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    assert!(remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict).is_err());
    assert!(copy.root_dir.exists());
}
