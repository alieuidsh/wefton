//! Compare complete screen rows first. Only inspect pixels on changed rows.
//! Ignore a lone blinking insertion bar when measuring activity.
use super::display::{Display, Window};
use std::time::{Duration, Instant};
use wefton_foundation::core_error::WeftonError;
const WIDTH: usize = crate::WIDTH as usize;
const HEIGHT: usize = crate::HEIGHT as usize;
const ROW: usize = WIDTH * 4;

pub(super) struct Frame {
    pub pixels: Vec<u8>,
    pub windows: Vec<Window>,
    focus: u32,
}
impl Frame {
    pub fn read(display: &mut Display) -> Result<Self, WeftonError> {
        let windows = display.windows()?;
        let pixels = display.pixels()?;
        Ok(Self {
            windows,
            pixels,
            focus: display.focused_window()?,
        })
    }
    pub fn different(&self, other: &Self) -> bool {
        self.focus != other.focus || self.windows != other.windows || self.area(other).is_some()
    }
    pub fn area(&self, other: &Self) -> Option<String> {
        let (mut l, mut t, mut r, mut b) = (WIDTH, HEIGHT, 0usize, 0usize);
        for (y, (a, z)) in self
            .pixels
            .as_chunks::<ROW>()
            .0
            .iter()
            .zip(other.pixels.as_chunks::<ROW>().0)
            .enumerate()
        {
            if a == z {
                continue;
            }
            let mut pairs = a.as_chunks::<4>().0.iter().zip(z.as_chunks::<4>().0);
            let Some(x) = pairs.clone().position(|(a, b)| a[..3] != b[..3]) else {
                continue;
            };
            l = l.min(x);
            r = r.max(1 + pairs.rposition(|(a, b)| a[..3] != b[..3]).unwrap_or(x));
            t = t.min(y);
            b = y + 1;
        }
        if l >= r || (r - l <= 3 && b - t <= 40) {
            return None;
        }
        let x = l.saturating_sub(24);
        let y = t.saturating_sub(24);
        Some(format!(
            "{x},{y},{},{}",
            (r + 24).min(WIDTH) - x,
            (b + 24).min(HEIGHT) - y
        ))
    }
    pub fn summary(&self, after: &Self) -> String {
        if let Some(front) = after
            .windows
            .first()
            .filter(|w| Some(*w) != self.windows.first())
        {
            let [x, y, w, h] = front.rect;
            let kind = if front.popup { "popup" } else { "front" };
            return format!("{kind} {:?} at {x},{y} {w}x{h}", front.title);
        }
        if self.windows != after.windows {
            return "windows changed".into();
        }
        if self.focus != after.focus {
            return "window focus changed".into();
        }
        if self.area(after).is_some() {
            "picture changed".into()
        } else {
            "nothing changed".into()
        }
    }
}

pub(super) struct Quiet {
    start: Instant,
    last: Instant,
    changed: bool,
}
impl Quiet {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            changed: false,
        }
    }
    pub fn update(&mut self, change: bool) -> bool {
        if change {
            self.last = Instant::now();
            self.changed = true;
        }
        self.start.elapsed() >= Duration::from_millis(1900)
            || self.last.elapsed() >= Duration::from_millis(if self.changed { 150 } else { 650 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_blink_is_quiet_and_crop_uses_screen_coordinates() {
        let blank = Frame {
            windows: vec![],
            focus: 0,
            pixels: vec![0; ROW * HEIGHT],
        };
        let mut next = Frame {
            windows: vec![],
            focus: 0,
            pixels: blank.pixels.clone(),
        };
        for y in 50..70 {
            next.pixels[y * ROW + 400] = 1;
        }
        assert!(!blank.different(&next));
        next.pixels[50 * ROW + 420] = 2;
        assert_eq!(blank.area(&next).as_deref(), Some("76,26,54,68"));
        next.pixels.fill(0);
        next.pixels[ROW * HEIGHT - 16..].fill(1);
        assert_eq!(
            blank.area(&next).unwrap(),
            format!("{},{},28,25", WIDTH - 28, HEIGHT - 25)
        );
    }
}
