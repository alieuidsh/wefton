#[path = "u_c4_usage_a_pool_sources/fs_stub.rs"]
mod fs_stub;

include!("common/pool_sources_fakes.rs");

fn matrix_calibrate(field: &str, value: &str) -> bool {
    let mut request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: None,
        actor: "human:alice".into(),
    };
    match field {
        "actor" => request.actor = value.into(),
        "pool" => request.pool = value.into(),
        "window" => request.window = value.into(),
        "model" => request.model = Some(value.into()),
        _ => return false,
    }
    match calibrate(&fixture(), &request, std::time::SystemTime::UNIX_EPOCH) {
        Err(error) if field == "actor" && !value.starts_with("human:") => {
            error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required")
        }
        Err(error) => error.code == ErrorCode::InvalidInput && error.details.is_empty(),
        Ok(_) => false,
    }
}

fn matrix_pool_actor(operation: &str, actor: &str) -> bool {
    let src = fixture();
    let result = match operation {
        "set" => set_pool_sources(
            &src,
            &PoolSourcesRequest {
                pool: "openai".into(),
                data_dir: vec![PathBuf::from("/tmp/source")],
                state_dir: None,
                actor: actor.into(),
            },
        ),
        "show" => wefton_usage::pool_sources::show_pool_sources(&src, "openai", actor),
        "unset" => unset_pool_sources(&src, "openai", actor),
        _ => return false,
    };
    match result {
        Err(error) if !actor.starts_with("human:") => {
            error.code == ErrorCode::Forbidden && reason(&error) == Some("leader_required")
        }
        Ok(view) if actor.starts_with("human:") => {
            view.pool == "openai"
                && if operation == "set" {
                    view.sources == vec![PathBuf::from("/tmp/source")]
                } else {
                    view.sources.is_empty()
                }
        }
        _ => false,
    }
}

fn matrix_pool_name(operation: &str, pool: &str) -> bool {
    let src = fixture();
    match operation {
        "set" => {
            let request = PoolSourcesRequest {
                pool: pool.into(),
                data_dir: vec![PathBuf::from("/tmp/source")],
                state_dir: None,
                actor: "human:alice".into(),
            };
            match set_pool_sources(&src, &request) {
                Ok(view) => view.pool == pool && view.sources == request.data_dir,
                Err(_) => false,
            }
        }
        "show" => {
            matches!(wefton_usage::pool_sources::show_pool_sources(&src, pool, "human:alice"),
            Ok(view) if view.pool == pool && view.sources.is_empty())
        }
        "unset" => matches!(unset_pool_sources(&src, pool, "human:alice"),
            Ok(view) if view.pool == pool && view.sources.is_empty()),
        "readings" => matches!(wefton_usage::pool_sources::source_readings(&src, pool),
            Ok(rows) if rows.len() == 1 && rows[0].local && rows[0].events.len() == 1),
        _ => false,
    }
}

fn matrix_source_path(operation: &str, path: &str) -> bool {
    let src = fixture();
    match operation {
        "set" => {
            let request = PoolSourcesRequest {
                pool: "openai".into(),
                data_dir: vec![PathBuf::from(path)],
                state_dir: None,
                actor: "human:alice".into(),
            };
            matches!(set_pool_sources(&src, &request), Ok(view) if view.sources == request.data_dir)
        }
        "read" => {
            matches!(wefton_usage::pool_sources::read_pool_source(&src, std::path::Path::new(path)),
            Ok(records) if records.is_empty())
        }
        _ => false,
    }
}

fn matrix_percent(value: f64) -> bool {
    let request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: value,
        model: None,
        resets_at: None,
        actor: "human:alice".into(),
    };
    matches!(calibrate(&fixture(), &request, std::time::SystemTime::UNIX_EPOCH),
        Err(error) if error.code == ErrorCode::InvalidInput && error.details.is_empty())
}

fn matrix_reset_present_value() -> bool {
    let request = CalibrateRequest {
        pool: "openai".into(),
        window: "weekly".into(),
        used_percent: 50.0,
        model: None,
        resets_at: Some(std::time::SystemTime::UNIX_EPOCH),
        actor: "human:alice".into(),
    };
    matches!(calibrate(&fixture(), &request, std::time::SystemTime::UNIX_EPOCH),
        Err(error) if error.code == ErrorCode::InvalidInput && error.details.is_empty())
}

#[test]
fn matrix_calibrate_actor_3c() {
    assert!(matrix_calibrate("actor", "robot:worker"));
}

#[test]
fn matrix_calibrate_actor_5c() {
    assert!(matrix_calibrate("actor", "human:名"));
}

#[test]
fn matrix_calibrate_actor_6() {
    assert!(matrix_calibrate("actor", "human:alicealice"));
}

#[test]
fn matrix_set_actor_3c() {
    assert!(matrix_pool_actor("set", "robot:worker"));
}

#[test]
fn matrix_set_actor_5c() {
    assert!(matrix_pool_actor("set", "human:名"));
}

#[test]
fn matrix_set_actor_6() {
    assert!(matrix_pool_actor("set", "human:alicealice"));
}

#[test]
fn matrix_show_actor_3c() {
    assert!(matrix_pool_actor("show", "robot:worker"));
}

#[test]
fn matrix_show_actor_5c() {
    assert!(matrix_pool_actor("show", "human:名"));
}

#[test]
fn matrix_show_actor_6() {
    assert!(matrix_pool_actor("show", "human:alicealice"));
}

#[test]
fn matrix_unset_actor_3c() {
    assert!(matrix_pool_actor("unset", "robot:worker"));
}

#[test]
fn matrix_unset_actor_5c() {
    assert!(matrix_pool_actor("unset", "human:名"));
}

#[test]
fn matrix_unset_actor_6() {
    assert!(matrix_pool_actor("unset", "human:alicealice"));
}

#[test]
fn matrix_cal_pool_1a() {
    assert!(matrix_calibrate("pool", ""));
}

#[test]
fn matrix_cal_pool_1c() {
    assert!(matrix_calibrate("pool", " "));
}

#[test]
fn matrix_cal_pool_3c() {
    assert!(matrix_calibrate("pool", "unknown-pool"));
}

#[test]
fn matrix_cal_pool_5c() {
    assert!(matrix_calibrate("pool", "池"));
}

#[test]
fn matrix_cal_pool_6() {
    assert!(matrix_calibrate("pool", "poolpool"));
}

#[test]
fn matrix_cal_window_1a() {
    assert!(matrix_calibrate("window", ""));
}

#[test]
fn matrix_cal_window_1c() {
    assert!(matrix_calibrate("window", " "));
}

#[test]
fn matrix_cal_window_3c() {
    assert!(matrix_calibrate("window", "unknown-pool"));
}

#[test]
fn matrix_cal_window_5c() {
    assert!(matrix_calibrate("window", "池"));
}

#[test]
fn matrix_cal_window_6() {
    assert!(matrix_calibrate("window", "poolpool"));
}

#[test]
fn matrix_set_1a() {
    assert!(matrix_pool_name("set", ""));
}

#[test]
fn matrix_set_1c() {
    assert!(matrix_pool_name("set", " "));
}

#[test]
fn matrix_set_3c() {
    assert!(matrix_pool_name("set", "unknown-pool"));
}

#[test]
fn matrix_set_5c() {
    assert!(matrix_pool_name("set", "池"));
}

#[test]
fn matrix_set_6() {
    assert!(matrix_pool_name("set", "poolpool"));
}

#[test]
fn matrix_show_1a() {
    assert!(matrix_pool_name("show", ""));
}

#[test]
fn matrix_show_1c() {
    assert!(matrix_pool_name("show", " "));
}

#[test]
fn matrix_show_3c() {
    assert!(matrix_pool_name("show", "unknown-pool"));
}

#[test]
fn matrix_show_5c() {
    assert!(matrix_pool_name("show", "池"));
}

#[test]
fn matrix_show_6() {
    assert!(matrix_pool_name("show", "poolpool"));
}

#[test]
fn matrix_unset_1a() {
    assert!(matrix_pool_name("unset", ""));
}

#[test]
fn matrix_unset_1c() {
    assert!(matrix_pool_name("unset", " "));
}

#[test]
fn matrix_unset_3c() {
    assert!(matrix_pool_name("unset", "unknown-pool"));
}

#[test]
fn matrix_unset_5c() {
    assert!(matrix_pool_name("unset", "池"));
}

#[test]
fn matrix_unset_6() {
    assert!(matrix_pool_name("unset", "poolpool"));
}

#[test]
fn matrix_readings_1a() {
    assert!(matrix_pool_name("readings", ""));
}

#[test]
fn matrix_readings_1c() {
    assert!(matrix_pool_name("readings", " "));
}

#[test]
fn matrix_readings_3c() {
    assert!(matrix_pool_name("readings", "unknown-pool"));
}

#[test]
fn matrix_readings_5c() {
    assert!(matrix_pool_name("readings", "池"));
}

#[test]
fn matrix_readings_6() {
    assert!(matrix_pool_name("readings", "poolpool"));
}

#[test]
fn matrix_set_path_1c() {
    assert!(matrix_source_path("set", " "));
}

#[test]
fn matrix_set_path_3c() {
    assert!(matrix_source_path("set", "unknown-source"));
}

#[test]
fn matrix_set_path_5c() {
    assert!(matrix_source_path("set", "資料"));
}

#[test]
fn matrix_read_path_1a() {
    assert!(matrix_source_path("read", ""));
}

#[test]
fn matrix_read_path_1c() {
    assert!(matrix_source_path("read", " "));
}

#[test]
fn matrix_read_path_3c() {
    assert!(matrix_source_path("read", "unknown-source"));
}

#[test]
fn matrix_read_path_5c() {
    assert!(matrix_source_path("read", "資料"));
}

#[test]
fn matrix_read_path_6() {
    assert!(matrix_source_path("read", "source-source"));
}

#[test]
fn matrix_model_1a() {
    assert!(matrix_calibrate("model", ""));
}

#[test]
fn matrix_model_1c() {
    assert!(matrix_calibrate("model", " "));
}

#[test]
fn matrix_model_3c() {
    assert!(matrix_calibrate("model", "unknown-model"));
}

#[test]
fn matrix_model_5c() {
    assert!(matrix_calibrate("model", "模型"));
}

#[test]
fn matrix_model_6() {
    assert!(matrix_calibrate("model", "modelmodel"));
}

#[test]
fn matrix_reset_present() {
    assert!(matrix_reset_present_value());
}

#[test]
fn matrix_percent_2() {
    assert!(matrix_percent(0.0));
}

#[test]
fn matrix_percent_5a() {
    assert!(matrix_percent(-1.0));
}
