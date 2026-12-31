use serde_json::{Map, Value, json};
use std::cell::RefCell;
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_transports::xport_a2a::{
    A2aClient, A2aClientOptions, A2aFetch, A2aHttpRequest, A2aHttpResponse, HttpMethod,
    new_a2a_client,
};

pub trait SafeResult<T, E> {
    fn safe_ok(self) -> T;
    fn safe_err(self) -> E;
}

impl<T, E> SafeResult<T, E> for Result<T, E> {
    fn safe_ok(self) -> T {
        match self {
            Ok(value) => value,
            Err(_) => panic!("operation failed"),
        }
    }
    fn safe_err(self) -> E {
        match self {
            Err(error) => error,
            Ok(_) => panic!("expected error"),
        }
    }
}

type Handler = Box<dyn Fn(&A2aHttpRequest) -> Result<A2aHttpResponse, WeftonError>>;

pub struct FakeFetch {
    calls: RefCell<Vec<A2aHttpRequest>>,
    handler: Handler,
}

impl A2aFetch for FakeFetch {
    fn fetch(&self, request: &A2aHttpRequest) -> Result<A2aHttpResponse, WeftonError> {
        self.calls.borrow_mut().push(request.clone());
        (self.handler)(request)
    }
}

impl FakeFetch {
    pub fn new(handler: Handler) -> FakeFetch {
        FakeFetch {
            calls: RefCell::new(Vec::new()),
            handler,
        }
    }
    pub fn count(&self) -> usize {
        self.calls.borrow().len()
    }
    pub fn call(&self, index: usize) -> A2aHttpRequest {
        self.calls.borrow()[index].clone()
    }
}

pub fn respond(status: u16, body: &Value) -> Result<A2aHttpResponse, WeftonError> {
    Ok(A2aHttpResponse {
        status,
        body: body.to_string().into_bytes(),
    })
}

pub fn request_id(request: &A2aHttpRequest) -> Value {
    let sent: Value =
        serde_json::from_slice(request.body.as_deref().unwrap_or(b"null")).unwrap_or(Value::Null);
    sent["id"].clone()
}

pub fn answer(
    status: u16,
    request: &A2aHttpRequest,
    key: &str,
    value: Value,
) -> Result<A2aHttpResponse, WeftonError> {
    let id = request_id(request);
    let mut map = Map::new();
    map.insert("jsonrpc".to_string(), json!("2.0"));
    map.insert("id".to_string(), id);
    map.insert(key.to_string(), value);
    respond(status, &Value::Object(map))
}

pub fn echo(
    request: &A2aHttpRequest,
    key: &str,
    value: Value,
) -> Result<A2aHttpResponse, WeftonError> {
    answer(200, request, key, value)
}

pub fn router(card: Value) -> FakeFetch {
    FakeFetch::new(Box::new(move |request| match request.method {
        HttpMethod::Get => respond(200, &card),
        HttpMethod::Post => echo(request, "result", json!({"kind": "task"})),
    }))
}

pub fn post_with(key: &'static str, value: Value) -> FakeFetch {
    FakeFetch::new(Box::new(move |request| echo(request, key, value.clone())))
}

pub fn options(url: &str, token: Option<&str>) -> A2aClientOptions {
    A2aClientOptions {
        base_url: url.to_string(),
        token: token.map(str::to_string),
        timeout_ms: 30000,
        allow_private_network: false,
    }
}

pub fn client(url: &str, token: Option<&str>) -> A2aClient {
    new_a2a_client(options(url, token)).safe_ok()
}

pub fn text(value: &JsonValue) -> String {
    match value {
        JsonValue::String(s) => s.clone(),
        JsonValue::Number(JsonNumber::Signed(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Unsigned(n)) => n.to_string(),
        JsonValue::Number(JsonNumber::Float(n)) => n.to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Null => "null".to_string(),
        JsonValue::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(","),
        JsonValue::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}={}", text(v)))
            .collect::<Vec<_>>()
            .join(","),
    }
}

pub fn reason(error: &WeftonError) -> String {
    error.details.get("reason").map(text).unwrap_or_default()
}

pub fn s(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

pub fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

pub fn card_ok(name: &str, url: &str) -> Value {
    json!({"name": name, "url": url})
}

pub fn sent_body(fake: &FakeFetch, index: usize) -> Value {
    let body = fake
        .call(index)
        .body
        .unwrap_or_else(|| panic!("request body missing"));
    serde_json::from_slice(&body).safe_ok()
}

pub fn timeout_fixture(fails: bool) -> (A2aClientOptions, Result<A2aHttpResponse, WeftonError>) {
    let mut opts = options("http://127.0.0.1:9/", None);
    opts.timeout_ms = 50;
    let response = if fails {
        let mut details = std::collections::BTreeMap::new();
        details.insert("reason".to_string(), s("timeout"));
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "timed out with x".to_string(),
            details,
        })
    } else {
        respond(200, &card_ok("mock", "http://127.0.0.1:9/"))
    };
    (opts, response)
}

pub fn id_fixture(wrong: bool) -> (A2aClientOptions, Value) {
    (
        options("http://127.0.0.1:8080/", None),
        json!({"jsonrpc": "2.0", "id": if wrong { "someone-else" } else { "$echo" }, "result": {"kind": "task"}}),
    )
}

pub fn id_fetch(body: Value) -> FakeFetch {
    FakeFetch::new(Box::new(move |request| {
        if body["id"] == "$echo" {
            let mut actual = body.clone();
            actual["id"] = request_id(request);
            respond(200, &actual)
        } else {
            respond(200, &body)
        }
    }))
}

pub fn rpc_fixture(fails: bool) -> (A2aClientOptions, &'static str, Value) {
    (
        options("http://127.0.0.1:8080/", Some("mock-token")),
        if fails { "error" } else { "result" },
        json!({"code": -32000, "message": "mock failure"}),
    )
}
