use super::*;
use crate::config::{Config, MAX_VIRTUAL_MODEL_DEPTH};

/// A reference chain of `nodes` virtual models. Descending names the leaf
/// `v00` so the shortest lexical root is the deepest suffix (the G30
/// case); ascending reverses the links so the leaf sorts last.
fn chain_config(nodes: usize, ascending: bool) -> Config {
    assert!(nodes >= 1);
    let mut toml = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\n[[providers]]\nname='p'\nenabled=true\nbase_url='http://127.0.0.1:9/v1/'\napi_key='k'\nmodels=['m']\n[virtual_models]\n",
    );
    for i in 0..nodes {
        let link = if ascending {
            i.checked_add(1)
        } else {
            i.checked_sub(1)
        };
        match link {
            Some(j) if j < nodes => {
                toml.push_str(&format!("v{i:02} = [{{virtual='v{j:02}'}}]\n"));
            }
            _ => toml.push_str(&format!("v{i:02} = [{{provider='p',model='m'}}]\n")),
        }
    }
    toml::from_str(&toml).unwrap()
}

#[test]
fn crgateway_02_depth_independent_of_names() {
    // 17 nodes against a limit of 16: rejected in both lexical
    // directions; 16 nodes accepted.
    for ascending in [false, true] {
        let deep = chain_config(MAX_VIRTUAL_MODEL_DEPTH + 1, ascending);
        assert!(
            deep.validate().is_err(),
            "ascending={ascending}: 17-level chain accepted"
        );
        assert!(deep.check_virtual_model_references().is_err());
        assert!(deep.flatten_virtual_models().is_err());
        let ok = chain_config(MAX_VIRTUAL_MODEL_DEPTH, ascending);
        assert!(
            ok.validate().is_ok(),
            "ascending={ascending}: 16-level chain rejected"
        );
        ok.flatten_virtual_models().unwrap();
    }
    // A diamond with a shared suffix measures the longest path through
    // the shared nodes from each dependent.
    let mut toml = String::from(
        "[server]\nhost='127.0.0.1'\nport=0\n[[providers]]\nname='p'\nenabled=true\nbase_url='http://127.0.0.1:9/v1/'\napi_key='k'\nmodels=['m']\n[virtual_models]\n",
    );
    toml.push_str("shared = [{provider='p',model='m'}]\n");
    toml.push_str("left = [{virtual='shared'}, {provider='p',model='mL'}]\n");
    toml.push_str("right = [{virtual='shared'}, {provider='p',model='mR'}]\n");
    toml.push_str("top = [{virtual='left'}, {virtual='right'}]\n");
    let diamond: Config = toml::from_str(&toml).unwrap();
    diamond.validate().unwrap();
    // The shared suffix is flattened once per dependent path: mL, mR and
    // the single shared m.
    assert_eq!(diamond.flatten_virtual_models().unwrap()["top"].len(), 3);
    // Cycle and undefined references stay rejected with diagnostics.
    let cyclic: Config = toml::from_str(&format!(
        "{toml}loop_a = [{{virtual='loop_b'}}]\nloop_b = [{{virtual='loop_a'}}]\n"
    ))
    .unwrap();
    assert!(cyclic.validate().is_err());
    let ghost: Config = toml::from_str(&format!("{toml}gone = [{{virtual='ghost'}}]\n")).unwrap();
    assert!(ghost.validate().is_err());
}

#[tokio::test]
async fn crgateway_02_permit_limit_validation() {
    let stub = Stub::fixed(r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#).await;
    let mut cfg = config(&[&stub]);
    cfg.server.max_in_flight_requests = tokio::sync::Semaphore::MAX_PERMITS;
    cfg.validate().unwrap();
    let server = Server::new(cfg.clone()).await;
    cfg.server.max_in_flight_requests = tokio::sync::Semaphore::MAX_PERMITS + 1;
    let err = cfg.validate().unwrap_err().to_string();
    assert!(err.contains("max_in_flight_requests"), "got: {err}");
    assert!(server.handle.reload(cfg.clone()).is_err());
    assert!(start(cfg, "127.0.0.1:0".parse().unwrap()).await.is_err());
    // The running gateway keeps serving after the rejected reload.
    assert!(drain(server.post(CHAT, false)).await.contains("\"ok\""));
}
