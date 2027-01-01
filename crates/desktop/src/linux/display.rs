//! Small X11 client for our fixed Xvfb screen. No shell, toolkit, window
//! manager or ambient DISPLAY. Use one ordered connection for XTEST input,
//! focus and GetImage so a picture cannot overtake a key release.
use super::{SCREEN_PIXELS, SessionRecord, fixed_socket, xauthority_path};
use crate::{
    messages::engine_unavailable,
    steps::{Step, character, chord, point, scroll},
};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};
use wefton_foundation::core_error::WeftonError;

type Result<T> = std::result::Result<T, WeftonError>;
fn bad() -> WeftonError {
    engine_unavailable("private X11 request failed or timed out")
}
fn word(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn half(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub(super) struct Display {
    socket: UnixStream,
    root: u32,
    test: u8,
    net_wm_name: u32,
    deadline: Instant,
}

#[derive(Default, PartialEq, Eq, Clone)]
pub(super) struct Window {
    pub id: u32,
    pub title: String,
    pub transient: bool,
    pub popup: bool,
    pub rect: [i32; 4],
}

pub(super) fn private_socket(number: u32) -> std::io::Result<UnixStream> {
    use rustix::net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
    };
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    connect(&fd, &SocketAddrUnix::new(fixed_socket(number))?)?;
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

impl Display {
    pub fn open(dir: &Path, session: &SessionRecord) -> Result<Self> {
        // Only the ephemeral private Xvfb file written by write_xauthority.
        let file =
            wefton_foundation::fs_probe::read_regular_file_bounded(&xauthority_path(dir), 8192)
                .map_err(|_| bad())?;
        let mut data = file.get(2..).ok_or_else(bad)?;
        let mut field = || {
            let n = u16::from_be_bytes(data.get(..2)?.try_into().ok()?) as usize;
            let bytes = data.get(2..2 + n)?;
            data = &data[2 + n..];
            Some(bytes)
        };
        field().ok_or_else(bad)?;
        if field() != Some(session.display_number.to_string().as_bytes())
            || field() != Some(b"MIT-MAGIC-COOKIE-1".as_slice())
        {
            return Err(bad());
        }
        let cookie = field().filter(|c| c.len() == 16).ok_or_else(bad)?;
        let socket = private_socket(session.display_number).map_err(|_| bad())?;
        socket
            .set_write_timeout(Some(Duration::from_secs(1)))
            .map_err(|_| bad())?;
        let mut x = Self {
            socket,
            root: 0,
            test: 0,
            net_wm_name: 0,
            deadline: Instant::now() + Duration::from_secs(2),
        };
        let mut setup = vec![b'l', 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
        setup.extend(b"MIT-MAGIC-COOKIE-1\0\0");
        setup.extend(cookie);
        x.send(&setup)?;
        let mut header = [0; 8];
        x.read(&mut header)?;
        if header[0] != 1 {
            return Err(bad());
        }
        let mut body = vec![0; half(&header, 6) as usize * 4];
        x.read(&mut body)?;
        if body.len() < 32 || body[20] != 1 || body[22] != 0 {
            return Err(bad());
        }
        let start = 32 + (half(&body, 16) as usize).next_multiple_of(4) + 8 * body[21] as usize;
        let screen = body.get(start..start + 40).ok_or_else(bad)?;
        if half(screen, 20) != crate::WIDTH || half(screen, 22) != crate::HEIGHT || screen[38] != 24
        {
            return Err(bad());
        }
        x.root = word(screen, 0);
        let ext = x.request(&[
            98, 0, 4, 0, 5, 0, 0, 0, b'X', b'T', b'E', b'S', b'T', 0, 0, 0,
        ])?;
        if ext[8] != 1 {
            return Err(bad());
        }
        x.test = ext[9];
        let mut intern = vec![16, 0, 5, 0, 12, 0, 0, 0]; // InternAtom
        intern.extend(b"_NET_WM_NAME");
        x.net_wm_name = word(&x.request(&intern)?, 8);
        Ok(x)
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.socket.write_all(data).map_err(|_| bad())
    }
    fn read(&mut self, mut bytes: &mut [u8]) -> Result<()> {
        while !bytes.is_empty() {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(bad());
            }
            self.socket
                .set_read_timeout(Some(left.min(Duration::from_secs(1))))
                .map_err(|_| bad())?;
            let n = self.socket.read(bytes).map_err(|_| bad())?;
            if n == 0 {
                return Err(bad());
            }
            bytes = &mut bytes[n..];
        }
        Ok(())
    }

    fn request(&mut self, bytes: &[u8]) -> Result<Vec<u8>> {
        self.send(bytes)?;
        for _ in 0..32 {
            let mut reply = vec![0; 32];
            self.read(&mut reply)?;
            match reply[0] {
                0 => return Err(bad()),
                1 => {
                    let n = word(&reply, 4) as usize;
                    if n > SCREEN_PIXELS || (bytes[0] != 73 && n > 16384) {
                        return Err(bad());
                    }
                    reply.resize(32 + n * 4, 0);
                    self.read(&mut reply[32..])?;
                    return Ok(reply);
                }
                _ => continue,
            }
        }
        Err(bad())
    }

    pub fn pixels(&mut self) -> Result<Vec<u8>> {
        let black = |data: &[u8]| data.as_chunks::<4>().0.iter().all(|p| p[..3] == [0; 3]);
        let mut frame = self.read_pixels()?;
        if black(&frame)
            && let Some(w) = self.windows()?.first()
        {
            // Ask for a repaint without clearing any client pixels. SendEvent
            // targets ExposureMask subscribers on this mapped surface only.
            let mut event = [0u8; 44];
            event[..4].copy_from_slice(&[25, 0, 11, 0]);
            event[4..8].copy_from_slice(&w.id.to_le_bytes());
            event[9] = 128;
            event[12] = 12;
            event[16..20].copy_from_slice(&w.id.to_le_bytes());
            event[24..26].copy_from_slice(&(w.rect[2] as u16).to_le_bytes());
            event[26..28].copy_from_slice(&(w.rect[3] as u16).to_le_bytes());
            self.send(&event)?;
            let until = Instant::now() + Duration::from_millis(850);
            while Instant::now() < until {
                std::thread::sleep(Duration::from_millis(60));
                frame = self.read_pixels()?;
                if !black(&frame) {
                    break;
                }
            }
        }
        Ok(frame)
    }

    fn read_pixels(&mut self) -> Result<Vec<u8>> {
        self.deadline = Instant::now() + Duration::from_secs(1);
        let mut req = [0; 20];
        req[..4].copy_from_slice(&[73, 2, 5, 0]);
        req[4..8].copy_from_slice(&self.root.to_le_bytes());
        req[12..14].copy_from_slice(&crate::WIDTH.to_le_bytes());
        req[14..16].copy_from_slice(&crate::HEIGHT.to_le_bytes());
        req[16..19].fill(255);
        let mut frame = self.request(&req)?;
        if frame[1] != 24 || frame.len() != 32 + SCREEN_PIXELS * 4 {
            return Err(bad());
        }
        frame.drain(..32);
        Ok(frame)
    }

    /// A mapped client may still have only a black backing pixmap. Give
    /// the first paint two samples, without requiring an AT-SPI client.
    pub fn wait_drawn(&mut self, budget_ms: u64) -> Result<()> {
        let start = Instant::now();
        let mut painted = None;
        loop {
            if let Some(front) = self.windows()?.first() {
                let data = self.pixels()?;
                if data.as_chunks::<4>().0.iter().any(|p| p[..3] != data[..3]) {
                    if painted == Some(front.id) {
                        return Ok(());
                    }
                    painted = Some(front.id);
                }
            }
            if start.elapsed() >= Duration::from_millis(budget_ms) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(45));
        }
    }

    pub fn windows(&mut self) -> Result<Vec<Window>> {
        self.deadline = Instant::now() + Duration::from_secs(1);
        let mut req = [15, 0, 2, 0, 0, 0, 0, 0];
        req[4..].copy_from_slice(&self.root.to_le_bytes());
        let tree = self.request(&req)?;
        let mut windows = Vec::new();
        for id in tree[32..].rchunks_exact(4).take(128) {
            req[4..].copy_from_slice(id);
            req[0] = 3; // GetWindowAttributes
            let Ok(attr) = self.request(&req) else {
                continue;
            };
            if attr[26] != 2 || half(&attr, 12) != 1 {
                continue;
            }
            req[0] = 14;
            let Ok(g) = self.request(&req) else { continue };
            let rect = [
                half(&g, 12) as i16 as i32,
                half(&g, 14) as i16 as i32,
                half(&g, 16) as i32,
                half(&g, 18) as i32,
            ];
            if rect[2] < 2 || rect[3] < 2 {
                continue;
            }
            // GTK encodes non-Latin WM_NAME as COMPOUND_TEXT. Prefer
            // its UTF-8 title, keeping WM_NAME for older X clients.
            let mut name = [
                20, 0, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0,
            ];
            name[4..8].copy_from_slice(id);
            let title = [self.net_wm_name, 39]
                .into_iter()
                .find_map(|atom| {
                    name[8..12].copy_from_slice(&atom.to_le_bytes());
                    let reply = self.request(&name).ok()?;
                    let len = word(&reply, 16) as usize;
                    if reply[1] != 8 || !(1..=1024).contains(&len) {
                        return None;
                    }
                    Some(
                        String::from_utf8_lossy(reply.get(32..32 + len)?)
                            .trim_end_matches('\0')
                            .to_owned(),
                    )
                })
                .unwrap_or_default();
            // ICCCM WM_TRANSIENT_FOR (68) identifies dialogs even while
            // the toolkit is inside a synchronous accessibility callback.
            name[8..12].copy_from_slice(&68u32.to_le_bytes());
            name[20..24].copy_from_slice(&1u32.to_le_bytes());
            let transient = self
                .request(&name)
                .is_ok_and(|v| v[1] == 32 && v.len() == 36);
            windows.push(Window {
                transient,
                popup: attr[27] != 0,
                id: word(id, 0),
                title,
                rect,
            });
        }
        Ok(windows)
    }

    // A zero-length X property follows this window across commands and
    // disappears on destruction, even if the server reuses the window ID.
    pub fn first_hint(&mut self, window: u32) -> Result<bool> {
        self.deadline = Instant::now() + Duration::from_secs(1);
        let mut intern = vec![16, 0, 5, 0, 12, 0, 0, 0]; // InternAtom
        intern.extend(b"_WEFTON_HINT");
        let atom = word(&self.request(&intern)?, 8);
        let mut property = [0; 24];
        property[..4].copy_from_slice(&[20, 0, 6, 0]); // GetProperty, header only
        property[4..8].copy_from_slice(&window.to_le_bytes());
        property[8..12].copy_from_slice(&atom.to_le_bytes());
        if word(&self.request(&property)?, 8) != 0 {
            return Ok(false);
        }
        property[0] = 18; // ChangeProperty, replace, STRING, format 8
        property[12] = 31;
        property[16] = 8;
        self.send(&property)?;
        self.focused_window()?; // round trip before dropping the connection
        Ok(true)
    }

    pub fn focused_window(&mut self) -> Result<u32> {
        let reply = self.request(&[43, 0, 1, 0])?;
        Ok(word(&reply, 8))
    }

    pub fn focus(&mut self, at: Option<(u16, u16)>) -> Result<Option<(u32, bool)>> {
        let windows = self.windows()?;
        // Menus and tooltips own grabs, not the keyboard focus. An
        // override-redirect application can also be the only window.
        let Some(front) = windows.iter().find(|w| !w.popup).or(windows.first()) else {
            return Ok(None);
        };
        let hit = windows.iter().find(|w| {
            let [l, t, width, height] = w.rect;
            at.is_some_and(|(x, y)| {
                (l..l + width).contains(&i32::from(x)) && (t..t + height).contains(&i32::from(y))
            })
        });
        if at.is_some() && hit.is_none() {
            return Ok(None);
        }
        let target = hit.filter(|w| !w.popup).unwrap_or(front);
        self.activate(target, target.id != front.id)
    }

    pub fn focus_title(&mut self, title: &str) -> Result<Option<(u32, bool)>> {
        let windows = self.windows()?;
        let mut matches = windows.iter().filter(|w| !w.popup && w.title == title);
        let Some(w) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some() || title.is_empty() {
            return Ok(None);
        }
        self.activate(w, windows.iter().find(|w| !w.popup) != Some(w))
    }

    fn activate(&mut self, w: &Window, raise: bool) -> Result<Option<(u32, bool)>> {
        if raise {
            // ConfigureWindow, CWStackMode = Above.
            let mut req = [12, 0, 4, 0, 0, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0];
            req[4..8].copy_from_slice(&w.id.to_le_bytes());
            self.send(&req)?;
        }
        if self.focused_window()? == w.id {
            return Ok(Some((w.id, false)));
        }
        let mut req = [42, 1, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        req[4..8].copy_from_slice(&w.id.to_le_bytes());
        self.send(&req)?;
        if self.focused_window()? != w.id {
            return Err(engine_unavailable("window did not take focus"));
        }
        Ok(Some((w.id, true)))
    }

    fn event(&self, buf: &mut Vec<u8>, kind: u8, detail: u8, x: u16, y: u16, delay: u8) {
        let mut req = [0; 36];
        req[..9].copy_from_slice(&[self.test, 2, 9, 0, kind, detail, 0, 0, delay]);
        if kind == 6 {
            req[12..16].copy_from_slice(&self.root.to_le_bytes());
            req[24..26].copy_from_slice(&x.to_le_bytes());
            req[26..28].copy_from_slice(&y.to_le_bytes());
        }
        buf.extend(req);
    }

    fn pointer(&mut self) -> Result<(u16, u16)> {
        let mut q = [38, 0, 2, 0, 0, 0, 0, 0];
        q[4..].copy_from_slice(&self.root.to_le_bytes());
        let p = self.request(&q)?;
        Ok((half(&p, 16), half(&p, 18)))
    }

    fn keys(&self, buf: &mut Vec<u8>, codes: &[u8], hold: u8) {
        for c in codes {
            self.event(buf, 2, *c, 0, 0, 0)
        }
        for (i, c) in codes.iter().rev().enumerate() {
            // Distinct server timestamps for press and release. XTEST
            // delays this connection, without delaying other clients.
            self.event(buf, 3, *c, 0, 0, u8::from(i == 0) * hold)
        }
    }

    pub fn input(&mut self, step: &Step, at: Option<(u16, u16)>, refocus: bool) -> Result<()> {
        self.deadline = Instant::now() + Duration::from_secs(2);
        let arg = step.value.as_deref().unwrap_or_default();
        let mut buf = Vec::new();
        let keyboard = matches!(step.action.as_str(), "type" | "key" | "press");
        let focus = if keyboard && let Some(title) = step.target.strip_prefix("window ") {
            Some(
                self.focus_title(title)?
                    .ok_or_else(|| engine_unavailable("window missing or ambiguous"))?,
            )
        } else if at.is_none() && !keyboard {
            let pointer = self.pointer()?;
            self.focus(Some(pointer))?
        } else {
            self.focus(at)?
        };
        if keyboard && focus.is_none() {
            return Err(engine_unavailable(
                "no window to receive keys. Use wefton desktop tree",
            ));
        }
        let click_first = keyboard
            && at.is_some()
            && (refocus
                || focus.is_some_and(|(_, changed)| changed)
                || Some(self.pointer()?) != at);
        let menu_click = step.action == "click" && self.windows()?.first().is_some_and(|w| w.popup);
        let mouse = |this: &Self, buf: &mut Vec<u8>, b| {
            // Let a popup process the crossing before the press and give
            // each click its own timestamp, even in a double-click.
            let delay = if b <= 3 { 12 } else { 0 };
            this.event(buf, 4, b, 0, 0, if menu_click { 120 } else { delay });
            this.event(buf, 5, b, 0, 0, delay);
        };
        if let Some((x, y)) = at {
            self.event(&mut buf, 6, 0, x, y, 0);
            // A second click at the same point would discard the
            // selection made by the preceding Ctrl+A.
            if click_first {
                mouse(self, &mut buf, 1);
            }
        }
        if keyboard {
            if !buf.is_empty() {
                self.send(&buf)?;
                buf.clear();
            }
            // Finish the focus/click transaction before sending any key.
            // A click that opened another window must not leak text to it.
            self.focused_window()?;
            if click_first || focus.is_some_and(|(_, changed)| changed) {
                std::thread::sleep(Duration::from_millis(45));
            }
            if Some(self.focused_window()?) != focus.map(|f| f.0) {
                return Err(engine_unavailable("focus moved before typing"));
            }
        }
        match step.action.as_str() {
            "key" | "press" => {
                let codes = chord(arg).ok_or_else(bad)?;
                self.keys(&mut buf, &codes, 5);
            }
            "type" => {
                // A server round trip per character prevents the next
                // key from overtaking a release. Give short calculations
                // enough time for the toolkit to process the digit.
                let until = Instant::now() + Duration::from_secs(15);
                let short = arg.len() <= 32;
                let (pace, hold) = if short { (45, 5) } else { (4, 0) };
                // Short input can drive button accelerators. GTK ignores
                // reactivation during the previous button's animation,
                // even when another key intervenes. Track physical keys
                // so shifted and unshifted uses (e.g. *8) are separated.
                let mut ready = [Instant::now(); 256];
                for ch in arg.chars().take(1024) {
                    if Instant::now() >= until {
                        return Err(bad());
                    }
                    self.deadline = until;
                    let key = character(ch);
                    if let Some((code, shift)) = key {
                        if short {
                            let delay =
                                ready[usize::from(code)].saturating_duration_since(Instant::now());
                            if !delay.is_zero() {
                                std::thread::sleep(delay);
                                if Some(self.focused_window()?) != focus.map(|f| f.0) {
                                    return Err(engine_unavailable(
                                        "focus moved before repeated key",
                                    ));
                                }
                            }
                        }
                        if shift {
                            self.keys(&mut buf, &[50, code], hold);
                        } else {
                            self.keys(&mut buf, &[code], hold);
                        }
                    } else if !ch.is_control() {
                        // The standard GTK Unicode input sequence, without
                        // overwriting the application's private clipboard.
                        self.keys(&mut buf, &[37, 50, 30], hold);
                        for digit in format!("{:x}", ch as u32).chars() {
                            self.keys(&mut buf, &[character(digit).ok_or_else(bad)?.0], hold);
                        }
                        self.keys(&mut buf, &[36], hold);
                    } else {
                        return Err(bad());
                    }
                    self.send(&buf)?;
                    buf.clear();
                    std::thread::sleep(Duration::from_millis(pace));
                    if Some(self.focused_window()?) != focus.map(|f| f.0) {
                        return Err(engine_unavailable(
                            "focus moved during typing. Inspect the window before retrying",
                        ));
                    }
                    if short && let Some((code, _)) = key {
                        ready[usize::from(code)] = Instant::now() + Duration::from_millis(140);
                    }
                }
            }
            "scroll" => {
                let (button, n) = scroll(arg).ok_or_else(bad)?;
                for _ in 0..n {
                    mouse(self, &mut buf, button);
                }
            }
            "drag" => {
                let (x, y) = if let Some(pos) = at {
                    pos
                } else {
                    self.pointer()?
                };
                let (u, v) = point(arg).ok_or_else(bad)?;
                self.event(&mut buf, 4, 1, 0, 0, 0);
                for i in 1..=12 {
                    self.event(
                        &mut buf,
                        6,
                        0,
                        (x * (12 - i) + u * i) / 12,
                        (y * (12 - i) + v * i) / 12,
                        8,
                    );
                }
                self.event(&mut buf, 5, 1, 0, 0, 8);
            }
            "double-click" => {
                mouse(self, &mut buf, 1);
                mouse(self, &mut buf, 1);
            }
            "right-click" => mouse(self, &mut buf, 3),
            "click" | "select" | "activate" | "menu" => mouse(self, &mut buf, 1),
            _ => return Err(bad()),
        }
        self.send(&buf)?;
        // Round trip after the complete input sequence. Never retry a
        // partially written request, even when its outcome is uncertain.
        self.request(&[43, 0, 1, 0])?;
        Ok(())
    }
}
