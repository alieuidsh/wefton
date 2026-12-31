//! The single-shot and batch protocols use the same launch and file budget.
use std::process::Stdio;
use std::time::{Duration, Instant};
use wefton_process::process_group::spawn_grouped;
use wefton_process::reap::Waited;

use super::stop_parser;

pub(super) struct ParserDeadline {
    pub(super) end: Instant,
    outer: Option<Instant>,
}

impl ParserDeadline {
    pub(super) fn new(now: Instant, timeout: Duration, outer: Option<Instant>) -> Option<Self> {
        if outer.is_some_and(|end| end <= now) {
            return None;
        }
        let remaining = outer.map_or(timeout, |limit| timeout.min(limit - now));
        Some(Self {
            end: now + remaining,
            outer,
        })
    }

    pub(super) fn spawn(
        &mut self,
        sealed: super::IsolatedParserCommand,
        mut clock: impl FnMut() -> Instant,
    ) -> Result<Waited, String> {
        let super::IsolatedParserCommand {
            command: mut cmd,
            sealed: _held,
        } = sealed;
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let start = cfg!(windows).then(&mut clock);
        let mut child = spawn_grouped(&mut cmd)
            .map_err(|e| format!("containment_unavailable:child_spawn_failed:{e}"))?;
        if let Some(start) = start {
            let Some(deadline) = self.after_windows_spawn(start, clock()) else {
                stop_parser(&mut child);
                return Err("parser_timeout".into());
            };
            *self = deadline;
        }
        Ok(child)
    }

    // Opening a cold Windows executable can take seconds before spawn returns.
    // Pause only the file clock during that call. The caller's absolute limit
    // keeps running, and readiness and all pipe I/O still share one deadline.
    fn after_windows_spawn(&self, start: Instant, now: Instant) -> Option<Self> {
        if start >= self.end {
            return None;
        }
        Self::new(now, self.end - start, self.outer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_spawn_preserves_remaining_file_budget_and_absolute_limit() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let before = start + second;
        let after = before + 6 * second;
        let budget = |outer| ParserDeadline::new(start, 2 * second, outer).unwrap();
        let resumed = budget(None).after_windows_spawn(before, after).unwrap();
        assert_eq!(resumed.end, after + second);

        let limit = after + Duration::from_millis(100);
        let capped = budget(Some(limit))
            .after_windows_spawn(before, after)
            .unwrap();
        assert_eq!(capped.end, limit);
        assert!(
            budget(Some(after))
                .after_windows_spawn(before, after)
                .is_none()
        );
        assert!(
            budget(None)
                .after_windows_spawn(start + 2 * second, after)
                .is_none()
        );
    }
}
