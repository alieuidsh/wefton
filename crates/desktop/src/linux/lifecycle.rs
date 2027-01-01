//! Session verbs: start, stop, shot, tree, find, act.
use super::a11y;
use super::session::{
    StartGuard, acquire_desktop_lock, bus_files_ready, bus_socket_path, capture_starts,
    ensure_dir_mode, ensure_owner_only_dir, ensure_shared_dir, find_own_xvfb_pid, fresh_cookie,
    kill_home_children, kill_tree_verified, live_session, read_session, session_live, wait_for,
    write_session, write_session_conf, write_xauthority,
};
use super::{
    DesktopRoots, START_WAIT_MS, any_xserver_on, bus_addr_path, bus_sock_path, dbus_pid_path,
    dbus_unescape, fixed_lock, fixed_socket, fs_served, home_dir, io_error, lock_path,
    pick_display, require_binary, run_dir, session_path, sh_quote, shots_dir, xauthority_path,
};
use crate::messages;
use std::path::{Path, PathBuf};
use wefton_foundation::core_error::WeftonError;

/// Start the in-sandbox display (on first use) with a fresh random cookie,
/// no TCP and no abstract listener, and reuse it afterwards: a live session
/// accepts another app on the same display. Each app runs as an ordinary
/// child of this sandbox.
/// Split one `--app` line into argv by quotes only (no expansion); an
/// empty program or unclosed quote is a usage error.
fn split_app_words(line: &str) -> Result<Vec<String>, WeftonError> {
    shlex::split(line)
        .filter(|argv| !argv.is_empty() && !argv[0].is_empty())
        .ok_or_else(|| {
            super::invalid_bilingual(
                "desktop start --app needs a command; an unclosed quote is a usage error",
                "desktop start --app 需要命令；未閉合的引號是用法錯誤",
                "usage_error",
            )
        })
}

pub fn start(
    roots: &DesktopRoots,
    app: Option<&str>,
    display: Option<u32>,
) -> Result<serde_json::Value, WeftonError> {
    // `--app` is argv, never a shell line: validate before anything starts.
    // A single bare word is a program name and resolves through the
    // installed programs first (unknown but runnable words still spawn);
    // a longer line whose program is not runnable is tried as a spaced
    // display name before it spawns as argv.
    let app_argv = app
        .map(|line| {
            let mut argv = split_app_words(line)?;
            if argv.len() > 1 && argv[0] == "exec" {
                argv.remove(0);
            }
            crate::apps::resolve_app(&argv.join(" "), argv)
        })
        .transpose()?;
    // The engine first: nothing is created or written when a binary is
    // missing. The dirs are idempotent, so they come before the lock; the
    // live check runs under it, so concurrent starts serialize on the
    // check-then-act instead of picking one display twice.
    let xvfb = require_binary("Xvfb")?;
    let xauth_bin = require_binary("xauth")?;
    let dbus_session = require_binary("dbus-run-session")?;
    ensure_shared_dir(&roots.x11, 0o1777)?;
    ensure_dir_mode(&roots.runtime, 0o700)?;
    let _op = acquire_desktop_lock(&roots.runtime)?;
    if let Some(session) = read_session(&roots.runtime)
        && session_live(&session)
    {
        if let Some(argv) = app_argv
            && display.is_none_or(|n| n == session.display_number)
        {
            let previous = super::display::Display::open(&roots.runtime, &session)
                .ok()
                .and_then(|mut x| x.windows().ok());
            let pid = launch_app(
                &roots.runtime,
                &argv,
                &session.display,
                &session.bus_address,
            )?;
            if let Some(old) = previous
                && let Ok(mut x) = super::display::Display::open(&roots.runtime, &session)
            {
                wait_for(|| x.windows().is_ok_and(|now| now != old), 1500);
            }
            return initial_reply(
                roots,
                app,
                serde_json::json!({"ok":true,"display":session.display,"xvfb_pid":session.xvfb_pid,"app_pid":pid,"reused":true}),
            );
        }
        if app.is_none()
            && display.is_none()
            && Some(session.display_number) == super::preset_display()
        {
            return Ok(
                serde_json::json!({"ok":true,"display":session.display,"xvfb_pid":session.xvfb_pid,"reused":true}),
            );
        }
        return Err(messages::already_running(
            &session.display,
            session.xvfb_pid.unwrap_or(0),
        ));
    }
    // A replacement bus may reuse all of the old app's object addresses.
    // Invalidate the old tree before any new process can receive actions.
    a11y::forget_refs(&roots.runtime)?;
    // The guard arms before the first mutation: every later failure unwinds
    // the record, the cookie, the bus files, the caches, and the logs.
    let mut guard = StartGuard {
        runtime: &roots.runtime,
        x11: &roots.x11,
        number: None,
        pids: Vec::new(),
        armed: true,
    };
    // No `--display`: the launch preset, so the server lands on the
    // number every plain command of the turn already names. An explicit
    // `--display` still wins; a busy preset refuses instead of silently
    // serving a display no plain command addresses.
    let number = pick_display(display.or_else(super::preset_display))?;
    guard.number = Some(number);
    let display_name = format!(":{number}");
    let xauth = xauthority_path(&roots.runtime);
    // The first plain client has already read the supervisor's private
    // cookie. It must still match when Xvfb takes the listener's name.
    if super::preset_display() != Some(number)
        || roots.runtime != Path::new(super::RUNTIME_DIR)
        || !xauth.is_file()
    {
        let _ = std::fs::remove_file(&xauth);
        write_xauthority(&xauth_bin, &xauth, number, &fresh_cookie()?)?;
    }
    let home = home_dir(&roots.runtime);
    ensure_owner_only_dir(&home)?;
    ensure_owner_only_dir(&run_dir(&roots.runtime))?;

    // Clients can connect the moment Xvfb binds. Publish D-Bus first
    // so even an application racing the first tree can register AT-SPI.
    let conf = write_session_conf(&roots.runtime)?;
    let addr_file = bus_addr_path(&roots.runtime);
    let pid_file = dbus_pid_path(&roots.runtime);
    let _ = std::fs::remove_file(&addr_file);
    let _ = std::fs::remove_file(&pid_file);
    let _ = std::fs::remove_file(bus_sock_path(&roots.runtime));
    let script = format!(
        "echo $DBUS_SESSION_BUS_ADDRESS >{}; echo $$ >{}; exec /bin/sleep infinity",
        sh_quote(&addr_file.to_string_lossy()),
        sh_quote(&pid_file.to_string_lossy()),
    );
    let bus_log = std::fs::File::create(roots.runtime.join("dbus.log"))
        .map_err(|e| io_error(format!("cannot write bus log: {e}")))?;
    let bus = std::process::Command::new(&dbus_session)
        .arg("--config-file")
        .arg(&conf)
        .arg("--")
        .arg("/bin/sh")
        .arg("-c")
        .arg(&script)
        .env("HOME", &home)
        .env("DISPLAY", &display_name)
        .env("XAUTHORITY", &xauth)
        .env("XDG_RUNTIME_DIR", run_dir(&roots.runtime))
        .stdin(std::process::Stdio::null())
        .stdout(
            bus_log
                .try_clone()
                .map_err(|e| io_error(format!("cannot clone log: {e}")))?,
        )
        .stderr(bus_log)
        .spawn()
        .map_err(|e| io_error(format!("cannot spawn bus: {e}")))?;
    let dbus_run_pid = bus.id();
    guard.track(dbus_run_pid);
    if !wait_for(|| bus_files_ready(&addr_file, &pid_file), START_WAIT_MS) {
        return Err(messages::engine_unavailable(
            "bus did not publish its address",
        ));
    }
    let bus_address = std::fs::read_to_string(&addr_file)
        .map_err(|e| io_error(format!("cannot read bus address: {e}")))?
        .trim()
        .to_owned();
    let Some(socket) = bus_socket_path(&bus_address) else {
        return Err(messages::engine_unavailable("bus refused the address"));
    };
    // The daemon binds the unescaped filesystem path (`%20` is only the
    // address spelling); compare and probe the raw path.
    let raw = PathBuf::from(dbus_unescape(&socket.to_string_lossy()));
    if raw != bus_sock_path(&roots.runtime) {
        return Err(messages::engine_unavailable("bus bound elsewhere"));
    }
    if !raw.exists() {
        return Err(messages::engine_unavailable("bus socket did not appear"));
    }
    let dbus_pid = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok());
    if let Some(pid) = dbus_pid {
        guard.track(pid);
    }

    // Stale socket and lock from a crashed session in this same sandbox must
    // not block our own bind (the number was picked free above, so no live
    // server holds it).
    let _ = std::fs::remove_file(roots.x11.join(format!("X{number}")));
    let _ = std::fs::remove_file(lock_path(&roots.x11, number));
    let xvfb_log = std::fs::File::create(roots.runtime.join("xvfb.log"))
        .map_err(|e| io_error(format!("cannot write xvfb log: {e}")))?;
    let child = std::process::Command::new(&xvfb)
        .arg(&display_name)
        .arg("-noreset")
        .arg("-nolisten")
        .arg("tcp")
        .arg("-nolisten")
        .arg("local")
        // No hardware GL on an agent display: GLX probes /dev/dri, which a
        // sandbox may lack or deny, stalling startup past the listen wait.
        .arg("-extension")
        .arg("GLX")
        .arg("-auth")
        .arg(&xauth)
        .arg("-screen")
        .arg("0")
        .arg(format!("{WIDTH}x{HEIGHT}x24"))
        .stdin(std::process::Stdio::null())
        .stdout(
            xvfb_log
                .try_clone()
                .map_err(|e| io_error(format!("cannot clone log: {e}")))?,
        )
        .stderr(xvfb_log)
        .spawn()
        .map_err(|e| io_error(format!("cannot spawn Xvfb: {e}")))?;
    // Unreaped by design: the worker exits right away and the session init
    // reaps; Xvfb keeps running as an ordinary sandbox process.
    guard.track(child.id());
    if !wait_for(|| fs_served(&roots.x11, number), START_WAIT_MS) {
        return Err(messages::engine_unavailable("Xvfb did not listen"));
    }
    let Some(xvfb_pid) = find_own_xvfb_pid(number, &xauth) else {
        return Err(messages::engine_unavailable("Xvfb did not stay up"));
    };
    guard.track(xvfb_pid);

    let app_pid = if let Some(argv) = app_argv {
        let pid = launch_app(&roots.runtime, &argv, &display_name, &bus_address)?;
        guard.track(pid);
        Some(pid)
    } else {
        None
    };

    let starts = capture_starts(&[Some(xvfb_pid), dbus_pid, Some(dbus_run_pid), app_pid]);
    let value = serde_json::json!({
        "ok": true,
        "display": display_name,
        "display_number": number,
        "xvfb_pid": xvfb_pid,
        "dbus_pid": dbus_pid,
        "dbus_run_pid": dbus_run_pid,
        "bus_address": bus_address,
        "app_pid": app_pid,
        "ref_epoch": 0,
        "starts": starts,
    });
    write_session(&roots.runtime, &value)?;
    guard.disarm();
    initial_reply(roots, app, value)
}

fn launch_app(
    dir: &Path,
    argv: &[String],
    display_name: &str,
    bus_address: &str,
) -> Result<u32, WeftonError> {
    use std::os::unix::fs::OpenOptionsExt;
    let app_log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(dir.join("app.log"))
        .map_err(|e| io_error(format!("cannot write app log: {e}")))?;
    let child = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .env("DISPLAY", display_name)
        .env("XAUTHORITY", xauthority_path(dir))
        .env("DBUS_SESSION_BUS_ADDRESS", bus_address)
        .env("HOME", home_dir(dir))
        .env("GDK_BACKEND", "x11")
        .env_remove("WAYLAND_DISPLAY")
        .env("XDG_RUNTIME_DIR", run_dir(dir))
        .env("GSK_RENDERER", "cairo")
        .stdin(std::process::Stdio::null())
        .stdout(
            app_log
                .try_clone()
                .map_err(|e| io_error(format!("cannot clone log: {e}")))?,
        )
        .stderr(app_log)
        .spawn()
        .map_err(|e| io_error(format!("cannot spawn app: {e}")))?;
    Ok(child.id())
}

fn initial_reply(
    roots: &DesktopRoots,
    app: Option<&str>,
    mut value: serde_json::Value,
) -> Result<serde_json::Value, WeftonError> {
    // The display is committed. A slow or missing accessibility service
    // must not turn a successful launch into a request to start it twice.
    if let Some(command) = app
        && let Some(session) = read_session(&roots.runtime)
    {
        if let Ok(mut x) = super::display::Display::open(&roots.runtime, &session) {
            let _ = x.wait_drawn(3500);
        }
        match a11y::initial(&roots.runtime, &session) {
            Ok(mut view) => {
                // Describe a simple program request without copying the shell
                // line, arguments, or any app metadata into the session.
                if let Some(hint) = view["hint"].as_str()
                    && command.len() <= 128
                    && command
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/-_.".contains(&c))
                    && let Some(name) = command.rsplit('/').next().filter(|s| !s.is_empty())
                {
                    view["hint"] = format!("Requested {name}. {hint}").into();
                }
                value["ref_epoch"] = view["ref_epoch"].clone();
                value["tree"] = view;
            }
            Err(_) => {
                value["hint"] = a11y::EMPTY_HINT.into();
            }
        }
        // Launch has already succeeded. Report a failed picture without
        // telling the worker to launch the same program a second time.
        match super::display::Display::open(&roots.runtime, &session)
            .and_then(|mut x| x.pixels())
            .and_then(|data| publish(&roots.runtime, &session, None, None, &data, None))
        {
            Ok(shot) => value["path"] = shot["path"].clone(),
            Err(e) => value["picture_error"] = e.message.into(),
        }
    }
    Ok(value)
}

/// Stop the in-sandbox display: verified pids are signalled, the record and
/// the state mirror are removed. Idempotent: no session reads as
/// `stopped: false`.
pub fn stop(roots: &DesktopRoots) -> Result<serde_json::Value, WeftonError> {
    if !roots.runtime.is_dir() {
        return Ok(serde_json::json!({"ok": true, "stopped": false}));
    }
    let _op = acquire_desktop_lock(&roots.runtime)?;
    let Some(session) = read_session(&roots.runtime) else {
        return Ok(serde_json::json!({"ok": true, "stopped": false}));
    };
    let was_live = session_live(&session);
    kill_tree_verified(
        &session.starts,
        &[
            (session.xvfb_pid, Some("Xvfb")),
            (session.dbus_pid, None),
            (session.dbus_run_pid, None),
            (session.app_pid, None),
        ],
    );
    kill_home_children(&roots.runtime);
    let _ = std::fs::remove_file(session_path(&roots.runtime));
    let _ = std::fs::remove_file(xauthority_path(&roots.runtime));
    let _ = std::fs::remove_file(bus_addr_path(&roots.runtime));
    let _ = std::fs::remove_file(dbus_pid_path(&roots.runtime));
    let _ = std::fs::remove_file(bus_sock_path(&roots.runtime));
    // Only clear the socket and lock when no live server holds the number
    // (a stale record must not strand a foreign Xvfb's files). Both pairs
    // go: the roots' and the fixed X paths the server bound.
    if !any_xserver_on(session.display_number) {
        let _ = std::fs::remove_file(roots.x11.join(format!("X{}", session.display_number)));
        let _ = std::fs::remove_file(lock_path(&roots.x11, session.display_number));
        let _ = std::fs::remove_file(fixed_socket(session.display_number));
        let _ = std::fs::remove_file(fixed_lock(session.display_number));
    }
    Ok(serde_json::json!({
        "ok": true,
        "stopped": was_live,
        "display": session.display,
    }))
}

/// Read only the fixed Xvfb root. The child writes to an anonymous file,
/// never the output path. Keep the same descriptor through validation.
fn frame(roots: &DesktopRoots, session: &super::SessionRecord) -> Result<Vec<u8>, WeftonError> {
    use std::io::{Read, Seek};
    use std::process::Stdio;
    let xwd = require_binary("xwd")?;
    let mut file = tempfile::tempfile_in(&roots.runtime).map_err(shot_error)?;
    let status = std::process::Command::new(require_binary("timeout")?)
        .args(["--foreground", "--signal=KILL", "6s"])
        .arg(xwd)
        .args(["-root", "-display", &session.display])
        .env("DISPLAY", &session.display)
        .env("XAUTHORITY", xauthority_path(&roots.runtime))
        .stdin(Stdio::null())
        .stdout(file.try_clone().map_err(shot_error)?)
        .stderr(Stdio::null())
        .status()
        .map_err(shot_error)?;
    if !status.success() {
        return Err(messages::engine_unavailable("xwd failed or timed out"));
    }
    file.rewind().map_err(shot_error)?;
    let mut bytes = Vec::new();
    file.take(4 * super::SCREEN_PIXELS as u64 + 4096 + 12 * 256 + 1)
        .read_to_end(&mut bytes)
        .map_err(shot_error)?;
    pixels(&bytes)?;
    Ok(bytes)
}

fn shot_error(e: std::io::Error) -> WeftonError {
    io_error(format!("cannot save desktop screenshot: {e}"))
}

const WIDTH: u32 = crate::WIDTH as u32;
const HEIGHT: u32 = crate::HEIGHT as u32;

/// XWD v7 has 25 big-endian header words, a name, 12-byte colors and
/// the ZPixmap. Accept only the server layout we launch (24-bit TrueColor).
fn pixels(bytes: &[u8]) -> Result<&[u8], WeftonError> {
    let bad = || messages::engine_unavailable("invalid or incomplete XWD from the private display");
    let header = bytes.get(..100).ok_or_else(bad)?;
    let word = |i: usize| u32::from_be_bytes(header[i * 4..i * 4 + 4].try_into().unwrap());
    if !(100..=4096).contains(&word(0))
        || word(1) != 7
        || word(2) != 2
        || word(3) != 24
        || word(4) != WIDTH
        || word(5) != HEIGHT
        || word(6) != 0
        || word(7) != 0
        || word(11) != 32
        || word(12) != WIDTH * 4
        || word(13) != 4
        || [word(14), word(15), word(16)] != [0xff0000, 0xff00, 0xff]
        || word(19) > 256
    {
        return Err(bad());
    }
    bytes
        .get((word(0) + 12 * word(19)) as usize..)
        .filter(|data| data.len() == (WIDTH * HEIGHT * 4) as usize)
        .ok_or_else(bad)
}

/// Default and .png shots are PNG. Preserve an explicitly requested native
/// .xwd for X11 tools. Only publish a complete image, in a single rename.
pub fn shot(roots: &DesktopRoots, out: Option<&Path>) -> Result<serde_json::Value, WeftonError> {
    shot_area(roots, out, None)
}

pub fn shot_area(
    roots: &DesktopRoots,
    out: Option<&Path>,
    area: Option<[u32; 4]>,
) -> Result<serde_json::Value, WeftonError> {
    let ext = out.and_then(Path::extension);
    let native = ext.is_some_and(|e| e.eq_ignore_ascii_case("xwd"));
    if native && area.is_some() {
        return Err(super::invalid_bilingual(
            "Use PNG for --area",
            "--area 需要 PNG 格式",
            "usage_error",
        ));
    }
    if !native && ext.is_some_and(|e| !e.eq_ignore_ascii_case("png")) {
        return Err(super::invalid_bilingual(
            "Desktop screenshots support .png or .xwd. Use no extension for PNG.",
            "桌面截圖支援 .png 或 .xwd，省略副檔名時使用 PNG。",
            "usage_error",
        ));
    }
    let (_op, session) = locked_session(roots)?;
    if native {
        let bytes = frame(roots, &session)?;
        return publish(
            &roots.runtime,
            &session,
            out,
            None,
            pixels(&bytes)?,
            Some(&bytes),
        );
    }
    let mut x = super::display::Display::open(&roots.runtime, &session)?;
    x.wait_drawn(1100)?;
    let pixels = x.pixels()?;
    publish(&roots.runtime, &session, out, area, &pixels, None)
}

pub(super) fn publish(
    dir: &Path,
    session: &super::SessionRecord,
    out: Option<&Path>,
    area: Option<[u32; 4]>,
    data: &[u8],
    native: Option<&[u8]>,
) -> Result<serde_json::Value, WeftonError> {
    use image::{
        ExtendedColorType, ImageEncoder,
        codecs::png::{CompressionType, FilterType, PngEncoder},
    };
    let [x, y, w, h] = area.unwrap_or([0, 0, WIDTH, HEIGHT]);
    if w == 0
        || h == 0
        || x.saturating_add(w) > WIDTH
        || y.saturating_add(h) > HEIGHT
        || data.len() != WIDTH as usize * HEIGHT as usize * 4
    {
        return Err(io_error("area outside screen".into()));
    }
    let scale = if area.is_some() {
        (1440 / w.max(h)).clamp(2, 4)
    } else {
        1
    };
    let (width, height) = (w * scale, h * scale);
    let path = match out {
        Some(path) => path.to_owned(),
        None => {
            let dir = shots_dir(dir);
            ensure_owner_only_dir(&dir)?;
            dir.join(format!(
                "shot-{}.png",
                u64::from_le_bytes(super::session::random_bytes()?)
            ))
        }
    };
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(io_error("desktop shot needs a regular output file".into()));
    }
    let (pixels, _) = data.as_chunks::<4>();
    let mut nonblank = false;
    let first = pixels[(y * WIDTH + x) as usize];
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(shot_error)?;
    let format = if let Some(bytes) = native {
        nonblank = pixels.iter().any(|p| p[..3] != first[..3]);
        std::io::copy(&mut &bytes[..], &mut tmp).map_err(shot_error)?;
        "xwd"
    } else {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for row in y..y + h {
            let start = rgb.len();
            for p in &pixels[(row * WIDTH + x) as usize..(row * WIDTH + x + w) as usize] {
                nonblank |= p[..3] != first[..3];
                for _ in 0..scale {
                    rgb.extend_from_slice(&[p[2], p[1], p[0]]);
                }
            }
            let end = rgb.len();
            for _ in 1..scale {
                rgb.extend_from_within(start..end);
            }
        }
        PngEncoder::new_with_quality(&mut tmp, CompressionType::Fast, FilterType::NoFilter)
            .write_image(&rgb, width, height, ExtendedColorType::Rgb8)
            .map_err(|e| io_error(format!("cannot encode desktop PNG: {e}")))?;
        "png"
    };
    tmp.as_file().sync_all().map_err(shot_error)?;
    let size = tmp.as_file().metadata().map_err(shot_error)?.len();
    tmp.persist(&path).map_err(|e| shot_error(e.error))?;
    Ok(serde_json::json!({
        "ok": true, "display": session.display, "path": path.display().to_string(),
        "format": format, "width": width, "height": height,"scale":scale,"area":area.map(|_|format!("{x},{y},{w},{h}")), "bytes": size, "nonblank":nonblank,
    }))
}

// Keep the display and tree fixed from resolution through the AT-SPI
// operation. Otherwise stop/start can replace the bus under a live action.
fn locked_session(
    roots: &DesktopRoots,
) -> Result<(super::session::DesktopLock, super::SessionRecord), WeftonError> {
    if !roots.runtime.is_dir() {
        return Err(messages::not_running());
    }
    let lock = acquire_desktop_lock(&roots.runtime)?;
    Ok((lock, live_session(roots)?))
}

/// Text tree of the app's accessible elements; see `a11y::snapshot`. The
/// inline reply is always capped at 8 KiB; the full text lands in the
/// advertised overflow file.
pub fn tree(roots: &DesktopRoots) -> Result<serde_json::Value, WeftonError> {
    let (_op, session) = locked_session(roots)?;
    a11y::snapshot(&roots.runtime, &session)
}

/// Find refs by substring or `/regex/`.
pub fn find(roots: &DesktopRoots, query: &str) -> Result<serde_json::Value, WeftonError> {
    let (_op, session) = locked_session(roots)?;
    a11y::search(&roots.runtime, &session, query)
}

/// Act on a live control, with or without its display epoch.
pub fn act(
    roots: &DesktopRoots,
    reference: &str,
    action: &str,
) -> Result<serde_json::Value, WeftonError> {
    act_with_value(roots, reference, action, None)
}

/// A control action, a text replacement, or an explicit in-screen point.
pub fn act_with_value(
    roots: &DesktopRoots,
    reference: &str,
    action: &str,
    input: Option<&str>,
) -> Result<serde_json::Value, WeftonError> {
    let step = crate::steps::Step {
        line: 1,
        target: reference.to_owned(),
        action: action.to_owned(),
        value: input.map(str::to_owned),
    };
    let (_op, session) = locked_session(roots)?;
    a11y::perform(&roots.runtime, &session, &[step], false)
}

pub fn batch(
    roots: &DesktopRoots,
    steps: &[crate::steps::Step],
) -> Result<serde_json::Value, WeftonError> {
    if steps.is_empty() || steps.len() > crate::steps::LIMIT {
        return Err(io_error("expected 1–24 steps".into()));
    }
    let (_op, session) = locked_session(roots)?;
    a11y::perform(&roots.runtime, &session, steps, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_checks_output_format_before_capture() {
        let tmp = tempfile::tempdir().unwrap();
        let roots = DesktopRoots {
            runtime: tmp.path().join("absent"),
            x11: tmp.path().join("x11"),
            state: None,
        };
        let usage = wefton_foundation::core_error::JsonValue::String("usage_error".into());
        for name in ["shot.jpg", "shot.GIF", "shot.png.zip"] {
            let err = shot(&roots, Some(Path::new(name))).unwrap_err();
            assert_eq!(err.details["reason"], usage);
            assert!(err.message.contains(".png") && err.message.contains(".xwd"));
        }
        for name in ["shot", "shot.PNG", "shot.XwD"] {
            let err = shot(&roots, Some(Path::new(name))).unwrap_err();
            assert_ne!(err.details["reason"], usage);
        }
        let err = shot_area(&roots, Some(Path::new("shot.xwd")), Some([0, 0, 2, 2])).unwrap_err();
        assert_eq!(err.details["reason"], usage);
    }

    #[test]
    fn invalid_or_truncated_xwd_cannot_be_published_as_png() {
        assert!(pixels(&[]).is_err());
        let mut bytes = vec![0; 100 + (WIDTH * HEIGHT * 4) as usize];
        for (index, word) in [
            (0, 100u32),
            (1, 7),
            (2, 2),
            (3, 24),
            (4, WIDTH),
            (5, HEIGHT),
            (11, 32),
            (12, WIDTH * 4),
            (13, 4),
            (14, 0xff0000),
            (15, 0xff00),
            (16, 0xff),
        ] {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        assert_eq!(pixels(&bytes).unwrap().len(), bytes.len() - 100);
        assert!(pixels(&bytes[..bytes.len() - 1]).is_err());
        bytes[76..80].fill(255);
        assert!(pixels(&bytes).is_err());
    }

    #[test]
    fn app_words_split_by_quotes_only_and_expand_nothing() {
        let split = |line: &str| {
            split_app_words(line)
                .unwrap()
                .into_iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(split("sleep 30"), ["sleep", "30"]);
        assert_eq!(
            split("python3 panel.py \"Unquoted Space\""),
            ["python3", "panel.py", "Unquoted Space"]
        );
        assert_eq!(
            split("'spaced panel.py' FileSpace"),
            ["spaced panel.py", "FileSpace"]
        );
        assert_eq!(split("a\\ b c"), ["a b", "c"]);
        assert_eq!(split("'it'\\''s'"), ["it's"]);
        // Shell metacharacters stay literal: no expansion, ever.
        assert_eq!(
            split("python3 panel.py '$HOME' \"Price $100\" '$(touch x)' `id` a*b a;b"),
            [
                "python3",
                "panel.py",
                "$HOME",
                "Price $100",
                "$(touch x)",
                "`id`",
                "a*b",
                "a;b"
            ]
        );
        for bad in [
            "",
            "   ",
            "python3 \"oops",
            "python3 'oops",
            "x\\",
            "''",
            "\"\"",
        ] {
            let error = split_app_words(bad).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "usage_error".into()
                )),
                "{bad:?}"
            );
        }
    }
}
