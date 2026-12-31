use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_process::launch_wrap::{
    LaunchWrapRequest, SpawnWrap, WrapInput, WrappedSpawn, wrap_spawn,
};

struct WrappedAnswer {
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
}

struct FakeWrap {
    seen: RefCell<Vec<WrapInput>>,
    answer: Result<WrappedAnswer, WeftonError>,
}

impl FakeWrap {
    fn new(answer: Result<WrappedAnswer, WeftonError>) -> Self {
        Self {
            seen: RefCell::new(Vec::new()),
            answer,
        }
    }
}

impl SpawnWrap for FakeWrap {
    fn wrap(&self, input: &WrapInput) -> Result<WrappedSpawn, WeftonError> {
        self.seen.borrow_mut().push(WrapInput {
            command: input.command.clone(),
            args: input.args.clone(),
            env_from: input.env_from.clone(),
            publish: input.publish,
        });
        match &self.answer {
            Ok(answer) => Ok(WrappedSpawn {
                command: answer.command.clone(),
                args: answer.args.clone(),
                env: answer.env.clone(),
                cwd: answer.cwd.clone(),
            }),
            Err(error) => Err(error.clone()),
        }
    }
}

fn engine_answer() -> Result<WrappedAnswer, WeftonError> {
    Ok(WrappedAnswer {
        command: "/usr/bin/bwrap".to_string(),
        args: vec!["run".to_string(), "x".to_string()],
        env: BTreeMap::from([("PATH".to_string(), "/p".to_string())]),
        cwd: PathBuf::from("/host"),
    })
}

fn request(command: &str, args: &[&str]) -> LaunchWrapRequest {
    LaunchWrapRequest {
        command: command.to_string(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        cwd: None,
        env_from: None,
        publish: None,
    }
}

fn wrap_request() -> LaunchWrapRequest {
    let mut req = request("codex", &["a"]);
    req.cwd = Some(PathBuf::from("/wt"));
    req
}

#[test]
fn p3_no_wrap_keeps_plan_with_exact_env_false() {
    let mut req = request("codex", &["x"]);
    req.cwd = Some(PathBuf::from("/wt"));
    let plan = wrap_spawn(None, &req).expect("no wrap cannot fail");
    assert_eq!(plan.command, "codex");
    assert_eq!(plan.args, vec!["x"]);
    assert_eq!(plan.cwd, Some(PathBuf::from("/wt")));
    assert_eq!(plan.env, None);
    assert!(!plan.exact_env);
}

#[test]
fn p3_wrap_plan_is_used_verbatim_with_exact_env_true() {
    let wrap = FakeWrap::new(engine_answer());
    let plan = wrap_spawn(Some(&wrap), &wrap_request()).expect("the wrap plan is returned");
    assert_eq!(plan.command, "/usr/bin/bwrap");
    assert_eq!(plan.args, vec!["run", "x"]);
    assert_eq!(plan.cwd, Some(PathBuf::from("/host")));
    assert_eq!(
        plan.env,
        Some(BTreeMap::from([("PATH".to_string(), "/p".to_string())]))
    );
    assert!(plan.exact_env);
}

#[test]
fn p3_wrap_receives_command_args_env_from_and_publish() {
    let wrap = FakeWrap::new(engine_answer());
    let mut req = request("codex", &["a"]);
    req.env_from = Some(BTreeMap::from([("C".to_string(), "H".to_string())]));
    req.publish = Some(8080);
    wrap_spawn(Some(&wrap), &req).expect("the wrap plan is returned");
    let seen = wrap.seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].command, "codex");
    assert_eq!(seen[0].args, vec!["a"]);
    assert_eq!(
        seen[0].env_from,
        Some(BTreeMap::from([("C".to_string(), "H".to_string())]))
    );
    assert_eq!(seen[0].publish, Some(8080));
}

#[test]
fn p3_wrap_env_with_a_wefton_key_is_passed_verbatim() {
    let env = BTreeMap::from([
        ("WEFTON_X".to_string(), "v".to_string()),
        ("PATH".to_string(), "/p".to_string()),
    ]);
    let wrap = FakeWrap::new(Ok(WrappedAnswer {
        command: "codex".to_string(),
        args: Vec::new(),
        env: env.clone(),
        cwd: PathBuf::from("/host"),
    }));
    let plan = wrap_spawn(Some(&wrap), &wrap_request())
        .expect("PB1: a WEFTON_ key in the wrap env is kept, not refused");
    assert!(plan.exact_env);
    assert_eq!(plan.env, Some(env));
}

#[test]
fn edge_wrap_error_is_returned_unchanged() {
    let error = WeftonError {
        code: ErrorCode::NotFound,
        message: "wrap has no plan".to_string(),
        details: BTreeMap::new(),
    };
    let wrap = FakeWrap::new(Err(error.clone()));
    match wrap_spawn(Some(&wrap), &wrap_request()) {
        Ok(_) => panic!("a wrap error must not become a plan"),
        Err(actual) => assert_eq!(actual, error),
    }
}

#[test]
fn edge_command_text_is_kept_verbatim() {
    for command in ["", "   ", "codex 中", "codex"] {
        let plain = wrap_spawn(None, &request(command, &[])).expect("no wrap cannot fail");
        assert_eq!(plain.command, command);
        assert!(!plain.exact_env);
        let wrap = FakeWrap::new(engine_answer());
        wrap_spawn(Some(&wrap), &request(command, &[])).expect("the wrap plan is returned");
        assert_eq!(wrap.seen.borrow()[0].command, command);
    }
}

#[test]
fn edge_args_list_is_kept_verbatim() {
    let cases: [&[&str]; 6] = [&[], &[""], &["   "], &["é中"], &["a", "a"], &["a"]];
    for args in cases {
        let plain = wrap_spawn(None, &request("codex", args)).expect("no wrap cannot fail");
        assert_eq!(plain.args, args);
        let wrap = FakeWrap::new(engine_answer());
        wrap_spawn(Some(&wrap), &request("codex", args)).expect("the wrap plan is returned");
        assert_eq!(wrap.seen.borrow()[0].args, args);
    }
}

#[test]
fn edge_cwd_is_kept_verbatim() {
    let cases: [Option<&str>; 5] = [None, Some(""), Some("  "), Some("/wt/目錄"), Some("/wt")];
    for cwd in cases {
        let mut req = request("codex", &[]);
        req.cwd = cwd.map(PathBuf::from);
        let plan = wrap_spawn(None, &req).expect("no wrap cannot fail");
        assert_eq!(plan.cwd, cwd.map(PathBuf::from));
        assert!(!plan.exact_env);
    }
}

#[test]
fn edge_env_from_is_passed_to_wrap() {
    let cases: [Option<&[(&str, &str)]>; 7] = [
        None,
        Some(&[]),
        Some(&[("", "H")]),
        Some(&[("  ", "H")]),
        Some(&[("名", "H")]),
        Some(&[("NOT_A_HOST_VAR", "H")]),
        Some(&[("C", "H")]),
    ];
    for pairs in cases {
        let env_from: Option<BTreeMap<String, String>> = pairs.map(|pairs| {
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        });
        let mut req = request("codex", &[]);
        req.env_from = env_from.clone();
        let plain = wrap_spawn(None, &req).expect("no wrap cannot fail");
        assert_eq!(plain.env, None);
        let wrap = FakeWrap::new(engine_answer());
        wrap_spawn(Some(&wrap), &req).expect("the wrap plan is returned");
        assert_eq!(wrap.seen.borrow()[0].env_from, env_from);
    }
}

#[test]
fn edge_publish_is_passed_to_wrap() {
    let cases: [Option<u16>; 5] = [None, Some(0), Some(65534), Some(65535), Some(8080)];
    for publish in cases {
        let mut req = request("codex", &[]);
        req.publish = publish;
        let wrap = FakeWrap::new(engine_answer());
        wrap_spawn(Some(&wrap), &req).expect("the wrap plan is returned");
        assert_eq!(wrap.seen.borrow()[0].publish, publish);
    }
}
