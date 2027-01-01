use super::*;

const NOTHING_TO_COMMIT_LINE: &str = "If nothing had to change, say exactly 'Nothing to commit' on a line of its own and give the answer.";

fn role_takes_nothing_to_commit(role: Option<&str>) -> bool {
    !role.is_some_and(|role| {
        role.eq_ignore_ascii_case("dispatcher")
            || role.eq_ignore_ascii_case("leader")
            || role.eq_ignore_ascii_case("reviewer")
            || role.eq_ignore_ascii_case("researcher")
    })
}

/// Work given about a task carries that task's own brief, so nobody has to
/// paste it into the words of the ask. `None` when the message is not an
/// assignment, or its text already holds the brief.
fn task_brief(
    project_store: &dyn StorePort,
    project: &str,
    message: &BTreeMap<String, V>,
    text: &str,
    required: bool,
    needs_task_context: bool,
    nothing_to_commit: bool,
) -> Result<Option<String>, WeftonError> {
    if !required && !needs_task_context && message.get("type") != Some(&s("TASK_ASSIGN")) {
        return Ok(None);
    }
    let Some(V::String(id)) = message.get("task_id") else {
        return Ok(None);
    };
    let Some(task) = project_store.get("tasks", id)? else {
        return Ok(None);
    };
    let Some(brief) = wefton_contracts::dispatch_directives::task_brief(&task.fields) else {
        return Ok(None);
    };
    let unchanged = task
        .fields
        .get("briefSha256")
        .is_none_or(|hash| hash == &s(&wefton_foundation::sha256_hex(brief.as_bytes())));
    if task.fields.get("projectId") != Some(&s(project)) || !unchanged {
        return Err(err(ErrorCode::IntegrityFailure, "prompt_task_brief"));
    }
    if !required && text.contains(brief.trim()) {
        return Ok(None);
    }
    // Model-read lines are English only.
    // Context for a report or a question is not an order to do the work.
    if !required && message.get("type") != Some(&s("TASK_ASSIGN")) {
        return Ok(Some(format!(
            "Brief of task {id}, from the task record\n{brief}"
        )));
    }
    // The worker checks the brief's today-claims first.
    let tail = if nothing_to_commit {
        format!(" {NOTHING_TO_COMMIT_LINE}")
    } else {
        String::new()
    };
    Ok(Some(format!(
        "Brief of task {id}, from the task record\n{brief}\nBefore you change anything, check only the brief's stated facts about how things stand today (for example a line that says what the code does now) against the code: if such a today-claim is not so, change nothing and report BLOCKED with the line that shows it. The opening lines that say why the work is wanted, and the goal: and acceptance: lines, are the order and its reason, not facts to verify; a path the brief marks new: is to be made, so its absence is not a failed claim.{tail}"
    )))
}

/// What the host found missing from this agent's sandbox before the turn.
fn tools_missing(
    project_store: &dyn StorePort,
    agent: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(project_store
        .get("agents", agent)?
        .and_then(|row| match row.fields.get("toolsMissing") {
            Some(V::String(text)) => Some(text.clone()),
            _ => None,
        }))
}

/// Said with the assignment the seat's folder was moved to main for.
fn folder_moved(
    project_store: &dyn StorePort,
    agent: &str,
    message_type: Option<&V>,
) -> Result<Option<String>, WeftonError> {
    if !matches!(message_type, Some(V::String(kind)) if kind == "TASK_ASSIGN") {
        return Ok(None);
    }
    let Some(row) = project_store.get("agents", agent)? else {
        return Ok(None);
    };
    let Some(V::Object(note)) = row.fields.get("folderMoved") else {
        return Ok(None);
    };
    let Some(V::String(main)) = note.get("main") else {
        return Ok(None);
    };
    if !matches!(row.fields.get("base"), Some(V::String(base)) if base == main) {
        return Ok(None);
    }
    let branch = match note.get("mainBranch") {
        Some(V::String(b)) if !b.is_empty() => b.as_str(),
        _ => "main",
    };
    // Model-read lines are English only.
    let mut said = format!("Your folder stands at {branch} {main}.");
    if let Some(V::String(kept)) = note.get("kept") {
        said.push('\n');
        said.push_str(kept);
    }
    Ok(Some(said))
}

pub(in crate::session_command) struct TurnPrompt {
    text: String,
    repair_commands: Vec<String>,
}

impl TurnPrompt {
    pub(in crate::session_command) fn render(self, body: impl FnOnce(String) -> String) -> String {
        let text = body(self.text);
        if self.repair_commands.is_empty() {
            return text;
        }
        let commands = self.repair_commands.join("\n");
        format!(
            "Run the reviewer repair command for your task in this sandbox before continuing.\n{commands}\n\n{text}"
        )
    }
}

fn message_prompt(
    project_store: &dyn StorePort,
    project: &str,
    agent: &str,
    ids: &[String],
    task_ids: &[String],
    first_prompt_for: Option<&str>,
    role: Option<&str>,
) -> Result<TurnPrompt, WeftonError> {
    use wefton_feature_ports::review_freshness::repair_merge_instructions;
    let nothing_to_commit = role_takes_nothing_to_commit(role);
    let mut tasks: std::collections::BTreeSet<_> = task_ids.iter().cloned().collect();
    let mut parts = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(event_id) = wefton_state_ports::stall_zero::wake_event_id(id) {
            let wake = wefton_state_ports::stall_zero::claimed_wake(
                project_store,
                project,
                agent,
                event_id,
            )?;
            parts.push(wake.prompt_ref);
            continue;
        }
        let row = project_store
            .get("messages", id)?
            .ok_or_else(|| err(ErrorCode::NotFound, "prompt_message"))?;
        if row.id != *id || row.fields.get("project_id") != Some(&s(project)) {
            return Err(err(ErrorCode::IntegrityFailure, "prompt_message"));
        }
        if let Some(V::String(task)) = row.fields.get("task_id") {
            tasks.insert(task.clone());
        }
        let body = match row.fields.get("body") {
            Some(V::Object(body)) => Some(body),
            _ => None,
        };
        let text = body.and_then(|body| match body.get("text") {
            Some(V::String(text)) => Some(text.as_str()),
            _ => None,
        });
        // The request as the seat sees it: its own text, led by the
        // carried words the frame makes from the ids it keeps. A
        // request with neither text nor carried words is still broken.
        if text.is_none() && !wefton_messages::task_message::carries_words(&row.fields) {
            return Err(err(
                if body.is_none() {
                    ErrorCode::IntegrityFailure
                } else {
                    ErrorCode::Unsupported
                },
                "prompt_message_body",
            ));
        }
        if wefton_feature_ports::request::load(project_store, id)?
            .is_some_and(|r| r.broken_ms.is_some())
            && !parts.iter().any(|part| part == BROKEN_TEXT)
        {
            parts.push(BROKEN_TEXT.to_owned());
        }
        if row.fields.get(CUT_OFF) == Some(&V::Bool(true))
            && !parts.contains(&CUT_OFF_TEXT.to_owned())
        {
            parts.push(CUT_OFF_TEXT.to_owned());
        }
        if wefton_messages::tasks_messages::route_owner::prior_try_may_have_sent(&row)
            && !parts.contains(&MAY_HAVE_SENT_TEXT.to_owned())
        {
            parts.push(MAY_HAVE_SENT_TEXT.to_owned());
        }
        let required = body.and_then(|body| body.get("useStoredTaskBrief")) == Some(&V::Bool(true));
        let brief = task_brief(
            project_store,
            project,
            &row.fields,
            text.unwrap_or(""),
            required,
            first_prompt_for == Some(id.as_str()),
            nothing_to_commit,
        )?;
        if !required || wefton_messages::task_message::carries_words(&row.fields) {
            parts.push(wefton_messages::task_message::shown_text(
                project_store,
                &row.fields,
            )?);
        }
        if let Some(brief) = brief {
            if !parts.contains(&brief) {
                parts.push(brief);
            }
        } else if required {
            return Err(err(ErrorCode::IntegrityFailure, "prompt_task_brief"));
        }
        if nothing_to_commit
            && row.fields.get("type") == Some(&s("TASK_ASSIGN"))
            && !parts.iter().any(|p| p.contains(NOTHING_TO_COMMIT_LINE))
        {
            parts.push(NOTHING_TO_COMMIT_LINE.to_owned());
        }
        if let Some(moved) = folder_moved(project_store, agent, row.fields.get("type"))? {
            parts.push(moved);
        }
        if let Some(missing) = tools_missing(project_store, agent)?
            && !parts.contains(&missing)
        {
            parts.push(missing);
        }
        if let Some(V::String(routing)) = body.and_then(|body| body.get("routing")) {
            parts.push(format!("Routing\n{routing}"));
        }
    }
    let mut repair_commands = Vec::new();
    for task_id in tasks {
        if let Some(task) = project_store.get("tasks", &task_id)?
            && task.fields.get("projectId") == Some(&s(project))
            && task.fields.get("assignee") == Some(&s(agent))
            && let Some(command) = repair_merge_instructions(&task_id, &task.fields)
        {
            repair_commands.push(command);
        }
    }
    Ok(TurnPrompt {
        text: parts.join("\n\n"),
        repair_commands,
    })
}

fn message_text(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    ids: &[String],
) -> Result<String, WeftonError> {
    Ok(message_prompt(store, project, agent, ids, &[], None, None)?.render(std::convert::identity))
}

/// On a message whose earlier turn did not run to its end: cut off after the
/// program had begun to act, or ended waiting for a busy route. English only:
/// it is said to the agent. True whether the program's session survived or
/// not: the host never judges the agent-written session file, so the lead
/// claims nothing about it. The program resumes a good file, skips a cut last
/// line, and starts a new session for a damaged one.
const CUT_OFF: &str = "turnCutOff";
const BROKEN_TEXT: &str = "The last turn was broken off. Check this conversation, worktree, open questions, answers and reports first, then continue without repeating finished work.";

const CUT_OFF_TEXT: &str = "The earlier turn was cut off. Look at this conversation first for what was already done. If it does not show it, find out before you do anything that reaches outside the worktree (a message, a request, a payment).";
/// On a message whose earlier try died while sending: it is not known
/// whether the vendor got it, so the new turn is told an earlier try may
/// have reached the agent. English only: it is said to the agent. What the
/// worktree holds (commits, changed files) comes with the retry brief at
/// turn start; this line tells the turn to look at it first and go on.
const MAY_HAVE_SENT_TEXT: &str = "An earlier try of this message may have reached the agent and had effects. Look at the worktree, the task and the leader's inbox first for what was already done, then go on from there.";

/// The message goes back to the queue, and its next turn must go on, not begin
/// again: after a cut-off and after a wait for a busy route alike. A turn
/// without a message of its own has nothing to mark.
pub(in crate::session_command) fn mark_cut_off(
    store: &dyn StorePort,
    message: &str,
) -> Result<(), WeftonError> {
    if store.get("messages", message)?.is_none() {
        return Ok(());
    }
    store
        .update("messages", message, None, &mut |row| {
            row.fields.insert(CUT_OFF.into(), V::Bool(true));
            Ok(Some(row.clone()))
        })
        .map(|_| ())
}

pub(super) fn assemble_for_turn(
    store: &dyn StorePort,
    expected: &TurnContextRecord,
    tasks: &[String],
    first_prompt: bool,
    role: Option<&str>,
) -> Result<TurnPrompt, WeftonError> {
    let id = key(
        &expected.project_id,
        &expected.session_id,
        &expected.turn_id,
    );
    let row = store
        .get(COLLECTION, &id)?
        .ok_or_else(|| err(ErrorCode::NotFound, "prompt_context"))?;
    let context = decode(&row)?;
    if &context != expected {
        return Err(err(ErrorCode::IntegrityFailure, "prompt_context"));
    }
    message_prompt(
        store,
        &context.project_id,
        &context.agent_id,
        &context.prompt_message_ids,
        tasks,
        first_prompt.then_some(context.message_id.as_str()),
        role,
    )
}

pub(in crate::session_command) fn assemble_prompt(
    project_store: &dyn StorePort,
    project: &str,
    session: &str,
    agent: &str,
    runtime: &str,
) -> Result<String, WeftonError> {
    let rows = project_store.list(COLLECTION, &|row| {
        row.fields.get("project_id") == Some(&s(project))
            && row.fields.get("session_id") == Some(&s(session))
    })?;
    let row = match rows.as_slice() {
        [] => return Err(err(ErrorCode::NotFound, "prompt_context")),
        [row] => row,
        _ => {
            let mut error = err(ErrorCode::Conflict, "prompt_context_ambiguous");
            let ids = rows
                .iter()
                .take(6)
                .map(|row| {
                    let field = |name| match row.fields.get(name) {
                        Some(V::String(id)) if !id.is_empty() => id.as_str(),
                        _ => row.id.as_str(),
                    };
                    format!("{}:{}", field("turn_id"), field("message_id"))
                })
                .collect::<Vec<_>>();
            error
                .details
                .insert("competing_ids".into(), V::String(ids.join(",")));
            return Err(error);
        }
    };
    let context = decode(row)?;
    if context.project_id != project
        || context.session_id != session
        || context.agent_id != agent
        || context.runtime != runtime
    {
        return Err(err(ErrorCode::IntegrityFailure, "prompt_context"));
    }
    message_text(project_store, project, agent, &context.prompt_message_ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_command::turn_context::tests::FakeStore;

    fn message(store: &FakeStore, id: &str, body: &str) {
        let fields = [
            ("project_id".into(), s("p1")),
            ("body".into(), V::Object([("text".into(), s(body))].into())),
        ]
        .into();
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }

    #[test]
    fn may_have_sent_marks_the_next_turn() {
        // A message whose earlier try died during or after sending tells the new
        // turn an earlier try may have reached the agent; without the
        // mark, or with an empty one, the turn hears nothing new.
        let store = FakeStore::default();
        for (id, mark) in [("m1", Some("attempt-1")), ("m2", None), ("m3", Some(""))] {
            let mut fields: std::collections::BTreeMap<String, V> = [
                ("project_id".into(), s("p1")),
                (
                    "body".into(),
                    V::Object([("text".into(), s("do the thing"))].into()),
                ),
            ]
            .into();
            if let Some(mark) = mark {
                fields.insert(
                    wefton_messages::tasks_messages::route_owner::MAY_HAVE_SENT.into(),
                    s(mark),
                );
            }
            store
                .insert(
                    "messages",
                    &InsertRecord {
                        id: id.into(),
                        fields,
                    },
                )
                .unwrap();
        }
        let text = message_text(&store, "p1", "a1", &["m1".into()]).unwrap();
        assert!(text.contains("may have reached the agent"), "{text}");
        assert!(text.contains("Look at the worktree"), "{text}");
        for id in ["m2", "m3"] {
            let text = message_text(&store, "p1", "a1", &[id.into()]).unwrap();
            assert!(!text.contains("may have reached the agent"), "{text}");
        }
    }

    #[test]
    fn the_worker_prompt_starts_with_the_repair_command() {
        let store = FakeStore::default();
        message(&store, "m1", "Continue the task.");
        store
            .update("messages", "m1", None, &mut |row| {
                row.fields.insert("task_id".into(), s("task_1"));
                Ok(Some(row.clone()))
            })
            .unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task_1".into(),
                    fields: [
                        ("projectId".into(), s("p1")),
                        ("assignee".into(), s("a1")),
                        ("repairCommit".into(), s(&"a".repeat(40))),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let prompt = message_prompt(
            &store,
            "p1",
            "a1",
            &["m1".into()],
            &["task_1".into()],
            None,
            None,
        )
        .unwrap()
        .render(|text| format!("Session instructions\n\n{text}"));
        assert_eq!(
            prompt.lines().nth(1),
            Some("git merge --ff-only refs/wefton/repair/task_1")
        );
        assert!(prompt.ends_with("Session instructions\n\nContinue the task."));
        assert_eq!(prompt.matches("git merge --ff-only").count(), 1);
        assert!(prompt.contains("merge refs/wefton/repair/task_1 or rebase onto it"));
        assert_eq!(
            message_text(&store, "p1", "reviewer", &["m1".into()]).unwrap(),
            "Continue the task."
        );
    }

    #[test]
    fn a_new_conversation_gives_another_role_the_brief_without_the_workers_orders() {
        let store = FakeStore::default();
        message(&store, "m1", "TASK_REPORT t1: COMPLETE");
        store
            .update("messages", "m1", None, &mut |row| {
                row.fields.insert("task_id".into(), s("t1"));
                row.fields.insert("type".into(), s("TASK_REPORT"));
                Ok(Some(row.clone()))
            })
            .unwrap();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "t1".into(),
                    fields: [
                        ("projectId".into(), s("p1")),
                        ("brief".into(), s("GOAL: keep the width")),
                    ]
                    .into(),
                },
            )
            .unwrap();
        let text = message_prompt(&store, "p1", "lead", &["m1".into()], &[], Some("m1"), None)
            .unwrap()
            .render(std::convert::identity);
        assert!(text.contains("GOAL: keep the width"), "{text}");
        assert!(!text.contains("before you change anything"), "{text}");
    }

    #[test]
    fn brief_carries_the_premise_rule() {
        // A task assignment carries the brief plus the
        // check-today-first rule, in English only.
        let store = FakeStore::default();
        let fields = [
            ("project_id".into(), s("p1")),
            ("type".into(), s("TASK_ASSIGN")),
            ("task_id".into(), s("t1")),
            (
                "body".into(),
                V::Object([("text".into(), s("do the thing"))].into()),
            ),
        ]
        .into();
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: "m1".into(),
                    fields,
                },
            )
            .unwrap();
        let brief = "goal: fix it";
        let task_fields = [
            ("projectId".into(), s("p1")),
            ("description".into(), s(brief)),
        ]
        .into();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "t1".into(),
                    fields: task_fields,
                },
            )
            .unwrap();
        let text = message_text(&store, "p1", "a1", &["m1".into()]).unwrap();
        assert!(text.contains("Brief of task t1"), "{text}");
        assert!(
            text.contains("if such a today-claim is not so, change nothing and report BLOCKED"),
            "{text}"
        );
        assert!(
            text.contains("are the order and its reason, not facts to verify"),
            "{text}"
        );
        assert!(
            text.contains(
                "If nothing had to change, say exactly 'Nothing to commit' on a line of its own and give the answer."
            ),
            "{text}"
        );
        assert!(
            !text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{text}"
        );
    }

    #[test]
    fn non_worker_assign_omits_nothing_to_commit_line() {
        let store = FakeStore::default();
        let fields = [
            ("project_id".into(), s("p1")),
            ("type".into(), s("TASK_ASSIGN")),
            ("task_id".into(), s("t1")),
            (
                "body".into(),
                V::Object([("text".into(), s("dispatch this"))].into()),
            ),
        ]
        .into();
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: "m1".into(),
                    fields,
                },
            )
            .unwrap();
        let task_fields = [
            ("projectId".into(), s("p1")),
            ("description".into(), s("goal: route it")),
        ]
        .into();
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "t1".into(),
                    fields: task_fields,
                },
            )
            .unwrap();
        for role in ["dispatcher", "leader", "reviewer", "researcher"] {
            let text = message_prompt(&store, "p1", "a1", &["m1".into()], &[], None, Some(role))
                .unwrap()
                .render(std::convert::identity);
            assert!(
                !text.contains(NOTHING_TO_COMMIT_LINE),
                "{role} should not get nothing-to-commit line: {text}"
            );
        }
        let worker = message_prompt(
            &store,
            "p1",
            "a1",
            &["m1".into()],
            &[],
            None,
            Some("worker"),
        )
        .unwrap()
        .render(std::convert::identity);
        assert!(worker.contains(NOTHING_TO_COMMIT_LINE), "{worker}");
    }

    fn worded(store: &FakeStore, id: &str, to: &str, text: &str) {
        let fields = [
            ("project_id".into(), s("p1")),
            ("task_id".into(), s("t1")),
            ("from".into(), s("lead")),
            ("to".into(), s(to)),
            ("body".into(), V::Object([("text".into(), s(text))].into())),
        ]
        .into();
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }

    #[test]
    fn carried_words_frame_the_prompt() {
        let store = FakeStore::default();
        worded(&store, "w1", "a1", "first word");
        worded(&store, "w2", "a1", "second word");
        let fields = [
            ("project_id".into(), s("p1")),
            ("task_id".into(), s("t1")),
            ("to".into(), s("a1")),
            ("carriedWordIds".into(), V::Array(vec![s("w1"), s("w2")])),
            (
                "carriedWordsMore".into(),
                V::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
            ),
            (
                "body".into(),
                V::Object(
                    [
                        ("kind".into(), s("rework_request")),
                        ("text".into(), s("do the thing")),
                    ]
                    .into(),
                ),
            ),
        ]
        .into();
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: "m1".into(),
                    fields,
                },
            )
            .unwrap();
        let text = message_text(&store, "p1", "a1", &["m1".into()]).unwrap();
        assert!(text.starts_with("The leader's words"), "{text}");
        assert!(text.contains("first word"), "{text}");
        assert!(text.contains("second word"), "{text}");
        assert!(
            text.contains("2 more words of the leader come with the next request"),
            "{text}"
        );
        assert!(text.ends_with("do the thing"), "{text}");
    }

    #[test]
    fn carried_words_without_own_text_still_show() {
        let store = FakeStore::default();
        worded(&store, "w1", "a1", "only word");
        let fields = [
            ("project_id".into(), s("p1")),
            ("task_id".into(), s("t1")),
            ("type".into(), s("TASK_ASSIGN")),
            ("to".into(), s("a1")),
            ("carriedWordIds".into(), V::Array(vec![s("w1")])),
        ]
        .into();
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: "m1".into(),
                    fields,
                },
            )
            .unwrap();
        let text = message_text(&store, "p1", "a1", &["m1".into()]).unwrap();
        assert!(text.contains("only word"), "{text}");
    }

    #[test]
    fn routing_follows_the_unchanged_message() {
        let store = FakeStore::default();
        let original = "goal: e\u{301}\r\nacceptance: test\r\nconstraints: local  ";
        message(&store, "m1", original);
        store
            .update("messages", "m1", Some(1), &mut |row| {
                let Some(V::Object(body)) = row.fields.get_mut("body") else {
                    panic!()
                };
                body.insert("routing".into(), s("Slice a"));
                Ok(Some(row.clone()))
            })
            .unwrap();
        assert_eq!(
            message_text(&store, "p1", "a1", &["m1".into()]).unwrap(),
            format!("{original}\n\nRouting\nSlice a")
        );
    }

    #[test]
    fn cut_off_lead_is_english_only_and_comes_first() {
        assert!(
            !CUT_OFF_TEXT.bytes().any(|b| !b.is_ascii()),
            "said to the agent, in English only"
        );
        // Pinned word for word: the program's tests key off it.
        assert_eq!(
            CUT_OFF_TEXT,
            "The earlier turn was cut off. Look at this conversation first for what was already done. If it does not show it, find out before you do anything that reaches outside the worktree (a message, a request, a payment)."
        );
        // A message marked after an unfinished turn starts with the lead;
        // an unmarked one is untouched.
        let store = FakeStore::default();
        message(&store, "m1", "do the thing");
        assert_eq!(
            message_text(&store, "p1", "a1", &["m1".into()]).unwrap(),
            "do the thing"
        );
        store
            .update("messages", "m1", Some(1), &mut |row| {
                row.fields.insert(CUT_OFF.into(), V::Bool(true));
                Ok(Some(row.clone()))
            })
            .unwrap();
        assert_eq!(
            message_text(&store, "p1", "a1", &["m1".into()]).unwrap(),
            format!("{CUT_OFF_TEXT}\n\ndo the thing")
        );
        // Two marked messages in one prompt say the lead once, not twice.
        message(&store, "m2", "and the other");
        store
            .update("messages", "m2", Some(1), &mut |row| {
                row.fields.insert(CUT_OFF.into(), V::Bool(true));
                Ok(Some(row.clone()))
            })
            .unwrap();
        assert_eq!(
            message_text(&store, "p1", "a1", &["m1".into(), "m2".into()]).unwrap(),
            format!("{CUT_OFF_TEXT}\n\ndo the thing\n\nand the other")
        );
    }

    #[test]
    fn assembles_persisted_order_and_refuses_missing_message() {
        let store = FakeStore::default();
        let context = validate(super::super::tests::input()).unwrap();
        store
            .insert(
                COLLECTION,
                &InsertRecord {
                    id: key("p1", "s1", "t1"),
                    fields: fields(&context),
                },
            )
            .unwrap();
        message(&store, "m2", "second");
        assert_eq!(
            assemble_prompt(&store, "p1", "s1", "a1", "runtime.r")
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        );
        message(&store, "m1", "first");
        assert_eq!(
            assemble_prompt(&store, "p1", "s1", "a1", "runtime.r").unwrap(),
            "first\n\nsecond"
        );
        assert_eq!(message_text(&store, "p1", "a1", &[]).unwrap(), "");
    }
}
