//! ACCEPTANCE:
//!
//! Sequential model test for REG DP-04: one idempotency key means one
//! message, per project. Production entry point is
//! `wefton_messages::msg_send::send_message` over the shared
//! `task_lifecycle_fakes` store (same harness as
//! `u_c5_msg_lock_input_guard.rs`); no second harness is built.
//!
//! What main (5c1506e6) does, verified in `crates/messages/src/msg_send.rs`:
//! - empty/blank key: refused `InvalidInput` "idempotencyKey must be a
//!   non-empty string" (:231), before any store write. The empty key is
//!   therefore excluded from the random pool and asserted deterministically.
//! - repeat of (project, key) with a different payload, recipient, sender
//!   or response flag: refused `Conflict` "idempotency key reused with
//!   different content" (:385) - it never silently returns the first
//!   message for a different request.
//! - actor/from mismatch (:244) and unknown roster member (:261) are
//!   refused before lookup/insert, so a refused send writes nothing and
//!   does not consume the key.

use crate::task_lifecycle_fakes as fixtures;

use std::collections::{BTreeMap, BTreeSet};
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::msg_send::{MessageSender, SendRequest, message_sender, send_message};
use wefton_state_ports::store::StatePorts;

const PROJECTS: [&str; 3] = [fixtures::PROJECT, "proj-beta", "proj-gamma"];
const AGENTS: [&str; 4] = [
    fixtures::LEAD_ID,
    fixtures::WORKER_ID,
    fixtures::WORKER2_ID,
    "other-1",
];
const KEYS: [&str; 6] = ["k0", "k1", "k2", "k3", "k4", "k5"];
const SEEDS: [u64; 8] = [
    0x1234_5678_9abc_def0,
    0x0fed_cba9_8765_4321,
    42,
    1_000_003,
    0xdead_beef_cafe_f00d,
    0x9e37_79b9_7f4a_7c15,
    777,
    0x8000_0000_0000_0001,
];
const STEPS_PER_SEED: usize = 500;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5BB);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[derive(Clone)]
struct Entry {
    id: String,
    seq: u64,
    from: String,
    to: String,
    body: BTreeMap<String, JsonValue>,
    response_required: bool,
}

fn make_sender(fx: &fixtures::Fx) -> MessageSender {
    message_sender(
        fx.state.clone(),
        fx.agents.clone(),
        fx.tasks.clone(),
        fx.clock.clone(),
    )
}

fn message_count(fx: &fixtures::Fx) -> usize {
    // This fixture calls the predicate once per stored row and clones each
    // match. Count visits for the before/after checks. The end of every step
    // still checks the full list independently against the model.
    let count = std::cell::Cell::new(0);
    fx.state
        .store()
        .list("messages", &|_| {
            count.set(count.get() + 1);
            false
        })
        .unwrap();
    count.get()
}

fn body_for(variant: u64) -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        (
            "text".to_string(),
            JsonValue::String(format!("payload-{variant}")),
        ),
        (
            "n".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(variant)),
        ),
    ])
}

fn request(
    project: &str,
    key: &str,
    from: &str,
    to: &str,
    body: BTreeMap<String, JsonValue>,
    response_required: bool,
) -> SendRequest {
    SendRequest {
        project_id: project.to_string(),
        from: from.to_string(),
        to: to.to_string(),
        message_type: MessageType::Info,
        body,
        task_id: None,
        response_required,
        idempotency_key: key.to_string(),
        priority: None,
        context_policy: None,
        actor: format!("agent:{from}"),
    }
}

fn replay_request<'a>(
    model: &'a BTreeMap<(String, String), Entry>,
    rng: &mut Rng,
) -> (SendRequest, &'a Entry) {
    // Draw once in the same sorted order as the model's keys.
    let rank = rng.below(model.len());
    let ((project, key), entry) = model.iter().nth(rank).expect("rank within model");
    let req = request(
        project,
        key,
        &entry.from,
        &entry.to,
        entry.body.clone(),
        entry.response_required,
    );
    (req, entry)
}

fn matches(entry: &Entry, req: &SendRequest) -> bool {
    entry.from == req.from
        && entry.to == req.to
        && entry.body == req.body
        && entry.response_required == req.response_required
}

/// Send a well-formed valid request and check it against the model.
/// Returns (message id, seq). Panics with `ctx` (seed + step) on mismatch.
fn send_valid(
    fx: &fixtures::Fx,
    sender: &MessageSender,
    req: &SendRequest,
    model: &mut BTreeMap<(String, String), Entry>,
    seqs: &mut BTreeMap<String, BTreeSet<u64>>,
    ctx: &str,
) -> (String, u64) {
    let before = message_count(fx);
    let map_key = (req.project_id.clone(), req.idempotency_key.clone());
    let existing = model.get(&map_key).cloned();
    let result = send_message(sender, req);
    match existing {
        None => {
            let record = result
                .unwrap_or_else(|e| panic!("{ctx}: first send refused: {e:?}"))
                .record;
            assert_eq!(
                message_count(fx),
                before + 1,
                "{ctx}: first send of {map_key:?} must write exactly one row"
            );
            let project_seqs = seqs.entry(req.project_id.clone()).or_default();
            let expected_seq = project_seqs.len() as u64 + 1;
            assert_eq!(
                record.seq, expected_seq,
                "{ctx}: seq for {} must be {expected_seq} (strictly increasing, no gaps/duplicates)",
                req.project_id
            );
            assert!(
                project_seqs.insert(record.seq),
                "{ctx}: duplicate seq {} in {}",
                record.seq,
                req.project_id
            );
            assert!(
                !model.values().any(|e| e.id == record.id),
                "{ctx}: message id {} reused for a new key",
                record.id
            );
            model.insert(
                map_key,
                Entry {
                    id: record.id.clone(),
                    seq: record.seq,
                    from: req.from.clone(),
                    to: req.to.clone(),
                    body: req.body.clone(),
                    response_required: req.response_required,
                },
            );
            (record.id, record.seq)
        }
        Some(entry) if matches(&entry, req) => {
            let record = result
                .unwrap_or_else(|e| panic!("{ctx}: identical replay refused: {e:?}"))
                .record;
            assert_eq!(record.id, entry.id, "{ctx}: replay must return first id");
            assert_eq!(record.seq, entry.seq, "{ctx}: replay must return first seq");
            assert_eq!(
                message_count(fx),
                before,
                "{ctx}: replay must write no new row"
            );
            (record.id, record.seq)
        }
        Some(entry) => {
            let error: WeftonError = match result {
                Ok(replayed) => panic!(
                    "{ctx}: key reuse with different content unexpectedly succeeded with {} (first id {})",
                    replayed.record.id, entry.id
                ),
                Err(error) => error,
            };
            assert_eq!(
                error.code,
                ErrorCode::Conflict,
                "{ctx}: key reuse with different content must be Conflict, got {error:?} (first id {})",
                entry.id
            );
            assert_eq!(
                error.message, "idempotency key reused with different content",
                "{ctx}: conflict message"
            );
            assert_eq!(
                message_count(fx),
                before,
                "{ctx}: refused key reuse must write no new row"
            );
            (entry.id, entry.seq)
        }
    }
}

fn other_agent(rng: &mut Rng, exclude: &str) -> String {
    loop {
        let candidate = AGENTS[rng.below(AGENTS.len())];
        if candidate != exclude {
            return candidate.to_string();
        }
    }
}

fn run_seed(seed: u64) {
    let fx = fixtures::fx();
    for project in &PROJECTS[1..] {
        for agent in AGENTS {
            fx.agents.add_member(project, agent);
        }
    }
    let mut sender = make_sender(&fx);
    let mut rng = Rng(seed);
    let mut model: BTreeMap<(String, String), Entry> = BTreeMap::new();
    let mut seqs: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();

    // Deterministic prologue: I3 (same key+envelope, other project is an
    // independent message), the empty key, and I6 (recreated sender).
    let first = {
        let req = request(
            PROJECTS[0],
            KEYS[0],
            AGENTS[0],
            AGENTS[1],
            body_for(0),
            false,
        );
        send_valid(
            &fx,
            &sender,
            &req,
            &mut model,
            &mut seqs,
            &format!("seed={seed:#x} step=prologue-a"),
        )
    };
    {
        let req = request(
            PROJECTS[1],
            KEYS[0],
            AGENTS[0],
            AGENTS[1],
            body_for(0),
            false,
        );
        let (other_id, _) = send_valid(
            &fx,
            &sender,
            &req,
            &mut model,
            &mut seqs,
            &format!("seed={seed:#x} step=prologue-b"),
        );
        assert_ne!(
            first.0, other_id,
            "seed={seed:#x} step=prologue-b: same key in another project must be independent (I3)"
        );
    }
    {
        let mut req = request(PROJECTS[0], "", AGENTS[0], AGENTS[1], body_for(0), false);
        req.idempotency_key = "   ".to_string();
        let before = message_count(&fx);
        for _ in 0..2 {
            let error = send_message(&sender, &req).unwrap_err();
            assert_eq!(
                error.code,
                ErrorCode::InvalidInput,
                "seed={seed:#x} empty key"
            );
            assert_eq!(
                error.message, "idempotencyKey must be a non-empty string",
                "seed={seed:#x} empty key message"
            );
            req.idempotency_key.clear();
        }
        assert_eq!(
            message_count(&fx),
            before,
            "seed={seed:#x}: empty-key sends must write nothing"
        );
    }
    sender = make_sender(&fx);
    {
        let req = request(
            PROJECTS[0],
            KEYS[0],
            AGENTS[0],
            AGENTS[1],
            body_for(0),
            false,
        );
        let (id, _) = send_valid(
            &fx,
            &sender,
            &req,
            &mut model,
            &mut seqs,
            &format!("seed={seed:#x} step=prologue-recreated-sender"),
        );
        assert_eq!(id, first.0, "seed={seed:#x}: I6 replay after recreation");
    }

    for step in 0..STEPS_PER_SEED {
        let ctx = format!("seed={seed:#x} step={step}");
        match rng.below(100) {
            0..=34 => {
                let from = AGENTS[rng.below(AGENTS.len())].to_string();
                let to = other_agent(&mut rng, &from);
                let req = request(
                    PROJECTS[rng.below(PROJECTS.len())],
                    KEYS[rng.below(KEYS.len())],
                    &from,
                    &to,
                    body_for(rng.below(4) as u64),
                    rng.below(2) == 0,
                );
                send_valid(&fx, &sender, &req, &mut model, &mut seqs, &ctx);
            }
            35..=64 => {
                if model.is_empty() {
                    continue;
                }
                let (req, _) = replay_request(&model, &mut rng);
                send_valid(&fx, &sender, &req, &mut model, &mut seqs, &ctx);
            }
            65..=79 => {
                if model.is_empty() {
                    continue;
                }
                let (mut req, entry) = replay_request(&model, &mut rng);
                match rng.below(4) {
                    0 => {
                        req.body = body_for(100 + step as u64);
                    }
                    1 => {
                        req.to = other_agent(&mut rng, &entry.from);
                        while req.to == entry.to {
                            req.to = other_agent(&mut rng, &entry.from);
                        }
                    }
                    2 => {
                        req.from = other_agent(&mut rng, &entry.to);
                        while req.from == entry.from {
                            req.from = other_agent(&mut rng, &entry.to);
                        }
                        req.actor = format!("agent:{}", req.from);
                    }
                    _ => {
                        req.response_required = !entry.response_required;
                    }
                }
                send_valid(&fx, &sender, &req, &mut model, &mut seqs, &ctx);
            }
            80..=91 => {
                // I5: refused sends write nothing and do not consume the key.
                let project = PROJECTS[rng.below(PROJECTS.len())].to_string();
                let from = AGENTS[rng.below(AGENTS.len())].to_string();
                let to = other_agent(&mut rng, &from);
                let follow_key = format!("bad-{seed:x}-{step}");
                assert!(
                    !model.contains_key(&(project.clone(), follow_key.clone())),
                    "{ctx}: follow-up key must start unconsumed"
                );
                let before = message_count(&fx);
                let (bad, code, message): (SendRequest, ErrorCode, &str) = match rng.below(4) {
                    0 => {
                        let mut r = request(&project, &follow_key, &from, &to, body_for(1), false);
                        r.actor = format!("agent:{}", other_agent(&mut rng, &from));
                        (
                            r,
                            ErrorCode::Forbidden,
                            "an agent may send only as itself with reason message_sender_actor_mismatch",
                        )
                    }
                    1 => (
                        request(&project, &follow_key, &from, "ghost-1", body_for(1), false),
                        ErrorCode::NotFound,
                        "agent not found in project",
                    ),
                    2 => {
                        let mut r = request(&project, &follow_key, &from, &to, body_for(1), false);
                        r.actor = "robot:x".to_string();
                        (
                            r,
                            ErrorCode::Forbidden,
                            "an agent may send only as itself with reason message_sender_actor_mismatch",
                        )
                    }
                    _ => (
                        request(&project, "", &from, &to, body_for(1), false),
                        ErrorCode::InvalidInput,
                        "idempotencyKey must be a non-empty string",
                    ),
                };
                let error = match send_message(&sender, &bad) {
                    Ok(result) => panic!(
                        "{ctx}: refused send unexpectedly succeeded with {}",
                        result.record.id
                    ),
                    Err(error) => error,
                };
                assert_eq!(error.code, code, "{ctx}: refused send code");
                assert_eq!(error.message, message, "{ctx}: refused send message");
                assert_eq!(
                    message_count(&fx),
                    before,
                    "{ctx}: refused send must write nothing"
                );
                let follow = request(
                    &project,
                    &follow_key,
                    &from,
                    &to,
                    body_for(2),
                    rng.below(2) == 0,
                );
                send_valid(&fx, &sender, &follow, &mut model, &mut seqs, &ctx);
            }
            _ => {
                // I6: recreate the sender object over the same store.
                sender = make_sender(&fx);
                if model.is_empty() {
                    continue;
                }
                let (req, _) = replay_request(&model, &mut rng);
                send_valid(&fx, &sender, &req, &mut model, &mut seqs, &ctx);
            }
        }
        assert_eq!(
            fx.state.store().list("messages", &|_| true).unwrap().len(),
            model.len(),
            "{ctx}: store row count must equal model size after every step"
        );
    }

    // I4 final: per-project seqs are exactly 1..=n with no duplicates.
    for (project, project_seqs) in &seqs {
        let expected: BTreeSet<u64> = (1..=project_seqs.len() as u64).collect();
        assert_eq!(
            project_seqs, &expected,
            "seed={seed:#x}: seqs in {project} must be exactly 1..=n"
        );
    }
}

#[test]
fn random_idempotent_sequences_hold_invariants() {
    for seed in SEEDS {
        run_seed(seed);
    }
}
