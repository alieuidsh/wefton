#[test]
fn run() {
    let Some(data) = std::env::var_os("WEFTON_TEST_SANDBOX_DATA") else {
        assert!(std::env::var_os("WEFTON_TEST_SANDBOX_DATA").is_none());
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let actor = std::env::var("WEFTON_TEST_SANDBOX_ACTOR").ok();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: data.into(),
        data_source: "flag".into(),
        actor,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let args: Vec<String> = if std::env::var_os("WEFTON_TEST_SANDBOX_BAD").is_some() {
        vec!["sandbox".into(), "init".into(), "--bad".into()]
    } else {
        vec!["sandbox".into(), "init".into()]
    };
    let code = match wefton::n01_commands::sandbox(&args, &context, &mut std::io::stdout()) {
        Ok(code) => wefton_cli::cli_output::exit_code(code),
        Err(error) => {
            eprintln!("{}", error.message);
            1
        }
    };
    std::process::exit(code);
}
