use super::*;
use wefton::test_seams::{CALLERS, Caller, integration_operations};

const LEAD: &str = "agent_00000000000000000000000000000004";
const INT: &str = "agent_00000000000000000000000000000099";

fn request(name: &str) -> (Fixture, Value, &'static str) {
    if name == "run_owed" {
        let (f, id) = unpaid();
        return (
            f,
            json!({"v":1,"op":name,"key":"matrix","owed":id}),
            "owed_check_failed",
        );
    }
    if name == "resolve" {
        let (f, req) = stages::conflict();
        return (f, req, "resolution_stored");
    }
    let f = basic();
    let (mut req, reason) = match name {
        "plan" => (json!({"expectMain":f.base}), "batch_planned"),
        "restack" => {
            let task = f.project.get("tasks", TASK_CLEAN).unwrap().unwrap();
            let Some(JsonValue::String(tip)) = task.fields.get("tip") else {
                panic!("missing approved tip");
            };
            f.git_repo(&["reset", "--hard", "main^"]);
            let target = f.git_repo(&["rev-parse", "main"]);
            (
                json!({"task":TASK_CLEAN,"expectMain":target,"expectBase":f.base,"expectTip":tip}),
                "restack_requested",
            )
        }
        "status" => (json!({}), "queue_status"),
        "priority" => (
            json!({"version":0,"task":TASK_CLEAN,"priority":true}),
            "priority_updated",
        ),
        "run" => {
            let p = op(&f, plan_request(&f)).unwrap();
            (
                json!({"batch":p["batch"],"version":p["version"]}),
                "batch_ready",
            )
        }
        "promote" => {
            let r = ready(&f);
            f.git_repo(&["checkout", "--detach", "HEAD"]);
            (
                json!({"batch":r["batch"],"version":r["version"],"expectMain":f.base,"expectTip":r["tip"]}),
                "batch_promoted",
            )
        }
        _ => panic!("missing request for {name}"),
    };
    req["op"] = json!(name);
    req["v"] = json!(1);
    if name != "status" {
        req["key"] = json!("matrix");
    }
    (f, req, reason)
}

fn broker(f: &Fixture, agent: &str, req: &Value) -> Output {
    let frame =
        json!({"args":["review","integrate","--project",PROJECT,"--json"],"stdin":req.to_string()})
            .to_string();
    // The broker path runs through the verified channel now: a direct
    // helper spawn carries no nonce and runs nothing.
    crate::role_boundary_acceptance::ChannelBroker::ask_or_refuse(
        &f.data,
        PROJECT,
        agent,
        "integrator",
        frame.as_bytes(),
        true,
    )
}

#[test]
fn real_iso_every_operation_caller_and_route() {
    for (name, allowed) in integration_operations() {
        for &caller in CALLERS {
            let owner = matches!(caller, Caller::Human | Caller::Leader);
            assert_eq!(
                allowed.contains(&caller),
                owner || matches!(name, "plan" | "run" | "status" | "resolve"),
                "{caller:?}/{name}"
            );
            for host in [true, false] {
                let (f, mut req, reason) = request(name);
                let agent = match caller {
                    Caller::Integrator => INT,
                    Caller::Leader => LEAD,
                    Caller::Human => "",
                };
                let mut lease = None;
                if !agent.is_empty() {
                    let role = if owner { "leader" } else { "integrator" };
                    // The promote-gate waiver helper (via `unpaid`) may have
                    // seeded this agent and the lease already; refresh the
                    // status and keep the lease instead of conflicting.
                    if f.project.get("agents", agent).unwrap().is_some() {
                        f.project
                            .update("agents", agent, None, &mut |r| {
                                r.fields.extend(fields(json!({"status": "BUSY"})));
                                Ok(Some(r.clone()))
                            })
                            .unwrap();
                    } else {
                        insert(
                            &f.project,
                            "agents",
                            agent,
                            json!({"projectId":PROJECT,"role":role,"name":role,"status":"BUSY","runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
                        );
                    }
                    if owner {
                        if f.project.get("leases", PROJECT).unwrap().is_none() {
                            insert(
                                &f.project,
                                "leases",
                                PROJECT,
                                json!({"leaderId":agent,"epoch":1,"expiresAt":"2099-01-01T00:00:00.000Z"}),
                            );
                        }
                    } else {
                        let (id, lock) = wefton_sessions::session_command::issue_assignment(
                            &f.project, PROJECT, agent, "turn-7", 5,
                        )
                        .unwrap();
                        lease = Some(lock);
                        req["assignmentId"] = json!(id);
                        req["turnId"] = json!("turn-7");
                        req["generation"] = json!(5);
                    }
                }
                if name == "promote" {
                    waive_members_for_promote(&f, &[TASK_CLEAN]);
                }
                let db = database(&f.data, PROJECT);
                let before = snapshot(&db);
                let main = fs::read(f.repo.join(".git/refs/heads/main")).unwrap();
                let (success, body) = if host && caller == Caller::Human {
                    // HOST_FLAG only accepts bound agents. Check the wire rejects a
                    // human identity, then drive the same dispatcher as a terminal.
                    assert!(!broker(&f, HUMAN, &req).status.success());
                    assert_eq!(before, snapshot(&db));
                    let r = op(&f, req);
                    (
                        r.is_ok(),
                        r.unwrap_or_else(|s| serde_json::from_str(&s).unwrap()),
                    )
                } else {
                    let out = if host {
                        broker(&f, agent, &req)
                    } else if agent.is_empty() {
                        f.op(&req)
                    } else {
                        f.op_as(
                            &format!("agent:{agent}"),
                            &[("WEFTON_AGENT_ID", agent)],
                            &req,
                        )
                    };
                    (out.status.success(), parse_json(&out))
                };
                let allowed = allowed.contains(&caller);
                assert_eq!(
                    body["reason"],
                    if allowed {
                        reason
                    } else {
                        "integrate_actor_forbidden"
                    },
                    "{caller:?} {name} host={host} {body}"
                );
                assert_eq!(success, allowed && name != "run_owed");
                if !allowed {
                    assert_eq!(before, snapshot(&db));
                    assert_eq!(main, fs::read(f.repo.join(".git/refs/heads/main")).unwrap());
                }
                drop(lease);
            }
        }
    }
}

#[test]
fn real_iso_authority_extra_callers_refused_on_all_ops_both_routes() {
    // A3 matrix: worker, reviewer, retired integrator and other-project
    // integrator are refused on every op on both routes, even holding a live
    // grant, with a byte-identical database and main ref.
    let f = basic();
    let r = ready(&f);
    let batch = r["batch"].as_str().unwrap();
    let ver = r["version"].as_u64().unwrap();
    let tip = r["tip"].as_str().unwrap();
    const WORKER: &str = "agent_00000000000000000000000000000021";
    const REVIEWER: &str = "agent_00000000000000000000000000000022";
    const RETIRED: &str = "agent_00000000000000000000000000000023";
    const OTHER_INT: &str = "agent_00000000000000000000000000000024";
    for (id, role, project, status) in [
        (WORKER, "worker", PROJECT, "BUSY"),
        (REVIEWER, "reviewer", PROJECT, "BUSY"),
        (RETIRED, "integrator", PROJECT, "RETIRED"),
        (OTHER_INT, "integrator", OTHER_PROJECT, "BUSY"),
    ] {
        insert(
            &f.project,
            "agents",
            id,
            json!({"projectId":project,"role":role,"name":role,"status":status,"runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
        );
    }
    let (_w_aid, _w_lease) = wefton_sessions::session_command::issue_assignment(
        &f.project, PROJECT, WORKER, "turn-w", 5,
    )
    .unwrap();
    let (_v_aid, _v_lease) = wefton_sessions::session_command::issue_assignment(
        &f.project, PROJECT, REVIEWER, "turn-r", 5,
    )
    .unwrap();
    let (_o_aid, _o_lease) = wefton_sessions::session_command::issue_assignment(
        &f.project, PROJECT, OTHER_INT, "turn-o", 5,
    )
    .unwrap();
    let shapes: Vec<Value> = vec![
        json!({"v":1,"op":"status"}),
        json!({"v":1,"op":"priority","key":"mx-prio","task":TASK_CLEAN,"priority":true,"version":0,"assignmentId":"a","turnId":"t","generation":5}),
        json!({"v":1,"op":"promote","key":"mx-prom","batch":batch,"version":ver,"expectMain":f.base,"expectTip":tip,"assignmentId":"a","turnId":"t","generation":5}),
        json!({"v":1,"op":"restack","key":"mx-restack","task":TASK_CLEAN,"expectMain":f.base,"expectBase":f.base,"expectTip":tip,"assignmentId":"a","turnId":"t","generation":5}),
        json!({"v":1,"op":"run_owed","key":"mx-owed","owed":TASK_CLEAN,"assignmentId":"a","turnId":"t","generation":5}),
        json!({"v":1,"op":"plan","key":"mx-plan","expectMain":f.base,"assignmentId":"a","turnId":"t","generation":5}),
        json!({"v":1,"op":"run","key":"mx-run","batch":batch,"version":ver,"assignmentId":"a","turnId":"t","generation":5}),
        json!({"v":1,"op":"resolve","key":"mx-res","batch":batch,"version":ver,"conflict":"c","content":"x","assignmentId":"a","turnId":"t","generation":5}),
    ];
    let db = database(&f.data, PROJECT);
    let before = snapshot(&db);
    let main = fs::read(f.repo.join(".git/refs/heads/main")).unwrap();
    for agent in [WORKER, REVIEWER, RETIRED, OTHER_INT] {
        for req in &shapes {
            for out in [
                f.op_as(
                    &format!("agent:{agent}"),
                    &[("WEFTON_AGENT_ID", agent)],
                    req,
                ),
                broker(&f, agent, req),
            ] {
                assert!(!out.status.success(), "{agent} {req}: {}", transcript(&out));
                // Caller refusals happen before the request is read, so the coded
                // reason surfaces on the transcript (stderr on the direct route,
                // a JSON refusal frame on the broker route).
                assert!(
                    transcript(&out).contains("integrate_actor_forbidden"),
                    "{agent} {req}: {}",
                    transcript(&out)
                );
            }
        }
    }
    assert_eq!(before, snapshot(&db));
    assert_eq!(main, fs::read(f.repo.join(".git/refs/heads/main")).unwrap());
}

fn raw_no_actor(f: &Fixture, actor: Option<&str>, env: &[(&str, &str)], req: &str) -> Output {
    let mut cmd = wefton_testkit::command_from(test_binary());
    cmd.args(["review", "integrate", "--project", PROJECT, "--json"]);
    if let Some(a) = actor {
        cmd.args(["--actor", a]);
    }
    cmd.arg("--data-dir")
        .arg(&f.data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("META_API_KEY");
    for name in [
        "WEFTON_AGENT",
        "WEFTON_AGENT_ID",
        "WEFTON_PRINCIPAL",
        "WEFTON_ACTOR",
    ] {
        cmd.env_remove(name);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(req.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
#[allow(clippy::type_complexity)]
fn real_iso_authority_identity_forms_fail_closed_or_allow() {
    // A3 matrix: every binding shape resolves through the one resolver.
    const LEAD: &str = "agent_00000000000000000000000000000004";
    let status = r#"{"v":1,"op":"status"}"#.to_string();
    // Refused shapes: (actor, env, coded reason). A bound environment meets the
    // gate every command has; a principal naming a person binds nothing.
    let refused: Vec<(Option<&str>, Vec<(&str, &str)>, &str)> = vec![
        // Empty agent principal must not fail open to a human actor.
        (
            Some("human:attacker"),
            vec![("WEFTON_PRINCIPAL", "agent:")],
            "identity_binding_invalid",
        ),
        // Bare and malformed human actors.
        (Some("human:"), vec![], "integrate_actor_forbidden"),
        (Some("human:x\u{1}y"), vec![], "integrate_actor_forbidden"),
        (Some("agent:"), vec![], "integrate_actor_forbidden"),
        // Blank, malformed and mutually inconsistent bindings.
        (
            Some("human:attacker"),
            vec![("WEFTON_AGENT_ID", "agent:"), ("WEFTON_AGENT", "agent:")],
            "identity_binding_invalid",
        ),
        (
            Some("human:attacker"),
            vec![("WEFTON_AGENT_ID", "has space")],
            "identity_binding_invalid",
        ),
        (
            Some("human:attacker"),
            vec![
                ("WEFTON_AGENT_ID", LEAD),
                ("WEFTON_AGENT", "agent_00000000000000000000000000000099"),
            ],
            "identity_binding_invalid",
        ),
        // Bound agent with a foreign --actor.
        (
            Some("agent:agent_00000000000000000000000000000099"),
            vec![("WEFTON_AGENT_ID", LEAD)],
            "identity_actor_forbidden",
        ),
    ];
    for (actor, env, reason) in &refused {
        let f = basic();
        let db = database(&f.data, PROJECT);
        let before = snapshot(&db);
        let out = raw_no_actor(&f, *actor, env, &status);
        assert!(
            !out.status.success(),
            "{actor:?} {env:?}: {}",
            transcript(&out)
        );
        assert!(
            transcript(&out).contains(reason),
            "{actor:?} {env:?}: {}",
            transcript(&out)
        );
        assert_eq!(before, snapshot(&db));
    }
    // Allowed shapes: a leader bound through any single variable, with or
    // without --actor, resolves to Caller::Leader with the canonical actor.
    let f = basic_project_for_identity();
    insert(
        &f.project,
        "leases",
        PROJECT,
        json!({"leaderId": LEAD, "epoch": 1, "expiresAt": "2099-01-01T00:00:00.000Z"}),
    );
    insert(
        &f.project,
        "agents",
        LEAD,
        json!({"projectId":PROJECT,"role":"leader","name":"leader","status":"BUSY","runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    for (actor, env) in [
        (None, vec![("WEFTON_AGENT_ID", LEAD)]),
        (None, vec![("WEFTON_AGENT", LEAD)]),
        (
            None,
            vec![(
                "WEFTON_PRINCIPAL",
                "agent:agent_00000000000000000000000000000004",
            )],
        ),
        (
            Some("agent:agent_00000000000000000000000000000004"),
            vec![("WEFTON_AGENT_ID", LEAD)],
        ),
    ] {
        let out = raw_no_actor(&f, actor, &env, &status);
        assert!(
            out.status.success(),
            "{actor:?} {env:?}: {}",
            transcript(&out)
        );
        assert_eq!(
            parse_json(&out)["reason"],
            "queue_status",
            "{actor:?} {env:?}: {}",
            transcript(&out)
        );
    }
}

fn basic_project_for_identity() -> Fixture {
    basic()
}

/// A passed task on a project with no check commands: `run` takes the
/// noCheckReason path, which vouches through the recorded agent.
fn checkless() -> Fixture {
    let f = Fixture::new(json!({}));
    fs::write(f.repo.join("second.txt"), "base\n").unwrap();
    f.git_repo(&["add", "--all"]);
    f.git_repo(&["commit", "-m", "gate"]);
    let base = f.git_repo(&["rev-parse", "main"]);
    f.init_sandbox();
    let f = Fixture { base, ..f };
    f.make_passed_task(TASK_CLEAN, A, "worker", &[("ok", "old".into())]);
    configure_worker(&f, A);
    f
}

#[test]
fn unchecked_promotion_keeps_its_reason_short_and_on_one_line() {
    let f = checkless();
    let reason = format!("first line\n{}", "x".repeat(700));
    let output = wefton_testkit::command_from(test_binary())
        .args([
            "review",
            "promote",
            "--task",
            TASK_CLEAN,
            "--project",
            PROJECT,
            "--data-dir",
            f.data.to_str().unwrap(),
            "--actor",
            HUMAN,
            "--expect-main",
            &f.base,
            "--no-check-reason",
            &reason,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", transcript(&output));
    let task = f.project.get("tasks", TASK_CLEAN).unwrap().unwrap();
    let JsonValue::Object(record) = &task.fields["promotedUnchecked"] else {
        panic!("missing unchecked promotion record: {task:?}");
    };
    let JsonValue::String(reason) = &record["reason"] else {
        panic!("missing reason")
    };
    assert!(
        reason.chars().count() <= 512,
        "{} chars",
        reason.chars().count()
    );
    assert!(!reason.contains('\n'), "{reason:?}");
}

#[test]
fn real_iso_bound_host_serves_worker_integrate_run_for_the_recorded_leader() {
    let f = checkless();
    insert(
        &f.project,
        "agents",
        LEAD,
        json!({"projectId":PROJECT,"role":"leader","name":"leader","status":"BUSY"}),
    );
    insert(
        &f.project,
        "leases",
        PROJECT,
        json!({"leaderId":LEAD,"epoch":1,"expiresAt":"2099-01-01T00:00:00.000Z"}),
    );
    let planned = op(&f, plan_request(&f)).unwrap();
    let req = json!({
        "v": 1,
        "op": "run",
        "batch": planned["batch"],
        "version": planned["version"],
        "key": "mx-run",
        "noCheckReason": "no checks configured",
    });
    // The hosting process is bound to another agent (INT); the channel
    // recorded LEAD. Authority must come from the recording, so the run
    // vouches and proceeds instead of refusing the actor.
    let scope = wefton::worker_serve::WorkerScope {
        root: f.data.to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: LEAD.to_owned(),
        role: "integrator".to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let principal = format!("agent:{INT}");
    let out = crate::harness::channel_host::serve(
        &scope,
        &[
            ("WEFTON_AGENT_ID", INT),
            ("WEFTON_AGENT", INT),
            ("WEFTON_PRINCIPAL", principal.as_str()),
        ],
        &["review", "integrate", "--project", PROJECT, "--json"],
        Some(&req.to_string()),
    );
    assert!(out.status.success(), "{}", transcript(&out));
    assert_eq!(parse_json(&out)["reason"], "batch_ready");
}

#[test]
fn real_iso_a_late_integrate_run_ends_and_starts_no_second_time() {
    let f = checkless();
    insert(
        &f.project,
        "agents",
        LEAD,
        json!({"projectId":PROJECT,"role":"leader","name":"leader","status":"BUSY"}),
    );
    insert(
        &f.project,
        "leases",
        PROJECT,
        json!({"leaderId":LEAD,"epoch":1,"expiresAt":"2099-01-01T00:00:00.000Z"}),
    );
    let planned = op(&f, plan_request(&f)).unwrap();
    let req = json!({
        "v": 1,
        "op": "run",
        "batch": planned["batch"],
        "version": planned["version"],
        "key": "mx-run",
        "noCheckReason": "no checks configured",
    })
    .to_string();
    let scope = wefton::worker_serve::WorkerScope {
        root: f.data.to_str().unwrap().to_owned(),
        project: PROJECT.to_owned(),
        agent: LEAD.to_owned(),
        role: "integrator".to_owned(),
        task: String::new(),
        turn: String::new(),
    };
    let args: Vec<String> = ["review", "integrate", "--project", PROJECT, "--json"]
        .map(str::to_owned)
        .to_vec();
    let serve = |end| {
        let (ran, bytes) =
            wefton::worker_serve::serve_until(end, &scope, &args, Some(req.clone().into_bytes()));
        (ran, String::from_utf8_lossy(&bytes).into_owned())
    };
    let refs = || f.git_repo(&["for-each-ref"]);
    let before = refs();
    let (ran, late) = serve(std::time::Instant::now());
    let (again, second) = serve(std::time::Instant::now());
    let look = "wefton review integrate --project";
    assert!(
        !ran && late.contains("not known yet: the work goes on"),
        "{late}"
    );
    assert!(
        late.contains(look) && !late.contains("nothing was changed"),
        "{late}"
    );
    assert!(
        !again && second.contains("already running since"),
        "{second}"
    );
    assert!(second.contains(look), "{second}");
    // The work ends by itself, and the look shows its result.
    let status = || op(&f, json!({"v":1,"op":"status","batch":planned["batch"]})).unwrap();
    for _ in 0..120 {
        if status().to_string().contains("\"ready\"") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    assert!(status().to_string().contains("\"ready\""), "{}", status());
    assert_ne!(refs(), before);
}

#[test]
fn real_iso_integrator_allowed_ops_never_redrive_publishing() {
    // A3 half-done matrix: for every integrator-allowed op, a leader
    // promotion interrupted mid-publish must leave main, the checkout, the
    // batch, the queue and the leader's stored response byte-identical.
    const INT: &str = "agent_00000000000000000000000000000099";
    let f = basic();
    let r = ready(&f);
    waive_members_for_promote(&f, &[TASK_CLEAN]);
    let batch = r["batch"].as_str().unwrap().to_owned();
    let db = database(&f.data, PROJECT);
    db.execute_batch(
        "CREATE TRIGGER interrupt BEFORE DELETE ON records \
         WHEN OLD.collection='integration-queue' \
         BEGIN SELECT RAISE(ABORT,'interrupt'); END;",
    )
    .unwrap();
    assert!(publish(&f, &r).is_err());
    db.execute_batch("DROP TRIGGER interrupt").unwrap();
    let tip = r["tip"].as_str().unwrap().to_owned();
    assert_eq!(f.git_repo(&["rev-parse", "main"]), tip);
    f.git_repo(&["checkout", "--detach", &tip]);
    let b = f
        .project
        .get("integration-batches", &batch)
        .unwrap()
        .unwrap();
    assert_eq!(b.fields["state"], JsonValue::String("publishing".into()));
    let pub_version = b.version;
    drop(b);
    insert(
        &f.project,
        "agents",
        INT,
        json!({"projectId":PROJECT,"role":"integrator","name":"integrator","status":"BUSY","runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    let (aid, _lease) = wefton_sessions::session_command::issue_assignment(
        &f.project,
        PROJECT,
        INT,
        "turn-half",
        6,
    )
    .unwrap();
    let artifacts = || {
        let main = fs::read(f.repo.join(".git/refs/heads/main")).unwrap();
        let branch = f.git_repo(&["branch", "--show-current"]);
        let b = f
            .project
            .get("integration-batches", &batch)
            .unwrap()
            .unwrap();
        let queue = f
            .project
            .get("integration-queue", TASK_CLEAN)
            .unwrap()
            .map(|row| (row.version, row.fields.clone()));
        let idem = f
            .project
            .get("integration-idempotency", "publish")
            .unwrap()
            .unwrap();
        (
            main,
            branch,
            b.fields.get("state").cloned(),
            b.version,
            queue,
            idem.version,
            idem.fields.contains_key("response"),
        )
    };
    let reqs: Vec<(&str, Value)> = vec![
        (
            "plan",
            json!({"v":1,"op":"plan","key":"half-plan","expectMain":tip,"assignmentId":aid,"turnId":"turn-half","generation":6}),
        ),
        (
            "run",
            json!({"v":1,"op":"run","key":"half-run","batch":batch,"version":pub_version,"assignmentId":aid,"turnId":"turn-half","generation":6}),
        ),
        (
            "resolve",
            json!({"v":1,"op":"resolve","key":"half-res","batch":batch,"version":pub_version,"conflict":"c","content":"x","assignmentId":aid,"turnId":"turn-half","generation":6}),
        ),
        ("status", json!({"v":1,"op":"status","batch":batch})),
    ];
    for (op, req) in &reqs {
        let before = artifacts();
        let out = broker(&f, INT, req);
        let after = artifacts();
        // status only reports the promotion (batch_promoting, exit 0); every
        // other allowed op holds or refuses. None may touch the artifacts.
        if *op == "status" {
            assert!(out.status.success(), "{op}: {}", transcript(&out));
        } else {
            assert!(!out.status.success(), "{op}: {}", transcript(&out));
        }
        assert_eq!(
            before,
            after,
            "{op} mutated leader promotion artifacts: {}",
            transcript(&out)
        );
        let want = match *op {
            "plan" | "status" => "batch_promoting",
            "run" => "batch_not_runnable",
            "resolve" => "integrate_conflict_unknown",
            _ => unreachable!(),
        };
        assert_eq!(
            parse_json(&out)["reason"],
            want,
            "{op}: {}",
            transcript(&out)
        );
    }
}

#[test]
fn real_iso_mcp_integrate_json_fails_fast_with_coded_refusal() {
    // `review integrate --json` through `wefton mcp` cannot read a
    // payload from the MCP-owned stdin, so it fails fast with a coded refusal
    // instead of waiting out the input timeout.
    const INT: &str = "agent_00000000000000000000000000000099";
    let f = basic();
    insert(
        &f.project,
        "agents",
        INT,
        json!({"projectId":PROJECT,"role":"integrator","name":"integrator","status":"BUSY","runtimePluginId":"meta.muse","effort":"high","modelSelection":{"model":"explicit","effort":"explicit"},"permissions":[],"refs":[],"createdAt":"2025-01-01T00:00:00.000Z"}),
    );
    let call = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "review",
            "arguments": {
                "args": ["integrate", "--project", PROJECT, "--actor", format!("agent:{INT}"), "--json"]
            }
        }
    });
    let start = std::time::Instant::now();
    let mut mcp = wefton_testkit::command_from(test_binary())
        .args(["mcp", "--data-dir"])
        .arg(&f.data)
        .env("WEFTON_AGENT_ID", INT)
        .env("WEFTON_AGENT", INT)
        .env("WEFTON_PRINCIPAL", format!("agent:{INT}"))
        .env_remove("META_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    mcp.stdin
        .as_mut()
        .unwrap()
        .write_all(format!("{call}\n").as_bytes())
        .unwrap();
    let mcp_out = mcp.wait_with_output().unwrap();
    let elapsed = start.elapsed();
    let resp = parse_json(&mcp_out);
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    assert!(
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("integrate_input_timeout"),
        "{resp}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(60),
        "MCP integrate waited {elapsed:?}"
    );
}
