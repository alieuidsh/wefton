//! The browser worker: this same program, started by `wefton browser` inside
//! an agent's sandbox. It speaks the debugging protocol over the descriptors 3
//! (in) and 4 (out), NUL after each message, where a browser started with a
//! debugging pipe does. It runs in the network of the sandbox that started it.

use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use obscura_cdp::dispatch::{CdpContext, dispatch};
use obscura_cdp::types::CdpRequest;

/// Real memory the worker may hold, and how long it stays without a command.
const MEMORY_MB: u64 = 1024;
const IDLE_SECS: u64 = 300;
/// A command longer than this is not one of ours.
const FRAME_BYTES: usize = 4 * 1024 * 1024;

fn setting(name: &str, standard: u64) -> u64 {
    wefton::browser_session::limit_below(
        std::env::var(name).ok().and_then(|value| value.parse().ok()),
        standard,
    )
}

/// Real memory of this worker and everything below it, in MB: helpers
/// the engine ever starts count toward the same budget.
fn resident_mb() -> Option<u64> {
    wefton::browser_session::tree_resident_mb(std::process::id())
}

/// System faces of the sandbox, when they are there: they join the font
/// database after the bundled faces, so a glyph the bundle lacks (Hangul
/// today) renders in a system face instead of a box. A glyph nothing
/// covers still draws its box, never an error.
fn system_font_directories() -> Vec<std::path::PathBuf> {
    ["/usr/share/fonts", "/usr/local/share/fonts"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_dir())
        .collect()
}

/// End this worker and say why, where the next command looks.
fn end(why: &str) -> ! {
    if let Some(path) = std::env::var_os(wefton::browser_embedded::REASON_ENV) {
        let _ = std::fs::write(path, why);
    }
    std::process::exit(70);
}

/// Watches real memory (the address space V8 reserves is far larger than what
/// it uses) and the time without a command, for the whole life of the worker.
fn watch(started: Instant, last: Arc<AtomicU64>) {
    let cap = setting("WEFTON_BROWSER_MEMORY_MB", MEMORY_MB);
    let idle = setting("WEFTON_BROWSER_IDLE_SECS", IDLE_SECS);
    std::thread::spawn(move || {
        loop {
            if resident_mb().is_some_and(|now| now > cap) {
                end(&format!("memory {cap}"));
            }
            let quiet = started.elapsed().as_secs() - last.load(Ordering::Relaxed);
            if quiet > idle {
                end("idle");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

#[allow(unsafe_code)]
fn inherited(descriptor: i32) -> std::fs::File {
    use std::os::fd::FromRawFd as _;
    // SAFETY: the starter of this process opened 3 and 4 for it, and nothing
    // else in this process takes them.
    unsafe { std::fs::File::from_raw_fd(descriptor) }
}

async fn run_scripts(context: &mut CdpContext) -> bool {
    let mut idle = true;
    for page in context.pages.iter_mut() {
        if page.has_js() {
            idle &= page.run_autonomous_event_loop_turn().await.unwrap_or(true);
        }
    }
    idle
}

fn send(output: &mut std::fs::File, message: &impl serde::Serialize) {
    let Ok(mut bytes) = serde_json::to_vec(message) else {
        return;
    };
    bytes.push(0);
    if output.write_all(&bytes).is_err() {
        std::process::exit(0);
    }
}

pub fn run() -> i32 {
    let started = Instant::now();
    let last = Arc::new(AtomicU64::new(0));
    watch(started, last.clone());
    let mut input = inherited(3);
    let mut output = inherited(4);
    let (sender, mut frames) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    std::thread::spawn(move || {
        let mut held = Vec::new();
        let mut chunk = [0_u8; 16 * 1024];
        while let Ok(count @ 1..) = input.read(&mut chunk) {
            for byte in &chunk[..count] {
                if *byte == 0 {
                    if sender.blocking_send(std::mem::take(&mut held)).is_err() {
                        std::process::exit(0);
                    }
                } else if held.len() < FRAME_BYTES {
                    held.push(*byte);
                }
            }
        }
        // The relay is gone: so is this worker, whatever a page is doing.
        std::process::exit(0);
    });
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return 1;
    };
    let local = tokio::task::LocalSet::new();
    // Before the first render: sandbox system fonts become the fallback.
    obscura_render::configure_font_directories(system_font_directories());
    local.block_on(&runtime, async move {
        // file:// stays on here, but every file: load answers to the one
        // document policy in the engine (obscura_net::file_policy): only a
        // file: document in the work folder loads below the work folder,
        // whatever the way the page loads it through.
        let mut context = CdpContext::new_with_security(None, false, None, true);
        let mut scripts_pending = false;
        loop {
            tokio::select! {
                biased;
                frame = frames.recv() => {
                    let Some(frame) = frame else { break };
                    last.store(started.elapsed().as_secs(), Ordering::Relaxed);
                    let Ok(request) = serde_json::from_slice::<CdpRequest>(&frame) else {
                        continue;
                    };
                    let response = dispatch(&request, &mut context).await;
                    send(&mut output, &response);
                    for event in context.pending_events.drain(..) {
                        send(&mut output, &event);
                    }
                    scripts_pending = true;
                }
                idle = run_scripts(&mut context), if scripts_pending => {
                    for event in context.pending_events.drain(..) {
                        send(&mut output, &event);
                    }
                    scripts_pending = !idle;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    });
    0
}
