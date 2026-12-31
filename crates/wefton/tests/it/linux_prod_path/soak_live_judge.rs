//! Paired runs of the real daemon and real sandbox with one injected fault.
use super::super::soak_common::*;
use super::super::soak_sampler::measure;
use super::super::*;
use super::{IDLE_WARMUP_MS, idle_cpu_percent, idle_violation, judge};
use std::time::{Duration, Instant};

struct Case {
    _folders: [tempfile::TempDir; 3],
    root: PathBuf,
    home: PathBuf,
    agents: AgentSet,
}

impl Case {
    fn new() -> Self {
        let folders = [(); 3].map(|_| tempfile::tempdir().unwrap());
        let [root, home, person] = folders
            .each_ref()
            .map(|folder| folder.path().canonicalize().unwrap());
        let workspace = person.join("repo");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join(".gitignore"), "runtime-trace.jsonl\n").unwrap();
        local_git(&workspace, &["init", "-q", "-b", "main"]);
        local_git(&workspace, &["add", "-A"]);
        local_git(
            &workspace,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "commit",
                "-qm",
                "start",
            ],
        );
        let bwrap = Path::new("/usr/bin/bwrap").canonicalize().unwrap();
        seed(&root, &workspace, &bwrap, true);
        let agents = spawn_agents(&root, &home, PROJECT);
        Self {
            _folders: folders,
            root,
            home,
            agents,
        }
    }

    fn start(&self, kind: &str, interval: &str) {
        runner_start_with(
            &self.root,
            &self.home,
            PROJECT,
            &self.agents.lead,
            interval,
            kind,
        );
    }

    fn turn(&self, index: usize) {
        let brief = self.root.join("brief-leak.md");
        std::fs::write(
            &brief,
            "TIER: T1\nGOAL: Soak judge turn.\nCHECKS: none.\nLIMITS: none.\nREPORT: done.\n",
        )
        .unwrap();
        let out = must(
            &self.root,
            &self.home,
            &[
                "task",
                "create",
                "--project",
                PROJECT,
                "--actor",
                "human:test",
                "--brief-file",
                brief.to_str().unwrap(),
                "--request-id",
                &format!("soak-judge-{index}"),
            ],
        );
        let task = id_in(&out, "task_");
        must(
            &self.root,
            &self.home,
            &[
                "agent",
                "ask",
                "--project",
                PROJECT,
                "--actor",
                &format!("agent:{}", self.agents.lead),
                "--agent",
                &self.agents.eng,
                "--task",
                &task,
            ],
        );
        let asked = asked_id(&self.root, PROJECT, &self.agents.eng, &task);
        let dispatch_by = Instant::now() + Duration::from_secs(60);
        let mut complete_by = None;
        loop {
            let state = msg_state(&self.root, PROJECT, &asked);
            if state == "ACKNOWLEDGED" {
                break;
            }
            let now = Instant::now();
            // Once routed, the real sandbox still has to finish the turn.
            // Only the first route starts that budget, even if it requeues.
            if state == "ROUTED" && now < dispatch_by {
                complete_by.get_or_insert(now + Duration::from_secs(60));
            }
            assert!(
                now < complete_by.unwrap_or(dispatch_by),
                "ask {asked} never acknowledged (state {state}): {}",
                stall_dump(&self.root, PROJECT, std::slice::from_ref(&asked))
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        withdraw_all(&self.root, &self.home, PROJECT, "human:test");
    }

    fn measure_quiescent(&self, turns: usize, kind: &str) -> serde_json::Value {
        let holder = u64::from(holder_pid(&self.root, PROJECT).expect("soak runner holder"));
        let start = Instant::now();
        loop {
            let sample = measure(&self.root, turns);
            // Observe settled checkpoints so normal turn teardown does not
            // dominate the growth of one descriptor or one process. Every
            // process present at the checkpoint contributes to the judge.
            let quiet = sample["processes"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| row["pid"] == holder)
                    && rows.iter().all(|row| {
                        row["pid"] == holder
                            || row["zombie"] == true
                            || (kind == "procs" && row["name"] == "sleep")
                    })
            });
            if quiet {
                return sample;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "turn {turns} did not wind down: {}",
                sample["processes"],
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The lowest of five quiet looks: a descriptor that is open for a
    /// moment goes away again, a leaked one is there in every look.
    fn measure_floor(&self, turns: usize, kind: &str) -> serde_json::Value {
        let open = |sample: &serde_json::Value| -> u64 {
            sample["processes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| row["fds"].as_u64().unwrap_or(u64::from(u32::MAX)))
                .sum()
        };
        (0..5)
            .map(|look| {
                if look > 0 {
                    std::thread::sleep(Duration::from_millis(100));
                }
                self.measure_quiescent(turns, kind)
            })
            .min_by_key(open)
            .expect("five looks")
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        if daemon_alive(&self.root, PROJECT) {
            let _ = command_quiet(
                &self.root,
                &self.home,
                &[
                    "runner",
                    "stop",
                    "--project",
                    PROJECT,
                    "--actor",
                    &format!("agent:{}", self.agents.lead),
                ],
            );
        }
    }
}

fn growth_run(kind: &str) -> Vec<String> {
    let case = Case::new();
    case.start(kind, "0.25");
    let mut lines = Vec::new();
    if full() {
        for turn in 1..=8 {
            case.turn(turn);
            lines.push(case.measure_floor(turn, kind));
        }
    } else {
        case.turn(1);
        for _ in 0..2 {
            lines.push(case.measure_floor(1, kind));
            std::thread::sleep(Duration::from_millis(100));
        }
        for turn in 1..=3 {
            if turn > 1 {
                case.turn(turn);
            }
            for _ in 0..2 {
                lines.push(case.measure_floor(turn, kind));
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    judge(&lines)
}

fn plants(kind: &str) {
    let normal = growth_run("");
    assert!(normal.is_empty(), "control for {kind}: {normal:?}");
    let planted = growth_run(kind);
    eprintln!("soak live judge {kind}: control={normal:?}; planted={planted:?}");
    assert!(
        planted.iter().any(|violation| violation.starts_with(kind)),
        "{planted:?}"
    );
}

#[test]
fn real_iso_soak_judge_runner_descriptor_leak() {
    plants("fds");
}

#[test]
fn real_iso_soak_judge_runner_process_leak() {
    plants("procs");
}

#[test]
fn real_iso_soak_judge_runner_folder_leak() {
    plants("dir");
}

fn idle_run(kind: &str) -> Option<f64> {
    let reference_work_ns = super::super::soak_sampler::cpu_work_ns()?;
    let case = Case::new();
    case.start(kind, if full() { "10" } else { "30" });
    let start = Instant::now();
    // The short proof measures real CPU over a shorter window. The full
    // proof waits out the same real first minute as the rehearsal.
    let warmup_ms = if full() { IDLE_WARMUP_MS } else { 10_000 };
    let mut lines = Vec::new();
    while start.elapsed() < Duration::from_millis(warmup_ms + 5_000) {
        let mut line = measure(&case.root, 0);
        line["runner_pids"] = serde_json::json!([holder_pid(&case.root, PROJECT)?]);
        line["cpu_work_ns"] = super::super::soak_sampler::cpu_work_ns().into();
        line["idle"] = true.into();
        lines.push(line);
        std::thread::sleep(Duration::from_millis(250));
    }
    idle_cpu_percent(&lines, warmup_ms, reference_work_ns)
}

#[test]
fn real_iso_soak_judge_runner_idle_cpu_leak() {
    let normal = idle_run("");
    assert!(
        idle_violation(normal).is_none(),
        "control idle CPU: {normal:?}"
    );
    let planted = idle_run("idle cpu");
    eprintln!("soak live judge idle cpu: control={normal:?}%; planted={planted:?}%");
    assert!(planted.is_some_and(|rate| rate.is_finite()));
    assert!(idle_violation(planted).is_some());
}
