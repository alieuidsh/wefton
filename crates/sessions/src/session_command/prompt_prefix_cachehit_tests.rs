//! The test looks at what really goes out.
//!
//! Every production vendor transport runs real host turns against a
//! scripted vendor program that speaks the vendor's own wire protocol
//! (the Codex app-server JSON-RPC, `muse exec` event frames, the ACP
//! session protocol, pi event records, agy JSON answers, grok streaming
//! JSON). The rig records at the process border: the argv, the stdin
//! bytes, the instruction files, and the session calls each vendor
//! program really received. Prompts are compared by bytes: the hash
//! and length of the front part (everything through the pack section,
//! before any task context and the brief) plus the first differing
//! place in words. The golden data holds hashes, lengths, and words
//! only: no machine path, no time, and a changed brief breaks nothing.

/// Words for what stands at `offset` in a received prompt.
fn cause_words(text: &str, offset: usize) -> String {
    let separator = "\n\n---\n\n";
    let mut rest = text;
    let mut base = 0usize;
    // Skip the optional L2 block, L1 block or pointer line: each ends
    // at the first separator, and the pack head always follows.
    for _ in 0..2 {
        if rest.starts_with("Context pack (role:") {
            break;
        }
        let Some(end) = rest.find(separator) else {
            break;
        };
        let head = &rest[..end];
        let name = if head.starts_with("## ") {
            "the L2 block"
        } else if head.starts_with("Role profile:") {
            "the L1 block"
        } else {
            "the L1 pointer line"
        };
        if offset < base + end {
            return name.into();
        }
        base += end + separator.len();
        rest = &rest[end + separator.len()..];
    }
    if !rest.starts_with("Context pack (role:") {
        return "the brief".into();
    }
    let pack_end = rest.find(separator).unwrap_or(rest.len());
    if offset < base + pack_end {
        let line_start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
        let mut scan = line_start;
        loop {
            let line_end = text[scan..].find('\n').map_or(text.len(), |at| scan + at);
            let line = &text[scan..line_end];
            if !line.starts_with(' ') && !line.starts_with('\t') && !line.is_empty() {
                if line.starts_with("Context pack (role:") || !line.contains(": ") {
                    return "the pack head".into();
                }
                let name = line.split_once(": ").map_or(line, |(name, _)| name);
                return format!("the pack field `{name}`");
            }
            if scan == 0 {
                return "the pack head".into();
            }
            scan = text[..scan - 1].rfind('\n').map_or(0, |at| at + 1);
            if scan < base {
                return "the pack head".into();
            }
        }
    }
    let tail = &rest[pack_end..];
    let sections = tail.split(separator).count();
    if sections <= 2 {
        "the brief".into()
    } else {
        "the retry and task context".into()
    }
}

/// First differing byte of two received prompts and, in words, what changed.
fn first_diff_words(a: &str, b: &str) -> (usize, String) {
    let (a_bytes, b_bytes) = (a.as_bytes(), b.as_bytes());
    let mut at = 0;
    while at < a_bytes.len() && at < b_bytes.len() && a_bytes[at] == b_bytes[at] {
        at += 1;
    }
    if at == a_bytes.len() && at == b_bytes.len() {
        return (at, "nowhere: the prompts are identical".into());
    }
    let text = if at < a_bytes.len() { a } else { b };
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    (at, cause_words(text, at))
}

/// The front part of a received prompt: everything through the pack
/// section. Task context and the brief stand behind it, so neither can
/// break a front comparison. Only the Linux rig reads fronts.
#[cfg(target_os = "linux")]
fn front_of(prompt: &str) -> &str {
    let separator = "\n\n---\n\n";
    let pack_start = prompt
        .find("Context pack (role:")
        .expect("a received prompt carries the pack");
    let rest = &prompt[pack_start..];
    match rest.find(separator) {
        Some(end) => &prompt[..pack_start + end],
        None => prompt,
    }
}

fn short_hash(bytes: &[u8]) -> String {
    wefton_foundation::sha256_hex(bytes)[..16].to_owned()
}

/// A front with the shape the scenario runs record: pointer line, pack
/// head, stable seat fields, and one field per planted fault below.
fn sample_front() -> String {
    [
        "Role L1 active (worker); fetch full role details on demand (L2, <=8 KiB/page) with: wefton context show --role worker",
        "",
        "---",
        "",
        "Context pack (role: worker)",
        "rights.fs: read",
        "rights.workspace: work",
        "sources: network off",
        "started_at: 12:30:45",
        "open_tasks: 17",
        "seats: a0001,a0002",
    ]
    .join("\n")
}

#[test]
fn cachehit_planted_clock_in_front_turns_red() {
    let before = sample_front();
    let after = before.replacen("12:30:45", "12:30:46", 1);
    assert_eq!(before.len(), after.len());
    assert_ne!(short_hash(before.as_bytes()), short_hash(after.as_bytes()));
    let (_, words) = first_diff_words(&before, &after);
    assert_eq!(words, "the pack field `started_at`");
}

#[test]
fn cachehit_planted_counter_in_front_turns_red() {
    let before = sample_front();
    let after = before.replacen("open_tasks: 17", "open_tasks: 18", 1);
    assert_eq!(before.len(), after.len());
    assert_ne!(short_hash(before.as_bytes()), short_hash(after.as_bytes()));
    let (_, words) = first_diff_words(&before, &after);
    assert_eq!(words, "the pack field `open_tasks`");
}

#[test]
fn cachehit_planted_unordered_list_in_front_turns_red() {
    let before = sample_front();
    let after = before.replacen("a0001,a0002", "a0002,a0001", 1);
    assert_eq!(before.len(), after.len());
    assert_ne!(short_hash(before.as_bytes()), short_hash(after.as_bytes()));
    let (_, words) = first_diff_words(&before, &after);
    assert_eq!(words, "the pack field `seats`");
}

/// The scenario rig runs on Linux only: the vendors' wire shapes are
/// the Linux ones (pi and agy carry Linux-only paths in argv), and the
/// golden pins Linux bytes.
#[cfg(target_os = "linux")]
mod rig {
    use std::collections::{BTreeMap, VecDeque};
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex};
    use wefton_contracts::platform_records::PlatformScope;
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest,
        TreeCloseResult, TreeCloseStatus, TreeLivenessRequest, TreeLivenessResult,
    };
    use wefton_execution_ports::process::{
        ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest, SpawnOutcome,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    /// One vendor program the rig scripts, per production routing on
    /// Linux (grok speaks ACP there; its one-shot shape is the
    /// Windows path and is not run here).
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(super) enum VendorKind {
        Codex,
        Muse,
        Grok,
        Copilot,
        Pi,
        Agy,
    }

    impl VendorKind {
        pub(super) fn runtime_id(self) -> &'static str {
            match self {
                VendorKind::Codex => "openai.codex",
                VendorKind::Muse => "meta.muse",
                VendorKind::Grok => "xai.grok",
                VendorKind::Copilot => "github.copilot",
                VendorKind::Pi => "pi.pi",
                VendorKind::Agy => "google.agy",
            }
        }

        pub(super) fn rpc(self) -> bool {
            matches!(
                self,
                VendorKind::Codex | VendorKind::Grok | VendorKind::Copilot
            )
        }

        /// The agent name the scripted program answers with.
        fn agent_name(self) -> &'static str {
            match self {
                VendorKind::Codex => "cachehit-codex",
                VendorKind::Muse => "cachehit-muse",
                VendorKind::Grok => "grok-acp",
                VendorKind::Copilot => "copilot-acp",
                VendorKind::Pi => "cachehit-pi",
                VendorKind::Agy => "cachehit-agy",
            }
        }
    }

    #[derive(Clone)]
    pub(super) struct Spawned {
        pub(super) command: String,
        pub(super) argv: Vec<String>,
        pub(super) cwd: PathBuf,
        pub(super) env_names: Vec<String>,
    }

    /// Everything the vendor programs of one run really received.
    #[derive(Default)]
    pub(super) struct BorderLog {
        pub(super) spawns: Vec<Spawned>,
        pub(super) stdins: Vec<Vec<u8>>,
        pub(super) prompts: Vec<String>,
        pub(super) calls: Vec<String>,
        pub(super) files: Vec<(String, Vec<u8>)>,
        pub(super) staged: BTreeMap<String, Vec<u8>>,
    }

    pub(super) type SharedLog = Arc<Mutex<BorderLog>>;

    /// Which RPC children still run, by tree id. One-shot children
    /// exit at once; an RPC child runs until its stdin closes.
    type SharedLive = Arc<Mutex<std::collections::HashMap<String, bool>>>;

    fn fake_tree() -> ProcessTreeIdentity {
        ProcessTreeIdentity {
            interface_revision: "cachehit".into(),
            schema_version: 1,
            request_id: "cachehit-spawn".into(),
            scope: PlatformScope {
                os: "linux".into(),
                user_identity: "cachehit".into(),
                data_dir_identity: "cachehit".into(),
                project_id: Some("p1".into()),
            },
            reason_code: "cachehit".into(),
            tree_id: "cachehit-tree".into(),
            work_identity_ref: "cachehit".into(),
            owner_epoch: 1,
            boot_identity: "cachehit".into(),
            // No process is ever started: the id only fills the shape.
            root_pid: u32::MAX,
            root_start_identity: "cachehit".into(),
            supervision_ref: "cachehit".into(),
            supervision_mechanism: SupervisionMechanism::ProcessGroup,
            assignment_status: AssignmentStatus::NotApplicable,
            mechanism_evidence_ref: "cachehit".into(),
            lifecycle_claim_ref: "cachehit".into(),
            backend_invocation_id: "cachehit".into(),
            launch_version_ref: "cachehit".into(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        }
    }

    fn port_error(reason: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Unsupported,
            message: "cachehit border port cannot do that".into(),
            details: [("reason".into(), JsonValue::String(reason.into()))].into(),
        }
    }

    /// The canned reply. Turns that work a task get a well-formed task
    /// report for the task id their own prompt names, like the
    /// rehearsal vendor; anything else gets the plain answer.
    fn reply_for(prompt: &str) -> String {
        let mut task = None;
        for (at, _) in prompt.match_indices("task_") {
            let rest = &prompt[at + 5..];
            let id: String = rest.chars().take(32).collect();
            if id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()) {
                task = Some(format!("task_{id}"));
                break;
            }
        }
        match task {
            Some(task) => format!(
                "cachehit-answer\nTASK_REPORT {task}: COMPLETE cachehit done tip={}",
                "f".repeat(40)
            ),
            None => "cachehit-answer".to_owned(),
        }
    }

    /// One scripted RPC vendor child: answers each JSON-RPC request the
    /// way the real_iso scripted vendors do, records every session call
    /// and prompt, and mints deterministic session ids. The first mint
    /// is the id the launch record already holds, so the store and the
    /// vendor agree the way a production launch leaves them.
    struct RpcVendor {
        kind: VendorKind,
        first_id: String,
        minted: Mutex<u64>,
        session: Mutex<String>,
        log: SharedLog,
    }

    impl RpcVendor {
        fn mint(&self) -> String {
            let mut minted = self.minted.lock().expect("vendor mint");
            *minted += 1;
            if *minted == 1 {
                self.first_id.clone()
            } else {
                format!("{}-{}", self.first_id, minted)
            }
        }

        fn record_call(&self, method: &str) {
            self.log
                .lock()
                .expect("border log")
                .calls
                .push(method.to_owned());
        }

        fn record_prompt(&self, prompt: String) {
            self.log.lock().expect("border log").prompts.push(prompt);
        }

        fn send_value(out: &mut Vec<u8>, value: &serde_json::Value) {
            out.extend_from_slice(serde_json::to_string(value).unwrap().as_bytes());
            out.push(b'\n');
        }

        fn respond(&self, line: &str, out: &mut Vec<u8>) -> std::io::Result<()> {
            let bad = |what: &str| {
                std::io::Error::other(format!("cachehit vendor got bad input: {what}"))
            };
            let request: serde_json::Value = serde_json::from_str(line).map_err(|_| bad(line))?;
            let method = request
                .get("method")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let id = request.get("id").cloned();
            if !method.is_empty() {
                self.record_call(method);
            }
            // A notification (no id) is recorded and never answered.
            let Some(id) = id else { return Ok(()) };
            let fail = |code: i64| {
                serde_json::json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": code, "message": "cachehit vendor: no such method"}})
            };
            match (self.kind, method) {
                (VendorKind::Codex, "initialize") => Self::send_value(
                    out,
                    &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {
                        "codexHome": "/fixture", "platformFamily": "unix",
                        "platformOs": "linux", "userAgent": "cachehit-vendor"}}),
                ),
                (VendorKind::Codex, "account/read") => Self::send_value(
                    out,
                    &serde_json::json!({"jsonrpc": "2.0", "id": id,
                        "result": {"account": {"type": "chatgpt"}}}),
                ),
                (VendorKind::Codex, "thread/start") => {
                    let thread = self.mint();
                    *self.session.lock().expect("vendor session") = thread.clone();
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id,
                            "result": {"thread": {"id": thread}}}),
                    );
                }
                (VendorKind::Codex, "thread/resume") => {
                    let thread = request
                        .get("params")
                        .and_then(|params| params.get("threadId"))
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| bad(line))?;
                    *self.session.lock().expect("vendor session") = thread.to_owned();
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id,
                            "result": {"thread": {"id": thread}}}),
                    );
                }
                (VendorKind::Codex, "turn/start") => {
                    let input = request
                        .get("params")
                        .and_then(|params| params.get("input"))
                        .and_then(serde_json::Value::as_array)
                        .ok_or_else(|| bad(line))?;
                    let prompt = input
                        .iter()
                        .filter_map(|part| part.get("text")?.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.record_prompt(prompt.clone());
                    self.read_instructions();
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id,
                            "result": {"turn": {"id": "runtime-turn"}}}),
                    );
                    let thread = self.session.lock().expect("vendor session").clone();
                    let reply = reply_for(&prompt);
                    Self::send_value(
                        out,
                        &serde_json::json!({"method": "turn/started", "params": {
                            "threadId": thread,
                            "turn": {"id": "runtime-turn", "status": "inProgress",
                                     "items": []}}}),
                    );
                    let item = serde_json::json!(
                        {"type": "agentMessage", "id": "answer", "text": reply});
                    for (name, mut body) in [
                        (
                            "item/agentMessage/delta",
                            serde_json::json!(
                            {"turnId": "runtime-turn", "itemId": "answer", "delta": reply}),
                        ),
                        (
                            "item/completed",
                            serde_json::json!(
                            {"turnId": "runtime-turn", "item": item}),
                        ),
                        (
                            "turn/completed",
                            serde_json::json!(
                            {"turn": {"id": "runtime-turn", "status": "completed",
                                      "items": [item]}}),
                        ),
                    ] {
                        body["threadId"] = serde_json::Value::String(thread.clone());
                        Self::send_value(out, &serde_json::json!({"method": name, "params": body}));
                    }
                }
                (_, "initialize") => Self::send_value(
                    out,
                    &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {
                        "protocolVersion": 1,
                        "agentInfo": {"name": self.kind.agent_name(), "version": "1.0.0"},
                        "agentCapabilities": {"loadSession": true}}}),
                ),
                (_, "session/new") => {
                    let session = self.mint();
                    *self.session.lock().expect("vendor session") = session.clone();
                    // The scripted program advertises the run's models
                    // next to two bystanders, like a vendor that
                    // supports them.
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {
                            "sessionId": session, "models": {
                                "availableModels": [
                                    {"modelId": "m-a"}, {"modelId": "m-b"},
                                    {"modelId": "cachehit-model"},
                                    {"modelId": "cachehit-other"}],
                                "currentModelId": "m-b"}}}),
                    );
                }
                (_, "session/load") => {
                    let session = request
                        .get("params")
                        .and_then(|params| params.get("sessionId"))
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| bad(line))?;
                    *self.session.lock().expect("vendor session") = session.to_owned();
                    // The resumed session still offers its models.
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {
                            "models": {
                                "availableModels": [
                                    {"modelId": "m-a"}, {"modelId": "m-b"},
                                    {"modelId": "cachehit-model"},
                                    {"modelId": "cachehit-other"}],
                                "currentModelId": "m-b"}}}),
                    );
                }
                (_, "session/set_config_option") => {
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                    );
                }
                (_, "session/prompt") => {
                    let parts = request
                        .get("params")
                        .and_then(|params| params.get("prompt"))
                        .and_then(serde_json::Value::as_array)
                        .ok_or_else(|| bad(line))?;
                    let prompt = parts
                        .iter()
                        .filter_map(|part| part.get("text")?.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.record_prompt(prompt.clone());
                    let session = self.session.lock().expect("vendor session").clone();
                    let reply = reply_for(&prompt);
                    Self::send_value(
                        out,
                        &serde_json::json!({"method": "session/update", "params": {
                            "sessionId": session, "update": {
                                "sessionUpdate": "agent_message_chunk",
                                "content": {"type": "text", "text": reply}}}}),
                    );
                    Self::send_value(
                        out,
                        &serde_json::json!({"jsonrpc": "2.0", "id": id,
                            "result": {"stopReason": "end_turn"}}),
                    );
                }
                _ => Self::send_value(out, &fail(-32601)),
            }
            Ok(())
        }

        /// What the staged instruction file held when the vendor read
        /// it: the bytes the production staging wrote, which the
        /// log kept beside the file on disk.
        fn read_instructions(&self) {
            let mut log = self.log.lock().expect("border log");
            let bytes = log
                .staged
                .get("AGENTS.md")
                .cloned()
                .unwrap_or_else(|| b"UNREADABLE: the staging never ran".to_vec());
            log.files.push(("AGENTS.md".into(), bytes));
        }
    }

    /// The in-memory pipes of one RPC child. Writes are answered
    /// synchronously, so a read only blocks for the next request; the
    /// wait is bounded so a vendor bug fails the turn instead of
    /// hanging the suite.
    struct RpcPipes {
        vendor: RpcVendor,
        state: Mutex<RpcPipeState>,
        wake: Condvar,
    }

    struct RpcPipeState {
        inbox: Vec<u8>,
        outbox: VecDeque<u8>,
        stdin_closed: bool,
    }

    struct RpcStdin {
        pipes: Arc<RpcPipes>,
        spawn: usize,
        live: SharedLive,
        tree_id: String,
    }

    impl Write for RpcStdin {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let lines = {
                let mut state = self.pipes.state.lock().expect("rpc pipes");
                state.inbox.extend_from_slice(bytes);
                let mut lines = Vec::new();
                while let Some(end) = state.inbox.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = state.inbox.drain(..=end).collect();
                    lines.push(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned());
                }
                lines
            };
            {
                let log = self.pipes.vendor.log.clone();
                let mut log = log.lock().expect("border log");
                log.stdins[self.spawn].extend_from_slice(bytes);
            }
            let mut out = Vec::new();
            for line in &lines {
                if line.trim().is_empty() {
                    continue;
                }
                self.pipes.vendor.respond(line, &mut out)?;
            }
            {
                let mut state = self.pipes.state.lock().expect("rpc pipes");
                state.outbox.extend(out);
                self.pipes.wake.notify_all();
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Drop for RpcStdin {
        fn drop(&mut self) {
            let mut state = self.pipes.state.lock().expect("rpc pipes");
            state.stdin_closed = true;
            self.pipes.wake.notify_all();
            self.live
                .lock()
                .expect("rpc liveness")
                .insert(self.tree_id.clone(), true);
        }
    }

    struct RpcStdout {
        pipes: Arc<RpcPipes>,
    }

    impl Read for RpcStdout {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut state = self.pipes.state.lock().expect("rpc pipes");
            while state.outbox.is_empty() && !state.stdin_closed {
                let (guard, waited) = self
                    .pipes
                    .wake
                    .wait_timeout(state, std::time::Duration::from_secs(30))
                    .expect("rpc pipes");
                state = guard;
                if waited.timed_out() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "cachehit vendor answered nothing within 30s",
                    ));
                }
            }
            let take = buf.len().min(state.outbox.len());
            for slot in &mut buf[..take] {
                *slot = state.outbox.pop_front().unwrap_or_default();
            }
            Ok(take)
        }
    }

    /// The stdin of a one-shot child: records every byte; the whole
    /// stdin of a stdin-prompt vendor is that turn's prompt. For muse
    /// the port also materializes the prompt file the argv names from
    /// the stdin it received, and records what the file holds.
    struct CannedStdin {
        log: SharedLog,
        spawn: usize,
        prompt_on_drop: bool,
        prompt_file: Option<PathBuf>,
    }

    impl Write for CannedStdin {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let mut log = self.log.lock().expect("border log");
            log.stdins[self.spawn].extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Drop for CannedStdin {
        fn drop(&mut self) {
            if !self.prompt_on_drop {
                return;
            }
            let prompt = {
                let log = self.log.lock().expect("border log");
                log.stdins
                    .get(self.spawn)
                    .map(|stdin| String::from_utf8_lossy(stdin).into_owned())
            };
            if let Some(prompt) = prompt {
                if let Some(path) = &self.prompt_file {
                    let _ = wefton_testkit::exec_fixture::write_atomic(path, prompt.as_bytes());
                    self.log
                        .lock()
                        .expect("border log")
                        .files
                        .push(("prompt-file".into(), prompt.as_bytes().to_vec()));
                }
                self.log.lock().expect("border log").prompts.push(prompt);
            }
        }
    }

    /// The process border: records every spawn, serves the scripted
    /// vendor program, and starts no process of its own.
    pub(super) struct BorderPort {
        kind: VendorKind,
        first_id: String,
        log: SharedLog,
        live: SharedLive,
    }

    impl BorderPort {
        pub(super) fn new(kind: VendorKind, first_id: &str, log: SharedLog) -> Self {
            Self {
                kind,
                first_id: first_id.into(),
                log,
                live: Arc::new(Mutex::new(std::collections::HashMap::new())),
            }
        }

        /// The canned stdout of a one-shot child. It is static: the
        /// prompt only arrives on stdin after the spawn.
        fn canned_stdout(kind: VendorKind) -> Vec<u8> {
            let reply = "cachehit-answer".to_owned();
            let text = match kind {
                VendorKind::Muse => {
                    let delta = serde_json::json!(
                        {"payload": {"kind": "run_output_delta", "text": reply}});
                    let terminal = serde_json::json!(
                        {"payload": {"kind": "run_terminal", "text": reply,
                                    "terminal": "completed"}});
                    format!("{delta}\n{terminal}\n")
                }
                VendorKind::Agy => {
                    format!(
                        "{}\n",
                        serde_json::json!({"status": "SUCCESS", "response": reply})
                    )
                }
                VendorKind::Pi => {
                    let end = serde_json::json!({"type": "message_end", "message": {
                        "role": "assistant",
                        "content": [{"type": "text", "text": reply}]}});
                    format!("{end}\n{{\"type\":\"agent_settled\"}}\n")
                }
                _ => unreachable!("rpc vendors answer dynamically"),
            };
            text.into_bytes()
        }
    }

    impl ProcessPort for BorderPort {
        fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
            self.spawn_owned(request).into_result()
        }

        fn spawn_owned(&self, request: &ProcessSpawnRequest) -> SpawnOutcome {
            let spawn = {
                let mut log = self.log.lock().expect("border log");
                let spawn = log.spawns.len();
                let mut env_names: Vec<String> = request.environment.keys().cloned().collect();
                env_names.sort();
                log.calls.push(format!("spawn {}", request.command));
                log.spawns.push(Spawned {
                    command: request.command.clone(),
                    argv: request.argv.clone(),
                    cwd: request.cwd.clone(),
                    env_names,
                });
                log.stdins.push(Vec::new());
                spawn
            };
            if self.kind.rpc() {
                let pipes = Arc::new(RpcPipes {
                    vendor: RpcVendor {
                        kind: self.kind,
                        first_id: self.first_id.clone(),
                        minted: Mutex::new(0),
                        session: Mutex::new(String::new()),
                        log: self.log.clone(),
                    },
                    state: Mutex::new(RpcPipeState {
                        inbox: Vec::new(),
                        outbox: VecDeque::new(),
                        stdin_closed: false,
                    }),
                    wake: Condvar::new(),
                });
                let tree_id = format!("cachehit-rpc-{spawn}");
                let mut tree = fake_tree();
                tree.tree_id = tree_id.clone();
                tree.request_id = tree_id.clone();
                self.live
                    .lock()
                    .expect("rpc liveness")
                    .insert(tree_id.clone(), false);
                return SpawnOutcome::Started(ChildHandle {
                    tree,
                    stdin: Box::new(RpcStdin {
                        pipes: pipes.clone(),
                        spawn,
                        live: self.live.clone(),
                        tree_id,
                    }),
                    stdout: Box::new(RpcStdout { pipes }),
                    stderr: Box::new(std::io::Cursor::new(Vec::new())),
                });
            }
            // A one-shot child: on Linux the prompt rides stdin and,
            // for muse, the prompt file the argv names. The canned
            // answer is static; the prompt is extracted when stdin
            // closes.
            let prompt_file = if self.kind == VendorKind::Muse {
                request
                    .argv
                    .windows(2)
                    .find(|pair| pair[0] == "--prompt-file")
                    .map(|pair| PathBuf::from(&pair[1]))
            } else {
                None
            };
            SpawnOutcome::Started(ChildHandle {
                tree: fake_tree(),
                stdin: Box::new(CannedStdin {
                    log: self.log.clone(),
                    spawn,
                    prompt_on_drop: true,
                    prompt_file,
                }),
                stdout: Box::new(std::io::Cursor::new(Self::canned_stdout(self.kind))),
                stderr: Box::new(std::io::Cursor::new(Vec::new())),
            })
        }

        fn wait_exit(
            &self,
            tree: &ProcessTreeIdentity,
            _deadline: &wefton_contracts::platform_records::PlatformDeadline,
        ) -> Result<Option<ChildExit>, WeftonError> {
            let running = self
                .live
                .lock()
                .expect("rpc liveness")
                .get(&tree.tree_id)
                .is_some_and(|closed| !closed);
            if running {
                return Ok(None);
            }
            Ok(Some(ChildExit {
                exit_code: Some(0),
                signal: None,
            }))
        }

        fn spawn_detached(
            &self,
            _request: &ProcessSpawnRequest,
        ) -> Result<ProcessTreeIdentity, WeftonError> {
            Err(port_error("spawn_detached"))
        }

        fn close_tree(&self, request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
            Ok(TreeCloseResult {
                interface_revision: request.interface_revision.clone(),
                schema_version: request.schema_version,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                reason_code: request.reason_code.clone(),
                status: TreeCloseStatus::VerifiedDead,
                tree_id: request.tree.tree_id.clone(),
                verified_scopes: vec![],
                unconfirmed_scopes: vec![],
                exit_code: None,
                signal: None,
                pending_operation_id: None,
            })
        }

        fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
            Ok(false)
        }

        fn check_fresh_identity(
            &self,
            _request: &TreeLivenessRequest,
        ) -> Result<TreeLivenessResult, WeftonError> {
            Err(port_error("check_fresh_identity"))
        }

        fn sample_activity(
            &self,
            _tree: &ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            Err(port_error("sample_activity"))
        }
    }

    /// Stages the native instruction file for real: the bytes the
    /// production staging wrote land in the turn workspace, and the
    /// log keeps a copy the scripted vendor reads back.
    struct RealStaging {
        dir: PathBuf,
        log: SharedLog,
    }

    struct RealGuard {
        path: PathBuf,
    }

    impl crate::session_command::l1_staging::HostL1InstructionStaging for RealStaging {
        fn stage(
            &self,
            request: &crate::session_command::l1_staging::L1StageRequest<'_>,
        ) -> Result<Box<dyn crate::session_command::l1_staging::L1StagingGuard>, WeftonError>
        {
            assert!(!request.l1_text.is_empty(), "staged L1 text is never empty");
            let path = self.dir.join(request.file_name);
            wefton_testkit::exec_fixture::write_atomic(&path, request.l1_text.as_bytes()).map_err(
                |error| WeftonError {
                    code: ErrorCode::IoError,
                    message: format!("cachehit staging cannot write: {error}"),
                    details: BTreeMap::new(),
                },
            )?;
            self.log.lock().expect("border log").staged.insert(
                request.file_name.to_owned(),
                request.l1_text.as_bytes().to_vec(),
            );
            Ok(Box::new(RealGuard { path }))
        }
    }

    impl crate::session_command::l1_staging::L1StagingGuard for RealGuard {
        fn path(&self) -> &std::path::Path {
            &self.path
        }

        fn finish(self: Box<Self>) -> Result<(), WeftonError> {
            // Left for the post-turn read-back; the workspace cleanup
            // removes it.
            Ok(())
        }
    }

    /// A retained backend that only answers the one question the
    /// stdin-prompt transports ask (`outer_bubblewrap_verified`): the
    /// rig has no sandbox, so the spawn the gate guards is recorded
    /// at the border instead. Nothing is ever launched through it.
    struct StubBackend;

    fn stub_unavailable() -> WeftonError {
        port_error("stub_backend")
    }

    impl wefton_execution_ports::isolation_backend::IsolationBackend for StubBackend {
        fn engine_command(
            &self,
            _argv: &[String],
            _timeout: std::time::Duration,
        ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
            Err(stub_unavailable())
        }

        fn probe(
            &self,
            _request: &wefton_contracts::platform_records::BackendProbeRequest,
        ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
            Err(stub_unavailable())
        }

        fn spawn(
            &self,
            _request: &wefton_contracts::platform_records::BackendSpawnRequest,
        ) -> wefton_contracts::platform_records::BackendLaunchResult {
            unreachable!("the stub backend never launches")
        }

        fn network_apply(
            &self,
            _request: &wefton_contracts::platform_records::NetworkApplyRequest,
        ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError>
        {
            Err(stub_unavailable())
        }

        fn exec_bounded(
            &self,
            _request: &wefton_contracts::platform_records::BoundedExecRequest,
        ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError>
        {
            Err(stub_unavailable())
        }
    }

    impl wefton_execution_ports::isolation_backend::RetainedBackend for StubBackend {
        fn stop(
            &self,
            _request: &wefton_contracts::platform_records::BackendSpawnRequest,
            _tree: &ProcessTreeIdentity,
        ) -> Result<(), WeftonError> {
            Ok(())
        }

        fn outer_bubblewrap_verified(
            &self,
            _started: &wefton_contracts::platform_records::StartedTree,
        ) -> bool {
            true
        }

        fn take_stdio(
            &self,
            _request: &wefton_contracts::platform_records::BackendSpawnRequest,
            _tree: &ProcessTreeIdentity,
            _stdio_refs: &[String],
        ) -> Result<ChildHandle, WeftonError> {
            Err(stub_unavailable())
        }

        fn close(
            &self,
            _request: &wefton_contracts::platform_records::BackendSpawnRequest,
            _tree: &ProcessTreeIdentity,
        ) -> Result<(), WeftonError> {
            Ok(())
        }
    }

    fn stub_scope() -> PlatformScope {
        PlatformScope {
            os: "linux".into(),
            user_identity: "cachehit".into(),
            data_dir_identity: "cachehit".into(),
            project_id: Some("p1".into()),
        }
    }

    fn stub_work() -> wefton_contracts::platform_tree_records::WorkIdentity {
        use wefton_contracts::platform_tree_records::WorkIdentity;
        WorkIdentity {
            interface_revision: "cachehit".into(),
            schema_version: 1,
            request_id: "cachehit".into(),
            scope: stub_scope(),
            reason_code: "cachehit".into(),
            project_id: "p1".into(),
            agent_id: "a1".into(),
            run_id: "run".into(),
            session_id: "s1".into(),
            turn_id: None,
            attempt_id: "cachehit".into(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "pi.pi".into(),
            mode: "one-shot".into(),
            context_identity_ref: "cachehit".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        }
    }

    fn stub_version() -> wefton_contracts::platform_policy_records::LaunchVersionIdentity {
        use wefton_contracts::platform_policy_records::{IntegrityEvidence, LaunchVersionIdentity};
        LaunchVersionIdentity {
            interface_revision: "cachehit".into(),
            schema_version: 1,
            request_id: "cachehit".into(),
            scope: stub_scope(),
            reason_code: "cachehit".into(),
            runtime_id: "pi.pi".into(),
            mode: "one-shot".into(),
            install_id: "cachehit".into(),
            selected_version: "0.0.0-cachehit".into(),
            artifact_identity: "cachehit".into(),
            canonical_executable_identity: "cachehit".into(),
            asset_identities: Vec::new(),
            verification_record_ref: "cachehit".into(),
            capability_record_ref: "cachehit".into(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "cachehit".into(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        }
    }

    /// The retained binding the stdin transports' acceptance check
    /// reads. Only the runtime id, the Linux scope, and the verified
    /// answer matter; the rest fills the shape.
    fn stub_binding(runtime_id: &str) -> wefton_execution_ports::transport::RetainedRuntimeBinding {
        use wefton_contracts::platform_policy_records::{
            EffectivePolicy, InstallationLease, LeasePurpose, NetworkMode, NetworkPolicy,
        };
        use wefton_contracts::platform_records::{
            BackendSpawnRequest, ClockEvidence, PlatformDeadline, SpawnControlAvailability,
            StartedTree,
        };
        use wefton_execution_ports::transport::RetainedRuntimeBinding;
        let request = BackendSpawnRequest {
            interface_revision: "cachehit".into(),
            schema_version: 1,
            request_id: "cachehit".into(),
            scope: stub_scope(),
            reason_code: "cachehit".into(),
            work: stub_work(),
            parent_tree: None,
            version: stub_version(),
            lease: InstallationLease {
                interface_revision: "cachehit".into(),
                schema_version: 1,
                request_id: "cachehit".into(),
                scope: stub_scope(),
                reason_code: "cachehit".into(),
                lease_id: "cachehit".into(),
                runtime_id: runtime_id.into(),
                install_id: "cachehit".into(),
                version_identity_ref: "cachehit".into(),
                purpose: LeasePurpose::RunUse,
                owner_identity: "cachehit".into(),
                owner_epoch: 1,
                fencing_revision: 1,
                expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
                operation_id: "cachehit".into(),
            },
            policy: EffectivePolicy {
                interface_revision: "cachehit".into(),
                schema_version: 1,
                request_id: "cachehit".into(),
                scope: stub_scope(),
                reason_code: "cachehit".into(),
                actor_ref: "cachehit".into(),
                authorization_revision: 1,
                policy_revision: 1,
                role: "worker".into(),
                work_access: "ro".into(),
                approved_root_identities: Vec::new(),
                reference_roots: Vec::new(),
                review_roots: Vec::new(),
                data_mounts: Vec::new(),
                git_metadata_roots: Vec::new(),
                git_metadata_authority: None,
                state_identity: "cachehit".into(),
                version_evidence: None,
                sign_in_store_access_ref: "cachehit".into(),
                install_identity: "cachehit".into(),
                env_name_allowlist: Vec::new(),
                secret_ref_names: Vec::new(),
                network: NetworkPolicy {
                    mode: NetworkMode::None,
                    domain_policy_ref: None,
                    native_cidr_policy_ref: None,
                },
                effective_limits: BTreeMap::new(),
                stop_intent_revision: 0,
            },
            profile_ref: "cachehit".into(),
            runtime_id: runtime_id.into(),
            mode: "one-shot".into(),
            argv_template_ref: "cachehit".into(),
            transient_input_ref: "cachehit".into(),
            deadline: PlatformDeadline {
                operation_id: "cachehit".into(),
                phase: "cachehit".into(),
                remaining_ms: 60_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: "cachehit".into(),
            account_login_ref: None,
            model: None,
            effort: None,
            session_id: None,
            compact: false,
        };
        let started = StartedTree {
            interface_revision: "cachehit".into(),
            schema_version: 1,
            request_id: "cachehit".into(),
            scope: stub_scope(),
            reason_code: "cachehit".into(),
            work: stub_work(),
            tree: fake_tree(),
            selected_version: stub_version(),
            effective_policy_revision: 1,
            stdio_refs: Vec::new(),
            spawn_control_ref: None,
            spawn_control_availability: SpawnControlAvailability::Unavailable,
            started_at: std::time::SystemTime::UNIX_EPOCH,
        };
        RetainedRuntimeBinding::new(Arc::new(StubBackend), request, started)
    }

    const MODEL: &str = "cachehit-model";
    const OTHER_MODEL: &str = "cachehit-other";
    const EFFORT: &str = "high";

    /// The production router puts an identity on every transport; the
    /// rig does the same and delegates everything else untouched, so
    /// each transport's own send path (including its acceptance
    /// gate) runs exactly as production runs it.
    struct Identified {
        runtime: &'static str,
        inner: Arc<dyn wefton_execution_ports::transport::TransportPort>,
    }

    impl wefton_execution_ports::transport::TransportPort for Identified {
        fn runtime_id(&self) -> Option<&str> {
            Some(self.runtime)
        }

        fn effort_switch(
            &self,
            new_effort: Option<&str>,
        ) -> wefton_execution_ports::transport::EffortSwitch {
            self.inner.effort_switch(new_effort)
        }

        fn preflight_runtime(&self) -> Result<(), WeftonError> {
            self.inner.preflight_runtime()
        }

        fn offers_compaction(&self, runtime_session_id: &str) -> bool {
            self.inner.offers_compaction(runtime_session_id)
        }

        fn compact_runtime(
            &self,
            runtime_session_id: &str,
            request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> wefton_execution_ports::transport::RuntimeCompaction {
            self.inner.compact_runtime(runtime_session_id, request)
        }

        fn open_runtime(
            &self,
            request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> Result<String, WeftonError> {
            self.inner.open_runtime(request)
        }

        fn send_turn(
            &self,
            request: &wefton_contracts::turn_contract::TurnRequest,
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
            self.inner.send_turn(request, on_event)
        }

        fn send_turn_with_acceptance(
            &self,
            request: &wefton_contracts::turn_contract::TurnRequest,
            on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
            on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
            self.inner
                .send_turn_with_acceptance(request, on_accept, on_event)
        }

        fn send_turn_observed(
            &self,
            request: &wefton_contracts::turn_contract::TurnRequest,
            accept: Option<wefton_execution_ports::transport::TurnAcceptCallback<'_>>,
            activity: &mut dyn FnMut(wefton_execution_ports::transport::TurnActivity),
            event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
        ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
            self.inner
                .send_turn_observed(request, accept, activity, event)
        }

        fn steer(
            &self,
            request: &wefton_contracts::steer::SteerRequest,
        ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
            self.inner.steer(request)
        }

        fn interrupt(
            &self,
            request: &wefton_contracts::turn_contract::CancellationRequest,
        ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
            self.inner.interrupt(request)
        }

        fn resume_runtime(
            &self,
            runtime_session_id: &str,
            request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        ) -> Result<String, WeftonError> {
            self.inner.resume_runtime(runtime_session_id, request)
        }

        fn drain(
            &self,
            request: &wefton_contracts::turn_contract::CloseRequest,
        ) -> wefton_contracts::turn_contract::CloseResult {
            self.inner.drain(request)
        }

        fn lock_loss_retry_observed_turn_over(&self) {
            self.inner.lock_loss_retry_observed_turn_over();
        }

        fn lock_loss_retry_thread_exited(&self) {
            self.inner.lock_loss_retry_thread_exited();
        }
    }

    fn identify(
        runtime: &'static str,
        inner: Arc<dyn wefton_execution_ports::transport::TransportPort>,
    ) -> Arc<dyn wefton_execution_ports::transport::TransportPort> {
        Arc::new(Identified { runtime, inner })
    }

    fn open_request(
        kind: VendorKind,
        agent: &str,
        session: &str,
        model: Option<wefton_contracts::wire_model::WireModelId>,
        effort: Option<String>,
        cwd: PathBuf,
        expires_at: std::time::Instant,
    ) -> wefton_execution_ports::transport::RuntimeOpenRequest {
        use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
        let runtime_id = kind.runtime_id();
        let mode = open_mode(kind);
        wefton_execution_ports::transport::RuntimeOpenRequest {
            retained_backend: None,
            prepared_windows_muse: None,
            scope: LaunchScope {
                project_id: "p1".into(),
                agent_id: agent.into(),
                session_id: session.into(),
                mode: RuntimeWriteAccess::Read,
            },
            runtime_id: runtime_id.into(),
            account_login_ref: None,
            mode: mode.into(),
            plugin_version: "v1".into(),
            model,
            effort,
            write_access: RuntimeWriteAccess::Read,
            cwd,
            deadline: wefton_contracts::turn_contract::TurnDeadline {
                expires_at,
                cleanup_budget: std::time::Duration::from_secs(5),
            },
            cancellation_ref: "cachehit-cancel".into(),
            session_id: None,
            compact: false,
        }
    }

    fn wire_model(runtime_id: &str, model: &str) -> wefton_contracts::wire_model::WireModelId {
        wefton_contracts::wire_model::WireModelId::resolve(runtime_id, &[], Some(model))
            .expect("a model id resolves")
    }

    /// One production one-shot transport: the runtime's own manifest
    /// record, a fixed model and effort like a real launch binds, and
    /// a deterministic session id. On Linux every stdin prompt runs
    /// behind the retained shape the acceptance check reads: muse
    /// with its prompt-file argv, pi and agy with theirs.
    fn oneshot_transport(
        kind: VendorKind,
        port: Arc<BorderPort>,
        model: &str,
        session_id: &str,
        cwd: PathBuf,
    ) -> Arc<dyn wefton_execution_ports::transport::TransportPort> {
        use wefton_transports::session_oneshot::{OneShotSessionOptions, open_one_shot_transport};
        let runtime_id = kind.runtime_id();
        let mut manifest = wefton_transports::session_oneshot::manifest_transport(runtime_id)
            .expect("the runtime has a one-shot record");
        if kind == VendorKind::Muse {
            // The Linux retained-launch argv, like the factory builds
            // it, with this run's prompt file rendered in.
            let prompt_file = cwd.join("muse-prompt.txt").to_string_lossy().into_owned();
            let wire = wire_model(runtime_id, model);
            let args: Vec<wefton_foundation::core_error::JsonValue> =
                wefton_transports::meta_muse::linux_args(&prompt_file, Some(&wire), Some(EFFORT))
                    .into_iter()
                    .map(wefton_foundation::core_error::JsonValue::String)
                    .collect();
            let wefton_foundation::core_error::JsonValue::Object(fields) = &mut manifest else {
                panic!("the muse record is an object");
            };
            fields.insert(
                "args".into(),
                wefton_foundation::core_error::JsonValue::Array(args.clone()),
            );
            fields.insert(
                "write_args".into(),
                wefton_foundation::core_error::JsonValue::Array(args),
            );
            fields.remove("option_flags");
        }
        let placeholders = BTreeMap::from([
            ("{session_id}".to_owned(), session_id.to_owned()),
            ("{model}".to_owned(), model.to_owned()),
            ("{effort}".to_owned(), EFFORT.to_owned()),
        ]);
        // Muse alone places a model and an effort flag; pi pins
        // `--model wefton` in its template and agy renders `{model}`
        // and `{effort}` from the placeholders, so both run with no
        // model or effort option, exactly like production.
        let (model, effort) = if kind == VendorKind::Muse {
            (Some(model.to_owned()), Some(EFFORT.to_owned()))
        } else {
            (None, None)
        };
        let options = OneShotSessionOptions {
            cwd,
            model,
            effort,
            options: BTreeMap::new(),
            placeholders,
            instructions: None,
            recap: None,
            write: false,
            conversation: false,
            resume: None,
        };
        let transport = open_one_shot_transport(
            port,
            wefton_contracts::child_env::ChildEnvironment::new(),
            manifest,
            options,
        )
        .expect("the one-shot transport opens");
        let transport = transport
            .with_verified_linux_stdin(&stub_binding(runtime_id))
            .expect("the stub binding verifies");
        Arc::new(transport)
    }

    /// One production Codex transport: the reviewed identity, the
    /// factory's methods and sandbox, and the launch's model.
    fn codex_transport(
        port: Arc<BorderPort>,
        clock: Arc<dyn wefton_execution_ports::clock::ClockPort>,
        held: Arc<wefton_foundation::redact::HeldValueRegistry>,
        model: &str,
        cwd: PathBuf,
    ) -> Arc<dyn wefton_execution_ports::transport::TransportPort> {
        use wefton_transports::session_rpc::{
            NativeRpcAdmissionInputs, NativeRpcEvidenceContext, NativeRpcProtocolProfile,
            NativeRpcSessionConfig, ThreadSandbox, open_native_rpc_transport,
            reviewed_codex_identity,
        };
        use wefton_transports::xport_native_rpc::{codex, default_native_methods};
        let admitted = reviewed_codex_identity();
        let context = NativeRpcEvidenceContext::Full(
            wefton_contracts::usage_records::RuntimeProbeContextInput {
                runtime: "openai.codex".into(),
                version_hash: admitted.binary_hash.to_owned(),
                manifest_revision: "cachehit".into(),
                mode: "app-server".into(),
                protocol_version: None,
                os: "linux".into(),
                arch: "x86_64".into(),
                isolation_profile: "cachehit".into(),
                auth_principal: "cachehit".into(),
                model: Some(model.to_owned()),
                effort: Some(EFFORT.to_owned()),
            },
        );
        let mut methods = default_native_methods();
        methods.initialized = Some("initialized".into());
        methods.interrupt = Some(codex::TURN_INTERRUPT.into());
        methods.steer = Some(codex::TURN_STEER.into());
        methods.compact = Some(codex::THREAD_COMPACT_START.into());
        let config = NativeRpcSessionConfig {
            profile: NativeRpcProtocolProfile {
                runtime_id: "openai.codex".into(),
                candidate_id: "cachehit".into(),
                protocol_id: "openai.codex.app-server.v2".into(),
                runtime_version: admitted.runtime_version.to_owned(),
                binary_hash: admitted.binary_hash.to_owned(),
                schema_hash: admitted.schema_hash.to_owned(),
                manifest_revision: "cachehit".into(),
                evidence_context: context.clone(),
                evidence_ref: "cachehit".into(),
                evidence_expires_at: std::time::SystemTime::UNIX_EPOCH
                    + std::time::Duration::from_secs(1_893_456_000),
                required_capabilities: Vec::new(),
            },
            command: "codex".into(),
            argv: vec!["app-server".into()],
            cwd,
            env: BTreeMap::new(),
            methods,
            model: Some(model.to_owned()),
            effort: Some(EFFORT.to_owned()),
            sandbox: ThreadSandbox::ReadOnly,
            approval_policy: "never".into(),
            ephemeral: false,
            instructions: None,
            thread_overrides: None,
            resume_session_id: None,
            admitted,
        };
        let admission = NativeRpcAdmissionInputs {
            now: clock.now(),
            caller_context: context,
            binary_hash: config.profile.binary_hash.clone(),
            schema_hash: config.profile.schema_hash.clone(),
        };
        Arc::new(
            open_native_rpc_transport(
                port,
                wefton_contracts::child_env::ChildEnvironment::new(),
                held,
                config,
                &admission,
                clock,
            )
            .expect("the codex transport opens"),
        )
    }

    /// One production ACP transport from the runtime's embedded
    /// manifest, the way the generic factory builds it.
    fn acp_transport(
        kind: VendorKind,
        port: Arc<BorderPort>,
        open: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Arc<dyn wefton_execution_ports::transport::TransportPort> {
        let manifest = wefton_transports::acp_manifest::manifest_for(kind.runtime_id())
            .expect("the runtime has an embedded ACP manifest");
        Arc::new(
            wefton_transports::acp_driver::open_manifest_transport(
                port,
                open,
                manifest,
                None,
                Box::new(|_| {}),
            )
            .expect("the ACP transport opens"),
        )
    }

    /// One scenario turn: launch, message, admission, preparation,
    /// and the production host turn, in production order.
    struct TurnSpec {
        name: &'static str,
        agent: &'static str,
        message: &'static str,
        text: &'static str,
        task_id: Option<&'static str>,
        turn: &'static str,
        run: &'static str,
        session: &'static str,
        model: &'static str,
    }

    /// What the border saw for one scenario.
    #[derive(Clone)]
    pub(super) struct ScenarioBorder {
        pub(super) name: String,
        pub(super) prompt: String,
        pub(super) spawns: Vec<Spawned>,
        pub(super) calls: Vec<String>,
    }

    /// How the turn's transport comes to be: fresh open (with the
    /// launch's record write and, for a new conversation, its binding),
    /// resume after the restart, or the transport the conversation
    /// already runs on.
    enum Launch {
        Open {
            session_id: String,
            model: String,
            bind: Option<&'static str>,
            insert_record: bool,
        },
        Resume {
            session_id: String,
        },
        Keep,
    }

    fn turn_specs() -> Vec<(TurnSpec, Launch)> {
        let chores = [
            ("t1", "m1", "do the first chore", "u1", "run1", "s10"),
            ("t2", "m2", "do the second chore", "u2", "run2", "s10"),
            ("t3", "m3", "do the third chore", "u3", "run3", "s10"),
        ];
        let mut specs = Vec::new();
        for (at, (name, message, text, turn, run, session)) in chores.iter().enumerate() {
            specs.push((
                TurnSpec {
                    name,
                    agent: "a1",
                    message,
                    text,
                    task_id: None,
                    turn,
                    run,
                    session,
                    model: MODEL,
                },
                if at == 0 {
                    Launch::Open {
                        session_id: "runtime-c1".into(),
                        model: MODEL.into(),
                        bind: Some("s10"),
                        insert_record: false,
                    }
                } else {
                    Launch::Keep
                },
            ));
        }
        specs.push((
            TurnSpec {
                name: "task",
                agent: "a1",
                message: "m4",
                text: "do the next task",
                task_id: Some("t2"),
                turn: "u4",
                run: "run4",
                session: "s10",
                model: MODEL,
            },
            Launch::Keep,
        ));
        specs.push((
            TurnSpec {
                name: "restart",
                agent: "a1",
                message: "m5",
                text: "do the second chore",
                task_id: None,
                turn: "u5",
                run: "run5",
                session: "s10",
                model: MODEL,
            },
            Launch::Resume {
                session_id: "runtime-c1".into(),
            },
        ));
        specs.push((
            TurnSpec {
                name: "conv",
                agent: "a1",
                message: "m6",
                text: "do the first chore",
                task_id: None,
                turn: "u6",
                run: "run6",
                session: "s11",
                model: MODEL,
            },
            Launch::Open {
                session_id: "runtime-c2".into(),
                model: MODEL.into(),
                bind: Some("s11"),
                insert_record: false,
            },
        ));
        specs.push((
            TurnSpec {
                name: "model",
                agent: "a1",
                message: "m7",
                text: "do the second chore",
                task_id: None,
                turn: "u7",
                run: "run7",
                session: "s12",
                model: OTHER_MODEL,
            },
            Launch::Open {
                session_id: "runtime-c3".into(),
                model: OTHER_MODEL.into(),
                bind: Some("s12"),
                insert_record: false,
            },
        ));
        specs.push((
            TurnSpec {
                name: "seat",
                agent: "a2",
                message: "m8",
                text: "do the second chore",
                task_id: None,
                turn: "u8",
                run: "run8",
                session: "s13",
                model: MODEL,
            },
            Launch::Open {
                session_id: "runtime-c4".into(),
                model: MODEL.into(),
                bind: Some("s13"),
                insert_record: true,
            },
        ));
        specs
    }

    /// A turn workspace that removes itself, so a failed turn leaves
    /// no temporary files behind either.
    struct Workspace {
        dir: PathBuf,
        _temp: wefton_testkit::TempDir,
    }

    impl Workspace {
        fn new(kind: VendorKind) -> Self {
            let temp = wefton_testkit::TempDir::new(&format!(
                "cachehit-{}",
                kind.runtime_id().replace('.', "-")
            ));
            let dir = temp.as_ref().to_path_buf();
            Self { dir, _temp: temp }
        }
    }

    fn open_mode(kind: VendorKind) -> &'static str {
        match kind {
            VendorKind::Codex => "app-server",
            VendorKind::Grok | VendorKind::Copilot => "acp",
            _ => "one-shot",
        }
    }

    /// The launch's continuity write: the record a production launch
    /// leaves behind for the runtime session the vendor just opened.
    /// The effort a launch binds. Grok detects its levels per model
    /// at discovery and its profile lists none, so its launches bind
    /// none too, like a production launch without a chosen level.
    fn open_effort(kind: VendorKind) -> Option<String> {
        match kind {
            VendorKind::Grok => None,
            _ => Some(EFFORT.to_owned()),
        }
    }

    fn write_record(
        coordinator: &crate::session_command::SessionCoordinator,
        kind: VendorKind,
        agent: &str,
        session_id: &str,
        model: &str,
        cwd: &std::path::Path,
        insert: bool,
    ) {
        use wefton_state_ports::store::InsertRecord;
        let store = coordinator
            ._store
            .project_store("p1")
            .expect("the project store");
        let record = crate::continuity::RuntimeSessionRecord {
            role_prompt_sent: false,
            transport: kind.runtime_id().into(),
            runtime_session_id: session_id.into(),
            plugin_version: Some("v1".into()),
            model: Some(model.into()),
            effort: open_effort(kind),
            write_access: wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            cwd: cwd.to_owned(),
            instructions_digest: "digest".into(),
            updated_at: "2026-11-17T00:00:00.000Z".into(),
        };
        let fields = crate::continuity::record_to_fields(&record);
        let collection = crate::continuity::runtime_sessions_collection();
        if insert {
            store
                .insert(
                    &collection,
                    &InsertRecord {
                        id: agent.into(),
                        fields,
                    },
                )
                .expect("the seat record");
        } else {
            store
                .update(&collection, agent, None, &mut |row| {
                    row.fields = fields.clone();
                    Ok(None)
                })
                .expect("the session record");
        }
    }

    /// Runs the eight scenarios against one vendor's production
    /// transports and returns what the border saw, plus the staged
    /// instruction bytes for the read-back and production's own
    /// prefix-monitor state.
    fn run_vendor(
        kind: VendorKind,
    ) -> (
        Vec<ScenarioBorder>,
        SharedLog,
        Vec<u8>,
        Vec<String>,
        Vec<String>,
    ) {
        use crate::session_command::host_turn_tests::{
            NextTurn, admit_next_turn, admitted_host_full, ports::FixtureAgents,
        };
        use crate::session_command::{
            host_agent_lock, host_input_tests, host_turn, l1_staging, runtime_binding,
        };
        use wefton_execution_ports::transport::{LaunchScope, RuntimeWriteAccess};
        use wefton_feature_ports::agents::AgentService;
        use wefton_feature_ports::compose::service_graph;
        use wefton_feature_ports::projects::ProjectService;
        use wefton_state_ports::store::InsertRecord;

        let runtime = kind.runtime_id();
        let log: SharedLog = Arc::new(Mutex::new(BorderLog::default()));
        let workspace = Workspace::new(kind);
        let mut graph = service_graph(1).expect("fixture graph");
        let mut host = admitted_host_full(&mut graph, "worker", None, None, false, runtime, None);
        host.coordinator._l1_staging = Some(Arc::new(RealStaging {
            dir: workspace.dir.clone(),
            log: log.clone(),
        }));
        // The run's conversations (s10 and up) are fresh sessions: no
        // setup row pins them, so each first turn admits like a new
        // conversation does in production.

        let mut transport: Option<Arc<dyn wefton_execution_ports::transport::TransportPort>> = None;
        let mut session_id = String::new();
        let mut scenarios = Vec::new();
        for (spec, launch) in turn_specs() {
            if spec.name == "task" {
                // The second task arrives between turns, like work does.
                let store = host
                    .coordinator
                    ._store
                    .project_store("p1")
                    .expect("the project store");
                let mut fields = BTreeMap::from([
                    ("projectId".into(), JsonValue::String("p1".into())),
                    (
                        "brief".into(),
                        JsonValue::String(
                            "GOAL: keep the width. Files: crates/sessions/src/a.rs.".into(),
                        ),
                    ),
                ]);
                wefton_state_ports::assignee::set_holder(&mut fields, "a1", JsonValue::Null, None)
                    .expect("the task holder");
                store
                    .insert(
                        "tasks",
                        &InsertRecord {
                            id: "t2".into(),
                            fields,
                        },
                    )
                    .expect("the second task");
            }
            // The vendor session opens (or resumes) first; the
            // launch's store writes land after admission, when the
            // run context the binding needs exists.
            let fresh = matches!(launch, Launch::Open { .. });
            let launch_id = match &launch {
                Launch::Open { session_id, .. } | Launch::Resume { session_id } => {
                    session_id.clone()
                }
                Launch::Keep => session_id.clone(),
            };
            let port = Arc::new(BorderPort::new(kind, &launch_id, log.clone()));
            // The deadline comes from the run's clock, like production
            // takes it, not from a clock read of this file's own.
            let expires_at = host
                .coordinator
                ._clock
                .deadline_after(std::time::Duration::from_secs(60))
                .expect("the fixture clock grants a deadline");
            let open = open_request(
                kind,
                spec.agent,
                spec.session,
                Some(wire_model(runtime, spec.model)),
                open_effort(kind),
                workspace.dir.clone(),
                expires_at,
            );
            let build = || {
                identify(
                    runtime,
                    match kind {
                        VendorKind::Codex => codex_transport(
                            port.clone(),
                            host.coordinator._clock.clone(),
                            host.coordinator._held.clone(),
                            spec.model,
                            workspace.dir.clone(),
                        ),
                        VendorKind::Grok | VendorKind::Copilot => {
                            acp_transport(kind, port.clone(), &open)
                        }
                        _ => oneshot_transport(
                            kind,
                            port.clone(),
                            spec.model,
                            &launch_id,
                            workspace.dir.clone(),
                        ),
                    },
                )
            };
            match &launch {
                Launch::Keep => {}
                Launch::Open {
                    session_id: opened_id,
                    ..
                } => {
                    let opened_transport = build();
                    let opened = opened_transport.open_runtime(&open).expect("the open");
                    assert_eq!(opened, *opened_id, "{runtime}: the open mints its id");
                    host.coordinator._transports = vec![opened_transport.clone()];
                    transport = Some(opened_transport);
                    session_id = opened_id.clone();
                }
                Launch::Resume { session_id: kept } => {
                    // The runner restarts: every in-memory handle goes,
                    // the store stays, and the vendor session resumes.
                    host.coordinator._running_hosts = Arc::new(Mutex::new(
                        crate::session_command::running_host::Registry::default(),
                    ));
                    host.coordinator.intent_started = Arc::new(Mutex::new(BTreeMap::new()));
                    host.coordinator.pending_read_notices =
                        Arc::new(Mutex::new(Default::default()));
                    host.coordinator.intent_cursor = Arc::new(Mutex::new(BTreeMap::new()));
                    let resumed_transport = build();
                    let resumed = resumed_transport
                        .resume_runtime(kept, &open)
                        .expect("the resume after restart");
                    assert_eq!(resumed, *kept, "{runtime}: the resume keeps its id");
                    host.coordinator._transports = vec![resumed_transport.clone()];
                    transport = Some(resumed_transport);
                    session_id = kept.clone();
                }
            }
            let _live = transport.clone().expect("a transport runs the turn");
            let task_ids: Vec<String> = spec
                .task_id
                .map(|task| vec![task.to_owned()])
                .unwrap_or_default();
            let next = NextTurn {
                agent: spec.agent,
                message: spec.message,
                text: spec.text,
                task_id: spec.task_id,
                turn: spec.turn,
                run: spec.run,
                session: spec.session,
                runtime,
                model: Some(spec.model),
                task_ids: &task_ids,
                fresh,
            };
            let (ready, evidence) = admit_next_turn(&host.coordinator, &next).expect("admission");
            if let Launch::Open {
                session_id: opened_id,
                model,
                bind,
                insert_record,
            } = &launch
            {
                write_record(
                    &host.coordinator,
                    kind,
                    spec.agent,
                    opened_id,
                    model,
                    &workspace.dir,
                    *insert_record,
                );
                if let Some(session) = bind {
                    runtime_binding::bind(
                        host.coordinator._store.as_ref(),
                        "p1",
                        session,
                        opened_id,
                    )
                    .expect("the session binding");
                }
            }
            let agent = host
                .coordinator
                ._services
                .get_agent(spec.agent)
                .expect("the agent");
            let limits = host
                .coordinator
                ._services
                .effective_project_limits("p1")
                .expect("the limits");
            let scope = LaunchScope {
                project_id: "p1".into(),
                agent_id: spec.agent.into(),
                session_id: spec.session.into(),
                mode: RuntimeWriteAccess::Read,
            };
            let task_mod = l1_staging::resolve_task_mod(
                &host.coordinator._store,
                host.coordinator._mod_store.as_ref(),
                &host.coordinator._data_dir,
                "p1",
                &ready.admitted.work.task_ids,
            )
            .expect("the task mod");
            let prepared = l1_staging::prepare_and_stage(
                &host.coordinator,
                &agent,
                &limits,
                &scope,
                runtime,
                "",
                task_mod.as_ref(),
            )
            .expect("the role prompt");
            let mut request = host_input_tests::request();
            request.actor = Some(format!("agent:{}", spec.agent));
            request.project = Some("p1".into());
            request.model = Some(spec.model.to_owned());
            let before = {
                let log = log.lock().expect("border log");
                (log.spawns.len(), log.prompts.len(), log.calls.len())
            };
            let outcome = host_agent_lock::with_agent_lock(
                &FixtureAgents {
                    released: host.released.clone(),
                    role: "worker",
                    runtime: Some(runtime),
                },
                "p1",
                spec.agent,
                424242,
                |fence| {
                    host_turn::run(
                        &host.coordinator,
                        &request,
                        &ready,
                        &session_id,
                        &evidence,
                        fence,
                        None,
                        prepared,
                        false,
                        "none",
                    )
                },
            );
            if let Err(error) = &outcome {
                wefton_foundation::eprintln_clean!(
                    "cachehit: {runtime}|{} settled {error:?}",
                    spec.name
                );
            }
            let scenario = {
                let log = log.lock().expect("border log");
                let prompts = log.prompts[before.1..].to_vec();
                assert_eq!(
                    prompts.len(),
                    1,
                    "{runtime}/{}: the vendor got {} prompts",
                    spec.name,
                    prompts.len()
                );
                ScenarioBorder {
                    name: spec.name.to_owned(),
                    prompt: prompts[0].clone(),
                    spawns: log.spawns[before.0..].to_vec(),
                    calls: log.calls[before.2..].to_vec(),
                }
            };
            scenarios.push(scenario);
        }
        let agents = log
            .lock()
            .expect("border log")
            .staged
            .get("AGENTS.md")
            .cloned()
            .unwrap_or_default();
        // Production's own prefix monitor: which seats it watches and
        // whether any same-sources turn wobbled its bytes.
        let store = host
            .coordinator
            ._store
            .project_store("p1")
            .expect("the project store");
        let watched: Vec<String> = store
            .list_page("prompt-prefixes", "", 128)
            .expect("prefix rows")
            .iter()
            .map(|row| row.id.clone())
            .collect();
        let notices: Vec<String> = store
            .list_page("prompt-prefix-notices", "", 128)
            .expect("prefix notices")
            .iter()
            .map(|row| row.id.clone())
            .collect();
        drop(host);
        drop(transport);
        drop(workspace);
        (scenarios, log, agents, watched, notices)
    }

    const PAIRS: [(&str, &str, &str); 7] = [
        ("t1", "t2", "t1t2"),
        ("t2", "t3", "t2t3"),
        ("t2", "task", "t2task"),
        ("t2", "restart", "t2restart"),
        ("t1", "conv", "t1conv"),
        ("t2", "model", "t2model"),
        ("t2", "seat", "t2seat"),
    ];

    /// The argv bytes one turn's spawns carried: the workspace becomes
    /// `{T}` and the prompt word becomes `{prompt}`, so only the
    /// vendor's own shaping is hashed. Turns served by an open's
    /// long-lived child spawned nothing and hash nothing.
    fn argv_for_hash(spawns: &[Spawned], prompt: &str, ws: &str) -> Option<Vec<u8>> {
        if spawns.is_empty() {
            return None;
        }
        let mut words = Vec::new();
        for spawn in spawns {
            words.push(spawn.command.clone());
            words.extend(spawn.argv.iter().cloned());
            // Names only: values carry machine paths, the names show
            // what the vendor was given.
            for name in &spawn.env_names {
                words.push(format!("env:{name}"));
            }
        }
        let words: Vec<String> = words
            .into_iter()
            .map(|word| {
                let word = word.replace(ws, "{T}");
                if word == prompt {
                    "{prompt}".to_owned()
                } else {
                    word
                }
            })
            .collect();
        Some(words.join("\n").into_bytes())
    }

    fn norm_front(prompt: &str, ws: &str) -> String {
        super::front_of(prompt).replace(ws, "{T}")
    }

    /// The stdin lines of one spawn, parsed as JSON where they parse.
    fn stdin_json(stdins: &[Vec<u8>]) -> Vec<serde_json::Value> {
        stdins
            .iter()
            .flat_map(|stdin| {
                String::from_utf8_lossy(stdin)
                    .lines()
                    .filter_map(|line| serde_json::from_str(line).ok())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// What the border saw, asserted structurally: spawns, argv, stdin,
    /// files, and the session-call sequence, per vendor.
    fn check_structure(
        kind: VendorKind,
        scenarios: &[ScenarioBorder],
        log: &BorderLog,
        agents: &[u8],
    ) {
        let runtime = kind.runtime_id();
        let names: Vec<&str> = scenarios.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["t1", "t2", "t3", "task", "restart", "conv", "model", "seat"]
        );
        for scenario in scenarios {
            assert!(
                scenario.prompt.contains("Context pack (role:"),
                "{runtime}/{}: the vendor got no pack",
                scenario.name
            );
            // Each turn is exactly one session call on the vendor.
            let turn_call = match kind {
                VendorKind::Codex => "turn/start",
                VendorKind::Grok | VendorKind::Copilot => "session/prompt",
                _ => "spawn",
            };
            let slice: Vec<&str> = scenario
                .calls
                .iter()
                .map(|call| {
                    if call.starts_with("spawn ") {
                        "spawn"
                    } else {
                        call.as_str()
                    }
                })
                .collect();
            assert_eq!(
                slice,
                vec![turn_call],
                "{runtime}/{}: one turn, one session call",
                scenario.name
            );
        }
        let calls: Vec<&str> = log
            .calls
            .iter()
            .map(|call| {
                if call.starts_with("spawn ") {
                    "spawn"
                } else {
                    call.as_str()
                }
            })
            .collect();
        match kind {
            VendorKind::Codex => {
                let mut expected = vec![
                    "spawn",
                    "initialize",
                    "initialized",
                    "thread/start",
                    "turn/start",
                    "turn/start",
                    "turn/start",
                    "turn/start",
                    "spawn",
                    "initialize",
                    "initialized",
                    "thread/resume",
                    "turn/start",
                ];
                for _ in 0..3 {
                    expected.extend([
                        "spawn",
                        "initialize",
                        "initialized",
                        "thread/start",
                        "turn/start",
                    ]);
                }
                assert_eq!(calls, expected, "{runtime}: the session calls");
                assert_eq!(log.spawns.len(), 5);
                for spawn in &log.spawns {
                    assert_eq!(spawn.command, "codex");
                    assert_eq!(spawn.argv, vec!["app-server".to_owned()]);
                }
                assert!(!agents.is_empty(), "{runtime}: L1 was staged");
                assert_eq!(log.files.len(), 8, "{runtime}: every turn reads L1");
                for (name, bytes) in &log.files {
                    assert_eq!(name, "AGENTS.md");
                    assert_eq!(bytes, agents, "{runtime}: the vendor read the staged L1");
                }
                let models: Vec<String> = stdin_json(&log.stdins)
                    .iter()
                    .filter(|line| line.get("method") == Some(&serde_json::json!("thread/start")))
                    .map(|line| {
                        line.get("params")
                            .and_then(|params| params.get("model"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("<missing>")
                            .to_owned()
                    })
                    .collect();
                assert_eq!(models, vec![MODEL, MODEL, OTHER_MODEL, MODEL]);
                let resumed: Vec<String> = stdin_json(&log.stdins)
                    .iter()
                    .filter(|line| line.get("method") == Some(&serde_json::json!("thread/resume")))
                    .map(|line| {
                        line.get("params")
                            .and_then(|params| params.get("threadId"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("<missing>")
                            .to_owned()
                    })
                    .collect();
                assert_eq!(resumed, vec!["runtime-c1".to_owned()]);
            }
            kind @ (VendorKind::Grok | VendorKind::Copilot) => {
                // Grok programs only its model; copilot also its effort.
                let open = if kind == VendorKind::Grok {
                    [
                        "spawn",
                        "initialize",
                        "session/new",
                        "session/set_config_option",
                    ]
                    .as_slice()
                } else {
                    [
                        "spawn",
                        "initialize",
                        "session/new",
                        "session/set_config_option",
                        "session/set_config_option",
                    ]
                    .as_slice()
                };
                let resume = if kind == VendorKind::Grok {
                    [
                        "spawn",
                        "initialize",
                        "session/load",
                        "session/set_config_option",
                    ]
                    .as_slice()
                } else {
                    [
                        "spawn",
                        "initialize",
                        "session/load",
                        "session/set_config_option",
                        "session/set_config_option",
                    ]
                    .as_slice()
                };
                let mut expected: Vec<&str> = open.to_vec();
                expected.extend([
                    "session/prompt",
                    "session/prompt",
                    "session/prompt",
                    "session/prompt",
                ]);
                expected.extend(resume.iter().copied());
                expected.push("session/prompt");
                for _ in 0..3 {
                    expected.extend(open.iter().copied());
                    expected.push("session/prompt");
                }
                assert_eq!(calls, expected, "{runtime}: the session calls");
                assert_eq!(log.spawns.len(), 5);
                let first_argv = &log.spawns[0].argv;
                assert!(!log.spawns[0].command.is_empty());
                assert!(!first_argv.is_empty());
                for spawn in &log.spawns {
                    assert_eq!(spawn.command, log.spawns[0].command);
                    assert_eq!(
                        &spawn.argv, first_argv,
                        "{runtime}: every open launches alike"
                    );
                }
                let loads: Vec<String> = stdin_json(&log.stdins)
                    .iter()
                    .filter(|line| line.get("method") == Some(&serde_json::json!("session/load")))
                    .map(|line| {
                        line.get("params")
                            .and_then(|params| params.get("sessionId"))
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("<missing>")
                            .to_owned()
                    })
                    .collect();
                assert_eq!(loads, vec!["runtime-c1".to_owned()]);
                let raw: Vec<u8> = log.stdins.iter().flatten().copied().collect();
                let raw = String::from_utf8_lossy(&raw).into_owned();
                assert!(
                    raw.contains(OTHER_MODEL),
                    "{runtime}: the model turn names its model"
                );
            }
            VendorKind::Muse => {
                assert_eq!(calls, vec!["spawn"; 8]);
                assert_eq!(log.spawns.len(), 8);
                assert_eq!(log.stdins.len(), 8);
                assert_eq!(log.files.len(), 8);
                for (at, (scenario, spawn)) in scenarios.iter().zip(&log.spawns).enumerate() {
                    assert_eq!(spawn.command, "muse");
                    let path = spawn
                        .argv
                        .windows(2)
                        .find(|pair| pair[0] == "--prompt-file")
                        .map(|pair| pair[1].clone())
                        .expect("the prompt file rides argv");
                    assert!(
                        path.ends_with("muse-prompt.txt"),
                        "{runtime}/{}: the prompt file path",
                        scenario.name
                    );
                    let want = if scenario.name == "model" {
                        OTHER_MODEL
                    } else {
                        MODEL
                    };
                    let has = |flag: &str, value: &str| {
                        spawn
                            .argv
                            .windows(2)
                            .any(|pair| pair[0] == flag && pair[1] == value)
                    };
                    assert!(
                        has("--model", want),
                        "{runtime}/{} names {want}",
                        scenario.name
                    );
                    assert!(has("--reasoning-effort", EFFORT));
                    assert!(has("--contributor-mode", "off"));
                    assert_eq!(
                        log.stdins[at],
                        scenario.prompt.as_bytes(),
                        "{runtime}/{}: stdin is the prompt",
                        scenario.name
                    );
                    assert_eq!(
                        log.files[at],
                        (
                            "prompt-file".to_owned(),
                            scenario.prompt.as_bytes().to_vec()
                        ),
                        "{runtime}/{}: the prompt file holds the prompt",
                        scenario.name
                    );
                }
            }
            VendorKind::Pi => {
                assert_eq!(calls, vec!["spawn"; 8]);
                assert_eq!(log.spawns.len(), 8);
                assert_eq!(log.stdins.len(), 8);
                for (at, (scenario, spawn)) in scenarios.iter().zip(&log.spawns).enumerate() {
                    assert_eq!(spawn.command, "pi");
                    assert_eq!(
                        &spawn.argv, &log.spawns[0].argv,
                        "{runtime}/{}: argv never varies",
                        scenario.name
                    );
                    assert_eq!(
                        log.stdins[at],
                        scenario.prompt.as_bytes(),
                        "{runtime}/{}: stdin is the prompt",
                        scenario.name
                    );
                }
                // pi's argv carries a fixed `--model wefton`: a model
                // change is invisible at its border, and the run pins
                // that instead of pretending otherwise.
                let raw: Vec<u8> = log.stdins.iter().flatten().copied().collect();
                assert!(!String::from_utf8_lossy(&raw).contains(OTHER_MODEL));
            }
            VendorKind::Agy => {
                assert_eq!(calls, vec!["spawn"; 8]);
                assert_eq!(log.spawns.len(), 8);
                assert_eq!(log.stdins.len(), 8);
                for (at, (scenario, spawn)) in scenarios.iter().zip(&log.spawns).enumerate() {
                    assert_eq!(spawn.command, "/opt/wefton/antigravity");
                    let want = if scenario.name == "model" {
                        OTHER_MODEL
                    } else {
                        MODEL
                    };
                    let has = |flag: &str, value: &str| {
                        spawn
                            .argv
                            .windows(2)
                            .any(|pair| pair[0] == flag && pair[1] == value)
                    };
                    assert!(
                        has("--model", want),
                        "{runtime}/{} names {want}",
                        scenario.name
                    );
                    assert!(has("--effort", EFFORT));
                    assert_eq!(
                        log.stdins[at],
                        scenario.prompt.as_bytes(),
                        "{runtime}/{}: stdin is the prompt",
                        scenario.name
                    );
                }
            }
        }
    }

    /// Regions of a prompt no same-seat pair may first differ in.
    fn front_is_quiet(words: &str) -> bool {
        const NOISY: [&str; 11] = [
            "the L1 block",
            "the L2 block",
            "the L1 pointer line",
            "the pack head",
            "the pack field `rights",
            "the pack field `sources",
            "the pack field `tiers",
            "the pack field `retention",
            "the pack field `precheck",
            "the pack field `checks",
            "the pack field `large_files",
        ];
        !NOISY.iter().any(|region| words.starts_with(region))
    }

    #[test]
    fn cachehit_border_fronts_hold_between_turns() {
        let golden: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(include_str!("prompt_prefix_cachehit_golden.json"))
                .expect("the golden parses");
        let mut failures = Vec::new();
        for kind in [
            VendorKind::Codex,
            VendorKind::Muse,
            VendorKind::Grok,
            VendorKind::Copilot,
            VendorKind::Pi,
            VendorKind::Agy,
        ] {
            let runtime = kind.runtime_id();
            let (scenarios, log, agents, watched, notices) = run_vendor(kind);
            let log = log.lock().expect("border log");
            check_structure(kind, &scenarios, &log, &agents);
            // The join with the prefix monitor: it watches both seats
            // and no same-sources turn wobbled its bytes.
            assert_eq!(watched.len(), 2, "{runtime}: both seats are watched");
            assert!(watched.contains(&"a1".to_owned()));
            assert!(watched.contains(&"a2".to_owned()));
            assert!(
                notices.is_empty(),
                "{runtime}: no prefix notice fired: {notices:?}"
            );
            let ws = log.spawns[0].cwd.to_string_lossy().into_owned();
            let prompt_of = |name: &str| {
                scenarios
                    .iter()
                    .find(|scenario| scenario.name == name)
                    .unwrap()
                    .prompt
                    .clone()
            };
            for scenario in &scenarios {
                let front = norm_front(&scenario.prompt, &ws);
                let argv = argv_for_hash(&scenario.spawns, &scenario.prompt, &ws)
                    .map(|bytes| super::short_hash(&bytes));
                let key = format!("{runtime}|{}", scenario.name);
                let actual = serde_json::json!({
                    "front": super::short_hash(front.as_bytes()),
                    "len": front.len(),
                    "argv": argv,
                });
                match golden.get(&key) {
                    Some(expected) if *expected == actual => {}
                    _ => {
                        failures.push(key.clone());
                        eprintln!("CACHEHIT2-GOLDEN {key} {actual}");
                    }
                }
            }
            if kind == VendorKind::Codex {
                let key = format!("{runtime}|agents");
                let actual = serde_json::json!({
                    "front": super::short_hash(&agents),
                    "len": agents.len(),
                });
                match golden.get(&key) {
                    Some(expected) if *expected == actual => {}
                    _ => {
                        failures.push(key.clone());
                        eprintln!("CACHEHIT2-GOLDEN {key} {actual}");
                    }
                }
            }
            for (a, b, pair) in PAIRS {
                let (prompt_a, prompt_b) = (prompt_of(a), prompt_of(b));
                let front_a = norm_front(&prompt_a, &ws);
                let front_b = norm_front(&prompt_b, &ws);
                let (_, words) = super::first_diff_words(&prompt_a, &prompt_b);
                let argv_a = scenario_argv(&scenarios, a, &ws);
                let argv_b = scenario_argv(&scenarios, b, &ws);
                let key = format!("{runtime}|{pair}");
                let actual = serde_json::json!({
                    "front": if front_a == front_b { "same" } else { "differs" },
                    "at": words,
                    "argv": if argv_a == argv_b { "same" } else { "differs" },
                });
                match golden.get(&key) {
                    Some(expected) if *expected == actual => {}
                    _ => {
                        failures.push(key.clone());
                        eprintln!("CACHEHIT2-GOLDEN {key} {actual}");
                    }
                }
                // The property behind the pins: the front itself never
                // moves between turns of one seat; a task confines
                // itself to its own pack line; only the seat's own
                // identity fields may differ for the second seat.
                if pair == "t2task" {
                    assert_eq!(
                        front_b.replace("task: t2\n", ""),
                        front_a,
                        "{runtime}|{pair}: the task leaked past its pack line"
                    );
                } else if pair != "t2seat" {
                    assert_eq!(front_a, front_b, "{runtime}|{pair}: the front moved");
                }
                if pair == "t2seat" {
                    assert_ne!(
                        front_a, front_b,
                        "{runtime}|{pair}: the second seat is not distinct"
                    );
                } else {
                    assert!(
                        front_is_quiet(&words),
                        "{runtime}|{pair}: the front itself changed: {words}"
                    );
                }
            }
        }
        assert!(
            failures.is_empty(),
            "golden entries changed: {}",
            failures.join(", ")
        );
    }

    fn scenario_argv(scenarios: &[ScenarioBorder], name: &str, ws: &str) -> Option<String> {
        let scenario = scenarios.iter().find(|s| s.name == name).unwrap();
        argv_for_hash(&scenario.spawns, &scenario.prompt, ws).map(|bytes| super::short_hash(&bytes))
    }

    #[test]
    fn cachehit_planted_faults_turn_a_recorded_front_red() {
        let (scenarios, _, _, _, _) = run_vendor(VendorKind::Muse);
        let front = norm_front(
            &scenarios.iter().find(|s| s.name == "t2").unwrap().prompt,
            // The recorded front carries no workspace path after the
            // run; the marker only guards the hashing.
            "\0",
        );
        assert!(!front.is_empty());
        // A counter tick: the first digit moves one step, same length.
        let mut ticked = front.clone();
        let digit = ticked
            .find(|c: char| c.is_ascii_digit())
            .expect("a recorded front holds a digit");
        let bumped = (ticked.as_bytes()[digit] - b'0' + 1) % 10 + b'0';
        ticked.replace_range(digit..digit + 1, &(bumped as char).to_string());
        assert_eq!(ticked.len(), front.len());
        assert_ne!(
            super::short_hash(ticked.as_bytes()),
            super::short_hash(front.as_bytes())
        );
        let (_, words) = super::first_diff_words(&front, &ticked);
        assert_ne!(words, "nowhere: the prompts are identical");
        // An unsorted list: two neighbor chars trade places.
        let mut chars: Vec<char> = front.chars().collect();
        let pair = (0..chars.len() - 1)
            .find(|at| chars[*at] != chars[*at + 1])
            .expect("a recorded front is not one repeated char");
        chars.swap(pair, pair + 1);
        let swapped: String = chars.into_iter().collect();
        assert_eq!(swapped.len(), front.len());
        assert_ne!(
            super::short_hash(swapped.as_bytes()),
            super::short_hash(front.as_bytes())
        );
        let (_, words) = super::first_diff_words(&front, &swapped);
        assert_ne!(words, "nowhere: the prompts are identical");
        // A clock tick: a middle letter moves one step, same length.
        let mut clocked = front.clone();
        let letter = clocked
            .find(|c: char| c.is_ascii_alphabetic())
            .expect("a recorded front holds a letter");
        let next = if clocked.as_bytes()[letter] == b'z' {
            b'a'
        } else if clocked.as_bytes()[letter] == b'Z' {
            b'A'
        } else {
            clocked.as_bytes()[letter] + 1
        };
        clocked.replace_range(letter..letter + 1, &(next as char).to_string());
        assert_eq!(clocked.len(), front.len());
        assert_ne!(
            super::short_hash(clocked.as_bytes()),
            super::short_hash(front.as_bytes())
        );
        let (_, words) = super::first_diff_words(&front, &clocked);
        assert_ne!(words, "nowhere: the prompts are identical");
    }
}
