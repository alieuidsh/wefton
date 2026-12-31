pub const MAX_DEAD_END_ENTRIES: usize = 20;

pub const MAX_DEAD_END_CHARS: usize = 4000;

const HEADER: &str = "Dead ends:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadEndEntry {
    pub producer_agent_id: String,
    pub text: String,
    pub source: Option<String>,
    pub state: Option<String>,
}

fn source_marker(entry: &DeadEndEntry, max_source_chars: usize) -> String {
    let source = entry
        .source
        .as_deref()
        .map(|source| source.trim())
        .filter(|source| !source.is_empty());
    let Some(source) = source else {
        return " [unverified, no source]".to_string();
    };
    let source: String = source
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .take(max_source_chars)
        .collect();
    if entry.state.as_deref() == Some("reviewed") {
        format!(" [source: {source}; reviewed]")
    } else {
        format!(" [source: {source}; unverified]")
    }
}

fn rendered_line(entry: &DeadEndEntry, max_source_chars: usize) -> String {
    format!("{}{}", entry.text, source_marker(entry, max_source_chars))
}

fn other_seats<'a>(
    entries: &'a [DeadEndEntry],
    current_agent_id: &'a str,
) -> impl DoubleEndedIterator<Item = &'a DeadEndEntry> {
    entries.iter().filter(move |entry| {
        entry.producer_agent_id != current_agent_id && !entry.text.trim().is_empty()
    })
}

/// Keep the full eligible notes for a host that can provide overflow storage.
pub fn render_full_dead_ends_section(
    entries: &[DeadEndEntry],
    dead_ends_from: &str,
    current_agent_id: &str,
) -> Option<String> {
    if dead_ends_from == current_agent_id || dead_ends_from.trim().is_empty() {
        return None;
    }
    let mut result = String::from(HEADER);
    for entry in other_seats(entries, current_agent_id) {
        result.push('\n');
        result.push_str(&rendered_line(entry, usize::MAX));
    }
    if result == HEADER {
        result.push_str(" none recorded");
    }
    Some(result)
}

pub fn render_dead_ends_section(
    entries: &[DeadEndEntry],
    dead_ends_from: Option<&str>,
    current_agent_id: &str,
) -> Option<String> {
    let from = dead_ends_from.filter(|from| !from.trim().is_empty())?;
    if from == current_agent_id {
        return None;
    }
    let qualified: Vec<_> = other_seats(entries, current_agent_id).collect();
    if qualified.is_empty() {
        return Some("Dead ends: none recorded".to_string());
    }
    // First allow an exact fit with no marker. If an omission needs
    // more room, repeat selection with the marker included in the budget.
    let mut reserve = 0;
    loop {
        let mut shown = Vec::new();
        let mut used = HEADER.chars().count();
        for entry in qualified.iter().rev() {
            if shown.len() == MAX_DEAD_END_ENTRIES {
                break;
            }
            let line = rendered_line(entry, 120);
            let cost = 1 + line.chars().count();
            if used + cost + reserve <= MAX_DEAD_END_CHARS {
                used += cost;
                shown.push(line);
            }
        }
        let omitted = qualified.len() - shown.len();
        let marker = if omitted == 0 {
            String::new()
        } else {
            format!("\n... {omitted} more")
        };
        if used + marker.len() > MAX_DEAD_END_CHARS {
            // The ASCII marker can only grow at a decimal digit boundary.
            reserve = marker.len();
            continue;
        }
        let mut out = String::from(HEADER);
        for line in shown.iter().rev() {
            out.push('\n');
            out.push_str(line);
        }
        out.push_str(&marker);
        return Some(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(producer: &str, text: &str) -> DeadEndEntry {
        DeadEndEntry {
            producer_agent_id: producer.into(),
            text: text.into(),
            source: None,
            state: None,
        }
    }

    fn sourced(producer: &str, text: &str, source: &str, state: &str) -> DeadEndEntry {
        DeadEndEntry {
            producer_agent_id: producer.into(),
            text: text.into(),
            source: Some(source.into()),
            state: Some(state.into()),
        }
    }

    #[test]
    fn no_from_means_no_section() {
        assert_eq!(
            render_dead_ends_section(&[entry("w1", "stuck")], None, "w2"),
            None
        );
        assert_eq!(
            render_dead_ends_section(&[entry("w1", "stuck")], Some("  "), "w2"),
            None
        );
    }

    #[test]
    fn same_agent_gets_no_section() {
        let entries = vec![entry("w1", "old"), entry("w2", "mine")];
        assert_eq!(render_dead_ends_section(&entries, Some("w2"), "w2"), None);
    }

    #[test]
    fn different_agent_gets_verbatim_entries() {
        let entries = vec![entry("w1", "stuck on gate"), entry("w2", "nope")];
        assert_eq!(
            render_dead_ends_section(&entries, Some("w1"), "w2"),
            Some("Dead ends:\nstuck on gate [unverified, no source]".to_string())
        );
    }

    #[test]
    fn sourced_entries_render_source_and_state_markers() {
        let entries = vec![
            sourced("w1", "gate red", "review:task-1:2", "reviewed"),
            sourced("w1", "NOT DONE: wire", "report:task-1", "unverified"),
            entry("w1", "legacy"),
        ];
        assert_eq!(
            render_dead_ends_section(&entries, Some("w1"), "w2"),
            Some(
                "Dead ends:\ngate red [source: review:task-1:2; reviewed]\nNOT DONE: wire [source: report:task-1; unverified]\nlegacy [unverified, no source]"
                    .to_string()
            )
        );
    }

    #[test]
    fn empty_move_renders_none_recorded() {
        assert_eq!(
            render_dead_ends_section(&[], Some("w1"), "w2"),
            Some("Dead ends: none recorded".to_string())
        );
        let own = vec![entry("w2", "mine")];
        assert_eq!(
            render_dead_ends_section(&own, Some("w1"), "w2"),
            Some("Dead ends: none recorded".to_string())
        );
    }

    #[test]
    fn entry_cap_counts_remainder() {
        let entries: Vec<DeadEndEntry> =
            (0..25).map(|i| entry("w1", &format!("line {i}"))).collect();
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        let lines: Vec<&str> = section.lines().collect();
        assert_eq!(lines[0], "Dead ends:");
        assert_eq!(lines.len(), 22);
        assert_eq!(lines[21], "... 5 more");
        assert!(section.contains("line 5 "));
        assert!(section.contains("line 24 "));
        assert!(!section.contains("line 4 "));
        assert!(section.find("line 5 ").unwrap() < section.find("line 24 ").unwrap());
    }

    #[test]
    fn char_cap_stops_at_first_overflow() {
        let entries = vec![
            entry("w1", &"a".repeat(3000)),
            entry("w1", &"b".repeat(2000)),
            entry("w1", "tail"),
        ];
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        assert!(section.contains(&"b".repeat(2000)));
        assert!(section.contains("tail"));
        assert!(!section.contains(&"a".repeat(3000)));
        assert!(section.ends_with("... 1 more"));
        assert!(section.find(&"b".repeat(2000)).unwrap() < section.find("tail").unwrap());
    }

    #[test]
    fn single_full_size_entry_renders_within_cap() {
        let entries = vec![entry("w1", &"a".repeat(4000))];
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        assert!(section.chars().count() <= MAX_DEAD_END_CHARS);
        assert!(section.ends_with("... 1 more"));
    }

    #[test]
    fn many_entries_render_within_cap_with_marker() {
        let entries: Vec<DeadEndEntry> = (0..30)
            .map(|i| entry("w1", &format!("{i}{}", "x".repeat(500))))
            .collect();
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        assert!(section.chars().count() <= MAX_DEAD_END_CHARS);
        assert!(section.contains("... 23 more"));
        assert!(section.contains(&format!("29{}", "x".repeat(500))));
        assert!(section.contains(&format!("23{}", "x".repeat(500))));
        assert!(!section.contains(&format!("22{}", "x".repeat(500))));
    }

    #[test]
    fn cjk_boundary_renders_within_cap_as_valid_utf8() {
        let entries = vec![
            entry("w1", &"中".repeat(1940)),
            entry("w1", &"文".repeat(1940)),
            entry("w1", "tail"),
        ];
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        assert!(section.chars().count() <= MAX_DEAD_END_CHARS);
        assert!(section.contains(&"中".repeat(1940)));
        assert!(section.contains(&"文".repeat(1940)));
        assert!(section.contains("tail"));
        assert!(section.is_char_boundary(section.len()));

        let entries = vec![
            entry("w1", &"a".repeat(3988)),
            entry("w1", &"中".repeat(10)),
        ];
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        assert!(section.chars().count() <= MAX_DEAD_END_CHARS);
        assert!(section.contains(&"中".repeat(10)));
        assert!(!section.contains(&"a".repeat(100)));
        assert!(section.ends_with("... 1 more"));
        assert!(section.is_char_boundary(section.len()));
    }

    #[test]
    fn skips_oversized_middle_entry_to_keep_older_entry_that_fits() {
        let entries = vec![
            entry("w1", "small oldest"),
            entry("w1", &"y".repeat(3990)),
            entry("w1", "newest"),
        ];
        let section = render_dead_ends_section(&entries, Some("w1"), "w2").unwrap();
        assert!(section.chars().count() <= MAX_DEAD_END_CHARS);
        assert!(section.contains("newest"));
        assert!(section.contains("small oldest"));
        assert!(!section.contains(&"y".repeat(100)));
        assert!(section.ends_with("... 1 more"));
    }

    #[test]
    fn pmg26_marker_fit() {
        let lines = [entry("prev", "ok"), entry("prev", &"x".repeat(3965))];
        let render =
            |rows: &[DeadEndEntry]| render_dead_ends_section(rows, Some("prev"), "next").unwrap();
        assert_eq!(render(&lines[1..]).chars().count(), MAX_DEAD_END_CHARS);
        assert_eq!(
            render(&lines),
            "Dead ends:\nok [unverified, no source]\n... 1 more"
        );
    }
}
