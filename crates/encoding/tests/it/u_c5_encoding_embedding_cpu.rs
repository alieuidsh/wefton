use std::time::{Duration, SystemTime};

use wefton_encoding::embedding_cpu::{
    CpuEncoder, idle_unload_after, inference_batch_limit, release_resident_resources,
    resident_buffer_bytes, worker_limit,
};
use wefton_feature_ports::skills::{EncodingService, ModelRecipe, SkillCallContext, SkillScope};
use wefton_foundation::core_error::ErrorCode;

fn context() -> SkillCallContext {
    SkillCallContext {
        principal: "p1".to_string(),
        scope: SkillScope::User("u1".to_string()),
        deadline: SystemTime::UNIX_EPOCH + Duration::from_secs(4_000_000_000),
        cancel_ref: "c1".to_string(),
    }
}

fn recipe() -> ModelRecipe {
    ModelRecipe {
        model_id: "m1".to_string(),
        dimensions: 384,
    }
}

#[test]
fn f3_idle_unload_after_is_30_seconds() {
    assert_eq!(idle_unload_after(), Duration::from_secs(30));
}

#[test]
fn f3_worker_limit_zero_cpus_is_zero() {
    assert_eq!(worker_limit(0), 0);
}

#[test]
fn f3_worker_limit_one_cpu_is_one() {
    assert_eq!(worker_limit(1), 1);
}

#[test]
fn f3_worker_limit_two_cpus_is_two() {
    assert_eq!(worker_limit(2), 2);
}

#[test]
fn f3_worker_limit_caps_at_two() {
    assert_eq!(worker_limit(3), 2);
    assert_eq!(worker_limit(4), 2);
    assert_eq!(worker_limit(64), 2);
}

#[test]
fn f3_inference_batch_limit_is_one() {
    assert_eq!(inference_batch_limit(), 1);
}

#[test]
fn f3_fresh_encoder_holds_zero_buffer_bytes() {
    let encoder = <CpuEncoder as Default>::default();
    assert_eq!(resident_buffer_bytes(&encoder), 0);
}

#[test]
fn f3_release_on_unloaded_encoder_stays_zero() {
    let encoder = <CpuEncoder as Default>::default();
    release_resident_resources(&encoder);
    assert_eq!(resident_buffer_bytes(&encoder), 0);
}

#[test]
fn f3_release_twice_on_unloaded_encoder_stays_zero() {
    let encoder = <CpuEncoder as Default>::default();
    release_resident_resources(&encoder);
    assert_eq!(resident_buffer_bytes(&encoder), 0);
    release_resident_resources(&encoder);
    assert_eq!(resident_buffer_bytes(&encoder), 0);
}

#[test]
fn f3_encode_without_backend_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe(),
        &context(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn f3_encode_without_backend_leaves_zero_buffer_bytes() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe(),
        &context(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
    assert_eq!(resident_buffer_bytes(&encoder), 0);
}

#[test]
fn f3_encode_repeat_stays_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let text = "rank skills for a parser task".to_string();
    let first = encoder.encode(&text, &recipe(), &context());
    let second = encoder.encode(&text, &recipe(), &context());
    assert!(matches!(first, Err(ref e) if e.code == ErrorCode::Unsupported));
    assert!(matches!(second, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn f3_encode_error_never_echoes_input() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"Q-7f3a91 sentinel".to_string(), &recipe(), &context());
    match result {
        Err(e) => {
            assert_eq!(e.code, ErrorCode::Unsupported);
            assert!(!e.message.contains("Q-7f3a91"));
            let details_text = e
                .details
                .values()
                .map(|v| format!("{v:?}"))
                .collect::<Vec<_>>()
                .join(" ");
            assert!(!details_text.contains("Q-7f3a91"));
        }
        Ok(_) => panic!("encode must refuse without a backend"),
    }
}

fn recipe_named(model_id: &str, dimensions: usize) -> ModelRecipe {
    ModelRecipe {
        model_id: model_id.to_string(),
        dimensions,
    }
}

#[test]
fn edge_default_encoder_holds_zero_resident_bytes() {
    let encoder = <CpuEncoder as Default>::default();
    assert_eq!(resident_buffer_bytes(&encoder), 0);
}

#[test]
fn edge_worker_limit_eight_cpus_is_two() {
    assert_eq!(worker_limit(8), 2);
}

#[test]
fn edge_encode_empty_text_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&String::new(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_whitespace_text_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&" \t\n ".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_non_ascii_text_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"résumé 履歴 ✓".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_project_scope_recipe_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.scope = SkillScope::Project("proj-1".to_string());
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe_named("m2", 768),
        &ctx,
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_empty_model_id_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe_named("", 384),
        &context(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_blank_model_id_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe_named("   ", 384),
        &context(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_zero_dimensions_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe_named("m1", 0),
        &context(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_unknown_model_and_scope_ids_are_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.scope = SkillScope::Project("no-such-project".to_string());
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe_named("no-such-model", 384),
        &ctx,
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_non_ascii_model_id_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(
        &"rank skills for a parser task".to_string(),
        &recipe_named("模型-é", 384),
        &context(),
    );
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_empty_principal_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let text = "rank skills".to_string();
    let mut ctx = context();
    ctx.principal = String::new();
    assert!(
        matches!(encoder.encode(&text, &recipe(), &ctx), Err(ref e) if e.code == ErrorCode::Unsupported)
    );
}

#[test]
fn edge_encode_epoch_deadline_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.deadline = SystemTime::UNIX_EPOCH;
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_empty_cancel_ref_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.cancel_ref = String::new();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_scope_empty_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.scope = SkillScope::Project(String::new());
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_scope_whitespace_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.scope = SkillScope::Project("   ".to_string());
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_scope_non_ascii_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.scope = SkillScope::Project("项目".to_string());
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_principal_whitespace_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.principal = "   ".to_string();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_principal_non_ascii_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.principal = "用户".to_string();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_cancel_ref_whitespace_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.cancel_ref = "   ".to_string();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_cancel_ref_non_ascii_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.cancel_ref = "取消".to_string();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_context_unknown_scope_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.scope = SkillScope::Project("no-such-project".to_string());
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_valid_model_id_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_valid_dimensions_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_valid_principal_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_valid_cancel_ref_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_valid_context_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &context());
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_zero_deadline_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.deadline = SystemTime::UNIX_EPOCH;
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}

#[test]
fn edge_encode_pre_epoch_deadline_is_unsupported() {
    let encoder = <CpuEncoder as Default>::default();
    let mut ctx = context();
    ctx.deadline = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
    let result = encoder.encode(&"rank skills".to_string(), &recipe(), &ctx);
    assert!(matches!(result, Err(ref e) if e.code == ErrorCode::Unsupported));
}
