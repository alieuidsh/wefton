//! Stable selection for independent review measurements.
//!
//! The decision uses only the task identifier and the configured percentage,
//! so a restart does not select a different set of tasks.

use sha2::{Digest, Sha256};

/// Select a task at a whole-number percentage from zero through one hundred.
/// Invalid percentages are rejected rather than silently enabling a sample.
pub fn selected(task_id: &str, percent: u8) -> Option<bool> {
    if percent > 100 || task_id.is_empty() {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"wefton.second-look.v1\0");
    digest.update(task_id.as_bytes());
    let hash = digest.finalize();
    let bucket = u64::from_be_bytes(hash[..8].try_into().expect("SHA-256 has 32 bytes")) % 100;
    Some(bucket < u64::from(percent))
}

/// Facts read at admission time; no waiting intent is created when admission
/// fails. The caller must serialize admission per project.
pub struct Admission<'a> {
    pub task_id: &'a str,
    pub percent: u8,
    pub review_enabled: bool,
    pub first_passed: bool,
    /// Counts are read under the admission lock, not persisted as task state.
    pub open_second_looks: usize,
    pub seated_reviewers: usize,
    pub first_seat: &'a str,
    pub author_seat: &'a str,
    pub first_model: Option<&'a str>,
    pub first_vendor: Option<&'a str>,
}

/// A seat that is free now, with its resolved model and vendor if known.
pub struct Seat<'a> {
    pub id: &'a str,
    pub model: Option<&'a str>,
    pub vendor: Option<&'a str>,
    pub free: bool,
    pub on_hold: bool,
}

/// Choose a different free seat, preferring a different vendor or model.
/// A held vendor is left out rather than producing a queued request.
pub fn admit<'a>(facts: &Admission<'_>, seats: &'a [Seat<'a>]) -> Option<&'a str> {
    if !facts.review_enabled
        || !facts.first_passed
        || facts.open_second_looks >= facts.seated_reviewers
        || facts.first_seat.is_empty()
        || facts.author_seat.is_empty()
        || selected(facts.task_id, facts.percent) != Some(true)
    {
        return None;
    }
    let different = |left: Option<&str>, right: Option<&str>| matches!((left, right), (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() && a != b);
    seats
        .iter()
        .filter(|seat| {
            !seat.id.is_empty()
                && seat.id != facts.first_seat
                && seat.id != facts.author_seat
                && seat.free
                && !seat.on_hold
        })
        .min_by_key(|seat| {
            (
                !different(facts.first_vendor, seat.vendor),
                !different(facts.first_model, seat.model),
                seat.id,
            )
        })
        .map(|seat| seat.id)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Comparison {
    Agrees,
    Missed,
}

/// The first review passed; every independent FAIL is a disagreement.
pub fn compare(second_passed: bool) -> Comparison {
    if second_passed {
        Comparison::Agrees
    } else {
        Comparison::Missed
    }
}

#[cfg(test)]
mod tests {
    use super::{Admission, Comparison, Seat, admit, compare, selected};

    #[test]
    fn second_look_selection_is_stable_and_bounded() {
        assert_eq!(selected("task-42", 0), Some(false));
        assert_eq!(selected("task-42", 100), Some(true));
        assert_eq!(selected("task-42", 101), None);
        assert_eq!(selected("", 50), None);
        assert_eq!(selected("task-42", 11), Some(false));
        assert_eq!(selected("task-42", 12), Some(true));
        let decisions: Vec<_> = (0..=100).map(|p| selected("task-42", p)).collect();
        assert_eq!(
            decisions,
            (0..=100)
                .map(|p| selected("task-42", p))
                .collect::<Vec<_>>()
        );
        assert!(decisions.windows(2).all(|w| w != [Some(true), Some(false)]));
        assert!((1..100).any(|p| selected("task-42", p) == Some(true)));
        assert!((1..100).any(|p| selected("task-42", p) == Some(false)));
    }

    #[test]
    fn second_look_admission_does_not_queue_and_prefers_diversity() {
        let mut facts = Admission {
            task_id: "task-42",
            percent: 100,
            review_enabled: true,
            first_passed: true,
            open_second_looks: 1,
            seated_reviewers: 3,
            first_seat: "first",
            author_seat: "author",
            first_model: Some("m1"),
            first_vendor: Some("v1"),
        };
        let seats = [
            Seat {
                id: "author",
                model: Some("m2"),
                vendor: Some("v2"),
                free: true,
                on_hold: false,
            },
            Seat {
                id: "first",
                model: Some("m2"),
                vendor: Some("v2"),
                free: true,
                on_hold: false,
            },
            Seat {
                id: "held",
                model: Some("m2"),
                vendor: Some("v2"),
                free: true,
                on_hold: true,
            },
            Seat {
                id: "same",
                model: Some("m1"),
                vendor: Some("v1"),
                free: true,
                on_hold: false,
            },
            Seat {
                id: "other",
                model: Some("m2"),
                vendor: Some("v2"),
                free: true,
                on_hold: false,
            },
        ];
        assert_eq!(admit(&facts, &seats), Some("other"));
        facts.open_second_looks = 3;
        assert_eq!(admit(&facts, &seats), None);
        facts.open_second_looks = 0;
        facts.seated_reviewers = 0;
        assert_eq!(admit(&facts, &seats), None);
        facts.seated_reviewers = 3;
        facts.review_enabled = false;
        assert_eq!(admit(&facts, &seats), None);
        facts.review_enabled = true;
        facts.first_passed = false;
        assert_eq!(admit(&facts, &seats), None);
        facts.first_passed = true;
        facts.percent = 0;
        assert_eq!(admit(&facts, &seats), None);
        facts.percent = 100;
        assert_eq!(admit(&facts, &seats[..3]), None);
        facts.first_seat = "";
        assert_eq!(admit(&facts, &seats), None);
        facts.first_seat = "first";
        facts.author_seat = "";
        assert_eq!(admit(&facts, &seats), None);
    }

    #[test]
    fn second_look_comparison_counts_every_failure_as_a_miss() {
        assert_eq!(compare(true), Comparison::Agrees);
        assert_eq!(compare(false), Comparison::Missed);
    }
}
