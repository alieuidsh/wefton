//! Parse the complete command list before opening the display. Runtime
//! resolution (including ambiguity) belongs to the individual step.
pub const ACTIONS: &str = "click, double-click, right-click, drag to X,Y, scroll up|down [N], type TEXT, key KEY, press KEY, set NUMBER, select NAME, menu 'File > Save as'";
pub const LIMIT: usize = 24;

#[derive(Clone, Debug)]
pub struct Step {
    pub line: usize,
    pub target: String,
    pub action: String,
    pub value: Option<String>,
}

pub fn point(text: &str) -> Option<(u16, u16)> {
    let (x, y) = text.split_once(',')?;
    let x = x.trim().parse().ok()?;
    let y = y.trim().parse().ok()?;
    (x < crate::WIDTH && y < crate::HEIGHT).then_some((x, y))
}

pub fn reference(text: &str) -> Option<(&str, Option<u64>)> {
    let (id, epoch) = match text.split_once('@') {
        Some((id, e)) => (id, Some(e.parse().ok()?)),
        None => (text, None),
    };
    id.strip_prefix('e')?.parse::<u64>().ok()?;
    Some((id, epoch))
}

pub fn scroll(text: &str) -> Option<(u8, u8)> {
    let mut words = text.split_whitespace();
    let first = words.next()?;
    let (button, count) = match first {
        "up" | "down" | "left" | "right" => (
            match first {
                "up" => 4,
                "down" => 5,
                "left" => 6,
                _ => 7,
            },
            words.next().unwrap_or("3").parse().ok()?,
        ),
        n => {
            let n = n.parse::<i8>().ok()?;
            (if n < 0 { 4 } else { 5 }, n.unsigned_abs())
        }
    };
    (words.next().is_none() && (1..=50).contains(&count)).then_some((button, count))
}

// Xvfb starts with the evdev US map. Keycodes are evdev codes plus eight.
pub fn character(ch: char) -> Option<(u8, bool)> {
    for (base, lower, upper) in [
        (10, "1234567890-=", "!@#$%^&*()_+"),
        (24, "qwertyuiop[]", "QWERTYUIOP{}"),
        (38, "asdfghjkl;'\u{60}", "ASDFGHJKL:\"~"),
        (51, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
        (65, " ", ""),
        (36, "\n", ""),
        (23, "\t", ""),
    ] {
        if let Some(offset) = lower.find(ch) {
            return Some((base + offset as u8, false));
        }
        if let Some(offset) = upper.find(ch) {
            return Some((base + offset as u8, true));
        }
    }
    None
}

pub fn chord(text: &str) -> Option<Vec<u8>> {
    let text = text.to_ascii_lowercase();
    let mut parts = text.split('+').peekable();
    let mut codes = Vec::new();
    while let Some(word) = parts.next() {
        let code = match word {
            "ctrl" | "control" => 37,
            "shift" => 50,
            "alt" => 64,
            "super" | "meta" | "win" => 133,
            _ if parts.peek().is_some() => return None,
            "escape" | "esc" => 9,
            "enter" | "return" => 36,
            "tab" => 23,
            "backspace" => 22,
            "space" => 65,
            "delete" | "del" => 119,
            "home" => 110,
            "end" => 115,
            "insert" => 118,
            "left" => 113,
            "up" => 111,
            "right" => 114,
            "down" => 116,
            "pageup" | "page_up" | "pgup" => 112,
            "pagedown" | "page_down" | "pgdn" => 117,
            "menu" => 135,
            "plus" => {
                codes.push(50);
                21
            }
            "minus" => 20,
            "equal" => 21,
            "f11" => 95,
            "f12" => 96,
            _ if word.len() == 1 => {
                let (code, shift) = character(word.chars().next()?)?;
                if shift {
                    codes.push(50);
                }
                code
            }
            _ => {
                let n = word.strip_prefix('f')?.parse::<u8>().ok()?;
                if !(1..=10).contains(&n) {
                    return None;
                }
                n + 66
            }
        };
        if codes.len() >= 5 || codes.contains(&code) {
            return None;
        }
        codes.push(code);
    }
    Some(codes)
}

fn verb(word: &str) -> Option<&'static str> {
    Some(match word.to_ascii_lowercase().as_str() {
        "click" => "click",
        "doubleclick" | "double-click" | "dblclick" => "double-click",
        "rightclick" | "right-click" => "right-click",
        "drag" => "drag",
        "scroll" => "scroll",
        "press" | "key" => "key",
        "type" | "fill" => "type",
        "set" => "set",
        "select" => "select",
        "menu" => "menu",
        "wait" => "wait",
        "activate" => "activate",
        "edit" => "edit",
        "expand or contract" => "expand or contract",
        _ => return None,
    })
}

impl Step {
    pub fn parse(line: usize, words: &[String], batch: bool) -> Option<Self> {
        let mut words = words;
        if batch {
            for prefix in ["wefton", "desktop", "act"] {
                if words.first().is_some_and(|s| s == prefix) {
                    words = &words[1..];
                }
            }
        }
        let head = words.first()?.as_str();
        if head.trim().is_empty() {
            return None;
        }
        let first = verb(head);
        let (mut target, mut action, rest) = if let Some(action) = first {
            ("", action, &words[1..])
        } else if words.len() == 1 && !batch && reference(head).is_some() {
            (head, "", &words[1..])
        } else {
            (head, verb(words.get(1)?)?, &words[2..])
        };
        let mut rest = rest;
        if target.is_empty()
            && !rest.is_empty()
            && (matches!(
                action,
                "click" | "double-click" | "right-click" | "activate"
            ) || (action == "drag" && rest[0] != "to" && rest.len() > 1)
                || (matches!(action, "key" | "set" | "type" | "scroll" | "select")
                    && rest.len() > 1
                    && (reference(&rest[0]).is_some()
                        || point(&rest[0]).is_some()
                        || matches!(rest[0].as_str(), "front" | "front window"))))
        {
            target = &rest[0];
            if target.trim().is_empty() {
                return None;
            }
            rest = &rest[1..];
        }
        if matches!(target, "front" | "front window") {
            target = "";
        }
        let window = target.starts_with("window ") && matches!(action, "key" | "type");
        if target.len() > 1024
            || !window
                && ((target.contains(',') && point(target).is_none())
                    || (target.contains('@') && reference(target).is_none()))
        {
            return None;
        }
        if action == "drag" && rest.first().is_some_and(|s| s == "to") {
            rest = &rest[1..];
        }
        let is_mode = |s: &String| matches!(s.as_str(), "--replace" | "--append");
        if batch
            && action == "type"
            && let Some(mode) = rest.iter().position(is_mode)
        {
            if reference(target).is_none() || rest.len() != 2 || is_mode(&rest[1 - mode]) {
                return None;
            }
            action = rest[mode].trim_start_matches("--");
            rest = &rest[1 - mode..2 - mode];
        }
        let value = match (action, rest) {
            (
                "click" | "double-click" | "right-click" | "activate" | "edit"
                | "expand or contract" | "",
                [],
            ) => None,
            ("drag", [s]) if point(s).is_some() => Some(s.clone()),
            ("type" | "append" | "edit" | "replace" | "set", [s])
                if (action != "set" || reference(target).is_some())
                    && s.chars().count() <= 1024
                    && !s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') =>
            {
                Some(s.clone())
            }
            ("key", [s]) if s.len() > 1 && chord(s).is_some() => Some(s.clone()),
            ("key", names) if head == "press" && !batch && target.is_empty() => {
                action = "buttons";
                target = "front";
                let labels = match names {
                    [s] => s.chars().take(LIMIT + 1).map(String::from).collect(),
                    many => many[..many.len().min(LIMIT + 1)].to_vec(),
                };
                let valid = labels.iter().all(|s| (1..=128).contains(&s.len()));
                Some((valid && (1..=LIMIT).contains(&labels.len())).then(|| labels.join("\0"))?)
            }
            ("key", [s]) if chord(s).is_some() => Some(s.clone()),
            ("set", [s]) if s.parse::<f64>().is_ok_and(f64::is_finite) => Some(s.clone()),
            ("select", []) if !target.is_empty() => None,
            ("select" | "menu" | "wait", [s])
                if point(target).is_none()
                    && !s.trim().is_empty()
                    && s.len() <= 1024
                    && (action != "wait" || batch && target.is_empty())
                    && s.split('>').count() <= 8
                    && s.split('>').all(|v| !v.trim().is_empty()) =>
            {
                Some(s.clone())
            }
            ("scroll", _) if scroll(&rest.join(" ")).is_some() => Some(rest.join(" ")),
            _ => return None,
        };
        Some(Self {
            line,
            target: target.to_owned(),
            action: if action == "edit" && value.is_some() {
                "type"
            } else {
                action
            }
            .to_owned(),
            value,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_press_names_are_bounded_and_keys_remain_explicit() {
        let parse = |words: &[&str]| {
            Step::parse(
                1,
                &words.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                false,
            )
        };
        assert_eq!(
            parse(&["press", "45="]).unwrap().value.unwrap(),
            "4\x005\0="
        );
        assert_eq!(
            parse(&["press", "4", "Square Root"])
                .unwrap()
                .value
                .unwrap(),
            "4\0Square Root"
        );
        assert_eq!(parse(&["press", "4"]).unwrap().action, "buttons");
        assert_eq!(parse(&["key", "4"]).unwrap().action, "key");
        assert_eq!(parse(&["press", "Ctrl+A"]).unwrap().action, "key");
        assert!(parse(&["press", ""]).is_none());
        assert!(parse(&["press", &"1".repeat(LIMIT + 1)]).is_none());
        assert!(parse(&["press", &"1".repeat(LIMIT)]).is_some());
    }

    #[test]
    fn desktop_batch_checks_even_the_last_word_before_execution() {
        let valid = |words: &[&str]| {
            Step::parse(
                7,
                &words.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                true,
            )
            .is_some()
        };
        for row in [
            &["press", "Ctrl+A"][..],
            &["wait", "Save as"],
            &["e3", "click"],
            &["act", "10,40", "drag", "to", "11,45"],
            &["set", "e2", "73"],
            &["key", "F12"],
            &["key", "equal"],
            &["e1", "type", "--append", "tail"],
            &["type", "e2", "more", "--append"],
            &["e1", "type", "", "--replace"],
            &["window 報表,會計@台北", "key", "End"],
        ] {
            assert!(valid(row), "{row:?}");
        }
        for row in [
            &["click", "1280,0"][..],
            &["wait"],
            &["set", "NaN"],
            &["key", "ctrl+oops"],
            &["e2@", "click"],
            &["type"],
            &["e1", "oops"],
            &["e2", "click", "--append"],
            &["type", "more", "--append"],
            &["e2", "type", "--append"],
            &["e2", "type", "--replace", "--append"],
            &["click", ""],
            &["act", "", "type", "x"],
            &["75,85", "select", "Write"],
            &["scroll", "down", "51"],
        ] {
            assert!(!valid(row), "{row:?}");
        }
    }
}
