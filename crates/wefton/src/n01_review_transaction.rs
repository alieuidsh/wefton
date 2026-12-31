use super::*;
use std::io::{BufRead, Read};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};
use wefton_process::ref_transaction_process::{RefWriter, end_recorded_writer};

#[path = "n01_review_transaction_locks.rs"]
mod locks;
use locks::RefLocks;
pub(super) use locks::{head_lock_path, lock_paths, open_lock};

const RESPONSE_LIMIT: Duration = Duration::from_secs(10);
const END_LIMIT: Duration = Duration::from_secs(5);
pub(in super::super) const WRITER_FIELD: &str = "transactionWriter";
pub(in super::super) const LOCKS_FIELD: &str = "transactionLocks";

pub(super) enum TxnError {
    PrepareFailed,
    Refused(WeftonError),
}

pub(super) struct RefTransaction {
    writer: RefWriter,
    input: Option<Box<dyn Write + Send>>,
    replies: Receiver<String>,
    locks: RefLocks,
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(rest);
        }
    }
    path
}

pub(in super::super) fn publication_uncertain(repo: &Repo) -> WeftonError {
    let branch = repo.main_branch();
    refusal(
        ErrorCode::Conflict,
        "publication_uncertain",
        &format!(
            "Promotion outcome is unknown for {branch}. Wefton left the worktree in place; publication recovery will check the recorded ref before another promotion / 無法確認 {branch} 的推進結果。工作樹保留在目前狀態，發佈復原將在再次推進前檢查記錄的參照"
        ),
    )
}

pub(in super::super) fn is_publication_uncertain(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "publication_uncertain")
}

pub(in super::super) fn recover_ref_transaction(
    batch: &StoredRecord,
    git: &Git<'_>,
    repo: &Repo,
    reference: &str,
) -> Result<(), WeftonError> {
    let identity = match batch.fields.get(WRITER_FIELD) {
        Some(JsonValue::String(identity)) => identity,
        None | Some(JsonValue::Null) => return Ok(()),
        _ => return Err(publication_uncertain(repo)),
    };
    if !end_recorded_writer(identity, Instant::now() + END_LIMIT) {
        return Err(publication_uncertain(repo));
    }
    if let Some(encoded) = batch.fields.get(LOCKS_FIELD) {
        RefLocks::recorded(git, repo, reference, encoded)?.release();
    }
    Ok(())
}

pub(in super::super) type RecordTransaction<'a> =
    dyn FnMut(&str, JsonValue) -> Result<(), WeftonError> + 'a;

impl RefTransaction {
    pub(super) fn start(
        git: &Git<'_>,
        repo: &Repo,
        hooks_config: &str,
        reference: &str,
        tip: &str,
        expected: &str,
        record: &mut RecordTransaction<'_>,
    ) -> Result<Self, TxnError> {
        let deadline = Instant::now() + RESPONSE_LIMIT;
        let mut writer = RefWriter::spawn(
            &strip_verbatim(repo.path.clone()),
            hooks_config,
            &git.environment,
            &git.whose(&repo.path),
            deadline,
        )
        .map_err(|_| TxnError::Refused(repo_unavailable()))?;
        let input = writer.take_stdin();
        let stdout = writer
            .take_stdout()
            .ok_or_else(|| TxnError::Refused(repo_unavailable()))?;
        let replies =
            protocol_replies(stdout).map_err(|_| TxnError::Refused(repo_unavailable()))?;
        let locks = RefLocks::new(git, repo, reference).map_err(TxnError::Refused)?;
        let mut txn = Self {
            writer,
            input,
            replies,
            locks,
        };
        // Before the first write, replay can already find the exact writer.
        record(txn.writer.identity(), JsonValue::Null).map_err(TxnError::Refused)?;
        let main_ref = repo.main_ref();
        let symbolic_head = || git.stdout(&repo.path, &["symbolic-ref", "--quiet", "HEAD"]);
        let head = symbolic_head().filter(|head| head == main_ref || head == reference);
        let script = format!(
            "start\nverify {reference} {tip}\nupdate {main_ref} {tip} {expected}\nprepare\n"
        );
        if !txn.send(script.as_bytes()) || !txn.reply("prepare: ok", deadline) {
            txn.abort(repo).map_err(TxnError::Refused)?;
            return Err(TxnError::PrepareFailed);
        }
        // The files backend also locks the current HEAD when its referent is
        // in the transaction. A detached or unrelated HEAD lock may belong
        // to another Git operation.
        txn.locks
            .capture(head.is_some_and(|head| symbolic_head().as_ref() == Some(&head)));
        // Commit cannot be sent until replay can also identify our locks.
        if let Err(error) = record(txn.writer.identity(), txn.locks.encoded()) {
            txn.abort(repo).map_err(TxnError::Refused)?;
            return Err(TxnError::Refused(error));
        }
        Ok(txn)
    }

    fn send(&mut self, command: &[u8]) -> bool {
        self.input
            .as_mut()
            .is_some_and(|stdin| stdin.write_all(command).is_ok())
    }

    fn reply(&self, expected: &str, deadline: Instant) -> bool {
        while let Ok(line) = self
            .replies
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if line == expected {
                return true;
            }
        }
        false
    }

    pub(super) fn commit(
        mut self,
        git: &Git<'_>,
        repo: &Repo,
        expected: &str,
        tip: &str,
    ) -> Result<bool, WeftonError> {
        #[cfg(debug_assertions)]
        let kill_prepared = std::env::var("WEFTON_TEST_PROMOTE_KILL_TXN").as_deref() == Ok("1");
        #[cfg(not(debug_assertions))]
        let kill_prepared = false;
        let acknowledged = if kill_prepared {
            // Exercise the same hard tree termination as a timed-out commit
            // while Git still holds the prepared locks.
            self.end(repo)?;
            false
        } else {
            let sent = self.send(b"commit\n");
            self.input.take();
            let deadline = Instant::now() + RESPONSE_LIMIT;
            let exited = if sent {
                self.writer.wait(deadline)
            } else {
                None
            };
            if exited.is_none() {
                #[cfg(debug_assertions)]
                if std::env::var("WEFTON_TEST_PROMOTE_UNPROVEN_TXN").as_deref() == Ok("1") {
                    return Err(publication_uncertain(repo));
                }
                self.end(repo)?;
            }
            exited == Some(true) && self.reply("commit: ok", deadline)
        };
        let after = git.commit_ref(&repo.path, repo.main_ref());
        self.locks.release();
        match after.as_deref() {
            Some(after) if after == tip && (tip != expected || acknowledged) => Ok(true),
            Some(after) if after == expected => Ok(false),
            _ => Err(publication_uncertain(repo)),
        }
    }

    fn end(&mut self, repo: &Repo) -> Result<(), WeftonError> {
        if self.writer.end(Instant::now() + END_LIMIT) {
            return Ok(());
        }
        Err(publication_uncertain(repo))
    }

    pub(super) fn abort(mut self, repo: &Repo) -> Result<(), WeftonError> {
        // EOF aborts an explicit, uncommitted transaction and releases its
        // locks. Intervene only if the writer fails to exit within the bound.
        self.input.take();
        if self.writer.wait(Instant::now() + RESPONSE_LIMIT).is_none() {
            self.end(repo)?;
        }
        self.locks.release();
        Ok(())
    }
}

fn protocol_replies(stdout: impl Read + Send + 'static) -> std::io::Result<Receiver<String>> {
    let (sender, replies) = sync_channel(4);
    std::thread::Builder::new()
        .name("wefton-ref-replies".into())
        .spawn(move || {
            let mut reader = std::io::BufReader::new(stdout.take(1024));
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|count| count != 0) {
                if sender.try_send(line.trim_end().to_owned()).is_err() {
                    break;
                }
                line.clear();
            }
        })?;
    Ok(replies)
}

pub(in super::super) fn check_main(
    repo: &Repo,
    git: &Git<'_>,
    expected: &str,
    tip: &str,
) -> Result<(), WeftonError> {
    let main_ref = repo.main_ref();
    let main_branch = repo.main_branch();
    let current = git.commit_ref(&repo.path, main_ref);
    if current.as_deref() == Some(expected) {
        return Ok(());
    }
    if current.as_deref() == Some(tip) {
        let dir = if git.checked_out_here(&repo.path, main_ref)? {
            Some(repo.path.clone())
        } else {
            git.listed_worktree(&repo.path, main_ref)?
        };
        if let Some(dir) = dir
            && git.tree_matches(&dir, expected)
        {
            return Err(worktree_diverged_behind(
                display_path(&dir)?,
                expected,
                tip,
                main_ref,
                main_branch,
            ));
        }
    }
    Err(main_moved_for(main_branch))
}
