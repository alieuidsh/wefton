use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseResult};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::rpc_client::{
    NotificationHandler, RequestBound, RequestHandler, RpcChannel, RpcExit, Unsubscribe,
};
use wefton_transports::xport_native_rpc::wire::CodexWire;

fn object(entries: &[(&str, JsonValue)]) -> JsonValue {
    JsonValue::Object(
        entries
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    )
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

struct Channel {
    replies: Mutex<VecDeque<Result<JsonValue, WeftonError>>>,
    writes: Mutex<Vec<(String, JsonValue)>>,
}

impl RpcChannel for Channel {
    fn request(
        &self,
        method: &str,
        params: &JsonValue,
        _: &RequestBound,
    ) -> Result<JsonValue, WeftonError> {
        self.writes
            .lock()
            .unwrap()
            .push((method.into(), params.clone()));
        self.replies.lock().unwrap().pop_front().unwrap()
    }
    fn notify(
        &self,
        method: &str,
        params: &JsonValue,
        _: &RequestBound,
    ) -> Result<(), WeftonError> {
        self.writes
            .lock()
            .unwrap()
            .push((method.into(), params.clone()));
        Ok(())
    }
    fn on_notification(&self, _: &str, _: NotificationHandler) -> Unsubscribe {
        Box::new(|| {})
    }
    fn on_request(&self, _: &str, _: RequestHandler) -> Unsubscribe {
        Box::new(|| {})
    }
    fn exit_status(&self) -> Option<RpcExit> {
        None
    }
    fn wait_exit(&self, _: &TurnDeadline) -> Result<RpcExit, WeftonError> {
        unreachable!()
    }
    fn close(&self, _: TreeCloseMode, _: &TurnDeadline) -> Result<TreeCloseResult, WeftonError> {
        unreachable!()
    }
}

fn deadline() -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_secs(60),
        cleanup_budget: Duration::from_secs(1),
    }
}

#[test]
fn schema_shaped_channel_handshake_turn_interrupt_and_errors() {
    let channel = Channel {
        replies: Mutex::new(VecDeque::from([
            Ok(object(&[
                ("codexHome", text("/codex")),
                ("platformFamily", text("unix")),
                ("platformOs", text("linux")),
                ("userAgent", text("codex")),
            ])),
            Ok(object(&[("thread", object(&[("id", text("thread-1"))]))])),
            Ok(object(&[("turn", object(&[("id", text("turn-1"))]))])),
            Ok(object(&[])),
            Ok(object(&[])),
            Err(WeftonError {
                code: ErrorCode::IoError,
                message: "remote error".into(),
                details: BTreeMap::new(),
            }),
        ])),
        writes: Mutex::new(Vec::new()),
    };
    let wire = CodexWire::new(&channel);
    wire.initialize(&deadline()).unwrap();
    assert_eq!(
        wire.start_thread(&object(&[]), &deadline()).unwrap(),
        "thread-1"
    );
    assert_eq!(
        wire.start_turn("thread-1", "hello", &deadline()).unwrap(),
        "turn-1"
    );
    wire.interrupt("thread-1", "turn-1", &deadline()).unwrap();
    assert_eq!(
        wire.start_thread(&object(&[]), &deadline())
            .unwrap_err()
            .code,
        ErrorCode::IoError
    );
    assert_eq!(
        wire.start_thread(&object(&[]), &deadline())
            .unwrap_err()
            .message,
        "remote error"
    );
    let writes = channel.writes.lock().unwrap();
    let names: Vec<&str> = writes.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(
        names,
        [
            "initialize",
            "initialized",
            "thread/start",
            "turn/start",
            "turn/interrupt",
            "thread/start",
            "thread/start"
        ]
    );
    assert_eq!(
        writes[3].1,
        object(&[
            ("threadId", text("thread-1")),
            (
                "input",
                JsonValue::Array(vec![object(&[
                    ("type", text("text")),
                    ("text", text("hello"))
                ])])
            )
        ])
    );
    assert_eq!(
        writes[4].1,
        object(&[("threadId", text("thread-1")), ("turnId", text("turn-1"))])
    );
}
