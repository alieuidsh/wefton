use super::*;
use axum::http::Method;
use reqwest::Client;
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Mutex};
use tokio::sync::Notify;
use tokio::time::timeout;

mod owners;

const CHAT: &str = "chat/completions";
const DONE: &str = "data: [DONE]\n\n";
const STOP: &str = "data: {\"type\":\"message_stop\"}\n\n";

struct Stub {
    addr: SocketAddr,
    hits: Arc<Mutex<Vec<String>>>,
}
impl Stub {
    async fn serve<F, Fut>(reply: F) -> Self
    where
        F: Fn(usize) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response> + Send + 'static,
    {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let seen = hits.clone();
        let reply = Arc::new(reply);
        let app = axum::Router::new().fallback(move |method: Method, uri: axum::http::Uri| {
            let mut calls = seen.lock().unwrap();
            calls.push(format!("{method} {uri}"));
            reply(calls.len())
        });
        tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        Self { addr, hits }
    }
    async fn fixed(reply: impl IntoResponse + Clone + Send + Sync + 'static) -> Self {
        Self::serve(move |_| std::future::ready(reply.clone().into_response())).await
    }
    fn calls(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

fn config(stubs: &[&Stub]) -> Config {
    let mut s = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\ndefault_model='route'\nupstream_timeout_secs=5\n",
    );
    let mut routes = String::from("[virtual_models]\nroute=[");
    for (i, stub) in stubs.iter().enumerate() {
        s.push_str(&format!("[[providers]]\nname='p{i}'\nenabled=true\nbase_url='http://{}/v1/'\napi_key='dummy'\nmodels=['m']\n",stub.addr));
        routes.push_str(&format!("{{provider='p{i}',model='m'}},"));
    }
    toml::from_str(&format!("{s}{routes}]")).unwrap()
}

struct Server {
    handle: GatewayHandle,
    client: Client,
}
impl Server {
    async fn new(cfg: Config) -> Self {
        Self {
            handle: start(cfg, "127.0.0.1:0".parse().unwrap()).await.unwrap(),
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(6))
                .build()
                .unwrap(),
        }
    }
    fn state(&self) -> Arc<AppState> {
        self.handle.sender.borrow().clone()
    }
    fn req(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client.request(
            method,
            format!("http://{}/v1/{path}", self.handle.local_addr()),
        )
    }
    fn post(&self, path: &str, stream: bool) -> reqwest::RequestBuilder {
        self.req(Method::POST,path).json(&json!({"model":"route","messages":[{"role":"user","content":"hello"}],"max_tokens":9,"stream":stream}))
    }
}
async fn drain(r: reqwest::RequestBuilder) -> String {
    r.send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap()
}

async fn wait(n: &Notify) {
    timeout(Duration::from_secs(3), n.notified()).await.unwrap();
}

async fn gated(
    arrived: Arc<Notify>,
    release: Arc<Notify>,
    reply: impl IntoResponse + Send + 'static,
) -> Response {
    arrived.notify_one();
    wait(&release).await;
    reply.into_response()
}
mod admission;
mod config_validation;
mod conversion;
mod routing;
mod streams;
