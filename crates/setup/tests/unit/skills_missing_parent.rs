use super::*;

#[test]
fn missing_parent_leaves_skill_copy_unavailable() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("missing/skills");
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let fs = wefton_testkit::filesystem::FakeFilesystemPort::new();
    fs.inject_error(WeftonError {
        code: ErrorCode::NotFound,
        message: "missing".into(),
        details: [("reason".into(), JsonValue::String("missing".into()))].into(),
    });
    create_missing_target(&target, &fs).unwrap();
    fs.inject_error(WeftonError {
        code: ErrorCode::NotFound,
        message: "missing".into(),
        details: Default::default(),
    });
    assert!(matches!(
        run(
            &target,
            true,
            false,
            std::slice::from_ref(&target),
            Some(&source),
            &fs
        )
        .unwrap(),
        SkillCopyOutcome::Unavailable
    ));
    assert!(!target.exists());
}
