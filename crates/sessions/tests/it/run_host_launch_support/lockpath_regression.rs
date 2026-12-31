use super::{Arc, FixedClock, Transport, adapters};

#[test]
fn win_lockpath_fixture_root_is_absolute() {
    let (inputs, execution, state, _fixture_cleanup) = adapters::inputs_with_ports(
        Arc::new(FixedClock::default()),
        Arc::new(Transport),
        Arc::new(adapters::InputFake::default()),
        Arc::new(adapters::FakeGitRun),
    );
    let root = inputs.data_dir.clone();
    println!("Fixture data directory / 測試資料目錄: {}", root.display());
    assert!(
        root.is_absolute(),
        "fixture data root must be platform-absolute / 測試資料根目錄必須是平台絕對路徑"
    );
    let leaf = root.file_name().unwrap().to_string_lossy();
    assert!(
        leaf.contains(' ') && leaf.contains("資料"),
        "fixture data root must contain a space and CJK / 測試資料根目錄必須包含空格和中日韓字元"
    );
    assert_eq!(
        execution.platform_scope.data_dir_identity,
        root.to_string_lossy()
    );

    drop(state);
    assert!(
        root.is_dir(),
        "state inputs must retain the directory / 狀態輸入必須保留目錄"
    );
    drop(inputs);
    assert!(
        !root.try_exists().unwrap(),
        "dropping state must remove the directory / 釋放狀態時必須移除目錄"
    );
}
