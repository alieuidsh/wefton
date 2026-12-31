use crate::u_n01_manual_choice_common;
use u_n01_manual_choice_common::manual_fixture;

fn gate_fixture() -> Option<(
    wefton_feature_ports::model_choice::ProposedChoice,
    wefton_feature_ports::model_choice::TierProjection,
    wefton_feature_ports::model_choice::ChoiceRequest,
)> {
    use wefton_feature_ports::model_choice::{Gate, GateKind, GateOutcome};
    let (mut choice, tiers, request) = manual_fixture()?;
    choice.gate_outcomes.push(Gate {
        gate: GateKind::Authority,
        owner: "owner".into(),
        revision: 1,
        outcome: GateOutcome::Pass,
        project_id: "project-a".into(),
        actor: "agent:agent-a".into(),
        runtime_key: "runtime-a".into(),
        canonical_model_id: Some("model-a".into()),
        binding_id: "binding".into(),
        task_id: Some("task".into()),
        request_scope: "scope".into(),
        record_id: "record".into(),
        evaluation_id: "evaluation".into(),
        observed_at: request.proposed_at,
        valid_until: request.proposed_at,
        reason: "ok".into(),
        reset_at: None,
    });
    choice.choice_id = "pc_3f66d6752177622f090ad5d62308352699c001fa9760ccc90a3934ce40e995c8".into();
    Some((choice, tiers, request))
}

fn gate_id_case(set: fn(&mut wefton_feature_ports::model_choice::Gate, String), ids: [&str; 5]) {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = gate_fixture();
    assert!(fixture.is_some(), "valid fixture");
    let Some((choice, tiers, request)) = fixture else {
        return;
    };
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok(),
        "baseline accepted"
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let values = [
        "x".repeat(256),
        String::new(),
        "x".repeat(257),
        "\u{001f}".into(),
        "\u{007f}".into(),
    ];
    assert!(values.len() == ids.len(), "case count");
    for (index, (value, id)) in values.into_iter().zip(ids).enumerate() {
        let mut candidate = choice.clone();
        let Some(gate) = candidate.gate_outcomes.first_mut() else {
            return;
        };
        set(gate, value);
        candidate.choice_id = id.into();
        let got = wefton_model_rules::choice::validate_proposed_choice(
            &candidate, &tiers, &request, None, None,
        );
        if index == 0 {
            assert!(got.is_ok(), "256-byte boundary accepted");
            assert!(matches!(got, Ok(())));
        } else {
            assert!(
                matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
                && error.message == "Invalid choice limits"
                && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))),
                "invalid gate ID refused"
            );
        }
    }
}

#[test]
fn gate_owner_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.owner = value,
        [
            "pc_f26c8d27e18615e1eeb6e104c7c139864bc61b747e31d856b101f04d67f8eea1",
            "pc_8239d5a3c4e88740552384fb5d425a6fbb62c7ebaa0c0761bfa3859d72da0190",
            "pc_7bfb732a5094fb05a16db16b8f46ffb163222f6043adeff2ed52777add426269",
            "pc_a468fc93d56f3155332eac9a93ee219db8490f2b0b63dd2da560a42dba6f7d29",
            "pc_d3a8da63de8716111b8855742153b1a5d82671d0398f111fa01068a4f8614949",
        ],
    );
}

#[test]
fn gate_project_id_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.project_id = value,
        [
            "pc_92cfb6d0e517481d0f335db2bddb843acf88e1226a693893c8d7cef4900fc52c",
            "pc_2f8bf5a30e023cf8027081b1b1705517e3bbdfd869d00c95a18a7d927498643e",
            "pc_c3b9958e26f7a12780bc06b77ccb756dda72026282e791e49d5eb7ba9ae2408e",
            "pc_273a2fa86bccf1d9c2576dad86af54b8376bb7817f0a90d4353f423cfa89a771",
            "pc_319941b67d4ad0dc94412125912b4bf1a8604a5e14399921d93c1bdfcd03ee7e",
        ],
    );
}

#[test]
fn gate_actor_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.actor = value,
        [
            "pc_b37f73e639bb97a1609d243a854a4b3b9e47d09bb9d1273af2a9ea91ca2e3ffe",
            "pc_3ca9a7af6946891025da8e71ba949b1e10ade6f3eb384b50adbaeac7994c704d",
            "pc_b45d96ac183bd0aad4b95ee6dbfdacc98d61d4db903b4ab390a6f8a990f6b408",
            "pc_5baf109366089f5f1dbb444ff692133349ed0ffe7473ef2c378fb7cc75c56b98",
            "pc_acfb7dfb93cb95699f7dbbe6390176b1cf715767636f8d1b2f06251f9d2d976e",
        ],
    );
}

#[test]
fn gate_runtime_key_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.runtime_key = value,
        [
            "pc_96a0eebbab949e1a63ab7e193f2cb55e7326fbcb106553a912268528665dcdd7",
            "pc_0366cf3d8d47cc9869ca83a077d3d2f1f18cae4101e953f11f7c1041d2a3596b",
            "pc_c9152f492c1a9a647b884ac82e4fb0b6c65a77a2eb02bad025ccbd074477a5e8",
            "pc_a9e5ea45df06562ab23b93a79814cff3f9953a86f4bb53a544357782ff3fe682",
            "pc_d0837292dc5543b7c19a09b2fefbb360930957e880ae68f4ca5a6b6e3e3feef7",
        ],
    );
}

#[test]
fn gate_canonical_model_id_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.canonical_model_id = Some(value),
        [
            "pc_b98f66d46d6de8ad756d4b9cc92ecfe7a2dceb1dedab8b5410e78f2576b518db",
            "pc_9e2654766049d5adb36f300dd4d3b3f65c7350955ebd7f5753dc2c01d30b39e9",
            "pc_b4c07116056dcbcc557d916f71b8a7911253929813593ea338d8829fc46333b3",
            "pc_f2ca459cdb7a791ed14f235331554b8b243c0448040ddf7b3d5aec700f64403f",
            "pc_921548a3d1fa440767383d206bdf6fbf96a5c7e17122e89b8ffc247da4da704e",
        ],
    );
}

#[test]
fn gate_binding_id_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.binding_id = value,
        [
            "pc_25c0d9847a32a497abfe30eb8219dbcb26172069ac393cebe83a729d09f9bd02",
            "pc_d6e8f2d4a43b31b8aa7445583869240aebbf5ba61d1546e461e1bca0a9526a3c",
            "pc_755fa4e7a9ae026721e47247cdf5fa5ff232e69f0ffa59f9bc8a7c198d2cdfac",
            "pc_8f8e32b594c49ea344866a196e35e5b14b12829b4643579e269113b665cc2008",
            "pc_62eaa2fee20621150cf65b209a49c5e0452868708d8d3720faef3d94eec5e14b",
        ],
    );
}

#[test]
fn gate_task_id_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.task_id = Some(value),
        [
            "pc_f8c0ad1abbbeaf4d2b274377634e9ded3506dd9e49f13f84e21e93287bbbcc8b",
            "pc_09d646dab8b001603b00c7da02eb3a2d897bb7fcf6d443de30d017a5d2cf0c7a",
            "pc_75dc274dbd1c6b6fdf5fc4a0377c1f1174fd935579a8d176fc7999417580e0b5",
            "pc_a5827f88ed6db522ca9094e1fbbc29ae6accbeb3fdc51d368b19cc567279f5ae",
            "pc_a57c42de75ea21746c445f081daf1f57b87aabdd5f7eb1ea761beb997a210047",
        ],
    );
}

#[test]
fn gate_request_scope_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.request_scope = value,
        [
            "pc_3d53cf1ef30827bd123c310137578f7af03fd9eb3ad46bb1d9806ec7136b5ed8",
            "pc_50ee26c54b95399f360cd8c6af9e6d0f896d92b68327e55b774e851c194fdad1",
            "pc_09ea3ef8e458f2e18f22cb417a989b360ab315748051b925641bc2938eb720fa",
            "pc_2756709b56554bae226ebd802f936f1f5931418e8c2e3d2965bc16f123633ee1",
            "pc_edfcf4fe110e1cc56d94523d28c5451b2d13cd1aa4e101d158b211bee1fac0d3",
        ],
    );
}

#[test]
fn gate_record_id_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.record_id = value,
        [
            "pc_d97f875b2a92165d3104e4751ad096933f55a7e988a503992ab6d3951817fee8",
            "pc_a8fbcae79598763e5f1c9f1627fa5085f4c25107decde7f35bc32b75da0b54f6",
            "pc_5adb36e8796415583057ded6eca894630cc35d1cb8acdd756ece74de870fb61f",
            "pc_d760696b4ab2aa9126d711183e68e4a16d46b5553893cb0199b9d6dad96d82d6",
            "pc_00bec9216ae04ecde7cfe6107ec8be2b77c2ebfefe7e4b465a60f0d0fd58aed9",
        ],
    );
}

#[test]
fn gate_evaluation_id_bounds() {
    assert!(gate_fixture().is_some(), "gate fixture must be valid");
    gate_id_case(
        |gate, value| gate.evaluation_id = value,
        [
            "pc_08edb0608bd426f0c779f7e89e4c856cd773fad4b8d0ebdaf796f85ee077098c",
            "pc_9a1d58718677fe1f524de4cbda1e0d7c092014e23385bce342775114a94e99ee",
            "pc_3b5a3255f6d9666bb00d556dabe9658eb9827130bc11b47c84fe2437b7e16953",
            "pc_8fc5619c151d2d674b5b5b4bf63a6b565cbb20c9609ddfa6ae81265713a874f3",
            "pc_b24752baff7a68835946bc243adad74e066bd301c603bf44f734be30da0b02ef",
        ],
    );
}

#[test]
fn gate_reason_bounds() {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let fixture = gate_fixture();
    assert!(fixture.is_some(), "valid fixture");
    let Some((mut choice, tiers, request)) = fixture else {
        return;
    };
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.reason = "x".repeat(2048);
    choice.choice_id = "pc_1dc9581479bd34620296aebb7c2c1888aee9070636ae6f1fdcc85b7843ce0f01".into();
    assert!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None)
            .is_ok(),
        "2048-byte reason accepted"
    );
    assert!(matches!(
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None),
        Ok(())
    ));
    let Some(gate) = choice.gate_outcomes.first_mut() else {
        return;
    };
    gate.reason.push('x');
    choice.choice_id = "pc_372e5d689ae26134c4f304bcecde3d435c415d162ac21e9cf215b74ada6eeb7a".into();
    let got =
        wefton_model_rules::choice::validate_proposed_choice(&choice, &tiers, &request, None, None);
    assert!(
        matches!(got, Err(error) if error.code == ErrorCode::InvalidInput
        && error.message == "Invalid choice limits"
        && error.details.get("reason") == Some(&JsonValue::String("choice_limits_invalid".into()))),
        "2049-byte reason refused"
    );
}
