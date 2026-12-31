use wefton_foundation::core_error::ErrorCode;
use wefton_host_state::signin_store::parse_login_table;

#[test]
fn login_table_projects_last_values_in_js_order() {
    let table = parse_login_table(r#"{"protectedFolders":["secret"],"runtimes":{"z":{"folder":"old"},"10":{"folder":"ten"},"2":{"folder":"two"},"z":{"folder":"new"},"a":{"folder":"a"}}}"#).unwrap();
    assert_eq!(table.protected_folders, ["secret"]);
    assert_eq!(
        table
            .runtimes
            .iter()
            .map(|r| (r.plugin_id.as_str(), r.folder.as_str()))
            .collect::<Vec<_>>(),
        [("2", "two"), ("10", "ten"), ("z", "new"), ("a", "a")]
    );
    assert!(parse_login_table("{}").unwrap().runtimes.is_empty());
    assert_eq!(
        parse_login_table(r#"{"runtimes":{"bad":{}}}"#)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        parse_login_table("broken").unwrap_err().code,
        ErrorCode::InvalidInput
    );
}
