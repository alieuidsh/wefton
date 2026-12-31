//! A busy machine must not refuse a healthy launch. The Windows launch check runs
//! while every logical CPU has two busy threads competing with it, and it must still
//! confirm the backend on every round.
#![cfg(target_os = "windows")]

use crate::common::win_probe::request;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;
use wefton_contracts::platform_records::BackendProbeStatus;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_isolation_backends::win_launch::{WindowsDataBackend, WindowsMxcBackend};
use wefton_isolation_backends::win_probe_launch::probe_tag;
use wefton_isolation_backends::win_probe_os::ensure_appcontainer_profile_absent;

/// Two busy threads per logical CPU at normal priority until dropped.
pub(crate) struct CpuLoad {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl CpuLoad {
    pub(crate) fn start() -> Self {
        let cpus = std::thread::available_parallelism().map_or(4, |n| n.get());
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..2 * cpus)
            .map(|seed| {
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || {
                    let mut value = seed as u64 | 1;
                    while !stop.load(Ordering::Relaxed) {
                        for _ in 0..10_000 {
                            value = std::hint::black_box(
                                value
                                    .wrapping_mul(6_364_136_223_846_793_005)
                                    .wrapping_add(1),
                            );
                        }
                    }
                })
            })
            .collect();
        CpuLoad { stop, threads }
    }

    pub(crate) fn threads(&self) -> usize {
        self.threads.len()
    }
}

impl Drop for CpuLoad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

#[test]
fn w1_healthy_launch_check_passes_under_cpu_load() {
    const ROUNDS: usize = 5;
    let load = CpuLoad::start();
    let mut lines = Vec::new();
    let mut confirmed = 0;
    for round in 0..ROUNDS {
        let id = format!("w1-load-{round}");
        let _ = ensure_appcontainer_profile_absent(&probe_tag(&id));
        // The launch's own deadline is minutes away; only the check's bound applies.
        let req = request(
            &id,
            &["appcontainer", "job_objects", "junctions"],
            120_000,
            "1.0.0",
        );
        let start = Instant::now();
        let result = match WindowsMxcBackend.probe(&req) {
            Ok(result) => result,
            Err(error) => panic!("probe must return a result, got {error:?}"),
        };
        let elapsed = start.elapsed().as_millis();
        lines.push(format!(
            "round {round}: {:?} in {elapsed} ms {:?}",
            result.status,
            result
                .capabilities
                .iter()
                .map(|entry| format!("{}={:?}/{}", entry.name, entry.level, entry.evidence_ref))
                .collect::<Vec<_>>()
        ));
        if result.status == BackendProbeStatus::Supported {
            confirmed += 1;
        }
        assert!(
            ensure_appcontainer_profile_absent(&probe_tag(&id)),
            "round {round} left its AppContainer profile behind"
        );
    }
    // The launch path itself: the retained preflight a session launch runs.
    let id = "w1-load-preflight";
    let _ = ensure_appcontainer_profile_absent(&probe_tag(id));
    let start = Instant::now();
    let preflight = WindowsDataBackend::new(std::env::temp_dir()).preflight_retained(
        &request(
            id,
            &["appcontainer", "job_objects", "junctions"],
            120_000,
            "1.0.0",
        ),
        true,
    );
    lines.push(format!(
        "launch preflight: {} in {} ms",
        preflight
            .as_ref()
            .map_or_else(|error| error.message.clone(), |()| "ok".to_string()),
        start.elapsed().as_millis()
    ));
    assert!(ensure_appcontainer_profile_absent(&probe_tag(id)));
    let threads = load.threads();
    drop(load);
    println!("launch check under {threads} busy threads:");
    for line in &lines {
        println!("  {line}");
    }
    assert_eq!(confirmed, ROUNDS, "{lines:#?}");
    assert!(preflight.is_ok(), "{lines:#?}");
}
