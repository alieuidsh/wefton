//! The id lock spans recovery and dispatch. No project or data-root lock spans an operation.
use super::*;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use wefton_state_ports::audit::{AuditPort, sanitize_audit_event};

fn io(_: std::io::Error) -> WeftonError {
    refusal(
        "batch_journal_io",
        "cannot open or sync the batch journal / 無法開啟或同步批次紀錄",
    )
}
fn corrupt() -> WeftonError {
    refusal(
        "batch_journal_corrupt",
        "batch journal is corrupt, execution held / 批次紀錄損毀，已擱置",
    )
}

fn open(path: &Path) -> Result<File, WeftonError> {
    let mut options = File::options();
    options.create(true).read(true).write(true).truncate(false);
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() {
        return Err(corrupt());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(corrupt());
        }
    }
    Ok(file)
}

fn retryable(cmd: &[String]) -> bool {
    // Only these handlers actually deduplicate a request. A flag in free text
    // or on an unrelated command is not proof of a safe retry.
    matches!(
        (cmd[0].as_str(), cmd.get(1).map(String::as_str)),
        ("task", Some("create")) | ("agent", Some("spawn" | "ask"))
    ) && cmd.windows(2).any(|pair| {
        pair[0] == "--request-id" && !pair[1].trim().is_empty() && !pair[1].starts_with("--")
    })
}

pub(super) struct Journal<'a> {
    _lock: File,
    file: File,
    id: &'a str,
    audit: Box<dyn AuditPort>,
    actor: &'a str,
    finished: Vec<(i32, Option<String>, Value)>,
    pending: Option<usize>,
}

impl<'a> Journal<'a> {
    pub(super) fn begin(
        context: &'a GlobalContext,
        id: &'a str,
        request: &BatchRequest,
        ports: BatchPorts,
    ) -> Result<Self, WeftonError> {
        if !context.data_dir.is_dir() {
            return Err(refusal(
                "batch_data_dir_missing",
                "batch requires a data directory / 批次操作需要資料目錄",
            ));
        }
        let root = context.data_dir.join("batch");
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io(e)),
        }
        if !fs::symlink_metadata(&root).map_err(io)?.is_dir() {
            return Err(corrupt());
        }
        let lock = open(&root.join(format!("{id}.lock")))?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => refusal(
                "batch_in_progress",
                format!("batch {id} is already running / 批次 {id} 正在執行中"),
            ),
            std::fs::TryLockError::Error(e) => io(e),
        })?;
        let file = open(&root.join(format!("{id}.jsonl")))?;
        let mut journal = Self {
            _lock: lock,
            file,
            id,
            audit: (ports.audit)(&context.data_dir),
            actor: context.actor.as_deref().unwrap_or("system:batch"),
            finished: Vec::new(),
            pending: None,
        };
        let mode = if request.best_effort {
            "best-effort"
        } else {
            "stop"
        };
        let scope = wefton_foundation::sha256_hex(
            json!([context.actor, context.project])
                .to_string()
                .as_bytes(),
        );
        let header =
            json!({"kind":"header","id":id,"sha256":request.sha256,"mode":mode,"context":scope});
        journal.recover(request, &header)?;
        journal.event(
            "batch.start",
            &[
                ("sha256", &request.sha256),
                ("mode", mode),
                ("ops", &request.ops.len().to_string()),
            ],
        )?;
        Ok(journal)
    }

    fn recover(&mut self, request: &BatchRequest, header: &Value) -> Result<(), WeftonError> {
        let mut bytes = Vec::new();
        // One header, a start and a finish with scalar dependencies per op.
        let limit = MAX_BYTES + MAX_OPS * MAX_BYTES;
        (&self.file)
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() > limit {
            return Err(corrupt());
        }
        let mut offset = 0;
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let parsed = serde_json::from_slice::<Value>(line);
            if !line.ends_with(b"\n") && parsed.is_err() {
                break;
            }
            let row = parsed.map_err(|_| corrupt())?;
            if offset == 0 {
                if row["kind"] != "header" {
                    return Err(corrupt());
                }
                if &row != header {
                    let id = self.id;
                    return Err(refusal(
                        "batch_request_id_reused",
                        format!(
                            "batch request id {id} was used with a different file, mode or context / 批次請求編號 {id} 已用於不同的檔案、模式或執行環境"
                        ),
                    ));
                }
            } else {
                let op = request.ops.get(self.finished.len()).ok_or_else(corrupt)?;
                if row["line"] != op.line {
                    return Err(corrupt());
                }
                match (row["kind"].as_str(), self.pending) {
                    (Some("started"), None) => self.pending = Some(op.line),
                    (Some("finished"), Some(_)) => {
                        let exit = row["exit"]
                            .as_i64()
                            .filter(|n| (0..=2).contains(n))
                            .ok_or_else(corrupt)? as i32;
                        let reason = match row.get("reason") {
                            Some(Value::Null) => None,
                            Some(Value::String(s)) => Some(s.clone()),
                            _ => return Err(corrupt()),
                        };
                        let saved = row
                            .get("saved")
                            .filter(|s| s.is_object())
                            .ok_or_else(corrupt)?;
                        self.finished.push((exit, reason, saved.clone()));
                        self.pending = None;
                    }
                    _ => return Err(corrupt()),
                }
            }
            offset += line.len();
        }
        if let Some(n) = self.pending
            && !retryable(&request.ops[self.finished.len()].cmd)
        {
            let id = self.id;
            return Err(refusal(
                "batch_op_outcome_unknown",
                format!(
                    "batch {id} line {n} started before interruption and its outcome is unknown, held without retry / 批次 {id} 第 {n} 行在中斷前已開始且結果不明，已擱置，不重新執行"
                ),
            ));
        }
        if offset < bytes.len() {
            self.event(
                "batch.journal.torn_tail",
                &[("offset", &offset.to_string())],
            )?;
            self.file.set_len(offset as u64).map_err(io)?;
            self.file.sync_all().map_err(io)?;
        }
        self.file.seek(std::io::SeekFrom::End(0)).map_err(io)?;
        if offset == 0 {
            self.append(header)?;
        } else if !bytes[..offset].ends_with(b"\n") {
            self.write(b"\n")?;
        }
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), WeftonError> {
        if self.file.write(bytes).map_err(io)? != bytes.len() {
            return Err(io(std::io::ErrorKind::WriteZero.into()));
        }
        self.file.sync_all().map_err(io)
    }

    fn append(&mut self, row: &Value) -> Result<(), WeftonError> {
        self.write(format!("{row}\n").as_bytes())
    }

    fn event(&self, action: &str, details: &[(&str, &str)]) -> Result<(), WeftonError> {
        let fields = details
            .iter()
            .map(|(key, value)| (key.to_string(), JsonValue::String(value.to_string())))
            .collect();
        let scope =
            JsonValue::Object([("batchId".into(), JsonValue::String(self.id.into()))].into());
        let event = sanitize_audit_event(
            self.actor,
            action,
            &scope,
            &JsonValue::Null,
            &JsonValue::Object(fields),
            &wefton_foundation::redact::held_value_registry(),
        )?;
        self.audit.append(&event, &mut |_| {})?;
        Ok(())
    }

    pub(super) fn start(
        &mut self,
        row: &mut BatchOperationResult,
        reply: &mut reply::Reply,
    ) -> Result<(), WeftonError> {
        if let Some((exit, reason, saved)) = self.finished.get(row.op) {
            if saved.as_object().is_some_and(|fields| !fields.is_empty()) {
                reply.output = saved.clone();
            }
            row.exit = Some(*exit);
            row.reason = reason.clone();
            row.code = None;
            row.replayed = true;
        } else if self.pending != Some(row.line) {
            self.append(&json!({"kind":"started","line":row.line}))?;
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        row: &BatchOperationResult,
        cmd: &[String],
        reply: &reply::Reply,
        request: &BatchRequest,
    ) -> Result<(), WeftonError> {
        if !row.replayed && row.exit.is_some() {
            self.append(
                &json!({"kind":"finished","line":row.line,"exit":row.exit,"reason":row.reason,"saved":reply.saved(row.line, request)}),
            )?;
            self.pending = None;
        }
        let group = &cmd[0];
        // Positional arguments can contain private text. Only log known verbs.
        let sub = cmd
            .get(1)
            .filter(|s| {
                wefton_feature_ports::commands::catalog::group(group)
                    .is_some_and(|g| g.words.contains(&s.as_str()))
            })
            .map_or("", String::as_str);
        self.event(
            "batch.op",
            &[
                ("line", &row.line.to_string()),
                ("group", group),
                ("subcommand", sub),
                (
                    "exit",
                    &row.exit.map_or("skipped".into(), |e| e.to_string()),
                ),
                ("reason", row.reason.as_deref().unwrap_or("")),
                ("replayed", &row.replayed.to_string()),
            ],
        )
    }

    pub(super) fn end(&self, rows: &[BatchOperationResult], exit: i32) -> Result<(), WeftonError> {
        let run = rows.iter().filter(|r| r.exit.is_some()).count();
        let failed = rows.iter().filter(|r| failed(r)).count();
        self.event(
            "batch.end",
            &[
                ("run", &run.to_string()),
                ("failed", &failed.to_string()),
                ("skipped", &(rows.len() - run).to_string()),
                ("exit", &exit.to_string()),
            ],
        )
    }
}
