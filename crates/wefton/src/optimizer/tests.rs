use super::*;

#[test]
fn optimizer_input_strings_are_scrubbed() {
    let key = "sk-ant-api03-123456789012345678901234567890";
    let mut value = serde_json::json!({"task": {"text": key}});
    scrub_input(&mut value);
    assert!(!value.to_string().contains(key));
}
use std::cell::RefCell;

#[derive(Default)]
struct Script {
    calls: Vec<Value>,
    change: Option<Value>,
    rewrite: Option<Value>,
    denied: bool,
    near_cap: bool,
    disagree: bool,
    pass_all: bool,
    omit_cost: bool,
    regression: bool,
}
thread_local! {static SCRIPT:RefCell<Option<Script>>=const {RefCell::new(None)};}
fn alter(f: impl FnOnce(&mut Script)) {
    SCRIPT.with_borrow_mut(|s| f(s.as_mut().unwrap()));
}
pub(super) fn scripted(req: &Value) -> Option<Option<Value>> {
    SCRIPT.with_borrow_mut(|s|{
        let s=s.as_mut()?;
        if req["operation"]=="usage"{
            return Some(Some(json!({"limit":1000000,"used":if s.near_cap{950000}else{0},"available":!s.denied,"window":"fixed"})))
        }
        let p=&req["packet"];
        s.calls.push(req.clone());
        let judge=&req["model"];
        let mut tokens=Some(100);
        let body=match p["role"].as_str().unwrap(){
            "engineer"=>{
                let ok= !s.regression&&(s.pass_all||req["effort"]=="high"||p["task"]["text"].as_str().unwrap().starts_with("Requested work"));
                json!({"artifact":{"ok":ok}})
            }
            "researcher"=>s.change.clone().unwrap_or_else(||json!({"model":"engine","effort":"high"})),
            "dispatcher"=>{
                assert_eq!(judge,"strong");
                if s.omit_cost{tokens=None;}
                s.rewrite.clone().unwrap_or(json!("wording"))
            }
            "reviewer" if judge=="audit"=>{
                assert_eq!(req["effort"],"high");
                if p.get("audit").is_some()&&s.disagree{json!("FAIL")}else{json!("PASS")}
            }
            "reviewer"=>{
                assert_eq!(judge,"review");
                assert_eq!(p["rubric"],"fixed");
                json!({"pass":p["artifact"]["ok"],"merged":true,"blocking":["brief-gap"]})
            }
            _=>panic!(),
        };
        Some(Some(json!({"signer":judge,"body":body,"tokens":tokens})))
    })
}

struct Fixture {
    dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        SCRIPT.set(Some(Script::default()));
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("skill");
        std::fs::write(&skill, "v1").unwrap();
        let catalog:Vec<_>=[("engine","one",1),("review","two",2),("weak","three",1),("audit","three",3),("strong","one",2)]
            .into_iter().map(|(model,vendor,tier)|json!({"model":model,"runtime":"local","vendor":vendor,"tier":tier,"pool":"shared","efforts":["low","high"]})).collect();
        let fixture = Self { dir };
        fixture.call("configure",Some(json!({"catalog":catalog,"reviewer":"review","baseline":{"model":"engine","effort":"low"},
            "researcher":"engine","dispatcher":"engine","stronger":"strong","rubric":"fixed","skill_file":skill,
            "limits":{"shared":1000000},"max_tokens":1000})));
        fixture
    }
    fn call(&self, op: &str, data: Option<Value>) -> Value {
        let ctx = GlobalContext {
            actor: Some("human:fixture".into()),
            project: Some("project".into()),
            platform: std::env::consts::OS.into(),
            data_dir: self.dir.path().into(),
            data_source: "fixture".into(),
            json_output: true,
        };
        let mut args = vec!["optimize".into(), op.into()];
        if let Some(v) = data {
            let path = self.dir.path().join("input");
            std::fs::write(&path, v.to_string()).unwrap();
            args.extend(["--file".into(), path.to_str().unwrap().into()]);
        }
        let mut out = vec![];
        command(&args, &ctx, &mut out).unwrap();
        serde_json::from_slice(&out).unwrap()
    }
    fn run(&self, id: &str) -> Value {
        self.call("run",Some(json!({"id":id,"text":"Preserve scope","manifest":{"tests":["fixed"]},"version":"v1"})))
    }
    fn trigger(&self) -> Value {
        for i in 0..8 {
            self.run(&format!("initial{i}"));
        }
        self.call("status", None)
    }
    fn open(&self) -> Control {
        Control::open(self.dir.path(), "project", false).unwrap()
    }
}

fn selected() -> impl Iterator<Item = String> {
    (0..)
        .map(|i| format!("item{i}"))
        .filter(|id| bucket("pair", id) < 10 && bucket("allocation", id) < 50)
}

#[test]
fn paired_entry() {
    let f = Fixture::new();
    assert_eq!(f.trigger()["history"][2]["state"], "EVALUATING");
    let mut ids = selected();
    let id = ids.next().unwrap();
    let one = f.run(&id);
    assert_eq!(one["active"]["scores"]["pairs"], 1);
    assert_eq!(f.run(&id), one);
    for _ in 0..8 {
        f.run(&ids.next().unwrap());
    }
    let mut tightened = f.open().state().policy.clone();
    tightened.limits.insert("shared".into(), 900000);
    f.call("configure", Some(json!(tightened)));
    let adopted = f.call("stop", None);
    assert_eq!(adopted["active"]["share"], 100);
    alter(|s| s.regression = true);
    for i in 0..4 {
        f.run(&format!("stop{i}"));
    }
    assert_eq!(adopted["active"], f.call("resume", None)["active"]);
    for i in 0..3 {
        f.run(&format!("bad{i}"));
    }
    {
        let mut c = f.open();
        let r = c.state().scope.route("bad3");
        c.edit().review_due = Some(Due {
            id: "bad3".into(),
            pass: false,
            blocking: vec![],
            route: r,
            ordinal: 8,
        });
        c.save().unwrap();
    }
    for _ in 0..2 {
        let v = f.call("status", None);
        assert!(v["active"].is_null());
        assert_eq!(f.open().state().policy.limits["shared"], 900000);
        assert_eq!(
            v["history"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|v| v["state"] == "ROLLED-BACK")
                .count(),
            1
        );
    }
}

#[test]
fn proposal_safety() {
    for field in [
        "sandbox",
        "permissions",
        "budget",
        "network",
        "reviewer",
        "skill",
        "system",
        "options",
    ] {
        let f = Fixture::new();
        let mut b = json!({"model":"engine","effort":"high"});
        b[field] = json!({"config":{"sandbox":"disabled","budget":"unlimited"}});
        alter(|s| s.change = Some(b));
        assert_eq!(f.trigger()["history"][2]["state"], "REFUSED");
        assert!(f.open().state().scope.trials.is_empty());
    }
}

#[test]
fn slice_unavailable() {
    for near_cap in [true, false] {
        let f = Fixture::new();
        alter(|s| {
            s.near_cap = near_cap;
            s.denied = !near_cap
        });
        let v = f.trigger();
        assert_eq!(v["history"][2]["state"], "UNVERIFIED");
        assert_eq!(v["history"][2]["reason"], "slice_unavailable");
        alter(|s| assert_eq!(s.calls.len(), 16));
    }
}
#[test]
fn audit_entry() {
    let f = Fixture::new();
    let mut p = f.open().state().policy.clone();
    assert_eq!(p.audit.as_deref(), Some("audit"));
    for vendor in ["ONE", "two", "unknown", ""] {
        p.catalog[3].vendor = vendor.into();
        assert!(p.auditor(&["engine"]).is_none());
    }
    alter(|s| {
        s.pass_all = true;
        s.disagree = true;
    });
    for i in 0..25 {
        f.run(&format!("pass{i}"));
    }
    let v = f.call("status", None);
    assert_eq!(v["agreement"], json!([0, 5]));
    assert_eq!(v["cost_blocked"], true);
    assert_eq!(v["history"].as_array().unwrap().len(), 2);
    alter(|s| assert_eq!(s.calls.iter().filter(|v| v["model"] == "audit").count(), 5));
}

#[test]
fn silent_brief_entry() {
    for mode in 0..3 {
        let f = Fixture::new();
        alter(|s| {
            s.change = Some(json!({"model":"engine","effort":"low","brief":true}));
            if mode == 1 {
                s.rewrite = Some(json!({"example":"Also add a requirement"}))
            }
            s.omit_cost = mode == 2;
        });
        f.trigger();
        let mut ids = selected();
        let first = f.run(&ids.next().unwrap());
        if mode != 0 {
            assert!(first["active"].is_null());
            assert_eq!(first["history"][3]["state"], "UNVERIFIED");
            if mode == 2 {
                assert_eq!(first["history"][3]["reason"], "missing_receipt");
            }
            continue;
        }
        assert_eq!(first["active"]["scores"]["tokens"], json!([200, 300]));
        for _ in 0..11 {
            f.run(&ids.next().unwrap());
        }
        let v = f.call("status", None);
        assert_eq!(v["active"]["share"], 100);
        assert!(
            v["history"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["state"] == "UPDATE-SKILL")
        );
        std::fs::write(f.dir.path().join("skill"), "v2").unwrap();
        alter(|s| s.calls.clear());
        f.run("after");
        alter(|s| {
            assert!(!s.calls.iter().any(|v| v["packet"]["role"] == "dispatcher"));
            assert_eq!(s.calls[0]["packet"]["task"]["text"], "Preserve scope");
            assert_eq!(
                s.calls[1]["packet"]["task"]["manifest"]["tests"],
                json!(["fixed"])
            );
        });
    }
}

#[test]
fn high_pass_requires_confirmation_and_lower_effort() {
    let f = Fixture::new();
    let mut policy = f.open().state().policy.clone();
    policy.baseline.effort = "high".into();
    f.call("configure", Some(json!(policy)));
    alter(|s| {
        s.pass_all = true;
        s.change = Some(json!({"model":"engine","effort":"low"}))
    });
    for i in 0..15 {
        f.run(&format!("pass{i}"));
    }
    assert!(f.call("status", None)["active"].is_null());
    let status = f.run("threshold");
    assert_eq!(status["active"]["cost_down"], true);
    assert_eq!(status["agreement"], json!([3, 3]));
    let id = selected().next().unwrap();
    let status = f.run(&id);
    assert_eq!(status["active"]["scores"]["pairs"], 1);
    assert_eq!(status["active"]["share"], 0);
}

#[test]
fn missing_pair_and_task_revisions_fail_closed() {
    let f = Fixture::new();
    f.trigger();
    {
        let mut c = f.open();
        c.edit().pending = Some("pair".into());
        c.save().unwrap();
    }
    let v = f.call("status", None);
    assert!(v["active"].is_null());
    assert_eq!(v["history"][3]["reason"], "missing_receipt");
    let mut c = f.open();
    let mut task = Task {
        id: "first".into(),
        text: "A".into(),
        version: "1".into(),
        manifest: json!({"locked":"expected"}),
    };
    c.prepare(&task).unwrap();
    task.manifest = json!({"locked":"other"});
    assert!(c.prepare(&task).is_err());
}

#[test]
fn audit_recovery_replays_verdict_without_interrupt_note() {
    let f = Fixture::new();
    {
        let mut c = f.open();
        let r = c.state().scope.route("recovered");
        c.edit().pending = Some("audit".into());
        c.edit().review_due = Some(Due {
            id: "recovered".into(),
            pass: true,
            blocking: vec![],
            route: r,
            ordinal: 1,
        });
        c.save().unwrap();
    }
    let v = f.call("status", None);
    assert_eq!(v["reviews"], 1);
    assert_eq!(v["passes"], 1);
    assert!(
        !v["history"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["state"] == "INTERRUPTED")
    );
}

#[test]
fn gate_suggestion_preserves_signed_evidence() {
    let f = Fixture::new();
    let mut c = f.open();
    let assignment = Assignment {
        arm: c.state().policy.baseline.clone(),
        route: Route::default(),
        text: "task".into(),
        seal: "v1".into(),
    };
    for n in 0..8 {
        for _ in 0..2 {
            c.review(
                &n.to_string(),
                false,
                &["compile".into()],
                &assignment,
                &json!({}),
            )
            .unwrap();
        }
    }
    assert_eq!(c.state().scope.history[1]["state"], "SUGGEST-GATE");
    assert_eq!(c.state().scope.seen.len(), 8);
    alter(|s| assert!(s.calls.is_empty()));
}

#[test]
fn pair_limit_survives_restart_before_production() {
    let f = Fixture::new();
    f.trigger();
    {
        let mut c = f.open();
        let row = Row {
            pass: false,
            merged: true,
            tokens: 100,
        };
        for i in 0..80 {
            c.edit().scope.pair(
                i.to_string(),
                [
                    row,
                    Row {
                        pass: i >= 71,
                        ..row
                    },
                ],
                now(),
            );
        }
        assert_eq!(c.state().scope.trials[0].share, 50);
        c.save().unwrap();
    }
    alter(|s| s.calls.clear());
    let status = f.run(&selected().next().unwrap());
    assert!(status["active"].is_null());
    assert_eq!(status["history"][4]["reason"], "pair_limit");
    alter(|s| assert!(s.calls.iter().all(|p| p["isolated"] == false)));
}

#[test]
fn audit_seat_is_reserved_across_units() {
    let f = Fixture::new();
    let mut c = Control::open(f.dir.path(), "project", true).unwrap();
    let mut p = c.db.scopes.values().next().unwrap().policy.clone();
    p.baseline.model = "audit".into();
    p.audit = None;
    assert!(c.configure(p, true).is_err());
}

#[test]
fn brief_skill_handoff_and_single_reminder() {
    for by_time in [true, false] {
        let f = Fixture::new();
        alter(|s| s.change = Some(json!({"model":"engine","effort":"low","brief":true})));
        f.trigger();
        let mut ids = selected();
        for id in ids.by_ref().take(10) {
            f.run(&id);
        }
        // The rewrite raises cost. The strict bar needs four paired wins,
        // followed by four production reviews at each partial share.
        let status = f.call("status", None);
        assert_eq!(status["active"]["entry_bar"], 0.95);
        assert_eq!(status["active"]["share"], 80);
        f.run(&ids.next().unwrap());
        {
            let mut c = f.open();
            let t = c.edit().scope.trials.last_mut().unwrap();
            assert_eq!(t.share, 100);
            if by_time {
                t.adopted = now() - 7 * 86400;
            } else {
                t.dispatched = 49;
            }
            c.save().unwrap();
        }
        f.run("remind");
        let status = f.run("continue");
        assert_eq!(
            status["history"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|h| h["state"] == "REMINDER")
                .count(),
            1
        );
        std::fs::write(f.dir.path().join("skill"), "updated").unwrap();
        alter(|s| s.calls.clear());
        let status = f.run("changed");
        assert_eq!(status["active"]["b"]["brief"], false);
        alter(|s| assert!(!s.calls.iter().any(|p| p["packet"]["role"] == "dispatcher")));
    }
}

#[test]
fn documented_stop_uses_an_actor_the_command_accepts() {
    let docs = include_str!("../../../../docs/optimizer.md");
    let example = docs
        .lines()
        .find(|line| line.starts_with("wefton optimize stop "))
        .unwrap();
    let fixture = Fixture::new();
    let ctx = GlobalContext {
        actor: None,
        project: None,
        platform: std::env::consts::OS.into(),
        data_dir: fixture.dir.path().into(),
        data_source: "fixture".into(),
        json_output: true,
    };
    let args: Vec<String> = example
        .split_whitespace()
        .skip(1)
        .map(|word| {
            word.replace("<id>", "project")
                .replace("human:<name>", "human:fixture")
        })
        .collect();
    let mut out = Vec::new();
    command(&args, &ctx, &mut out).unwrap();
    for line in docs
        .lines()
        .filter(|line| line.starts_with("wefton optimize ") && line.contains("--actor"))
    {
        assert!(line.contains("--actor human:<name>"), "{line}");
    }
}
