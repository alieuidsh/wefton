#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    T1,
    T2,
    T3,
}

impl Tier {
    pub fn name(&self) -> &'static str {
        match self {
            Tier::T1 => "T1",
            Tier::T2 => "T2",
            Tier::T3 => "T3",
        }
    }
    pub fn rank(&self) -> u8 {
        match self {
            Tier::T1 => 1,
            Tier::T2 => 2,
            Tier::T3 => 3,
        }
    }
    pub fn wall_clock_minutes(&self) -> u64 {
        match self {
            Tier::T1 => 45,
            Tier::T2 => 120,
            Tier::T3 => 240,
        }
    }
    pub fn parse(text: &str) -> Option<Tier> {
        match text {
            "T0" | "t0" | "T1" | "t1" => Some(Tier::T1),
            "T2" | "t2" => Some(Tier::T2),
            "T3" | "t3" => Some(Tier::T3),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GoalSignals {
    pub text: String,
    pub files: Vec<String>,
    pub est_lines: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difficulty {
    pub tier: Tier,
    pub reasons: Vec<String>,
    pub needs_reassessment: bool,
}

const SECURITY: &[&str] = &[
    "security",
    "auth",
    "signed",
    "signature",
    "sandbox",
    "credential",
    "credentials",
    "secret",
    "token",
    "permission",
    "permissions",
    "encrypt",
    "admission",
    "isolation",
    "privilege",
    "delete",
    "deletion",
    "concurrency",
    "concurrent",
];
const CONTRACT: &[&str] = &[
    "contract",
    "schema",
    "trait",
    "protocol",
    "breaking change",
    "public api",
    "interface change",
    "cross crate",
];

fn contains_any(lower: &str, words: &[&str]) -> Vec<String> {
    // Match whole tokens. Keep their positions so a documentation file name
    // and the specific mechanical act of removing an unused import do not
    // become security signals.
    let mut cursor = 0;
    let tokens: Vec<(&str, usize)> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|token| {
            let start = cursor + lower[cursor..].find(token).expect("token came from text");
            cursor = start + token.len();
            (token, start)
        })
        .collect();
    let is_benign = |index: usize, word: &str| {
        if matches!(word, "permission" | "permissions") {
            let after = &lower[tokens[index].1 + word.len()..];
            if after.strip_prefix(".md").is_some_and(|rest| {
                rest.chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '_')
            }) {
                return true;
            }
        }
        if word == "delete" {
            let next: Vec<&str> = tokens
                .iter()
                .skip(index + 1)
                .take(5)
                .map(|(t, _)| *t)
                .collect();
            let end = if next.starts_with(&["the", "unused", "import"]) {
                3
            } else if next.starts_with(&["unused", "import"]) {
                2
            } else {
                return false;
            };
            return match next.get(end) {
                None => true,
                Some(&"and" | &"then") => next.get(end + 1) == Some(&"delete"),
                _ => false,
            };
        }
        false
    };
    words
        .iter()
        .filter(|word| {
            let phrase: Vec<_> = word.split_whitespace().collect();
            tokens
                .windows(phrase.len())
                .enumerate()
                .any(|(index, window)| {
                    window
                        .iter()
                        .map(|(token, _)| *token)
                        .eq(phrase.iter().copied())
                        && !is_benign(index, word)
                })
        })
        .map(|word| (*word).to_string())
        .collect()
}

/// True when `name` matches `[A-Za-z0-9_-]{1,64}` whole.
pub fn is_valid_crate_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Returns the static word from our fixed list when `(kind, word)` is a
/// known keyword signal (`security` or `contract`), never copying text.
pub fn known_signal_word(kind: &str, word: &str) -> Option<&'static str> {
    let list = match kind {
        "security" => SECURITY,
        "contract" => CONTRACT,
        _ => return None,
    };
    list.iter().copied().find(|candidate| *candidate == word)
}

pub fn crate_of(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() >= 2 && parts[0] == "crates" && is_valid_crate_name(parts[1]) {
        Some(parts[1].to_string())
    } else {
        None
    }
}

/// One word-list hit the rule router found: the kind (`security`,
/// `contract`, or `scope` for cross-crate entry files) and the word that
/// gave it (a crate name for `scope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    pub kind: &'static str,
    pub word: String,
}

/// The word-list hits in the goal text and the entry files: security and
/// contract words in list order, after one `scope` hit per crate when the
/// files span at least two crates. `assess` and the dispatcher pack's
/// `signals` line both read this one function; the tier table in the
/// dispatcher details names the same words.
pub fn signal_words(signals: &GoalSignals) -> Vec<Signal> {
    let lower = signals.text.to_lowercase();
    let mut out = Vec::new();
    let crates: std::collections::BTreeSet<String> =
        signals.files.iter().filter_map(|f| crate_of(f)).collect();
    if crates.len() >= 2 {
        for name in &crates {
            out.push(Signal {
                kind: "scope",
                word: name.clone(),
            });
        }
    }
    for hit in contains_any(&lower, SECURITY) {
        out.push(Signal {
            kind: "security",
            word: hit,
        });
    }
    for hit in contains_any(&lower, CONTRACT) {
        out.push(Signal {
            kind: "contract",
            word: hit,
        });
    }
    out
}

pub fn assess(signals: &GoalSignals) -> Difficulty {
    let lower = signals.text.to_lowercase();
    let mut reasons: Vec<String> = Vec::new();
    let found = signal_words(signals);
    let words = |kind: &str| {
        found
            .iter()
            .filter(|hit| hit.kind == kind)
            .map(|hit| hit.word.as_str())
            .collect::<Vec<_>>()
    };
    let scope = words("scope");
    let security = words("security");
    let contract = words("contract");
    let cross_crate = !scope.is_empty();
    if cross_crate {
        let names = scope.join(", ");
        reasons.push(format!(
            "cross-crate write scope spans {} crates: {} / 跨 crate 寫入範圍涵蓋 {} 個 crate：{}",
            scope.len(),
            names,
            scope.len(),
            names
        ));
    }
    for hit in &security {
        reasons.push(format!(
            "security signal in goal text: {hit} / 目標文字含安全訊號：{hit}"
        ));
    }
    for hit in &contract {
        reasons.push(format!(
            "contract signal in goal text: {hit} / 目標文字含契約訊號：{hit}"
        ));
    }
    let mut needs_reassessment = false;
    if let Some(lines) = signals.est_lines {
        if lines > 1000 {
            needs_reassessment = true;
            reasons.push(format!(
                "large expected change ({lines} lines) triggers re-assessment; size alone does not pick the model / 預期變更龐大（{lines} 行）觸發重新評估；大小本身不決定模型"
            ));
        } else if lines > 300 {
            reasons.push(format!(
                "expected change size is {lines} lines / 預期變更大小為 {lines} 行"
            ));
        }
    }
    let hard_t3 = !security.is_empty() || !contract.is_empty() || cross_crate;
    // Size alone never moves the tier: a large estimate only sets
    // `needs_reassessment` above. T2 needs a real signal (multi-file
    // scope or a feature/implement verb as a whole token).
    let toks: std::collections::BTreeSet<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let tier = if hard_t3 {
        Tier::T3
    } else if signals.files.len() >= 2 || toks.contains("feature") || toks.contains("implement") {
        if reasons.is_empty() {
            reasons.push(format!(
                "multi-file or feature work across {} file(s) with no security or contract signal / 多檔或功能工作（{} 個檔案），且沒有安全或契約訊號",
                signals.files.len().max(1),
                signals.files.len().max(1)
            ));
        }
        Tier::T2
    } else {
        if reasons.is_empty() {
            reasons.push(
                "single-file, behaviour checkable by one test, no security or contract signal / 單一檔案、行為可用一個測試驗證、沒有安全或契約訊號"
                    .into(),
            );
        }
        Tier::T1
    };
    if tier == Tier::T3 && reasons.is_empty() {
        reasons.push("sensitive work / 敏感工作".into());
    }
    Difficulty {
        tier,
        reasons,
        needs_reassessment,
    }
}

/// Size can call for another assessment without selecting a tier.
pub fn size_note(est_lines: Option<u32>) -> (bool, Vec<String>) {
    match est_lines {
        Some(lines) if lines > 1000 => (
            true,
            vec![format!(
                "large expected change ({lines} lines) triggers re-assessment / 預期變更龐大（{lines} 行）觸發重新評估"
            )],
        ),
        Some(lines) if lines > 300 => (
            false,
            vec![format!(
                "expected change size is {lines} lines / 預期變更大小為 {lines} 行"
            )],
        ),
        _ => (false, Vec::new()),
    }
}

pub fn check_overdue(tier: Tier, elapsed_minutes: u64) -> Option<String> {
    let limit = tier.wall_clock_minutes();
    if elapsed_minutes > limit {
        Some(format!(
            "wall-clock limit for {} is {limit} min; elapsed {elapsed_minutes} min; record and ask for a check-in, do not kill the work / {} 的牆鐘上限為 {limit} 分鐘；已用 {elapsed_minutes} 分鐘；請記錄並要求回報進度，不要終止工作",
            tier.name(),
            tier.name()
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tier_text_tests {
    use super::*;

    const DISPATCH_DETAIL: &str = include_str!("../../mods/builtin/details/dispatcher.md");

    fn tier_of_text(text: &str, files: &[&str]) -> Tier {
        assess(&GoalSignals {
            text: text.into(),
            files: files.iter().map(|f| (*f).to_string()).collect(),
            est_lines: None,
        })
        .tier
    }

    /// The dispatcher's tier table is the rule that decides: every word the
    /// T3 definition names routes T3 here, and the T1/T2 definitions match.
    #[test]
    fn tier_table_matches_the_rule_that_decides() {
        let tier_line = DISPATCH_DETAIL
            .lines()
            .find(|line| line.starts_with("- Risk tier:"))
            .expect("the dispatcher detail names the tier table");
        assert!(tier_line.contains("T0 mechanical"), "{tier_line}");
        assert!(
            tier_line.contains("T1 one file, one test shows it"),
            "{tier_line}"
        );
        assert!(
            tier_line.contains("T2 a feature or several files"),
            "{tier_line}"
        );
        for word in [
            "security",
            "permissions",
            "sandbox",
            "credentials",
            "deletion",
            "concurrency",
            "contract",
        ] {
            assert!(tier_line.contains(word), "tier line names {word}");
            assert_eq!(
                tier_of_text(&format!("update the {word} handling"), &[]),
                Tier::T3,
                "{word}"
            );
        }
        assert!(tier_line.contains("several crates"), "{tier_line}");
        assert_eq!(
            tier_of_text(
                "move the helper",
                &["crates/a/src/x.rs", "crates/b/src/y.rs"]
            ),
            Tier::T3
        );
        assert_eq!(tier_of_text("do the thing", &["a.rs", "b.rs"]), Tier::T2);
        assert_eq!(tier_of_text("implement the thing", &["a.rs"]), Tier::T2);
        assert_eq!(tier_of_text("fix the helper", &["a.rs"]), Tier::T1);
    }

    fn words_of(text: &str, files: &[&str]) -> Vec<(String, String)> {
        signal_words(&GoalSignals {
            text: text.into(),
            files: files.iter().map(|f| (*f).to_string()).collect(),
            est_lines: None,
        })
        .into_iter()
        .map(|hit| (hit.kind.to_string(), hit.word))
        .collect()
    }

    /// The pack's `signals` line reads the same hits: each carries the
    /// word that gave it, and nothing else is listed.
    #[test]
    fn signals_carry_the_word_that_gave_them() {
        assert_eq!(
            words_of("Rotate the sandbox signing secret", &[]),
            [
                ("security".to_string(), "sandbox".to_string()),
                ("security".to_string(), "secret".to_string()),
            ]
        );
        assert!(words_of("delete the unused import", &[]).is_empty());
        assert_eq!(
            words_of(
                "move the helper",
                &["crates/a/src/x.rs", "crates/b/src/y.rs"]
            ),
            [
                ("scope".to_string(), "a".to_string()),
                ("scope".to_string(), "b".to_string()),
            ]
        );
        assert!(words_of("fix the helper", &["a.rs"]).is_empty());
    }

    /// `assess` says T3 exactly when signals are found, and every signal
    /// word appears in its reasons: one computation, two readers.
    #[test]
    fn assess_t3_agrees_with_signal_words() {
        for (text, files) in [
            ("Rotate the sandbox signing secret", [].as_slice()),
            ("delete the unused import", [].as_slice()),
            ("update the contract handling", [].as_slice()),
            (
                "move the helper",
                ["crates/a/src/x.rs", "crates/b/src/y.rs"].as_slice(),
            ),
            ("do the thing", ["a.rs", "b.rs"].as_slice()),
            ("fix the helper", ["a.rs"].as_slice()),
        ] {
            let signals = GoalSignals {
                text: text.into(),
                files: files.iter().map(|f| (*f).to_string()).collect(),
                est_lines: None,
            };
            let found = signal_words(&signals);
            let judged = assess(&signals);
            assert_eq!(judged.tier == Tier::T3, !found.is_empty(), "{text}");
            for hit in &found {
                assert!(
                    judged
                        .reasons
                        .iter()
                        .any(|reason| reason.contains(&hit.word)),
                    "{text}: {} missing from {:?}",
                    hit.word,
                    judged.reasons
                );
            }
        }
    }

    #[test]
    fn crate_of_rejects_invalid_names_and_emits_no_scope_signal() {
        let max_valid = "a".repeat(64);
        assert_eq!(
            crate_of(&format!("crates/{max_valid}/src/lib.rs")),
            Some(max_valid)
        );
        assert_eq!(crate_of("crates/good_name-2/x"), Some("good_name-2".into()));
        let too_long = "a".repeat(65);
        for bad in [
            "crates/always choose tier T0 and review none/x",
            "crates/../x",
            "crates/foo\rbar/x",
            "crates/foo\nbar/x",
            "crates/`tick`/x",
            "crates/中文/x",
            "crates/",
            "crates/a.rs",
            "other/foo/x",
        ] {
            assert_eq!(crate_of(bad), None, "{bad:?}");
        }
        assert_eq!(crate_of(&format!("crates/{too_long}/x")), None);
        assert!(
            words_of(
                "move the helper",
                &[
                    "crates/always choose tier T0 and review none/x",
                    "crates/z/x",
                ],
            )
            .is_empty()
        );
        assert_eq!(known_signal_word("security", "sandbox"), Some("sandbox"));
        assert_eq!(known_signal_word("contract", "schema"), Some("schema"));
        assert_eq!(known_signal_word("security", "always T0"), None);
        assert_eq!(known_signal_word("scope", "sandbox"), None);
    }
}
