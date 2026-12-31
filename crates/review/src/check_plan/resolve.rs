use super::*;

pub fn resolve_manifest(
    policy: &JsonValue,
    task: &StoredRecord,
    profile: &ExecutionProfile,
) -> Result<CheckManifest, WeftonError> {
    let required_defs = required_check_definitions(policy)?;
    let mut defs: Vec<CheckDefinition> = Vec::new();
    let mut seen_names = BTreeSet::new();
    for def in required_defs {
        if !def.sandbox {
            return Err(host_check_refused_error(&def.name));
        }
        if seen_names.insert(def.name.clone()) {
            defs.push(def);
        }
    }
    for task_check_name in collect_task_check_names(task) {
        if let Some(def) = check_definition_of(policy, &task_check_name) {
            if !def.sandbox {
                return Err(host_check_refused_error(&def.name));
            }
            if seen_names.insert(def.name.clone()) {
                defs.push(def);
            }
        }
    }

    let filters = as_object(policy)
        .map(|p| string_list(p.get("check_filters").or_else(|| p.get("checkFilters"))))
        .unwrap_or_default();
    let exclusions = as_object(policy)
        .map(|p| {
            string_list(
                p.get("check_exclusions")
                    .or_else(|| p.get("checkExclusions")),
            )
        })
        .unwrap_or_default();

    let mut raw_steps: Vec<(usize, CheckStepPlan)> = Vec::new();
    for (idx, def) in defs.into_iter().enumerate() {
        validate_step_argv(&def.name, &def.argv)?;
        let timeout_ms = def.timeout_s.checked_mul(1000).ok_or_else(|| WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("Check step `{}` timeout_s is too large", def.name),
            details: BTreeMap::from([
                (
                    "reason".into(),
                    JsonValue::String("check_timeout_invalid".into()),
                ),
                ("failingStep".into(), JsonValue::String(def.name.clone())),
            ]),
        })?;
        let cwd = check_definition_cwd(policy, &def.name)?;
        let kind = check_kind_for(&def.name, &def.argv);
        let rank = step_order_rank(&kind);
        let requested_target = cargo_target_arg(&def.argv);
        let cross = requested_target.is_some_and(|target| target != profile.host_target);
        let target = requested_target.unwrap_or(&profile.host_target).to_owned();
        let step_unavailable = if !profile.sandbox_supported {
            Some(
                profile
                    .sandbox_reason
                    .clone()
                    .unwrap_or_else(|| "check_unavailable".into()),
            )
        } else if requested_target.is_none()
            && kind == "lint"
            && def.argv.first().map(String::as_str) == Some("cargo")
            && !profile.has_clippy
        {
            Some("cargo clippy component is missing".into())
        } else if requested_target.is_none()
            && kind == "format"
            && def.argv.first().map(String::as_str) == Some("cargo")
            && !profile.has_fmt
        {
            Some("cargo rustfmt component is missing".into())
        } else {
            None
        };
        let toolchain_digest = if def.argv.first().map(String::as_str) == Some("cargo") {
            profile.rustc_version.clone()
        } else {
            None
        };
        raw_steps.push((
            rank * 1000 + idx,
            CheckStepPlan {
                step_id: def.name.clone(),
                order: 0,
                kind: kind.clone(),
                argv: def.argv.clone(),
                cwd,
                sandbox: def.sandbox,
                target,
                cross,
                linked: !cross,
                toolchain_digest,
                image_digest: profile.image_digest.clone(),
                limits: CheckResourceLimits {
                    timeout_ms,
                    max_output_bytes: DEFAULT_CHECK_OUTPUT_CAP_BYTES,
                    max_steps: MAX_MANIFEST_STEPS,
                },
                filters: filters.clone(),
                exclusions: exclusions.clone(),
                evidence_requirements: default_evidence_requirements(),
                failure_mapping: failure_mapping_for(&kind),
                allowed_executables: allowed_executables_for(&def.argv),
                unavailable_reason: step_unavailable,
            },
        ));
    }

    let invalid = |id: &str, reason: &str| WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("Check `{id}` needs one definition / 檢查步驟必須且只能定義一次"),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String(reason.into())),
            ("failingStep".into(), JsonValue::String(id.into())),
        ]),
    };
    let mut ids = BTreeSet::new();
    for (_, step) in &raw_steps {
        if !ids.insert(step.step_id.as_str()) {
            return Err(invalid(&step.step_id, "check_step_id_conflict"));
        }
    }
    for name in collect_task_check_names(task) {
        if !ids.contains(name.as_str()) {
            return Err(invalid(&name, "check_step_missing"));
        }
    }
    raw_steps.sort_by_key(|(key, _)| *key);
    let mut steps: Vec<CheckStepPlan> = raw_steps
        .into_iter()
        .enumerate()
        .map(|(order, (_, mut step))| {
            step.order = order + 1;
            step
        })
        .collect();
    if steps.len() > MAX_MANIFEST_STEPS {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("at most {MAX_MANIFEST_STEPS} distinct check steps are allowed"),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("check_step_limit_exceeded".into()),
            )]),
        });
    }

    // Cross-target availability is recorded per step during execution. An
    // unavailable host step keeps the manifest unavailable.
    let first_unavailable = steps
        .iter()
        .filter(|step| !step.cross)
        .find(|step| step.unavailable_reason.is_some())
        .map(|step| {
            (
                step.step_id.clone(),
                step.unavailable_reason.clone().unwrap_or_default(),
            )
        });
    let (unavailable_reason, unavailable_detail, unavailable_step) =
        if let Some((step_id, detail)) = first_unavailable {
            (
                Some("check_unavailable".into()),
                Some(detail),
                Some(step_id),
            )
        } else {
            (None, None, None)
        };

    for (idx, step) in steps.iter_mut().enumerate() {
        step.order = idx + 1;
    }

    let policy_dig = policy_digest(policy);
    let task_dig = task_requirements_digest(task);
    let manifest_json = manifest_canonical_json(
        MANIFEST_VERSION,
        &profile.profile_id,
        &profile.profile_digest,
        &policy_dig,
        &task_dig,
        &steps,
        &unavailable_reason,
    );
    let manifest_digest = json_sha256(&manifest_json);

    Ok(CheckManifest {
        manifest_version: MANIFEST_VERSION,
        profile_id: profile.profile_id.clone(),
        profile_digest: profile.profile_digest.clone(),
        policy_digest: policy_dig,
        task_requirements_digest: task_dig,
        manifest_digest,
        steps,
        unavailable_reason,
        unavailable_detail,
        unavailable_step,
    })
}

fn manifest_canonical_json(
    manifest_version: u64,
    profile_id: &str,
    profile_digest: &str,
    policy_digest: &str,
    task_requirements_digest: &str,
    steps: &[CheckStepPlan],
    unavailable_reason: &Option<String>,
) -> JsonValue {
    let encoded_steps = steps
        .iter()
        .map(|step| {
            JsonValue::Object(BTreeMap::from([
                ("stepId".into(), JsonValue::String(step.step_id.clone())),
                (
                    "order".into(),
                    JsonValue::Number(JsonNumber::Unsigned(step.order as u64)),
                ),
                ("kind".into(), JsonValue::String(step.kind.clone())),
                (
                    "argv".into(),
                    JsonValue::Array(step.argv.iter().cloned().map(JsonValue::String).collect()),
                ),
                ("cwd".into(), JsonValue::String(step.cwd.clone())),
                ("sandbox".into(), JsonValue::Bool(step.sandbox)),
                ("target".into(), JsonValue::String(step.target.clone())),
                ("cross".into(), JsonValue::Bool(step.cross)),
                ("linked".into(), JsonValue::Bool(step.linked)),
                (
                    "toolchainDigest".into(),
                    step.toolchain_digest
                        .clone()
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
                (
                    "imageDigest".into(),
                    step.image_digest
                        .clone()
                        .map_or(JsonValue::Null, JsonValue::String),
                ),
                (
                    "timeoutMs".into(),
                    JsonValue::Number(JsonNumber::Unsigned(step.limits.timeout_ms)),
                ),
                (
                    "maxOutputBytes".into(),
                    JsonValue::Number(JsonNumber::Unsigned(step.limits.max_output_bytes as u64)),
                ),
                (
                    "filters".into(),
                    JsonValue::Array(
                        step.filters
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "exclusions".into(),
                    JsonValue::Array(
                        step.exclusions
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "evidenceRequirements".into(),
                    JsonValue::Array(
                        step.evidence_requirements
                            .iter()
                            .cloned()
                            .map(JsonValue::String)
                            .collect(),
                    ),
                ),
                (
                    "failureMapping".into(),
                    JsonValue::String(step.failure_mapping.clone()),
                ),
            ]))
        })
        .collect();
    JsonValue::Object(BTreeMap::from([
        (
            "manifestVersion".into(),
            JsonValue::Number(JsonNumber::Unsigned(manifest_version)),
        ),
        (
            "profileId".into(),
            JsonValue::String(profile_id.to_string()),
        ),
        (
            "profileDigest".into(),
            JsonValue::String(profile_digest.to_string()),
        ),
        (
            "policyDigest".into(),
            JsonValue::String(policy_digest.to_string()),
        ),
        (
            "taskRequirementsDigest".into(),
            JsonValue::String(task_requirements_digest.to_string()),
        ),
        ("steps".into(), JsonValue::Array(encoded_steps)),
        (
            "unavailableReason".into(),
            unavailable_reason
                .clone()
                .map_or(JsonValue::Null, JsonValue::String),
        ),
    ]))
}
