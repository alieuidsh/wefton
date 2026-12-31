use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_contracts::platform_recovery_records::RegistrationStatus;
use wefton_feature_ports::setup::SetupService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_setup::startup_choice::{
    StartupApplyResult, StartupMessage, apply_confirmed_startup_choice,
    disable_startup_registration, initial_start_at_sign_in, persist_startup_choice,
    preview_startup_registration, read_startup_choice, setup_inventory, startup_message_text,
    startup_off_consequence_text, startup_registration_id,
};
use wefton_setup_rules::i18n::SetupLanguage;
use wefton_state_ports::store::{InsertRecord, StorePort};

#[path = "startup_choice_fakes.rs"]
mod startup_choice_fakes;
use startup_choice_fakes::*;

#[test]
fn fx_b1a_01_initial_value_on_without_saved_choice() {
    assert!(initial_start_at_sign_in(None));
}

#[test]
fn fx_b1a_01_saved_off_choice_wins() {
    assert!(!initial_start_at_sign_in(Some(&choice(false, 2))));
}

#[test]
fn fx_b1a_01_saved_on_choice_stays_on() {
    assert!(initial_start_at_sign_in(Some(&choice(true, 1))));
}

#[test]
fn fx_b1a_01_read_returns_none_when_unsaved() {
    let log = new_log();
    let state = new_state(&log);
    assert_eq!(read_startup_choice(&state), Ok(None));
}

#[test]
fn fx_b1a_02_persist_then_read_roundtrip() {
    let log = new_log();
    let state = new_state(&log);
    let saved = persist_startup_choice(&state, &choice(false, 2));
    assert_eq!(saved, Ok(choice(false, 2)));
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 2))));
}

#[test]
fn fx_b1a_01_off_choice_survives_resume() {
    let log = new_log();
    let state = new_state(&log);
    persist_startup_choice(&state, &choice(false, 2)).expect("persist off choice");
    state
        .store
        .insert(
            "unrelated_collection",
            &InsertRecord {
                id: "unrelated".to_string(),
                fields: BTreeMap::new(),
            },
        )
        .expect("unrelated write");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 2))));
}

#[test]
fn fx_b1a_02_preview_plans_only() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Planned);
    let result = preview_startup_registration(&port, &exec_plan("req-1")).expect("preview");
    assert!(matches!(result.status, RegistrationStatus::Planned));
    assert_eq!(entries(&log), strings(&["registration.plan"]));
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["plan|req-1|-"])
    );
    assert_eq!(read_startup_choice(&state), Ok(None));
}

#[test]
fn fx_b1a_01_confirm_on_persists_before_apply() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Applied);
    apply_on(&state, &port, true, 1).expect("apply");
    assert_eq!(
        entries(&log),
        strings(&["store.write", "registration.apply"])
    );
}

#[test]
fn fx_b1a_01_confirm_on_returns_enabled_message() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Applied);
    let out: StartupApplyResult = apply_on(&state, &port, true, 1).expect("apply");
    assert_eq!(out.choice, choice(true, 1));
    let registration = out.registration.expect("registration ok");
    assert!(matches!(registration.status, RegistrationStatus::Applied));
    assert_eq!(out.message, StartupMessage::Enabled);
}

#[test]
fn fx_b1a_01_registration_error_keeps_choice_saved() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Fail);
    let out = apply_on(&state, &port, true, 1)
        .expect("apply returns the saved choice with the registration error");
    let error = out.registration.expect_err("registration error");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "fake registration failed");
    assert_eq!(out.message, StartupMessage::RegistrationFailed);
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 1))));
}

#[test]
fn fx_b1a_01_registration_unconfirmed_is_not_success() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Unconfirmed);
    let out = apply_on(&state, &port, true, 1).expect("apply");
    assert_eq!(out.message, StartupMessage::RegistrationFailed);
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 1))));
}

#[test]
fn fx_b1a_01_confirm_off_persists_then_disables() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Disabled);
    let out = disable_with(&state, &port, false, 2).expect("disable");
    assert_eq!(
        entries(&log),
        strings(&["store.write", "registration.disable"])
    );
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 2))));
    let registration = out.registration.expect("registration ok");
    assert!(matches!(registration.status, RegistrationStatus::Disabled));
    assert_eq!(out.message, StartupMessage::Disabled);
}

#[test]
fn fx_b1a_03_foreign_object_retained_message() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::RetainedForeign);
    let out = disable_with(&state, &port, false, 2).expect("disable");
    let registration = out.registration.expect("registration ok");
    assert!(matches!(
        registration.status,
        RegistrationStatus::RetainedForeign
    ));
    assert_eq!(out.message, StartupMessage::ForeignRetained);
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 2))));
}

#[test]
fn b1a_registration_id_is_prefixed_root_key() {
    assert_eq!(
        startup_registration_id("ae339e9794479d33a7ff607b8eae2137"),
        "wefton-startup-ae339e9794479d33a7ff607b8eae2137"
    );
}

#[test]
fn b1a_message_enabled_text() {
    assert_eq!(
        startup_message_text(StartupMessage::Enabled, SetupLanguage::En),
        "wefton will start when you sign in."
    );
    assert_eq!(
        startup_message_text(StartupMessage::Enabled, SetupLanguage::ZhTw),
        "登入時會自動啟動 wefton。"
    );
}

#[test]
fn b1a_message_disabled_text() {
    assert_eq!(
        startup_message_text(StartupMessage::Disabled, SetupLanguage::En),
        "wefton will not start at sign-in. Work resumes at your next wefton start."
    );
    assert_eq!(
        startup_message_text(StartupMessage::Disabled, SetupLanguage::ZhTw),
        "登入時不會自動啟動；下次啟動 wefton 時才會繼續工作。"
    );
}

#[test]
fn b1a_message_registration_failed_text() {
    assert_eq!(
        startup_message_text(StartupMessage::RegistrationFailed, SetupLanguage::En),
        "Your choice was saved, but sign-in start could not be set up. Retry from setup."
    );
    assert_eq!(
        startup_message_text(StartupMessage::RegistrationFailed, SetupLanguage::ZhTw),
        "已儲存你的選擇，但無法設定登入啟動。請在設定中重試。"
    );
}

#[test]
fn b1a_message_foreign_retained_text() {
    assert_eq!(
        startup_message_text(StartupMessage::ForeignRetained, SetupLanguage::En),
        "A sign-in entry not created by wefton was left unchanged."
    );
    assert_eq!(
        startup_message_text(StartupMessage::ForeignRetained, SetupLanguage::ZhTw),
        "有一個不是 wefton 建立的登入項目，已保持不變。"
    );
}

#[test]
fn b1a_off_consequence_text() {
    assert_eq!(
        startup_off_consequence_text(SetupLanguage::En),
        "Off: after a restart, wefton will not start by itself. Work resumes at your next wefton start."
    );
    assert_eq!(
        startup_off_consequence_text(SetupLanguage::ZhTw),
        "關閉：重新開機後 wefton 不會自動啟動；下次你啟動 wefton 時才會繼續工作。"
    );
}

#[test]
fn fx_b1a_09_inventory_plan_forwards_and_mutates_nothing() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state.clone(), port.clone());
    let result = inventory.plan(&feature_plan("req-1")).expect("plan");
    assert!(matches!(result.status, RegistrationStatus::Planned));
    assert!(result == expected_result(RegistrationStatus::Planned));
    assert!(*port.full_plan.lock().unwrap() == Some(exec_plan("req-1")));
    assert_eq!(entries(&log), strings(&["registration.plan"]));
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["plan|req-1|-"])
    );
}

#[test]
fn fx_b1a_10_inventory_apply_persists_choice_first() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Applied));
    let inventory = setup_inventory(state.clone(), port.clone());
    let result = inventory
        .apply(&feature_apply("req-1", 1, true), &claim("claim-1"))
        .expect("apply");
    assert!(matches!(result.status, RegistrationStatus::Applied));
    assert!(result == expected_result(RegistrationStatus::Applied));
    assert!(*port.full_apply.lock().unwrap() == Some((exec_apply("req-1"), claim("claim-1"))));
    assert_eq!(
        entries(&log),
        strings(&["store.write", "registration.apply"])
    );
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["apply|req-1|claim-1"])
    );
}

#[test]
fn fx_b1a_11_inventory_disable_persists_off_then_disables() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Disabled));
    let inventory = setup_inventory(state.clone(), port.clone());
    inventory
        .disable(&feature_disable("req-1", 2), &claim("claim-1"))
        .expect("disable");
    assert_eq!(
        entries(&log),
        strings(&["store.write", "registration.disable"])
    );
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(false, 2)))
    );
}

#[test]
fn fx_b1a_12_inventory_remove_only_removes() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Disabled));
    let inventory = setup_inventory(state.clone(), port.clone());
    let result = inventory
        .remove(&feature_remove("req-1"), &claim("claim-1"))
        .expect("remove");
    assert!(result == expected_result(RegistrationStatus::Disabled));
    assert!(*port.full_remove.lock().unwrap() == Some((exec_remove("req-1"), claim("claim-1"))));
    assert_eq!(entries(&log), strings(&["registration.remove"]));
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["remove|req-1|claim-1"])
    );
}

#[test]
fn e_initial_saved_zero_revision_still_wins() {
    assert!(!initial_start_at_sign_in(Some(&choice(false, 0))));
}

#[test]
fn e_read_other_record_only_is_none() {
    let log = new_log();
    let state = new_state(&log);
    state
        .store
        .insert(
            "unrelated_collection",
            &InsertRecord {
                id: "other".to_string(),
                fields: BTreeMap::new(),
            },
        )
        .expect("other record");
    assert_eq!(read_startup_choice(&state), Ok(None));
}

#[test]
fn e_read_extra_field_ignored() {
    let log = new_log();
    let state = new_state(&log);
    persist_startup_choice(&state, &choice(true, 4)).expect("persist");
    state.store.edit_sole(|fields| {
        fields.insert("extra".to_string(), JsonValue::String("x".to_string()));
    });
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 4))));
}

#[test]
fn e_read_wrong_type_fails_integrity() {
    let log = new_log();
    let state = new_state(&log);
    persist_startup_choice(&state, &choice(true, 1)).expect("persist");
    state.store.edit_sole(|fields| {
        fields.insert(
            "startAtSignIn".to_string(),
            JsonValue::String("yes".to_string()),
        );
    });
    let error = read_startup_choice(&state).expect_err("malformed record");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.message,
        "the stored startup choice record is malformed"
    );
}

#[test]
fn e_read_negative_revision_fails_integrity() {
    let log = new_log();
    let state = new_state(&log);
    persist_startup_choice(&state, &choice(true, 1)).expect("persist");
    state.store.edit_sole(|fields| {
        fields.insert(
            "confirmedChoiceRevision".to_string(),
            JsonValue::Number(JsonNumber::Signed(-1)),
        );
    });
    let error = read_startup_choice(&state).expect_err("negative revision");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
fn e_persist_store_failure_propagates() {
    let log = new_log();
    let state = new_state(&log);
    *state.store.fail_writes.lock().unwrap() = true;
    let error = persist_startup_choice(&state, &choice(true, 1)).expect_err("store failure");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "fake store write failed");
    assert_eq!(read_startup_choice(&state), Ok(None));
}

#[test]
fn e_persist_on_choice_round_trips() {
    let log = new_log();
    let state = new_state(&log);
    assert_eq!(
        persist_startup_choice(&state, &choice(true, 5)),
        Ok(choice(true, 5))
    );
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 5))));
}

#[test]
fn e_persist_revision_zero_round_trips() {
    let log = new_log();
    let state = new_state(&log);
    assert_eq!(
        persist_startup_choice(&state, &choice(false, 0)),
        Ok(choice(false, 0))
    );
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 0))));
}

#[test]
fn e_registration_id_edge_texts() {
    assert_eq!(startup_registration_id(""), "wefton-startup-");
    assert_eq!(startup_registration_id(" "), "wefton-startup- ");
    assert_eq!(startup_registration_id("鍵"), "wefton-startup-鍵");
}

#[test]
fn e_preview_port_error_passes_through() {
    let log = new_log();
    let port = new_port(&log, Reply::Fail);
    let error = preview_startup_registration(&port, &exec_plan("req-1")).expect_err("port error");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "fake registration failed");
}

#[test]
fn e_preview_forwards_request() {
    let log = new_log();
    let port = new_port(&log, Reply::Planned);
    for request_id in ["", " ", "請求-1", "req-1"] {
        let result = preview_startup_registration(&port, &exec_plan(request_id)).expect("preview");
        assert!(matches!(result.status, RegistrationStatus::Planned));
    }
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["plan||-", "plan| |-", "plan|請求-1|-", "plan|req-1|-"])
    );
}

#[test]
fn e_apply_forwards_request_and_claim() {
    let cases = [
        ("", ""),
        (" ", " "),
        ("請求-1", "鍵-1"),
        ("req-1", "claim-1"),
    ];
    for (request_id, claim_ref) in cases {
        let log = new_log();
        let state = new_state(&log);
        let port = new_port(&log, Reply::Applied);
        let out = apply_confirmed_startup_choice(
            &state,
            &port,
            &choice(true, 1),
            &exec_apply(request_id),
            &claim(claim_ref),
        )
        .expect("apply");
        assert_eq!(out.message, StartupMessage::Enabled);
        assert_eq!(
            port.seen.lock().unwrap().clone(),
            vec![format!("apply|{request_id}|{claim_ref}")]
        );
    }
}

#[test]
fn e_apply_store_failure_skips_registration() {
    let log = new_log();
    let state = new_state(&log);
    *state.store.fail_writes.lock().unwrap() = true;
    let port = new_port(&log, Reply::Applied);
    let error = apply_on(&state, &port, true, 1).expect_err("store failure");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(entries(&log), Vec::<String>::new());
}

#[test]
fn e_apply_on_choice_stored_true() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Applied);
    apply_on(&state, &port, true, 1).expect("apply");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 1))));
}

#[test]
fn e_apply_revision_zero_and_three_stored() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Applied);
    apply_on(&state, &port, true, 0).expect("apply zero");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 0))));
    apply_on(&state, &port, true, 3).expect("apply three");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(true, 3))));
}

#[test]
fn e_disable_off_choice_is_stored_off() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Disabled);
    disable_with(&state, &port, false, 2).expect("disable");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 2))));
}

#[test]
fn e_disable_revision_zero_and_three_stored() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Disabled);
    disable_with(&state, &port, false, 0).expect("disable zero");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 0))));
    disable_with(&state, &port, false, 3).expect("disable three");
    assert_eq!(read_startup_choice(&state), Ok(Some(choice(false, 3))));
}

#[test]
fn e_disable_forwards_request_and_claim() {
    let cases = [
        ("", ""),
        (" ", " "),
        ("請求-1", "鍵-1"),
        ("req-1", "claim-1"),
    ];
    for (request_id, claim_ref) in cases {
        let log = new_log();
        let state = new_state(&log);
        let port = new_port(&log, Reply::Disabled);
        let mut request = exec_disable();
        request.request_id = request_id.to_string();
        disable_startup_registration(
            &state,
            &port,
            &choice(false, 2),
            &request,
            &claim(claim_ref),
        )
        .expect("disable");
        assert_eq!(
            port.seen.lock().unwrap().clone(),
            vec![format!("disable|{request_id}|{claim_ref}")]
        );
    }
}

#[test]
fn e_disable_store_failure_skips_registration() {
    let log = new_log();
    let state = new_state(&log);
    *state.store.fail_writes.lock().unwrap() = true;
    let port = new_port(&log, Reply::Disabled);
    let error = disable_with(&state, &port, false, 2).expect_err("store failure");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(entries(&log), Vec::<String>::new());
}

#[test]
fn e_disable_port_disabled_message_disabled() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Disabled);
    let out = disable_with(&state, &port, false, 2).expect("disable");
    assert_eq!(out.message, StartupMessage::Disabled);
    assert!(out.registration.is_ok());
}

#[test]
fn e_message_text_both_languages() {
    let table = [
        (
            StartupMessage::Enabled,
            "wefton will start when you sign in.",
            "登入時會自動啟動 wefton。",
        ),
        (
            StartupMessage::Disabled,
            "wefton will not start at sign-in. Work resumes at your next wefton start.",
            "登入時不會自動啟動；下次啟動 wefton 時才會繼續工作。",
        ),
        (
            StartupMessage::RegistrationFailed,
            "Your choice was saved, but sign-in start could not be set up. Retry from setup.",
            "已儲存你的選擇，但無法設定登入啟動。請在設定中重試。",
        ),
        (
            StartupMessage::ForeignRetained,
            "A sign-in entry not created by wefton was left unchanged.",
            "有一個不是 wefton 建立的登入項目，已保持不變。",
        ),
    ];
    for (message, en, zh) in table {
        assert_eq!(startup_message_text(message, SetupLanguage::En), en);
        assert_eq!(startup_message_text(message, SetupLanguage::ZhTw), zh);
    }
}

#[test]
fn e_inv_plan_forwards_request() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state, port.clone());
    for request_id in ["", " ", "請求-1"] {
        inventory.plan(&feature_plan(request_id)).expect("plan");
    }
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["plan||-", "plan| |-", "plan|請求-1|-"])
    );
}

#[test]
fn e_inv_apply_forwards_unusual_request_and_claim() {
    let cases = [
        ("", ""),
        (" ", " "),
        ("請求-1", "鍵-1"),
        ("req-1", "claim-1"),
    ];
    for (request_id, claim_ref) in cases {
        let log = new_log();
        let state = Arc::new(new_state(&log));
        let port = Arc::new(new_port(&log, Reply::Applied));
        let inventory = setup_inventory(state, port.clone());
        inventory
            .apply(&feature_apply(request_id, 1, true), &claim(claim_ref))
            .expect("apply");
        assert_eq!(
            port.seen.lock().unwrap().clone(),
            vec![format!("apply|{request_id}|{claim_ref}")]
        );
    }
}

#[test]
fn e_inv_apply_desired_off_stores_off() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Applied));
    let inventory = setup_inventory(state.clone(), port);
    inventory
        .apply(&feature_apply("req-1", 2, false), &claim("claim-1"))
        .expect("apply off");
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(false, 2)))
    );
}

#[test]
fn e_inv_apply_revision_zero_and_three() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Applied));
    let inventory = setup_inventory(state.clone(), port);
    inventory
        .apply(&feature_apply("req-1", 0, true), &claim("claim-1"))
        .expect("apply zero");
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(true, 0)))
    );
    inventory
        .apply(&feature_apply("req-1", 3, true), &claim("claim-1"))
        .expect("apply three");
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(true, 3)))
    );
}

#[test]
fn e_inv_disable_forwards_unusual_request_and_claim() {
    let cases = [
        ("", ""),
        (" ", " "),
        ("請求-1", "鍵-1"),
        ("req-1", "claim-1"),
    ];
    for (request_id, claim_ref) in cases {
        let log = new_log();
        let state = Arc::new(new_state(&log));
        let port = Arc::new(new_port(&log, Reply::Disabled));
        let inventory = setup_inventory(state, port.clone());
        inventory
            .disable(&feature_disable(request_id, 2), &claim(claim_ref))
            .expect("disable");
        assert_eq!(
            port.seen.lock().unwrap().clone(),
            vec![format!("disable|{request_id}|{claim_ref}")]
        );
    }
}

#[test]
fn e_inv_disable_revision_zero_and_three() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Disabled));
    let inventory = setup_inventory(state.clone(), port);
    inventory
        .disable(&feature_disable("req-1", 0), &claim("claim-1"))
        .expect("disable zero");
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(false, 0)))
    );
    inventory
        .disable(&feature_disable("req-1", 3), &claim("claim-1"))
        .expect("disable three");
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(false, 3)))
    );
}

#[test]
fn e_inv_remove_forwards_request() {
    let cases = [
        ("", ""),
        (" ", " "),
        ("請求-1", "鍵-1"),
        ("req-1", "claim-1"),
    ];
    for (request_id, claim_ref) in cases {
        let log = new_log();
        let state = Arc::new(new_state(&log));
        let port = Arc::new(new_port(&log, Reply::Disabled));
        let inventory = setup_inventory(state, port.clone());
        inventory
            .remove(&feature_remove(request_id), &claim(claim_ref))
            .expect("remove");
        assert_eq!(
            port.seen.lock().unwrap().clone(),
            vec![format!("remove|{request_id}|{claim_ref}")]
        );
    }
}

#[test]
fn e_setup_inventory_binds_ports() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state.clone(), port.clone());
    persist_startup_choice(state.as_ref(), &choice(true, 1)).expect("persist");
    let listed = inventory.startup_choices().expect("startup choices");
    assert_eq!(listed.len(), 1);
    let result = inventory.plan(&feature_plan("req-1")).expect("plan");
    assert!(matches!(result.status, RegistrationStatus::Planned));
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["plan|req-1|-"])
    );
}

#[test]
fn e_inv_startup_choices_lists_saved_choice() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state.clone(), port);
    assert_eq!(inventory.startup_choices().expect("empty").len(), 0);
    persist_startup_choice(state.as_ref(), &choice(false, 2)).expect("persist");
    assert_eq!(inventory.startup_choices().expect("saved").len(), 1);
}

#[test]
fn e_inv_confirmed_setup_is_unsupported() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state, port);
    let error = inventory.confirmed_setup().expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn e_inv_installation_records_is_unsupported() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state, port);
    let error = inventory.installation_records().expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn e_inv_registration_inventory_is_unsupported() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state, port);
    let error = inventory.registration_inventory().expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn e_preview_forwards_zero_revision() {
    let log = new_log();
    let port = new_port(&log, Reply::Planned);
    let mut request = exec_plan("req-1");
    request.confirmed_choice_revision = 0;
    let result = preview_startup_registration(&port, &request).expect("preview");
    assert!(matches!(result.status, RegistrationStatus::Planned));
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["plan|req-1|-"])
    );
}

#[test]
fn e_apply_forwards_zero_revision_and_epoch() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Applied);
    let mut request = exec_apply("req-1");
    request.confirmed_choice_revision = 0;
    let mut zero_claim = claim("claim-1");
    zero_claim.owner_epoch = 0;
    let out =
        apply_confirmed_startup_choice(&state, &port, &choice(true, 0), &request, &zero_claim)
            .expect("apply");
    assert_eq!(out.message, StartupMessage::Enabled);
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["apply|req-1|claim-1"])
    );
}

#[test]
fn e_disable_forwards_zero_revision_and_epoch() {
    let log = new_log();
    let state = new_state(&log);
    let port = new_port(&log, Reply::Disabled);
    let mut request = exec_disable();
    request.confirmed_choice_revision = 0;
    let mut zero_claim = claim("claim-1");
    zero_claim.owner_epoch = 0;
    let out = disable_startup_registration(&state, &port, &choice(false, 0), &request, &zero_claim)
        .expect("disable");
    assert_eq!(out.message, StartupMessage::Disabled);
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&["disable|req-1|claim-1"])
    );
}

#[test]
fn e_inv_zero_numbers_forwarded() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Applied));
    let inventory = setup_inventory(state.clone(), port.clone());
    let mut plan = feature_plan("req-1");
    plan.confirmed_choice_revision = 0;
    inventory.plan(&plan).expect("plan zero");
    let mut zero_claim = claim("claim-1");
    zero_claim.owner_epoch = 0;
    inventory
        .apply(&feature_apply("req-1", 0, true), &zero_claim)
        .expect("apply zero");
    inventory
        .disable(&feature_disable("req-1", 0), &zero_claim)
        .expect("disable zero");
    let mut remove = feature_remove("req-1");
    remove.confirmed_choice_revision = 0;
    inventory.remove(&remove, &zero_claim).expect("remove zero");
    assert_eq!(
        port.seen.lock().unwrap().clone(),
        strings(&[
            "plan|req-1|-",
            "apply|req-1|claim-1",
            "disable|req-1|claim-1",
            "remove|req-1|claim-1",
        ])
    );
    assert_eq!(
        read_startup_choice(state.as_ref()),
        Ok(Some(choice(false, 0)))
    );
}

#[test]
fn e_inv_read_setup_sandbox_is_unsupported() {
    let log = new_log();
    let state = Arc::new(new_state(&log));
    let port = Arc::new(new_port(&log, Reply::Planned));
    let inventory = setup_inventory(state, port);
    let error = inventory
        .read_setup_sandbox(None, std::path::Path::new("."), None)
        .expect_err("unsupported");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "setup sandbox reading is not available through this inventory"
    );
    assert_eq!(entries(&log), Vec::<String>::new());
}
