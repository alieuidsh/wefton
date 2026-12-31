//! Perf scenarios: fixture builders and the measured argv of every daily
//! command. Each scenario runs 10 times cold (fresh data copy) and 10 times
//! warm (reused data); one-shot commands document their warm policy.
//!
//! 效能情境：每個日常命令的固定資料與受測參數。

use std::collections::BTreeMap;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::perf_run::{OwnedDir, RunOptions, Sample, fresh_dir, fresh_write, median, run_once};

pub const PROJECT: &str = "project_00000000000000000000000000009901";
pub const AGENT0: &str = "agent_00000000000000000000000000009902";
const ACTOR: &str = "human:perf";

pub struct Ctx {
    /// The `--workdir` parent: pre-existing content here is never changed,
    /// moved or removed. Holds one fresh run dir per run plus read-only
    /// repository caches (`cache-*`, only ever read or added).
    pub parent: PathBuf,
    /// This run's own folder (`parent/<run_id>`), 0700, held open.
    /// `work` mirrors `owned.path` for call sites; `owned` is the
    /// authority for deletion.
    pub work: PathBuf,
    pub run_id: String,
    pub owned: crate::perf_run::OwnedDir,
    pub binary: PathBuf,
    pub probe: PathBuf,
    pub fake_acp: PathBuf,
    pub workspace: PathBuf,
    pub env_base: BTreeMap<String, String>,
    pub time_file: PathBuf,
    pub iters: usize,
}

impl Ctx {
    pub fn env(&self) -> BTreeMap<String, String> {
        self.env_base.clone()
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    pub id: String,
    pub mode: String,
    pub n: usize,
    pub wall_ms: f64,
    pub cpu_ms: f64,
    pub rss_mb: f64,
    pub peak_procs: f64,
    pub peak_fds: f64,
    pub wall_min_ms: f64,
    pub wall_max_ms: f64,
    /// False when the wall spread stayed at or above 10% through the cap:
    /// the row says "not stable" and never decides a release.
    pub stable: bool,
    pub wall_spread: f64,
    pub last_stdout: Vec<u8>,
    pub last_stderr_tail: String,
}

pub fn scenario_ids() -> Vec<&'static str> {
    vec![
        "status",
        "task-create",
        "task-list",
        "inbox",
        "agent-spawn",
        "session-start",
        "review-assign",
        "promote",
        "find-symbol-ours",
        "find-text-ours",
        "find-symbol-big",
        "find-text-big",
        "index-first-ours",
        "index-first-big",
        "index-incr",
        "mcp-call",
        "doctor",
        "models-list",
    ]
}

/// Both modes, or cold only for the one-shot ref-moving promote (a warm
/// promote would need a chained main). First-index warm rebuilds on a
/// primed data dir (the no-change rebuild path).
pub fn modes(id: &str) -> Vec<&'static str> {
    match id {
        "promote" => vec!["cold"],
        _ => vec!["cold", "warm"],
    }
}

fn sh(
    program: &str,
    args: &[&str],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<Vec<u8>, String> {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .envs(env.iter())
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("spawn {program} failed / 啟動失敗: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} {} failed / 失敗: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn git(ctx: &Ctx, cwd: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let full: Vec<&str> = [
        &[
            "-c",
            "user.email=perf@example.invalid",
            "-c",
            "user.name=perf",
            "-c",
            "commit.gpgsign=false",
        ][..],
        args,
    ]
    .concat();
    sh("git", &full, &ctx.env_base, cwd)
}

#[cfg(unix)]
fn keep_mode(src: &Path, dst: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(src) {
        let _ = std::fs::set_permissions(dst, meta.permissions());
    }
}

/// Copy a fixture tree into a FRESH directory of this run. The target
/// must not exist at all (refused, never cleared); links inside the source
/// materialize as plain copies, and nothing is ever written through one.
fn copy_dir(owned: &OwnedDir, src: &Path, dst: &Path) -> Result<(), String> {
    fresh_dir(owned, dst)?;
    #[cfg(unix)]
    keep_mode(src, dst);
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rel = dir.strip_prefix(src).map_err(|e| e.to_string())?;
        let target = dst.join(rel);
        if target.as_path() != dst {
            std::fs::create_dir(&target)
                .map_err(|e| format!("mkdir {} failed / 建目錄失敗: {e}", target.display()))?;
        }
        #[cfg(unix)]
        keep_mode(&dir, &target);
        for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                stack.push(entry.path());
            } else {
                let to = target.join(name);
                std::fs::copy(entry.path(), &to).map_err(|e| e.to_string())?;
                #[cfg(unix)]
                keep_mode(&entry.path(), &to);
            }
        }
    }
    Ok(())
}

/// True when `path` is a real directory of this run (never a link).
/// Fixture reuse across modes checks this, not bare existence: a planted
/// link must never be mistaken for our own fixture.
fn is_own_dir(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Ok(m) if m.is_dir() && !m.file_type().is_symlink())
}

/// Minimal `"key" : "value"` extractor for CLI JSON output (std only).
fn json_string(haystack: &[u8], key: &str) -> Option<String> {
    let text = String::from_utf8_lossy(haystack).into_owned();
    let needle = format!("\"{key}\"");
    let mut rest = text.as_str();
    while let Some(at) = rest.find(&needle) {
        rest = &rest[at + needle.len()..];
        let after = rest.trim_start_matches([' ', '\t', '\n', '\r']);
        let after = after
            .strip_prefix(':')?
            .trim_start_matches([' ', '\t', '\n', '\r']);
        if let Some(value) = after.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = value.chars();
            while let Some(c) = chars.next() {
                if c == '"' {
                    return Some(out);
                }
                if c == '\\' {
                    if let Some(e) = chars.next() {
                        out.push(e);
                    }
                } else {
                    out.push(c);
                }
            }
            return None;
        }
    }
    None
}

/// String array for `"key": [...]` in CLI JSON output.
fn json_strings(haystack: &[u8], key: &str) -> Vec<String> {
    let text = String::from_utf8_lossy(haystack).into_owned();
    let needle = format!("\"{key}\"");
    let Some(at) = text.find(&needle) else {
        return Vec::new();
    };
    let rest = &text[at + needle.len()..];
    let Some(open) = rest.find('[') else {
        return Vec::new();
    };
    let rest = &rest[open + 1..];
    let Some(close) = rest.find(']') else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut current = String::new();
    for c in rest[..close].chars() {
        if in_string {
            if escaped {
                current.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
                out.push(std::mem::take(&mut current));
            } else {
                current.push(c);
            }
        } else if c == '"' {
            in_string = true;
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn timed(
    ctx: &Ctx,
    program: &Path,
    args: &[&str],
    owned: Vec<String>,
    env: &BTreeMap<String, String>,
    marker: String,
    stdin_payload: Option<&[u8]>,
    reply_lines: usize,
) -> Result<Sample, String> {
    let options = RunOptions {
        program,
        args,
        owned_args: owned,
        env,
        stdin_payload,
        reply_lines,
        marker: run_marker(ctx, &marker),
        time_file: ctx.time_file.clone(),
    };
    run_once(&options)
}

/// Sampler marker for one measured run: prefixed with this run's id so two
/// runs side by side never share a marker.
fn run_marker(ctx: &Ctx, tag: &str) -> String {
    format!("{}-{tag}", ctx.run_id)
}

/// Wall-time spread of samples: (max - min) / median. A scenario repeats
/// until its spread is under 10% or the cap is reached.
fn wall_spread(samples: &[Sample]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let walls: Vec<f64> = samples.iter().map(|s| s.wall_s).collect();
    let median_wall = median(walls.clone());
    let max = walls.iter().cloned().fold(0.0, f64::max);
    let min = walls.iter().cloned().fold(f64::INFINITY, f64::min);
    if median_wall <= 0.0 {
        if max <= 0.0 { 0.0 } else { f64::INFINITY }
    } else {
        (max - min) / median_wall
    }
}

/// Extra iterations stop once the spread is under 10% or this cap is hit.
fn stability_cap(ctx: &Ctx) -> usize {
    ctx.iters + 8
}

/// Run iterations until at least `ctx.iters` samples hold a wall spread
/// under 10%, or the cap is reached. Iteration indexes keep rising, so
/// every per-iteration path stays fresh.
fn stable_loop(
    ctx: &Ctx,
    mut run: impl FnMut(usize) -> Result<Sample, String>,
) -> Result<Vec<Sample>, String> {
    let mut samples = Vec::new();
    let mut i = 0;
    loop {
        samples.push(run(i)?);
        i += 1;
        if i >= ctx.iters && (wall_spread(&samples) < 0.10 || i >= stability_cap(ctx)) {
            break;
        }
    }
    Ok(samples)
}

fn summarize(id: &str, mode: &str, samples: &[Sample]) -> Result<Row, String> {
    if samples.is_empty() {
        return Err("no samples / 沒有樣本".to_string());
    }
    for sample in samples {
        if !sample.exit_ok {
            return Err(format!(
                "{id}/{mode}: command failed / 命令失敗: {}",
                sample.stderr_tail.chars().take(200).collect::<String>()
            ));
        }
    }
    let wall: Vec<f64> = samples.iter().map(|s| s.wall_s * 1000.0).collect();
    let cpu: Vec<f64> = samples.iter().map(|s| s.cpu_s() * 1000.0).collect();
    let rss: Vec<f64> = samples
        .iter()
        .map(|s| s.max_rss_kb as f64 / 1024.0)
        .collect();
    let peak_procs: Vec<f64> = samples.iter().map(|s| s.peak_procs as f64).collect();
    let peak_fds: Vec<f64> = samples.iter().map(|s| s.peak_fds as f64).collect();
    let last = samples.last().expect("non-empty samples");
    let spread = wall_spread(samples);
    Ok(Row {
        id: id.to_string(),
        mode: mode.to_string(),
        n: samples.len(),
        wall_ms: median(wall.clone()),
        cpu_ms: median(cpu),
        rss_mb: median(rss),
        peak_procs: median(peak_procs),
        peak_fds: median(peak_fds),
        wall_min_ms: wall.iter().cloned().fold(f64::INFINITY, f64::min),
        wall_max_ms: wall.iter().cloned().fold(0.0, f64::max),
        stable: spread < 0.10,
        wall_spread: spread,
        last_stdout: last.stdout.clone(),
        last_stderr_tail: last.stderr_tail.clone(),
    })
}

fn probe_run(ctx: &Ctx, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new(&ctx.probe)
        .args(args)
        .env_clear()
        .envs(ctx.env_base.iter())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("probe spawn failed / 探針啟動失敗: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "probe {} failed / 探針失敗: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

pub(crate) fn cli_run(
    ctx: &Ctx,
    args: &[&str],
    extra_env: &BTreeMap<String, String>,
) -> Result<Vec<u8>, String> {
    let mut env = ctx.env();
    for (k, v) in extra_env {
        env.insert(k.clone(), v.clone());
    }
    let output = Command::new(&ctx.binary)
        .args(args)
        .env_clear()
        .envs(env.iter())
        .current_dir(&ctx.work)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cli spawn failed / 命令啟動失敗: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "wefton {} failed / 失敗: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// True when `cache` is a real directory (never a link) whose marker
/// file (also a real file, never a link) holds exactly `want`. Read-only:
/// a mismatch reuses nothing and removes nothing.
fn cache_valid(cache: &Path, marker: &str, want: &str) -> bool {
    if !is_own_dir(cache) {
        return false;
    }
    let file = cache.join(marker);
    if !matches!(std::fs::symlink_metadata(&file), Ok(m) if m.is_file() && !m.file_type().is_symlink())
    {
        return false;
    }
    std::fs::read_to_string(&file)
        .map(|s| s.trim().to_string())
        .ok()
        .as_deref()
        == Some(want)
}

/// Snapshot of this workspace at HEAD (deterministic per commit), kept as a
/// read-only cache in the workdir parent: reused only by reading (copied or
/// cloned from), never changed, moved or removed. Markers decide nothing
/// about deletion any more; a mismatch just builds elsewhere.
fn ensure_ours(ctx: &Ctx) -> Result<PathBuf, String> {
    let head = sh("git", &["rev-parse", "HEAD"], &ctx.env_base, &ctx.workspace)?;
    let head = String::from_utf8_lossy(&head).trim().to_string();
    let short: String = head.chars().take(12).collect();
    let cache = ctx.parent.join(format!("cache-ours-{short}"));
    if cache_valid(&cache, ".perf-head", &head) {
        return Ok(cache);
    }
    let tmp = OwnedDir::create(&ctx.parent, "build-ours")?;
    if let Err(error) = build_ours_cache(ctx, &tmp, &head) {
        let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
        return Err(error);
    }
    place_cache(ctx, &cache, ".perf-head", &head, tmp, "ours")
}

fn build_ours_cache(ctx: &Ctx, tmp: &OwnedDir, head: &str) -> Result<(), String> {
    let repo = tmp.path.join("repo");
    sh(
        "git",
        &[
            "clone",
            "-q",
            ctx.workspace.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
        &ctx.env_base,
        &ctx.work,
    )?;
    git(ctx, &repo, &["checkout", "-q", head])?;
    fresh_write(&repo.join(".perf-head"), format!("{head}\n").as_bytes())
}

/// Generated 100,000-file repository (deterministic content), cached like
/// the workspace snapshot: read-only reuse, built in a fresh tmp dir.
fn ensure_big(ctx: &Ctx) -> Result<PathBuf, String> {
    let cache = ctx.parent.join("cache-big-100000-v1");
    if cache_valid(&cache, ".perf-big", "100000-v1") {
        return Ok(cache);
    }
    let tmp = OwnedDir::create(&ctx.parent, "build-big")?;
    if let Err(error) = build_big_cache(ctx, &tmp) {
        let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
        return Err(error);
    }
    place_cache(ctx, &cache, ".perf-big", "100000-v1", tmp, "big")
}

fn build_big_cache(ctx: &Ctx, tmp: &OwnedDir) -> Result<(), String> {
    let repo = tmp.path.join("repo");
    std::fs::create_dir(&repo).map_err(|e| format!("mkdir failed / 建目錄失敗: {e}"))?;
    for dir in 0..500 {
        let group = repo.join(format!("b{dir:04}"));
        std::fs::create_dir(&group).map_err(|e| e.to_string())?;
        for file in 0..200 {
            let i = dir * 200 + file;
            let mut body = format!("//! generated module {i}\n");
            body.push_str(&format!("fn generated_symbol_{i}() -> u32 {{ {i} }}\n"));
            body.push_str(&format!(
                "fn generated_helper_{}() -> u32 {{ generated_symbol_{}() + 1 }}\n",
                i, i
            ));
            if i % 7 == 0 {
                body.push_str(&format!("// needle_haystack_{}\n", i % 50));
            }
            fresh_write(&group.join(format!("m{file:03}.rs")), body.as_bytes())?;
        }
    }
    git(ctx, &repo, &["init", "-q", "-b", "main"])?;
    git(ctx, &repo, &["add", "-A"])?;
    git(
        ctx,
        &repo,
        &["commit", "-q", "-m", "generated 100000 files"],
    )?;
    fresh_write(&repo.join(".perf-big"), b"100000-v1\n")
}

/// Place a fresh build under its content-keyed cache name: rename it there
/// only when nothing is there at all (whatever is there is never touched;
/// a lost race with another builder just adopts the winner). The loser's
/// own tmp dir is removed through its held handle. A poisoned name (wrong
/// marker) is left strictly alone and our own build is adopted into the
/// run dir, so nothing of ours stays in the shared parent either.
fn place_cache(
    ctx: &Ctx,
    cache: &Path,
    marker: &str,
    want: &str,
    tmp: OwnedDir,
    tag: &str,
) -> Result<PathBuf, String> {
    let repo = tmp.path.join("repo");
    if !is_own_dir(&repo) {
        let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
        return Err("cache build produced no repo / 快取建置失敗".to_string());
    }
    match std::fs::symlink_metadata(cache) {
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && std::fs::rename(&repo, cache).is_ok() =>
        {
            let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
            return Ok(cache.to_path_buf());
        }
        // Anything there (or a lost race with another builder): adopt below.
        _ => {}
    }
    if cache_valid(cache, marker, want) {
        let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
        return Ok(cache.to_path_buf());
    }
    let adopted = ctx.work.join(format!("adopted-{tag}"));
    if std::fs::symlink_metadata(&adopted).is_ok() {
        let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
        return Err(format!(
            "{} already exists; refusing / 已存在，拒絕",
            adopted.display()
        ));
    }
    std::fs::rename(&repo, &adopted).map_err(|e| format!("adopt cache build: {e} / 採用失敗"))?;
    let _ = crate::perf_run::remove_owned_dir(&tmp, &ctx.parent);
    Ok(adopted)
}

/// Seed a small data dir through the probe.
fn seed_small(ctx: &Ctx, data: &Path) -> Result<(), String> {
    fresh_dir(&ctx.owned, data)?;
    probe_run(
        ctx,
        &[
            "seed",
            data.to_str().unwrap(),
            "--tasks",
            "5",
            "--messages",
            "5",
            "--agents",
            "2",
        ],
    )?;
    Ok(())
}

/// Session/agent base: set-up data, a project opened through the CLI
/// (which writes the launch policy spawn needs), a registered community
/// runtime pointing at the stand-in CLI, plus one leader.
/// Returns (data, runtime, leader, project).
pub fn session_base(ctx: &Ctx, tag: &str) -> Result<(PathBuf, String, String, String), String> {
    let data = ctx.work.join(format!("data-{tag}"));
    fresh_dir(&ctx.owned, &data)?;
    // Setup exits 3 without a vendor sign-in; only its side effects matter.
    let empty = BTreeMap::new();
    let _ = cli_run(
        ctx,
        &[
            "setup",
            "--defaults",
            "--no-project",
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &empty,
    );
    if !data.join("sandbox").join("approved-roots.json").is_file() {
        return Err("setup wrote no sandbox state / setup 未完成".to_string());
    }
    let repo = ctx.work.join(format!("repo-{tag}"));
    fresh_dir(&ctx.owned, &repo)?;
    fresh_write(&repo.join("work.txt"), b"initial")?;
    git(ctx, &repo, &["init", "-q", "-b", "main"])?;
    git(ctx, &repo, &["add", "-A"])?;
    git(ctx, &repo, &["commit", "-q", "-m", "initial"])?;
    let opened = cli_run(
        ctx,
        &[
            "project",
            "open",
            "--repo",
            repo.to_str().unwrap(),
            "--name",
            "perf",
            "--actor",
            ACTOR,
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &empty,
    )?;
    let project = json_string(&opened, "id").ok_or("project open printed no id / 無專案 id")?;
    // Community runtimes only launch with network=none (as in the e2e fixture).
    probe_run(
        ctx,
        &[
            "set-network-none",
            data.to_str().unwrap(),
            "--project",
            &project,
        ],
    )?;
    let fx = ctx.work.join(format!("rt-{tag}"));
    fresh_dir(&ctx.owned, &fx)?;
    let bin = fx.join("wefton-fake-acp");
    std::fs::copy(&ctx.fake_acp, &bin).map_err(|e| format!("copy fake-acp: {e}"))?;
    fresh_write(&fx.join("demo.bundle"), b"bundle")?;
    // The shipped fixture launches with `"args": []`: the stand-in then
    // answers the "ok" scenario by default. Keep it byte-identical.
    let demo = ctx
        .workspace
        .join("crates/wefton/tests/it/fixtures/acp_demo.json");
    let manifest =
        std::fs::read_to_string(&demo).map_err(|e| format!("read demo manifest: {e}"))?;
    if !manifest.contains("\"args\": []") {
        return Err("demo manifest changed shape / 示範清單已變".to_string());
    }
    fresh_write(&fx.join("manifest.json"), manifest.as_bytes())?;
    community_add(ctx, &data, &fx)?;
    let empty = BTreeMap::new();
    let out = cli_run(
        ctx,
        &[
            "agent",
            "spawn",
            "--project",
            &project,
            "--name",
            "lead",
            "--role",
            "leader",
            "--runtime",
            "unverified.demo",
            "--model",
            "m-a",
            "--effort",
            "high",
            "--task-title",
            "lead",
            "--actor",
            ACTOR,
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &empty,
    )?;
    let leader = json_string(&out, "agentId").ok_or("spawn printed no agentId / 無 agentId")?;
    Ok((data, "unverified.demo".to_string(), leader, project))
}

/// Admit the stand-in runtime into a data dir. Admissions pin the data
/// dir identity, so a copied fixture must be re-admitted (the stale copy
/// is dropped first).
pub fn community_add(ctx: &Ctx, data: &Path, fx: &Path) -> Result<(), String> {
    // Every data dir here is fresh, so no stale admission can exist; the
    // product writes the admission itself.
    let bin = fx.join("wefton-fake-acp");
    let sha = sh(
        "sha256sum",
        &[bin.to_str().unwrap()],
        &ctx.env_base,
        &ctx.work,
    )?;
    let sha = String::from_utf8_lossy(&sha);
    let sha = sha.split_whitespace().next().unwrap_or("").to_string();
    cli_run(
        ctx,
        &[
            "runtime",
            "community",
            "add",
            "--manifest",
            fx.join("manifest.json").to_str().unwrap(),
            "--runtime-binary",
            bin.to_str().unwrap(),
            "--pin-sha256",
            &sha,
            "--accept-unverified",
            "--actor",
            ACTOR,
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &BTreeMap::new(),
    )?;
    Ok(())
}

pub fn spawn_worker(
    ctx: &Ctx,
    data: &Path,
    project: &str,
    runtime: &str,
    leader: &str,
    name: &str,
) -> Result<(String, String), String> {
    let empty = BTreeMap::new();
    let out = cli_run(
        ctx,
        &[
            "agent",
            "spawn",
            "--project",
            project,
            "--name",
            name,
            "--role",
            "worker",
            "--runtime",
            runtime,
            "--model",
            "m-b",
            "--effort",
            "high",
            "--task-title",
            "test",
            "--task-text",
            "Reply OK",
            "--from",
            leader,
            "--actor",
            ACTOR,
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &empty,
    )?;
    let agent = json_string(&out, "agentId").ok_or("spawn printed no agentId / 無 agentId")?;
    let run = json_string(&out, "runId").ok_or("spawn printed no runId / 無 runId")?;
    Ok((agent, run))
}

fn sc_status(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let base = ctx.work.join(format!("fx-status-{mode}"));
    seed_small(ctx, &base)?;
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-status-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &["status", "--data-dir"],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-status-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("status", mode, &samples)
}

fn sc_task_create(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let base = ctx.work.join(format!("fx-task-create-{mode}"));
    fresh_dir(&ctx.owned, &base)?;
    probe_run(
        ctx,
        &[
            "seed",
            base.to_str().unwrap(),
            "--tasks",
            "0",
            "--messages",
            "0",
            "--agents",
            "1",
        ],
    )?;
    let brief = ctx.work.join(format!("brief-{mode}.md"));
    fresh_write(
        &brief,
        b"goal: build\nacceptance: test; inspect\nconstraints: local\n",
    )?;
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-task-create-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "task",
                "create",
                "--brief-file",
                brief.to_str().unwrap(),
                "--project",
                PROJECT,
                "--actor",
                ACTOR,
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-task-create-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("task-create", mode, &samples)
}

fn sc_task_list(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let base = ctx.work.join(format!("fx-task-list-{mode}"));
    fresh_dir(&ctx.owned, &base)?;
    probe_run(
        ctx,
        &[
            "seed",
            base.to_str().unwrap(),
            "--tasks",
            "500",
            "--messages",
            "0",
            "--agents",
            "4",
        ],
    )?;
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-task-list-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.probe,
            &["task-list"],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-task-list-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("task-list", mode, &samples)
}

fn sc_inbox(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let base = ctx.work.join(format!("fx-inbox-{mode}"));
    fresh_dir(&ctx.owned, &base)?;
    probe_run(
        ctx,
        &[
            "seed",
            base.to_str().unwrap(),
            "--tasks",
            "5",
            "--messages",
            "500",
            "--agents",
            "4",
        ],
    )?;
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-inbox-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.probe,
            &["inbox"],
            vec![
                data.to_string_lossy().into_owned(),
                "--agent".to_string(),
                AGENT0.to_string(),
            ],
            &env,
            format!("perf-inbox-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("inbox", mode, &samples)
}

fn sc_agent_spawn(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let (base, runtime, leader, project) = session_base(ctx, &format!("spawn-{mode}"))?;
    let fx = ctx.work.join(format!("rt-spawn-{mode}"));
    let samples = stable_loop(ctx, |i| {
        let (data, leader_id) = if mode == "cold" {
            let dir = ctx.work.join(format!("run-spawn-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            community_add(ctx, &dir, &fx)?;
            (dir, leader.clone())
        } else {
            (base.clone(), leader.clone())
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "agent",
                "spawn",
                "--project",
                &project,
                "--name",
                &format!("perf-{mode}-{i}"),
                "--role",
                "worker",
                "--runtime",
                &runtime,
                "--model",
                "m-b",
                "--effort",
                "high",
                "--task-title",
                "test",
                "--task-text",
                "Reply OK",
                "--from",
                &leader_id,
                "--actor",
                ACTOR,
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-spawn-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("agent-spawn", mode, &samples)
}

fn sc_session_start(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let (base, runtime, leader, project) = session_base(ctx, &format!("session-{mode}"))?;
    let fx = ctx.work.join(format!("rt-session-{mode}"));
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-session-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            community_add(ctx, &dir, &fx)?;
            dir
        } else {
            base.clone()
        };
        // One fresh worker per run keeps the measured turn identical.
        let (agent, run) = spawn_worker(
            ctx,
            &data,
            &project,
            &runtime,
            &leader,
            &format!("sess-{mode}-{i}"),
        )?;
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "session",
                "run",
                "--once",
                "--write",
                "--project",
                &project,
                "--agent",
                &agent,
                "--run-id",
                &run,
                "--actor",
                ACTOR,
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-session-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("session-start", mode, &samples)
}

fn sc_mcp_call(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let base = ctx.work.join(format!("fx-mcp-{mode}"));
    seed_small(ctx, &base)?;
    let payload = "{\"jsonrpc\": \"2.0\", \"id\": 1, \"method\": \"initialize\", \"params\": {\"protocolVersion\": \"2024-11-05\"}}\n\
         {\"jsonrpc\": \"2.0\", \"id\": 2, \"method\": \"tools/call\", \"params\": {\"name\": \"status\", \"arguments\": {\"args\": [\"--json\"]}}}\n";
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-mcp-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &["mcp", "--data-dir"],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-mcp-{mode}-{i}"),
            Some(payload.as_bytes()),
            2,
        )?;
        Ok(sample)
    })?;
    summarize("mcp-call", mode, &samples)
}

fn sc_doctor(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    // Doctor checks setup state, so its fixture is a set-up directory (like
    // a real user's): setup first, then the small seed. Both unmeasured.
    let base = ctx.work.join(format!("fx-doctor-{mode}"));
    fresh_dir(&ctx.owned, &base)?;
    // Setup exits 3 without a vendor sign-in (this lab has none); its
    // directory side effects are what doctor needs, so only they are
    // asserted, not the exit status.
    let _ = cli_run(
        ctx,
        &[
            "setup",
            "--defaults",
            "--no-project",
            "--data-dir",
            base.to_str().unwrap(),
        ],
        &BTreeMap::new(),
    );
    if !base.join("sandbox").join("approved-roots.json").is_file() {
        return Err("setup wrote no sandbox state / setup 未完成".to_string());
    }
    probe_run(
        ctx,
        &[
            "seed",
            base.to_str().unwrap(),
            "--tasks",
            "5",
            "--messages",
            "5",
            "--agents",
            "2",
        ],
    )?;

    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-doctor-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &["doctor", "--data-dir"],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-doctor-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("doctor", mode, &samples)
}

fn sc_models_list(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let base = ctx.work.join(format!("fx-models-{mode}"));
    seed_small(ctx, &base)?;
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-models-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &["models", "list", "--data-dir"],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-models-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("models-list", mode, &samples)
}

fn find_query(ctx: &Ctx, repo: &Path, candidates: &[&str]) -> Result<String, String> {
    for candidate in candidates {
        let matches = sh(
            "git",
            &["grep", "-l", "--max-count=1", candidate, "HEAD"],
            &ctx.env_base,
            repo,
        )
        .unwrap_or_default();
        if !matches.is_empty() {
            return Ok(candidate.to_string());
        }
    }
    Err("no find query matches the snapshot / 找不到查詢字串".to_string())
}

fn build_index(ctx: &Ctx, repo_id: &str, repo: &Path, data: &Path) -> Result<(), String> {
    let empty = BTreeMap::new();
    cli_run(
        ctx,
        &[
            "index",
            "build",
            "--repo",
            repo_id,
            "--repo-root",
            repo.to_str().unwrap(),
            "--data-dir",
            data.to_str().unwrap(),
        ],
        &empty,
    )?;
    Ok(())
}

fn sc_find(
    ctx: &Ctx,
    id: &str,
    subcommand: &str,
    repo_id: &str,
    query: &str,
    mode: &str,
) -> Result<Row, String> {
    let repo = if repo_id == "ours" {
        ensure_ours(ctx)?
    } else {
        ensure_big(ctx)?
    };
    // The repo is a read-only cache: the find commands only read it (the
    // index goes into the run's own data dir). The built fixture is reused
    // across modes within this run, never rebuilt, never removed.
    let base = ctx.work.join(format!("fx-{id}"));
    if !is_own_dir(&base) {
        fresh_dir(&ctx.owned, &base)?;
        build_index(ctx, repo_id, &repo, &base)?;
    }
    let samples = stable_loop(ctx, |i| {
        let data = if mode == "cold" {
            let dir = ctx.work.join(format!("run-{id}-{i}"));
            copy_dir(&ctx.owned, &base, &dir)?;
            dir
        } else {
            base.clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "find",
                subcommand,
                query,
                "--repo",
                repo_id,
                "--repo-root",
                repo.to_str().unwrap(),
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-{id}-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize(id, mode, &samples)
}

fn sc_index_first(ctx: &Ctx, id: &str, repo_id: &str, mode: &str) -> Result<Row, String> {
    let repo = if repo_id == "ours" {
        ensure_ours(ctx)?
    } else {
        ensure_big(ctx)?
    };
    // Warm builds on a primed data dir: one unmeasured full build first,
    // then the measured runs reuse it in place (the no-change rebuild path).
    let warm_base = if mode == "warm" {
        let base = ctx.work.join(format!("fx-{id}-warm"));
        fresh_dir(&ctx.owned, &base)?;
        build_index(ctx, repo_id, &repo, &base)?;
        Some(base)
    } else {
        None
    };
    let samples = stable_loop(ctx, |i| {
        let data = if let Some(base) = &warm_base {
            base.clone()
        } else {
            let dir = ctx.work.join(format!("run-{id}-{i}"));
            fresh_dir(&ctx.owned, &dir)?;
            dir
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "index",
                "build",
                "--repo",
                repo_id,
                "--repo-root",
                repo.to_str().unwrap(),
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-{id}-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize(id, mode, &samples)
}

fn sc_index_incr(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    // The cache is only READ (cloned from): all mutation (worktrees,
    // commits) happens on the owned clone inside the run dir.
    let repo_cache = ensure_ours(ctx)?;
    // Built once per run and reused across modes: the index is only copied
    // from, and the clone is left clean (worktrees removed) by each mode.
    let data_src = ctx.work.join("fx-incr");
    if !is_own_dir(&data_src) {
        fresh_dir(&ctx.owned, &data_src)?;
        build_index(ctx, "ours", &repo_cache, &data_src)?;
    }
    let repo_src = ctx.work.join("incr-src");
    if !is_own_dir(&repo_src) {
        sh(
            "git",
            &[
                "clone",
                "-q",
                repo_cache.to_str().unwrap(),
                repo_src.to_str().unwrap(),
            ],
            &ctx.env_base,
            &ctx.work,
        )?;
    }
    let base = git(ctx, &repo_src, &["rev-parse", "HEAD"])?;
    let base = String::from_utf8_lossy(&base).trim().to_string();
    // Warm reuses one worktree; cold checks out a fresh worktree per run
    // (fresh inodes, cold page cache) instead of copying the object store.
    // All worktree paths are fresh, so git itself enforces freshness.
    let (repo, data) = if mode == "warm" {
        let repo = ctx.work.join("run-incr-warm-repo");
        let data = ctx.work.join("run-incr-warm-data");
        git(
            ctx,
            &repo_src,
            &["worktree", "add", "--detach", repo.to_str().unwrap(), &base],
        )?;
        copy_dir(&ctx.owned, &data_src, &data)?;
        (repo, data)
    } else {
        (PathBuf::new(), PathBuf::new())
    };
    let samples = stable_loop(ctx, |i| {
        let (repo, data) = if mode == "cold" {
            let repo = ctx.work.join(format!("run-incr-{i}-repo"));
            let data = ctx.work.join(format!("run-incr-{i}-data"));
            git(
                ctx,
                &repo_src,
                &["worktree", "add", "--detach", repo.to_str().unwrap(), &base],
            )?;
            copy_dir(&ctx.owned, &data_src, &data)?;
            (repo, data)
        } else {
            (repo.clone(), data.clone())
        };
        // One changed file per build (setup, not measured); a fresh name
        // per iteration, so the warm worktree never rewrites a file.
        let scratch = repo.join(format!("perf-scratch-{i}.txt"));
        fresh_write(&scratch, format!("iteration {i}\n").as_bytes())?;
        git(ctx, &repo, &["add", "-A"])?;
        git(ctx, &repo, &["commit", "-q", "-m", &format!("perf {i}")])?;
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "index",
                "build",
                "--repo",
                "ours",
                "--repo-root",
                repo.to_str().unwrap(),
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-incr-{mode}-{i}"),
            None,
            0,
        )?;
        if mode == "cold" {
            let _ = git(
                ctx,
                &repo_src,
                &["worktree", "remove", "--force", repo.to_str().unwrap()],
            );
        }
        Ok(sample)
    })?;
    if mode == "warm" {
        let _ = git(
            ctx,
            &repo_src,
            &["worktree", "remove", "--force", repo.to_str().unwrap()],
        );
    }
    summarize("index-incr", mode, &samples)
}

/// Review base: a git worktree plus seeded review rows. Returns
/// (data, repo, task ids, reviewer).
fn review_base(
    ctx: &Ctx,
    tag: &str,
    tasks: usize,
) -> Result<(PathBuf, PathBuf, Vec<String>, String), String> {
    // The worktree lives inside the data dir (as in the review tests):
    // promote pins the repo through the filesystem boundary.
    let data = ctx.work.join(format!("data-{tag}"));
    fresh_dir(&ctx.owned, &data)?;
    // The repo is a sibling of the data dir and the work root approves
    // both for writes, exactly like the promote tests.
    let root = data.parent().unwrap().to_path_buf();
    let sandbox = data.join("sandbox");
    fresh_dir(&ctx.owned, &sandbox)?;
    let roots = sandbox.join("approved-roots.json");
    fresh_write(
        &roots,
        format!("{{\"write\": [\"{}\"]}}", root.display()).as_bytes(),
    )?;
    #[cfg(unix)]
    std::fs::set_permissions(&roots, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let repo = ctx.work.join(format!("repo-{tag}"));
    fresh_dir(&ctx.owned, &repo)?;
    fresh_write(&repo.join("work.txt"), b"initial")?;
    git(ctx, &repo, &["init", "-q", "-b", "main"])?;
    // Repo-local identity for the promote flow's own git calls.
    let config = std::fs::read_to_string(repo.join(".git").join("config")).unwrap_or_default();
    crate::perf_run::rewrite_file(
        &repo.join(".git").join("config"),
        format!("{config}\n[user]\nname = perf\nemail = perf@example.invalid\n[commit]\ngpgsign = false\n").as_bytes(),
    )?;
    git(ctx, &repo, &["add", "-A"])?;
    git(ctx, &repo, &["commit", "-q", "-m", "initial"])?;
    let out = probe_run(
        ctx,
        &[
            "seed-review",
            data.to_str().unwrap(),
            "--worktree",
            repo.to_str().unwrap(),
            "--tasks",
            &tasks.to_string(),
        ],
    )?;
    let ids = json_strings(&out, "tasks");
    let reviewer =
        json_string(&out, "reviewer").ok_or("seed-review printed no reviewer / 無 reviewer")?;
    if ids.len() != tasks {
        return Err("seed-review printed wrong task count / 任務數不對".to_string());
    }
    Ok((data, repo, ids, reviewer))
}

fn sc_review_assign(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    // Warm reuses one base and assigns independent tasks; cold reseeds per
    // run because assign mutates (a second assign takes the duplicate path).
    // The warm base seeds the stability cap, so extra iterations still find
    // a fresh task.
    let warm = if mode == "warm" {
        Some(review_base(ctx, "assign-warm", stability_cap(ctx))?)
    } else {
        None
    };
    let samples = stable_loop(ctx, |i| {
        let (data, _repo, ids, reviewer) = if let Some((data, repo, ids, reviewer)) = &warm {
            (data.clone(), repo.clone(), ids.clone(), reviewer.clone())
        } else {
            review_base(ctx, &format!("assign-{i}"), 1)?
        };
        let task = if mode == "warm" {
            ids[i].clone()
        } else {
            ids[0].clone()
        };
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "review",
                "assign",
                &task,
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
                "--reviewer",
                &reviewer,
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-assign-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("review-assign", mode, &samples)
}

fn sc_promote(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let samples = stable_loop(ctx, |i| {
        // Fresh base per run: promote moves the main ref (one-shot). The
        // integration branch carries one reviewed commit ahead of main, so
        // the measured promote is a real fast-forward (an already-current
        // main would instead hit the ref-transaction timeout; see SHARED).
        let (data, repo, ids, reviewer) = review_base(ctx, &format!("promote-{i}"), 1)?;
        let task = ids[0].clone();
        let empty = BTreeMap::new();
        git(ctx, &repo, &["checkout", "-q", "-b", "integration"])?;
        crate::perf_run::rewrite_file(&repo.join("work.txt"), b"reviewed change")?;
        git(ctx, &repo, &["add", "-A"])?;
        git(ctx, &repo, &["commit", "-q", "-m", "reviewed"])?;
        let assigned = cli_run(
            ctx,
            &[
                "review",
                "assign",
                &task,
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
                "--reviewer",
                &reviewer,
                "--data-dir",
                data.to_str().unwrap(),
            ],
            &empty,
        )?;
        let request = json_string(&assigned, "message_id")
            .ok_or("assign printed no message_id / 無 message_id")?;
        let signer = format!("agent:{reviewer}");
        cli_run(
            ctx,
            &[
                "review",
                "record",
                &task,
                "--project",
                PROJECT,
                "--actor",
                &signer,
                "--reviewer",
                &reviewer,
                "--verdict",
                "PASS",
                "--request",
                &request,
                "--data-dir",
                data.to_str().unwrap(),
            ],
            &empty,
        )?;
        // Back to main: the worktree holds main while the review covers
        // the integration tip, like a real promotion.
        git(ctx, &repo, &["checkout", "-q", "main"])?;
        let main = git(ctx, &repo, &["rev-parse", "main"])?;
        let main = String::from_utf8_lossy(&main).trim().to_string();
        let env = ctx.env();
        let sample = timed(
            ctx,
            &ctx.binary,
            &[
                "review",
                "promote",
                "--task",
                &task,
                "--project",
                PROJECT,
                "--integration-ref",
                "refs/heads/integration",
                "--expect-main",
                &main,
                "--actor",
                "human:operator",
                "--data-dir",
            ],
            vec![data.to_string_lossy().into_owned()],
            &env,
            format!("perf-promote-{mode}-{i}"),
            None,
            0,
        )?;
        Ok(sample)
    })?;
    summarize("promote", mode, &samples)
}

pub fn run_scenario(ctx: &Ctx, id: &str, mode: &str) -> Result<Row, String> {
    match (id, mode) {
        ("status", _) => sc_status(ctx, mode),
        ("task-create", _) => sc_task_create(ctx, mode),
        ("task-list", _) => sc_task_list(ctx, mode),
        ("inbox", _) => sc_inbox(ctx, mode),
        ("agent-spawn", _) => sc_agent_spawn(ctx, mode),
        ("session-start", _) => sc_session_start(ctx, mode),
        ("review-assign", _) => sc_review_assign(ctx, mode),
        ("promote", _) => sc_promote(ctx, mode),
        ("mcp-call", _) => sc_mcp_call(ctx, mode),
        ("doctor", _) => sc_doctor(ctx, mode),
        ("models-list", _) => sc_models_list(ctx, mode),
        ("find-symbol-ours", _) => {
            let repo = ensure_ours(ctx)?;
            let query = find_query(
                ctx,
                &repo,
                &["list_tasks", "task_create", "spawn_with_lifecycle"],
            )?;
            sc_find(ctx, id, "symbol", "ours", &query, mode)
        }
        ("find-text-ours", _) => {
            let repo = ensure_ours(ctx)?;
            let query = find_query(
                ctx,
                &repo,
                &["needle", "spawn_with_lifecycle", "review_request"],
            )?;
            sc_find(ctx, id, "text", "ours", &query, mode)
        }
        ("find-symbol-big", _) => sc_find(ctx, id, "symbol", "big", "generated_symbol_42424", mode),
        ("find-text-big", _) => sc_find(ctx, id, "text", "big", "needle_haystack_13", mode),
        ("index-first-ours", _) => sc_index_first(ctx, id, "ours", mode),
        ("index-first-big", _) => sc_index_first(ctx, id, "big", mode),
        ("index-incr", _) => sc_index_incr(ctx, mode),
        _ => Err(format!("unknown scenario / 未知情境: {id}")),
    }
}

/// Stability: a scenario repeats until its wall spread (max-min)/median
/// is under 10% or the cap is reached; the row then says "not stable".
#[cfg(test)]
mod stability_tests {
    use super::*;

    fn walls(values: &[f64]) -> Vec<Sample> {
        values
            .iter()
            .map(|w| Sample {
                wall_s: *w,
                exit_ok: true,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn spread_is_max_min_over_median() {
        assert!((wall_spread(&walls(&[100.0])) - 0.0).abs() < 1e-9);
        assert!((wall_spread(&walls(&[96.0, 100.0, 104.0])) - 0.08).abs() < 1e-9);
        assert!(wall_spread(&walls(&[96.0, 100.0, 104.0])) < 0.10);
        // Exactly 10% is not under 10%.
        assert!((wall_spread(&walls(&[95.0, 100.0, 105.0])) - 0.10).abs() < 1e-9);
        assert!(wall_spread(&walls(&[95.0, 100.0, 105.0])) >= 0.10);
        assert!(wall_spread(&walls(&[100.0, 200.0])) >= 0.10);
    }

    #[test]
    fn zero_walls_do_not_divide_by_zero() {
        assert_eq!(wall_spread(&[]), 0.0);
        assert_eq!(wall_spread(&walls(&[0.0, 0.0])), 0.0);
        // Zero median with a nonzero max: infinitely spread, never stable.
        assert!(wall_spread(&walls(&[0.0, 0.0, 1.0])).is_infinite());
    }

    #[test]
    fn summarize_marks_unstable_rows() {
        let row = summarize("s", "cold", &walls(&[100.0, 200.0])).expect("row");
        assert!(!row.stable, "wide spread says not stable");
        assert!(
            (row.wall_spread - 2.0 / 3.0).abs() < 1e-9,
            "{}",
            row.wall_spread
        );
        let row = summarize("s", "cold", &walls(&[99.0, 100.0, 101.0])).expect("row");
        assert!(row.stable, "tight spread is stable");
    }

    #[test]
    fn only_promote_is_cold_only() {
        assert_eq!(modes("promote"), vec!["cold"]);
        assert_eq!(modes("index-first-ours"), vec!["cold", "warm"]);
        assert_eq!(modes("index-first-big"), vec!["cold", "warm"]);
        assert_eq!(modes("status"), vec!["cold", "warm"]);
    }
}

/// Workdir ownership: the parent keeps whatever was there before the run
/// (the review's `repos/ours`-without-marker shape included); caches are
/// only read, never changed, moved or removed. Unix-only: the tool runs on
/// Linux only.
#[cfg(all(test, unix))]
mod ownership_tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::perf_run::remove_owned_dir;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn create() -> Self {
            let path = std::env::temp_dir().join(format!(
                "perf-scen-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("scratch parent");
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// A tiny git repo standing in for the workspace (fast to clone).
    fn tiny_repo(dir: &Path) -> PathBuf {
        let repo = dir.join("workspace");
        std::fs::create_dir(&repo).expect("tiny repo dir");
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "empty",
        ]);
        std::fs::write(repo.join("f.txt"), b"hi\n").expect("tiny file");
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            "one",
        ]);
        repo
    }

    fn test_ctx(scratch: &Scratch, workspace: &Path) -> Ctx {
        let owned = OwnedDir::create(&scratch.path, "run").expect("run dir");
        let run_id = owned
            .path
            .file_name()
            .expect("run name")
            .to_string_lossy()
            .into_owned();
        let work = owned.path.clone();
        let home = work.join("home");
        std::fs::create_dir(&home).expect("home");
        Ctx {
            parent: scratch.path.clone(),
            work: work.clone(),
            run_id,
            owned,
            binary: scratch.path.join("no-binary"),
            probe: scratch.path.join("no-probe"),
            fake_acp: scratch.path.join("no-fake-acp"),
            workspace: workspace.to_path_buf(),
            env_base: BTreeMap::from([
                ("PATH".to_string(), "/usr/bin:/bin".to_string()),
                ("HOME".to_string(), home.to_string_lossy().into_owned()),
                ("TZ".to_string(), "UTC".to_string()),
                ("LANG".to_string(), "C".to_string()),
            ]),
            time_file: work.join("time.txt"),
            iters: 1,
        }
    }

    #[test]
    fn run_markers_carry_the_run_id() {
        let scratch = Scratch::create();
        let workspace = tiny_repo(&scratch.path);
        let first = test_ctx(&scratch, &workspace);
        let second = test_ctx(&scratch, &workspace);
        assert_ne!(first.run_id, second.run_id);
        let a = run_marker(&first, "perf-status-cold-0");
        let b = run_marker(&second, "perf-status-cold-0");
        assert_ne!(a, b, "two runs never share a marker");
        assert!(a.starts_with(&first.run_id) && a.ends_with("perf-status-cold-0"));
        remove_owned_dir(&first.owned, &scratch.path).expect("remove first run");
        remove_owned_dir(&second.owned, &scratch.path).expect("remove second run");
    }

    #[test]
    fn ours_cache_builds_once_and_is_only_read() {
        let scratch = Scratch::create();
        let workspace = tiny_repo(&scratch.path);
        let ctx = test_ctx(&scratch, &workspace);
        let head = sh("git", &["rev-parse", "HEAD"], &ctx.env_base, &workspace).expect("rev-parse");
        let head = String::from_utf8_lossy(&head).trim().to_string();
        let cache = ensure_ours(&ctx).expect("build cache");
        assert_eq!(
            cache,
            scratch.path.join(format!("cache-ours-{}", &head[..12])),
            "content-keyed name in the parent"
        );
        assert!(cache.join(".git").is_dir());
        assert_eq!(
            std::fs::read_to_string(cache.join(".perf-head"))
                .expect("marker")
                .trim(),
            head
        );
        // A second run reuses it by reading: same path, marker untouched.
        let again = ensure_ours(&ctx).expect("reuse cache");
        assert_eq!(again, cache);
        assert_eq!(
            std::fs::read_to_string(cache.join(".perf-head"))
                .expect("marker")
                .trim(),
            head
        );
        remove_owned_dir(&ctx.owned, &scratch.path).expect("remove run dir");
        // The run dir is gone; the cache stays for later runs.
        assert!(!ctx.work.exists());
        assert!(cache.join(".git").is_dir());
    }

    #[test]
    fn poisoned_cache_name_is_left_alone() {
        let scratch = Scratch::create();
        let workspace = tiny_repo(&scratch.path);
        // The review's shape: something already there under a cache name,
        // without the right marker. It must survive the run byte-identical.
        let head = String::from_utf8(
            Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&workspace)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .expect("utf8");
        let head = head.trim().to_string();
        let planted = scratch.path.join(format!("cache-ours-{}", &head[..12]));
        std::fs::create_dir(&planted).expect("plant dir");
        std::fs::write(planted.join("precious"), b"do not touch").expect("plant file");
        std::fs::write(planted.join(".perf-head"), b"wrong\n").expect("plant marker");
        let ctx = test_ctx(&scratch, &workspace);
        let used = ensure_ours(&ctx).expect("adopt own build");
        assert!(
            used.starts_with(&ctx.work),
            "a poisoned name is not used: {}",
            used.display()
        );
        assert!(used.join(".git").is_dir(), "our own build is adopted");
        assert_eq!(
            std::fs::read(planted.join("precious"))
                .expect("precious survives")
                .as_slice(),
            b"do not touch"
        );
        assert_eq!(
            std::fs::read(planted.join(".perf-head"))
                .expect("marker survives")
                .as_slice(),
            b"wrong\n"
        );
        // Nothing of ours stays in the shared parent: no build tmp dirs.
        let ours: Vec<_> = std::fs::read_dir(&scratch.path)
            .expect("list parent")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("build-ours-"))
            .collect();
        assert!(ours.is_empty(), "no build residue in the parent: {ours:?}");
        remove_owned_dir(&ctx.owned, &scratch.path).expect("remove run dir");
    }
}
