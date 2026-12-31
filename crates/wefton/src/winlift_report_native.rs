use super::*;
use std::sync::Once;
use wefton_messages::task_lifecycle::{
    CandidateCollectionError, CandidateLease, CandidateScope, CandidateWitness, NativeReportGit,
    set_native_report_git,
};

const MODE: &str = "testCollectorReply";
const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Collector;
struct Lease {
    witness: CandidateWitness,
    revoked: bool,
}

fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "Fixture collector refused".into(),
        details: [("reason".into(), text(reason))].into(),
    }
}

impl NativeReportGit for Collector {
    fn collect(
        &self,
        _state: &dyn StatePorts,
        worker: &StoredRecord,
        scope: &CandidateScope,
        claimed_tip: &str,
    ) -> Result<Box<dyn CandidateLease>, CandidateCollectionError> {
        let failure = CandidateCollectionError::Refused;
        if claimed_tip != TIP {
            return Err(failure(refused("report_tip_mismatch")));
        }
        let mode = match worker.fields.get(MODE) {
            Some(JsonValue::String(mode)) => mode.as_str(),
            _ => return Err(failure(refused("win_candidate_unconfirmed"))),
        };
        match mode {
            "dirty-tracked" => {
                return Err(CandidateCollectionError::DirtyPorcelain(
                    b" M tracked\0".to_vec(),
                ));
            }
            "dirty-untracked" => {
                return Err(CandidateCollectionError::DirtyPorcelain(
                    b"?? untracked\0".to_vec(),
                ));
            }
            "git-failure" => return Err(failure(refused("worktree_unconfirmed"))),
            "detached" => return Err(failure(refused("worktree_branch_mismatch"))),
            _ => {}
        }
        let mut witness = CandidateWitness {
            scope: scope.clone(),
            base: BASE.into(),
            tip: TIP.into(),
            repo_identity: "fixture trusted integration repository".into(),
            reference: scope.candidate_ref().map_err(failure)?,
            owner_epoch: "fixture verified-dead owner".into(),
        };
        if mode == "forged" {
            witness.scope.report_revision += 1;
        }
        Ok(Box::new(Lease {
            witness,
            revoked: mode == "revoked",
        }))
    }

    fn verify_registered(
        &self,
        _state: &dyn StatePorts,
        witness: &CandidateWitness,
    ) -> Result<(), WeftonError> {
        if witness.tip == TIP && witness.owner_epoch == "fixture verified-dead owner" {
            Ok(())
        } else {
            Err(refused("win_candidate_unconfirmed"))
        }
    }

    fn cleanup_closed(
        &self,
        state: &dyn StatePorts,
        witness: &CandidateWitness,
    ) -> Result<(), WeftonError> {
        self.verify_registered(state, witness)?;
        let store = state.project_store(&witness.scope.project_id)?;
        let task = store
            .get("tasks", &witness.scope.task_id)?
            .ok_or_else(|| refused("win_candidate_unconfirmed"))?;
        if task.fields.get("state") != Some(&text("REPORTED")) {
            return Err(refused("cleanup_called_after_done"));
        }
        if store
            .get("agents", &witness.scope.agent_id)?
            .and_then(|worker| worker.fields.get(MODE).cloned())
            == Some(text("cleanup-refused"))
        {
            return Err(refused("win_clone_cleanup_unconfirmed"));
        }
        Ok(())
    }
}

impl CandidateLease for Lease {
    fn witness(&self) -> &CandidateWitness {
        &self.witness
    }

    fn revalidate(&self, state: &dyn StatePorts) -> Result<(), WeftonError> {
        let task = state
            .project_store(&self.witness.scope.project_id)?
            .get("tasks", &self.witness.scope.task_id)?
            .ok_or_else(|| refused("win_candidate_unconfirmed"))?;
        if self.revoked || task.fields.get("state") != Some(&text("ASSIGNED")) {
            return Err(refused("win_candidate_unconfirmed"));
        }
        Ok(())
    }

    fn registered(self: Box<Self>) {}
}

fn fixture(mode: &str) -> Fixture {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| assert!(set_native_report_git(Arc::new(Collector)).is_ok()));
    let fixture = Fixture::new("worker");
    fixture
        .project
        .update("agents", WORKER, None, &mut |row| {
            row.fields.insert(MODE.into(), text(mode));
            Ok(Some(row.clone()))
        })
        .unwrap();
    fixture
}

fn clean(fixture: &Fixture) -> serde_json::Value {
    let mut output = Vec::new();
    fixture
        .report(ACTOR, &format!("done tip={TIP}"), &mut output)
        .unwrap();
    serde_json::from_slice(&output).unwrap()
}

#[test]
fn dirty_tracked_or_untracked() {
    for mode in ["dirty-tracked", "dirty-untracked"] {
        fixture(mode).refused(ACTOR, &format!("done tip={TIP}"), "worktree_dirty");
    }
}

#[test]
fn ignored_only() {
    let fixture = fixture("ignored");
    let report = clean(&fixture);
    assert_eq!(report["tip"], TIP);
}

#[test]
fn git_failure_or_detached() {
    for (mode, reason) in [
        ("git-failure", "worktree_unconfirmed"),
        ("detached", "worktree_branch_mismatch"),
    ] {
        fixture(mode).refused(ACTOR, &format!("done tip={TIP}"), reason);
    }
}

#[test]
fn clean_revision() {
    let fixture = fixture("clean");
    fixture.refused(ACTOR, &format!("done tip={BASE}"), "report_tip_mismatch");
    let report = clean(&fixture);
    let stored = fixture.task();
    let JsonValue::Object(witness) = &stored.fields["winCandidate"] else {
        panic!("missing stored candidate witness");
    };
    let revision = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1));
    assert_eq!(witness["reportRevision"], revision);
    assert_eq!(stored.fields["reportRevision"], revision);
    assert_eq!(witness["tip"], text(TIP));
    assert_eq!(witness["base"], text(BASE));
    assert_eq!(
        witness["ref"],
        text(&format!("refs/wefton/candidates/{PROJECT}/{TASK}/r1"))
    );
    assert_eq!(report["tip"], TIP);
    assert_eq!(report["reportRevision"], 1);
    assert!(report.get("winCandidate").is_none());
    fixture.refused(ACTOR, &format!("done tip={TIP}"), "task_report_task_closed");
}

#[test]
fn forged_candidate() {
    for mode in ["forged", "revoked"] {
        fixture(mode).refused(
            ACTOR,
            &format!("done tip={TIP}"),
            "win_candidate_unconfirmed",
        );
    }
}

// Close now verifies that the project's main branch exists.
fn create_main(fixture: &Fixture) {
    for args in [
        vec!["init", "-b", "main"],
        vec![
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    ] {
        let output = wefton_testkit::git::command()
            .current_dir(&fixture.repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git fixture: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn close_no_merge() {
    let fixture = fixture("clean");
    clean(&fixture);
    let close = ["task", "close", TASK, "--actor", "human:owner"];
    let reported = fixture.task();
    let before = fixture.audit();
    let error = fixture.invoke(&close, &mut Vec::new()).unwrap_err();
    assert_eq!(error.details["reason"], text("review_unverifiable"));
    assert_eq!(fixture.task().fields, reported.fields);
    assert_eq!(fixture.audit(), before);
    let review = |tip| {
        JsonValue::Array(vec![JsonValue::Object(
            [
                ("id".into(), text("fixture-review")),
                ("verdict".into(), text("PASS")),
                ("reviewedOid".into(), text(tip)),
                (
                    "reportRevision".into(),
                    reported.fields["reportRevision"].clone(),
                ),
            ]
            .into(),
        )])
    };
    let record = |tip| {
        fixture
            .project
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("reviews".into(), review(tip));
                Ok(Some(row.clone()))
            })
            .unwrap()
    };
    record(BASE);
    let error = fixture.invoke(&close, &mut Vec::new()).unwrap_err();
    assert_eq!(error.details["reason"], text("review_stale"));
    record(TIP);
    create_main(&fixture);
    let mut output = Vec::new();
    fixture.invoke(&close, &mut output).unwrap();
    // The worker branch is unknown, so close names inspection rather than promotion.
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!(
            "{TASK} Done merged=false\nwork has not reached main yet; the worker branch is unknown: inspect with `wefton task show {TASK} --project {PROJECT}` / 工作尚未合併至 main；未知工作分支：請以 `wefton task show {TASK} --project {PROJECT}` 檢查\n"
        )
    );
    let closed = fixture.task();
    assert_eq!(closed.fields["state"], text("DONE"));
    assert_eq!(
        closed.fields["winCandidate"],
        reported.fields["winCandidate"]
    );
    assert!(fixture.repo.join(".git").exists());
}

#[test]
fn close_cleanup_refusal_precedes_other_close_effects() {
    let fixture = fixture("cleanup-refused");
    clean(&fixture);
    create_main(&fixture);
    fixture
        .project
        .update("tasks", TASK, None, &mut |row| {
            let review = JsonValue::Object(
                [
                    ("id".into(), text("fixture-review")),
                    ("verdict".into(), text("PASS")),
                    ("reviewedOid".into(), text(TIP)),
                    (
                        "reportRevision".into(),
                        row.fields["reportRevision"].clone(),
                    ),
                ]
                .into(),
            );
            row.fields
                .insert("reviews".into(), JsonValue::Array(vec![review]));
            row.fields.insert(
                "reviewCopy".into(),
                JsonValue::Object([("dir".into(), text("invalid-copy"))].into()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = fixture.task();
    let audit = fixture.audit();
    let mut output = Vec::new();
    let error = fixture
        .invoke(
            &["task", "close", TASK, "--actor", "human:owner"],
            &mut output,
        )
        .unwrap_err();
    assert_eq!(
        error.details["reason"],
        text("win_clone_cleanup_unconfirmed")
    );
    assert_eq!(fixture.task().version, before.version);
    assert_eq!(fixture.task().fields, before.fields);
    assert_eq!(fixture.audit(), audit);
    assert!(output.is_empty());
}
