//! The data of the one review-vendor decision: every road (hand
//! assignment, automatic review, the runner's retry, dispatch plan and
//! launch, the join review) builds these facts fresh and asks
//! `wefton_review_rules::review_choice::review_choice`. The table lives
//! there; this module only carries the facts and the choice, so every
//! layer (ports included) can name them.

use crate::runtime_list::vendor::Vendor;

/// How busy a reviewer seat is, as a fact: free takes a review now, a
/// busy or held one starts it by itself when that ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceSeatState {
    Free,
    Busy,
    Held,
}

/// One reviewer seat the choice may take. Seats that cannot review
/// (retired, community, signed out) never reach the function: the road
/// filters them while building the facts. An author's own seat reaches
/// it and is excluded by id (see [`ReviewFacts::author_seats`]).
/// No equality: vendors compare only with `Vendor::differs`.
#[derive(Debug, Clone)]
pub struct ChoiceSeat {
    /// The agent id, so the road can take the seat the choice names.
    pub id: String,
    /// The seat's vendor, judged by the one vendor function.
    pub vendor: Vendor,
    /// The seat's model, for the "another model first" order.
    pub model: String,
    pub state: ChoiceSeatState,
}

/// The project's stored answer to "may a vendor review its own work
/// when no other vendor is available": the `review.diversity` setting.
/// Only an explicitly stored `prefer` (yes) and `require` (no) answer
/// the question; nothing stored (or `auto`) leaves it unanswered.
/// `off` keeps its meaning from before (`runtime`/`model` judge by
/// runtime/model instead of vendor): the vendor does not matter, any
/// free seat goes, and the question counts as answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredAnswer {
    Unanswered,
    Yes,
    No,
    Off,
}

impl StoredAnswer {
    /// The one mapping from the stored setting to the answer. Nothing
    /// stores `prefer` by itself (project creation, setup and import
    /// write no diversity), so a stored `prefer` is always the leader's
    /// or the person's explicit yes.
    pub fn of_diversity(mode: Option<&str>) -> Self {
        match mode {
            Some("require") => Self::No,
            Some("prefer") => Self::Yes,
            // `off` keeps main's meaning (the vendor does not matter)
            // and counts as answered; `runtime`, `model` and `keep`
            // are its aliases on main (Keep).
            Some("off" | "runtime" | "model" | "keep") => Self::Off,
            _ => Self::Unanswered,
        }
    }

    /// Whether the question is answered (yes, no, or off).
    pub fn answered(self) -> bool {
        !matches!(self, Self::Unanswered)
    }
}

/// The facts the choice reads, fresh at every try. No clock: time
/// never turns "not answered" into yes. No equality: vendors compare
/// only with `Vendor::differs`.
#[derive(Debug, Clone)]
pub struct ReviewFacts {
    /// The vendors that can work now: signed in and not at their limit
    /// for good. Unknown vendors never count.
    pub working_vendors: Vec<Vendor>,
    /// The reviewer seats that could take the review (see
    /// [`ChoiceSeat`]).
    pub seats: Vec<ChoiceSeat>,
    /// The vendors that wrote the task's work.
    pub author_vendors: Vec<Vendor>,
    /// The seats that did the task's work, by agent id: never a
    /// candidate anywhere, excluded by the function itself.
    pub author_seats: Vec<String>,
    /// The models the work was done with, for the "another model
    /// first" order.
    pub author_models: Vec<String>,
    /// The stored answer.
    pub answer: StoredAnswer,
    /// A person or leader's explicit exact reviewer, by seat id: it
    /// goes first on line 1 when it qualifies (free, another vendor).
    pub wished: Option<String>,
}

/// What the leader is told, as a kind: the key of a message is (task,
/// report revision, kind, vendor), so a new kind is told once, and the
/// same kind never twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TellKind {
    /// The vendor question with its two commands (allow it for this
    /// project; sign in another vendor).
    Question,
    /// The seat command for a vendor.
    Seat,
    /// Held: the answer was no, with its reason.
    Held,
    /// A wait for a seat that starts by itself (a notice, not a tell).
    Waiting,
    /// A same-vendor assignment after the fact (a notice, not a tell).
    Assigned,
}

impl TellKind {
    /// The key word of the kind, stable for message keys.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::Seat => "seat",
            Self::Held => "held",
            Self::Waiting => "waiting",
            Self::Assigned => "assigned",
        }
    }
}

/// The one review-vendor decision. A `Tell` always waits too: the wish
/// stays and the runner asks again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewChoice {
    /// Assign this seat now. `same_vendor` marks a line-5 assignment
    /// (the author's vendor reviews); the road records it as such.
    Assign { seat: String, same_vendor: bool },
    /// Wait for this seat; it starts by itself when it is free.
    Wait { seat: String },
    /// Tell this kind (about this vendor) and wait. `vendor` is the
    /// vendor the tell is about: the seat's vendor for [`TellKind::Seat`]
    /// and [`TellKind::Held`]-with-a-seat, else what is missing (the
    /// signed-out runtime, `covered`, or empty when nothing is set up).
    Tell { kind: TellKind, vendor: String },
}

/// The decision plus the seat tell line 3 always sends: another vendor
/// works but has no reviewer seat, so the leader hears its seat command
/// even when the answer then continues with line 5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewDecision {
    pub choice: ReviewChoice,
    /// A vendor that works but has no reviewer seat: tell its seat
    /// command too. `None` on every other line.
    pub also_tell_seat: Option<String>,
}

impl ReviewDecision {
    /// One choice and no extra tell.
    pub fn of(choice: ReviewChoice) -> Self {
        Self {
            choice,
            also_tell_seat: None,
        }
    }
}

/// The key of a told choice: (task, report revision, kind, vendor).
pub fn tell_key(task: &str, revision: u64, kind: TellKind, vendor: &str) -> String {
    format!("review-choice:{task}:{revision}:{}:{vendor}", kind.as_str())
}

/// The exact command that makes a reviewer seat of `runtime`: the one
/// builder, so the plan, the wait refusal and the leader's notice
/// always print the same command. No `--from`: a seat queues no turn,
/// so a sender would be validated and dropped — and a bare one refuses
/// a bound paste at the identity wall.
pub fn reviewer_seat_command(project: &str, actor: &str, runtime: &str) -> String {
    reviewer_seat_command_for_model(project, actor, runtime, None)
}

/// A runtime serving several makers needs the model used to judge independence.
pub fn reviewer_seat_command_for_model(
    project: &str,
    actor: &str,
    runtime: &str,
    model: Option<&str>,
) -> String {
    let vendor = runtime.split('.').next().unwrap_or(runtime);
    wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
        .flag("project", project)
        .flag_or_placeholder("actor", actor, "human:<you>")
        .flag("name", format!("reviewer-{vendor}"))
        .flag("role", "reviewer")
        .opt_flag("model", model)
        .flag("runtime", runtime)
        .arg("--seat")
        .to_string()
}
