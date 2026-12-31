//! Bounded, stateless worktree discovery. A directory is a sequence of fixed
//! blocks in directory-stream order. The DFS key at each depth is (block,
//! UTF-8 name). Neither time remaining nor response size defines a block.
//! A cursor stores seek cookies, never directory contents or open handles.

use crate::exclusions::ExclusionEngine;
use crate::query::Deadline;
use crate::query_cursor::{SourceResumeKey, invalid_cursor, narrow_query};
use crate::query_live::modified_stamp;
use std::fs;
use std::path::Path;
use wefton_foundation::core_error::WeftonError;

const BLOCK: usize = 128;
const MAX_DEPTH: usize = 128;

#[derive(Default)]
struct Block {
    names: Vec<String>,
    next: Option<i64>,
}

// Seek directly even in a directory with millions of entries. A cookie is
// opaque: only hand it back to the same unchanged directory.
#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
fn read_block(dir: &Path, cookie: i64, deadline: Deadline<'_>) -> std::io::Result<Option<Block>> {
    let mut entries = rustix::fs::Dir::new(fs::File::open(dir)?)?;
    if cookie != 0 {
        entries.seek(cookie)?;
    }
    let mut block = Block::default();
    for i in 0..BLOCK {
        if deadline.expired() {
            return Ok(None);
        }
        let Some(entry) = entries.next() else { break };
        let entry = entry?;
        if i + 1 == BLOCK {
            block.next = Some(entry.offset());
        }
        if let Ok(name) = entry.file_name().to_str()
            && name != "."
            && name != ".."
        {
            block.names.push(name.to_owned());
        }
    }
    Ok(Some(block))
}

#[cfg(any(test, not(all(target_os = "linux", target_pointer_width = "64"))))]
fn read_block_portable(
    dir: &Path,
    frame: &mut Frame,
    deadline: &mut Deadline<'_>,
    replay: bool,
) -> std::io::Result<Option<Block>> {
    // std::fs cannot seek. On resume defer deadline checks until we emit
    // the first block past the saved cookie (or reach EOF). A partial block
    // would change the sort order. Only this replay, at most one directory
    // scan per page, is excluded from the shared deadline.
    let started = replay.then(|| deadline.now());
    // Reuse the stream for later blocks on this page only.
    let entries = match &mut frame.entries {
        Some(entries) => entries,
        None => frame.entries.insert(fs::read_dir(dir)?.enumerate()),
    };
    let mut block = Block::default();
    for (i, entry) in entries {
        if !replay && deadline.expired() {
            return Ok(None);
        }
        if (i as i64) < frame.cookie {
            continue;
        }
        if let Ok(name) = entry?.file_name().into_string() {
            block.names.push(name);
        }
        if i as i64 - frame.cookie + 1 == BLOCK as i64 {
            block.next = Some(i as i64 + 1);
            break;
        }
    }
    if let Some(started) = started {
        deadline.at += deadline.now() - started;
    }
    Ok(Some(block))
}

struct Frame {
    rel: String,
    cookie: i64,
    stamp: u128,
    block: Option<Block>,
    #[cfg(any(test, not(all(target_os = "linux", target_pointer_width = "64"))))]
    entries: Option<std::iter::Enumerate<fs::ReadDir>>,
}

impl Frame {
    fn open(root: &Path, rel: String, saved: Option<&str>) -> Result<Self, WeftonError> {
        let path = root.join(&rel);
        let stamp = fs::metadata(path).map_or(0, |meta| modified_stamp(&meta));
        let mut cookie = 0;
        if let Some(s) = saved {
            let (off, version) = s.split_once('.').ok_or_else(invalid_cursor)?;
            if u128::from_str_radix(version, 16).ok() != Some(stamp) {
                return Err(invalid_cursor());
            }
            cookie = off.parse().map_err(|_| invalid_cursor())?;
        }
        Ok(Self {
            rel,
            cookie,
            stamp,
            block: None,
            #[cfg(any(test, not(all(target_os = "linux", target_pointer_width = "64"))))]
            entries: None,
        })
    }
}

pub(crate) struct WorktreeWalk<'a> {
    root: &'a Path,
    exclusions: &'a ExclusionEngine,
    pub deadline: Deadline<'a>,
    stack: Vec<Frame>,
    resume: Option<&'a SourceResumeKey>,
    started: bool,
    pending_stamp: Option<String>,
    pub timed_out: bool,
    pub checkpoint: Option<SourceResumeKey>,
}

impl<'a> WorktreeWalk<'a> {
    pub fn new(
        root: &'a Path,
        exclusions: &'a ExclusionEngine,
        resume: Option<&'a SourceResumeKey>,
        deadline: Deadline<'a>,
    ) -> Self {
        Self {
            root,
            exclusions,
            deadline,
            stack: Vec::new(),
            resume,
            started: false,
            pending_stamp: resume.filter(|k| k.skip != 0).map(|k| k.tie.clone()),
            timed_out: false,
            checkpoint: None,
        }
    }

    fn descend(&mut self, rel: String) -> Result<(), WeftonError> {
        let depth = self.stack.len();
        if depth >= MAX_DEPTH {
            return Err(narrow_query());
        }
        let saved = self
            .resume
            .map(|k| k.frontier.split(',').nth(depth).ok_or_else(invalid_cursor))
            .transpose()?;
        self.stack.push(Frame::open(self.root, rel, saved)?);
        Ok(())
    }

    fn position(&self, path: String) -> SourceResumeKey {
        let frames = self
            .stack
            .iter()
            .map(|f| format!("{}.{:x}", f.cookie, f.stamp))
            .collect::<Vec<_>>();
        SourceResumeKey {
            path,
            frontier: frames.join(",").into(),
            ..Default::default()
        }
    }

    pub fn next_file(&mut self) -> Result<Option<SourceResumeKey>, WeftonError> {
        #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
        return self.next_file_with(false, |dir, frame, deadline, _| {
            read_block(dir, frame.cookie, *deadline)
        });
        #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
        self.next_file_portable()
    }

    #[cfg(any(test, not(all(target_os = "linux", target_pointer_width = "64"))))]
    fn next_file_portable(&mut self) -> Result<Option<SourceResumeKey>, WeftonError> {
        // Defer ancestor blocks until ascent. Otherwise a wide parent could
        // consume the single replay before we reach the saved directory.
        if !self.started
            && let Some(key) = self.resume
        {
            let mut rel = String::new();
            let ancestors = key.frontier.matches(',').count();
            for name in key.path.split('/').take(ancestors) {
                self.descend(rel.clone())?;
                // Only descend through an actual child directory. The cursor
                // is untrusted and we haven't read the parent's entries yet.
                if matches!(name, ".git" | "target")
                    || name.contains('\\')
                    || Path::new(name).file_name() != Some(name.as_ref())
                {
                    return Err(invalid_cursor());
                }
                let path = self.root.join(&rel).join(name);
                if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir())
                    || !path
                        .canonicalize()
                        .is_ok_and(|p| p.file_name() == Some(name.as_ref()))
                {
                    return Err(invalid_cursor());
                }
                rel.push_str(name);
                rel.push('/');
            }
            self.descend(rel)?;
            self.started = true;
        }
        let replay = self.resume.is_some() && self.stack.last().is_some_and(|f| f.cookie > 0);
        self.next_file_with(replay, read_block_portable)
    }

    fn next_file_with(
        &mut self,
        mut replay: bool,
        read_block: impl Fn(
            &Path,
            &mut Frame,
            &mut Deadline<'a>,
            bool,
        ) -> std::io::Result<Option<Block>>,
    ) -> Result<Option<SourceResumeKey>, WeftonError> {
        let mut parent_resume = None;
        if !self.started {
            self.descend(String::new())?;
            self.started = true;
        }
        while !self.stack.is_empty() {
            if !replay && self.deadline.expired() {
                // Also advance across blocks of excluded entries and empty
                // subtrees without putting a denied filename in the cursor.
                if self.resume.is_none()
                    && self.pending_stamp.is_none()
                    && let Some(frame) = self.stack.last()
                    && let Some(block) = &frame.block
                {
                    let mut checkpoint = self.position(frame.rel.clone());
                    checkpoint.rank = (block.names.len() + 1) as u8;
                    self.checkpoint = Some(checkpoint);
                }
                self.timed_out = true;
                break;
            }
            let depth = self.stack.len() - 1;
            let frame = &mut self.stack[depth];
            if frame.block.is_none() {
                let dir = self.root.join(&frame.rel);
                let saved = std::mem::take(&mut replay);
                let mut block = match read_block(&dir, frame, &mut self.deadline, saved) {
                    Ok(Some(block)) => block,
                    Ok(None) => {
                        self.timed_out = true;
                        break;
                    }
                    Err(_) if self.resume.is_some() || parent_resume.is_some() => {
                        return Err(invalid_cursor());
                    }
                    Err(_) => {
                        self.stack.pop();
                        continue;
                    }
                };
                block.names.sort_unstable_by(|a, b| b.cmp(a));
                if let Some(key) = self.resume.or(parent_resume.take().as_ref()) {
                    let target = key.path.split('/').nth(depth).ok_or_else(invalid_cursor)?;
                    if target.is_empty() {
                        // For a partially consumed block the rank records
                        // the remaining suffix length plus one.
                        if key.rank > 0 {
                            block.names.truncate(usize::from(key.rank - 1));
                        }
                        self.resume = None;
                    } else {
                        let idx = block
                            .names
                            .binary_search_by(|n| target.cmp(n.as_str()))
                            .map_err(|_| invalid_cursor())?;
                        let last = depth + 1 == key.frontier.split(',').count();
                        block
                            .names
                            .truncate(idx + usize::from(!last || key.skip != 0));
                        if last {
                            self.resume = None;
                        }
                    }
                }
                frame.block = Some(block);
            }
            let block = frame.block.as_mut().expect("loaded above");
            let Some(name) = block.names.pop() else {
                if let Some(next) = block.next {
                    frame.cookie = next;
                    frame.block = None;
                    let rel = frame.rel.clone();
                    self.checkpoint = Some(self.position(rel));
                } else {
                    let finished = self.stack.pop().expect("active frame");
                    if self
                        .stack
                        .last()
                        .is_some_and(|parent| parent.block.is_none())
                    {
                        // Restoring a deferred parent is ordinary timed work.
                        // If it times out, resume after the completed subtree.
                        let key = self.position(finished.rel.trim_end_matches('/').to_owned());
                        self.checkpoint = Some(key.clone());
                        parent_resume = Some(key);
                    }
                }
                continue;
            };
            if matches!(name.as_str(), ".git" | "target") || name.contains('\\') {
                continue;
            }
            let rel = format!("{}{name}", frame.rel);
            let Ok(meta) = fs::symlink_metadata(self.root.join(&rel)) else {
                continue;
            };
            if meta.is_dir() {
                self.descend(format!("{rel}/"))?;
            } else if meta.is_file()
                && self
                    .exclusions
                    .classify_metadata(self.root, &rel, true, meta.len())
                    .is_none()
                && !self
                    .exclusions
                    .live_content_secret(self.root, &rel, meta.len())
            {
                self.checkpoint = None;
                let mut key = self.position(rel);
                key.tie = format!("{:x}.{:x}", modified_stamp(&meta), meta.len());
                if self.pending_stamp.take().is_some_and(|s| s != key.tie) {
                    return Err(invalid_cursor());
                }
                return Ok(Some(key));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::ScratchDir;
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    #[test]
    fn portable_walk_drains_wide_directory_under_five_ms_pages() {
        const COOKIE: usize = 70_000;
        let root = ScratchDir::new("replay");
        for n in 0..80_000 {
            fs::write(root.path.join(format!("{n:05}.txt")), []).unwrap();
        }
        let mut expected: Vec<_> = fs::read_dir(&root.path)
            .unwrap()
            .skip(COOKIE)
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(expected.len(), 10_000);
        for block in expected.chunks_mut(BLOCK) {
            block.sort_unstable();
        }

        let exclusions = ExclusionEngine::compile(&Default::default()).unwrap();
        let stamp = modified_stamp(&fs::metadata(&root.path).unwrap());
        let mut after = SourceResumeKey {
            frontier: format!("{COOKIE}.{stamp:x}").into(),
            ..Default::default()
        };
        // Exercise the defer-until-emission rule even on fast filesystems.
        let clock = Cell::new(Instant::now());
        let deadline = Deadline {
            at: clock.get(),
            clock: Some(&clock),
        };
        let mut expired = WorktreeWalk::new(&root.path, &exclusions, Some(&after), deadline);
        assert_eq!(
            expired.next_file_portable().unwrap().unwrap().path,
            expected[0]
        );
        assert!(expired.next_file_portable().unwrap().is_none());
        assert!(expired.timed_out);

        let mut seen = 0;
        loop {
            let clock = Cell::new(Instant::now());
            let deadline = Deadline {
                at: clock.get() + Duration::from_millis(5),
                clock: Some(&clock),
            };
            let mut walk = WorktreeWalk::new(&root.path, &exclusions, Some(&after), deadline);
            let mut next = None;
            let mut adjusted = None;
            // Cross a block boundary and resume inside a sorted block.
            loop {
                let Some(key) = walk.next_file_portable().unwrap() else {
                    if !walk.timed_out {
                        assert_eq!(seen, expected.len());
                        return;
                    }
                    if walk.checkpoint.is_some() {
                        next = walk.checkpoint.take();
                    }
                    break;
                };
                assert_eq!(*adjusted.get_or_insert(walk.deadline.at), walk.deadline.at);
                clock.set(clock.get() + Duration::from_micros(26));
                assert_eq!(key.path, expected[seen]);
                seen += 1;
                next = Some(key);
            }
            let next = next.expect("page stalled before advancing the saved position");
            assert_ne!(next, after);
            after = next;
        }
    }

    #[test]
    fn portable_resume_returns_to_parent_after_subtree() {
        let root = ScratchDir::new("replay-parent");
        fs::create_dir(root.path.join("dir")).unwrap();
        for name in ["a", "dir/b", "dir/c", "z"] {
            fs::write(root.path.join(name), []).unwrap();
        }
        let exclusions = ExclusionEngine::compile(&Default::default()).unwrap();
        let clock = Cell::new(Instant::now());
        let deadline = Deadline {
            at: clock.get() + Duration::from_secs(5),
            clock: Some(&clock),
        };
        let mut walk = WorktreeWalk::new(&root.path, &exclusions, None, deadline);
        let mut after = walk.next_file_portable().unwrap().unwrap();
        assert_eq!(after.path, "a");
        after = walk.next_file_portable().unwrap().unwrap();
        assert_eq!(after.path, "dir/b");
        let mut walk = WorktreeWalk::new(&root.path, &exclusions, Some(&after), deadline);
        for name in ["dir/c", "z"] {
            assert_eq!(walk.next_file_portable().unwrap().unwrap().path, name);
        }
        assert!(walk.next_file_portable().unwrap().is_none());
        after.path = "../b".into();
        let mut walk = WorktreeWalk::new(&root.path, &exclusions, Some(&after), deadline);
        assert!(walk.next_file_portable().is_err());
    }
}
