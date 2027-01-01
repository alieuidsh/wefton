//! The commands an agent decides with inside its turn: `review verdict`,
//! `dispatch decide` and `task ask`. The host takes project, task, round and
//! seat from the channel; the words carry the decision only. A wrong value is
//! answered at once with what is allowed, so the agent can say it again in
//! the same turn.

use std::path::Path;

use wefton_sessions::turn_decision::{self, Decision, Said};

use crate::channel_permission::Permit;
use crate::worker_serve::WorkerScope;

const VERDICT_USAGE: &str = "wefton review verdict pass|fail --reason <one sentence> [--findings <file, or - for stdin>]   (a fail needs --findings)\n   or: wefton review verdict --probe (checks availability without recording a verdict)";
const DECIDE_USAGE: &str = "wefton dispatch decide --seat <agent> --tier <T0|T1|T2|T3> --review <none|sampled|full> --reviewer <agent|any> [--skills <id>,<id>] [--context <continue|compact|new>]\n   or: wefton dispatch decide --return <reasons>\n   or: wefton dispatch decide --seats-needed \"<role> x<count>[, <role> x<count>][; tier <T0|T1|T2|T3>]\"";
const ASK_USAGE: &str = "wefton task ask <question for the leader>";

/// The usage of the turn command these words name.
pub fn usage(args: &[String]) -> Option<&'static str> {
    let word = |at: usize| args.get(at).map(String::as_str);
    match (word(0)?, word(1)?) {
        ("review", "verdict") => Some(VERDICT_USAGE),
        ("dispatch", "decide") => Some(DECIDE_USAGE),
        ("task", "ask") => Some(ASK_USAGE),
        _ => None,
    }
}

/// What a caller outside a turn is told.
pub const OUTSIDE: &str = "turn_command_refused: only an agent inside its running turn decides with this command. A leader records a verdict with `wefton review record`, gives work out with `wefton agent ask` and answers with `wefton message send <agent-id> <text> --actor <actor>` / 只有執行中回合裡的代理能用此指令；領導者請用 `wefton review record`、`wefton agent ask` 與 `wefton message send <agent-id> <text> --actor <actor>`";

/// The words behind the command: `--name value` or `--name=value`, each name
/// once, and the plain words.
struct Words<'a> {
    flags: Vec<(&'a str, &'a str)>,
    plain: Vec<&'a str>,
}

fn words<'a>(args: &'a [String], known: &[&str]) -> Result<Words<'a>, String> {
    let mut out = Words {
        flags: Vec::new(),
        plain: Vec::new(),
    };
    let mut rest = args.get(2..).unwrap_or_default().iter();
    while let Some(word) = rest.next() {
        let Some(flag) = word.strip_prefix("--") else {
            out.plain.push(word);
            continue;
        };
        let (name, value) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (flag, None),
        };
        if !known.contains(&name) {
            return Err(format!(
                "`--{name}` is not known here; the host knows the task, the project and who you are"
            ));
        }
        if out.flags.iter().any(|(held, _)| *held == name) {
            return Err(format!("`--{name}` is there twice"));
        }
        let value = match value {
            Some(value) => value,
            None => rest
                .next()
                .ok_or_else(|| format!("`--{name}` has no value"))?,
        };
        out.flags.push((name, value));
    }
    Ok(out)
}

impl<'a> Words<'a> {
    fn get(&self, name: &str) -> Option<&'a str> {
        self.flags
            .iter()
            .find(|(held, _)| *held == name)
            .map(|(_, value)| *value)
    }

    fn need(&self, name: &str) -> Result<&'a str, String> {
        self.get(name)
            .ok_or_else(|| format!("`--{name}` is missing"))
    }

    fn no_plain(&self) -> Result<(), String> {
        match self.plain.first() {
            Some(word) => Err(format!(
                "`{word}` is not expected; quote a text with spaces"
            )),
            None => Ok(()),
        }
    }
}

fn verdict(args: &[String], findings: Option<&str>) -> Result<Decision, String> {
    if args.iter().any(|arg| arg == "--probe") {
        return Err("use --probe alone to check availability".into());
    }
    let words = words(args, &["reason", "findings"])?;
    let [word] = words.plain.as_slice() else {
        return Err("say one of `pass` and `fail`; quote a text with spaces".into());
    };
    if words.get("findings").is_some() && findings.is_none() {
        return Err("the findings did not arrive with the command".into());
    }
    let findings = findings.filter(|_| words.get("findings").is_some());
    Decision::verdict(word, words.need("reason")?, findings)
}

fn decide(args: &[String], scope: &WorkerScope) -> Result<Decision, String> {
    let words = words(
        args,
        &[
            "seat",
            "tier",
            "review",
            "reviewer",
            "skills",
            "context",
            "return",
            "seats-needed",
        ],
    )?;
    words.no_plain()?;
    if words.get("return").is_some() || words.get("seats-needed").is_some() {
        if words.flags.len() != 1 {
            return Err(
                "a turn makes one decision: --seat with its fields, --return, or --seats-needed"
                    .into(),
            );
        }
        return match words.get("return") {
            Some(reasons) => Decision::return_order(reasons),
            None => Decision::seats_needed(words.need("seats-needed")?),
        };
    }
    let (seat, reviewer) = (words.need("seat")?, words.need("reviewer")?);
    let mut line = format!(
        "DISPATCH: seat {seat}; tier {}; review {}; reviewer {reviewer}",
        words.need("tier")?,
        words.need("review")?,
    );
    if let Some(skills) = words.get("skills") {
        line.push_str("; skills ");
        line.push_str(skills);
    }
    if let Some(context) = words.get("context") {
        if !context
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            || context.is_empty()
        {
            return Err("say one word for --context (continue, compact, or new)".into());
        }
        line.push_str("; context ");
        line.push_str(context);
    }
    let decision = Decision::dispatch(&line)?;
    if seat == reviewer {
        return Err("--reviewer names the same seat as --seat; name its reviewer, or `any`".into());
    }
    seats_exist(scope, seat, reviewer)?;
    Ok(decision)
}

/// Refuses a seat the project does not have, with the ones it has. The
/// dispatch itself checks again when the turn has ended.
fn seats_exist(scope: &WorkerScope, seat: &str, reviewer: &str) -> Result<(), String> {
    use wefton_agents::agent_registry::{
        AgentStatus, agent_registry, list_agents, resolve_agent_id,
    };
    use wefton_policy_rules::rbac::AgentRole;
    const SHOWN: usize = 30;
    let unread = |_| "the seats of the project could not be read; run the command again".to_owned();
    let state = crate::web_fetch::open_state_ports(Path::new(&scope.root)).map_err(unread)?;
    let registry = agent_registry(
        state,
        std::sync::Arc::new(wefton_process::clock::NativeClock),
    );
    let all = list_agents(&registry, &scope.project).map_err(unread)?;
    let check = |flag: &str, name: &str, fits: &dyn Fn(&AgentRole) -> bool| {
        let id = resolve_agent_id(&registry, name, Some(&scope.project)).map_err(unread)?;
        let mut open = all
            .iter()
            .filter(|row| row.status != AgentStatus::Retired && fits(&row.role));
        if open.clone().any(|row| row.id == id) {
            return Ok(());
        }
        let names: Vec<&str> = open
            .by_ref()
            .take(SHOWN)
            .map(|row| row.name.as_deref().unwrap_or(&row.id))
            .collect();
        let names = if names.is_empty() {
            "none; use --seats-needed or --return".to_owned()
        } else {
            names.join(", ")
        };
        Err(format!(
            "{flag} `{name}` is no such seat; there are: {names}"
        ))
    };
    check("--seat", seat, &|role| {
        matches!(
            role,
            AgentRole::Worker | AgentRole::Reviewer | AgentRole::Researcher
        )
    })?;
    if reviewer == "any" {
        return Ok(());
    }
    check("--reviewer", reviewer, &|role| {
        matches!(role, AgentRole::Reviewer)
    })
}

/// Runs a turn command for the turn the channel belongs to. `None` for any
/// other command.
pub(crate) fn serve(
    permit: &Permit,
    scope: &WorkerScope,
    args: &[String],
    stdin: Option<&[u8]>,
) -> Option<(bool, String)> {
    let decision = match permit.command() {
        "review verdict" if args.get(2).is_some_and(|arg| arg == "--probe") && args.len() == 3 => {
            return Some(if turn_decision::is_open(&scope.turn) {
                (true, "review verdict available. Probe recorded no verdict. / 可使用審查指令，未記錄判定。\n".into())
            } else {
                (
                    false,
                    "review verdict unavailable. No active turn. / 目前沒有執行中的回合。\n".into(),
                )
            });
        }
        "review verdict" => {
            let findings = stdin.map(|bytes| {
                let text = String::from_utf8_lossy(bytes).into_owned();
                wefton_foundation::redact::scrub_args(&[text]).concat()
            });
            verdict(args, findings.as_deref())
        }
        "dispatch decide" => decide(args, scope),
        "task ask" => words(args, &[])
            .and_then(|words| Decision::question(&scope.role, &words.plain.join(" "))),
        _ => return None,
    };
    let refused = |why: String| {
        let usage = usage(args).unwrap_or_default();
        (
            false,
            format!("not recorded: {why}\nusage: {usage}\n未記錄：請依上列用法更正後再執行一次\n"),
        )
    };
    let decision = match decision {
        Ok(decision) => decision,
        Err(why) => return Some(refused(why)),
    };
    let line = decision.line().to_owned();
    Some(match turn_decision::say(&scope.turn, decision) {
        Said::Recorded => {
            crate::worker_serve::audit_channel(
                scope,
                "channel.decided",
                permit.command(),
                "recorded",
                &line,
            );
            (
                true,
                format!(
                    "recorded: {line}\nIt counts when this turn ends normally. Do not repeat it in the reply. / 已記錄；回合正常結束時生效，回覆中不必重複。\n"
                ),
            )
        }
        Said::Again => (true, format!("already recorded: {line} / 先前已記錄\n")),
        Said::Other(first) => (
            false,
            format!(
                "not recorded: this turn has already decided: {}\nThe first decision stands; explain a doubt in the reply. / 本回合已有決定，以第一個為準；疑慮請寫在回覆中。\n",
                first.line()
            ),
        ),
        Said::NoTurn => refused("the turn is over, or it takes no decision".into()),
        Said::Late => refused("out of time, nothing was changed; run it again".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn the_words_become_the_line_a_reply_would_carry() {
        let said = verdict(
            &args(&["review", "verdict", "PASS", "--reason=all checks pass"]),
            None,
        );
        assert_eq!(said.unwrap().line(), "VERDICT PASS: all checks pass");
        for (words, says) in [
            (
                &["review", "verdict", "--reason", "x"][..],
                "`pass` and `fail`",
            ),
            (&["review", "verdict", "pass"], "`--reason` is missing"),
            (&["review", "verdict", "pass", "--reason"], "has no value"),
            (
                &["review", "verdict", "pass", "--reason", "x", "--task", "t"],
                "the host knows the task",
            ),
            (
                &[
                    "review", "verdict", "pass", "--reason", "x", "--reason", "y",
                ],
                "twice",
            ),
            (
                &[
                    "review",
                    "verdict",
                    "pass",
                    "--reason",
                    "x",
                    "--findings",
                    "f",
                ],
                "did not arrive",
            ),
        ] {
            let refused = verdict(&args(words), None).unwrap_err();
            assert!(refused.contains(says), "{words:?}: {refused}");
        }
    }

    #[test]
    fn verdict_probe_requires_a_live_turn_and_leaves_it_undecided() {
        let key = "turn-commands-test/probe";
        let scope = WorkerScope {
            root: String::new(),
            project: "p".into(),
            agent: "r".into(),
            role: "reviewer".into(),
            task: "t".into(),
            turn: key.into(),
        };
        let words = args(&["review", "verdict", "--probe"]);
        let permit =
            crate::channel_permission::permit("reviewer", "review verdict", "r", &words).unwrap();
        let probe = || serve(&permit, &scope, &words, None).unwrap().0;
        assert!(!probe());
        let turn = turn_decision::open(key.into());
        assert!(probe());
        assert!(turn.close().is_none());
        assert!(!probe());
    }

    #[test]
    fn reviewer_command_does_not_accept_placeholder_proof() {
        let dir = tempfile::tempdir().unwrap();
        let key = "turn-commands-test/placeholder";
        let scope = WorkerScope {
            root: dir.path().to_string_lossy().into_owned(),
            project: "p".into(),
            agent: "r".into(),
            role: "reviewer".into(),
            task: "t".into(),
            turn: key.into(),
        };
        let words = args(&[
            "review",
            "verdict",
            "fail",
            "--reason",
            "broken",
            "--findings",
            "-",
        ]);
        let permit =
            crate::channel_permission::permit("reviewer", "review verdict", "r", &words).unwrap();
        for (repro, result) in [("N/A", "failed"), ("run test", "-"), ("none", "failed")] {
            let turn = turn_decision::open(key.into());
            let finding = format!(
                "Finding: src/a.rs:3 | must | IMPACT: crash | REPRO: {repro} | RESULT: {result}"
            );
            let (ok, answer) = serve(&permit, &scope, &words, Some(finding.as_bytes())).unwrap();
            assert!(!ok, "{finding}: {answer}");
            assert!(answer.contains("REPRO with RESULT"), "{answer}");
            assert!(turn.close().is_none());
        }
        let turn = turn_decision::open(key.into());
        let finding =
            b"Finding: src/a.rs:3 | must | IMPACT: crash | REPRO: run test | RESULT: exits 1";
        assert!(serve(&permit, &scope, &words, Some(finding)).unwrap().0);
        assert!(turn.close().is_some());
    }

    #[test]
    fn reviewer_command_accepts_a_failed_check_in_a_list() {
        let dir = tempfile::tempdir().unwrap();
        let key = "turn-commands-test/check-list";
        let scope = WorkerScope {
            root: dir.path().to_string_lossy().into_owned(),
            project: "p".into(),
            agent: "r".into(),
            role: "reviewer".into(),
            task: "t".into(),
            turn: key.into(),
        };
        let words = args(&[
            "review",
            "verdict",
            "fail",
            "--reason",
            "broken",
            "--findings",
            "-",
        ]);
        let permit =
            crate::channel_permission::permit("reviewer", "review verdict", "r", &words).unwrap();
        let turn = turn_decision::open(key.into());
        let finding = b"Finding: src/a.rs:3 | severity: must fix | IMPACT: crash | CHECK: lint, unit\nCHECK unit: exit 1";
        let (ok, answer) = serve(&permit, &scope, &words, Some(finding)).unwrap();
        assert!(ok, "{answer}");
        assert!(turn.close().is_some());
    }

    #[test]
    fn a_dispatcher_makes_one_decision() {
        let scope = WorkerScope {
            root: String::new(),
            project: String::new(),
            agent: String::new(),
            role: "dispatcher".into(),
            task: String::new(),
            turn: String::new(),
        };
        let line = |words: &[&str]| decide(&args(words), &scope).map(|said| said.line().to_owned());
        assert_eq!(
            line(&["dispatch", "decide", "--return", "no goal; no check"]).unwrap(),
            "RETURN: no goal; no check"
        );
        assert_eq!(
            line(&[
                "dispatch",
                "decide",
                "--seats-needed",
                "worker x2, reviewer x1"
            ])
            .unwrap(),
            "SEATS_NEEDED: worker x2, reviewer x1"
        );
        assert_eq!(
            line(&[
                "dispatch",
                "decide",
                "--seats-needed",
                "worker x2, reviewer x1; tier T3"
            ])
            .unwrap(),
            "SEATS_NEEDED: worker x2, reviewer x1; tier T3"
        );
        assert_eq!(
            line(&[
                "dispatch",
                "decide",
                "--seat",
                "w",
                "--tier",
                "T2",
                "--review",
                "full",
                "--reviewer",
                "any",
                "--skills",
                "pdf",
                "--context",
                "compact",
            ])
            .unwrap_err(),
            "the seats of the project could not be read; run the command again",
        );
        assert!(
            line(&["dispatch", "decide", "--return", "x", "--seat", "w"])
                .unwrap_err()
                .contains("one decision")
        );
        assert!(
            line(&["dispatch", "decide", "--seat", "w"])
                .unwrap_err()
                .contains("`--reviewer` is missing")
        );
        assert!(
            line(&[
                "dispatch",
                "decide",
                "--seat",
                "w",
                "--tier",
                "T1",
                "--review",
                "full",
                "--reviewer",
                "w",
            ])
            .unwrap_err()
            .contains("the same seat")
        );
    }

    #[test]
    fn a_late_request_records_nothing() {
        let key = "turn-commands-test/late";
        let turn = turn_decision::open(key.into());
        let gate = wefton_foundation::request_gate::Gate::until(std::time::Instant::now());
        let question = Decision::question("worker", "which one?").unwrap();
        assert_eq!(gate.run(|| turn_decision::say(key, question)), Said::Late);
        assert_eq!(turn.close(), None);
    }
}
