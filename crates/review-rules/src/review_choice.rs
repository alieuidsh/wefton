//! The one review-vendor decision: `review_choice(facts) -> Choice`.
//! Every road (hand assignment, automatic review, the runner's retry,
//! dispatch plan and launch, the join review) builds the facts fresh at
//! every try and asks this function; nothing decides beside it. Only a
//! person's or leader's explicit override keeps its exact reviewer
//! without asking; an exact reviewer from the launch road still asks,
//! and a substitution there is refused, never silent.
//!
//! The table, first line that fits:
//! 1. a free reviewer seat of ANOTHER vendor -> assign it, whatever
//!    the answer is (except `off`: there the vendor does not matter).
//! 2. another vendor works and has a reviewer seat that is busy or held
//!    -> wait for it (it starts by itself). `off` never waits here:
//!    any free seat goes now.
//! 3. another vendor works and has NO reviewer seat -> tell its seat
//!    command; then answer yes (or off) continues with line 5,
//!    otherwise wait. This line replaces the old 10-minute rule.
//! 4. no other vendor works: no answer -> tell the question with its two
//!    commands and wait; answer no -> held with its reason, told once;
//!    answer yes (or off) -> line 5.
//! 5. answer yes: a free reviewer seat of the author's vendor, another
//!    model first -> assign, marked same vendor; busy -> wait; none ->
//!    tell its seat command and wait. Under `off` the vendor does not
//!    matter: any free seat goes now (known seats first, another model
//!    first, then by id); a busy one is assigned quietly, never waited
//!    for with a notice.
//!
//! Seats and vendors of unknown vendor are never "another vendor".
//! Under yes (or off) line 5 takes a free unknown seat when no known
//! seat serves, a known seat always comes first; unanswered asks
//! (line 4) and require holds. An author of unknown vendor does not
//! veto another vendor, and is named in the covered notice instead.
//! An author's own seat is never a candidate anywhere.

use wefton_contracts::review_choice::{
    ChoiceSeat, ChoiceSeatState, ReviewChoice, ReviewDecision, ReviewFacts, StoredAnswer, TellKind,
};
use wefton_contracts::runtime_list::vendor::Vendor;

/// Whether the seat is of another vendor than every author: known and
/// different from each KNOWN author, with at least one known author.
/// An unknown seat is never another vendor; an author of unknown
/// vendor does not veto (LEADWORDS ruling: it is named, not a veto),
/// and with no known author at all sameness cannot be disproven.
fn is_other_vendor(authors: &[Vendor], seat: &ChoiceSeat) -> bool {
    !seat.vendor.is_unknown() && other_of_known(authors, &seat.vendor)
}

/// Whether a vendor is another vendor than every known author, with
/// at least one known author to differ from.
fn other_of_known(authors: &[Vendor], vendor: &Vendor) -> bool {
    let mut known = false;
    for author in authors {
        if author.is_unknown() {
            continue;
        }
        known = true;
        if !Vendor::differs(author, vendor) {
            return false;
        }
    }
    known
}

/// Whether the seat may serve for line 5: known and not of another
/// vendor. That is the author's vendor, or unprovable because an
/// author is unknown — then sameness is assumed and the assignment is
/// still marked (the road records the actual relation).
fn is_line5_vendor(authors: &[Vendor], seat: &ChoiceSeat) -> bool {
    !seat.vendor.is_unknown() && !is_other_vendor(authors, seat)
}

/// Whether the vendor works and is another vendor than every known
/// author (an unknown author does not veto).
pub fn is_other_working_vendor(authors: &[Vendor], vendor: &Vendor) -> bool {
    !vendor.is_unknown() && other_of_known(authors, vendor)
}

/// The display name of a known vendor for tells and keys.
fn vendor_name(vendor: &Vendor) -> String {
    vendor
        .label()
        .map(|label| label.into_string())
        .unwrap_or_default()
}

/// Line 5: answer yes (or off) with no other-vendor seat to take or
/// wait for. A free pool seat first (another model before the authors'
/// own, then by id), else a busy one to wait for (under `off` it is
/// assigned quietly instead: the vendor does not matter and no notice
/// is owed), else the seat command for the author's vendor.
fn line5(facts: &ReviewFacts, pool: &[&ChoiceSeat]) -> ReviewDecision {
    let mut free: Vec<&&ChoiceSeat> = pool
        .iter()
        .filter(|seat| seat.state == ChoiceSeatState::Free)
        .collect();
    free.sort_by(|left, right| {
        let own = |seat: &ChoiceSeat| facts.author_models.iter().any(|model| model == &seat.model);
        own(left)
            .cmp(&own(right))
            .then_with(|| left.id.cmp(&right.id))
    });
    if let Some(seat) = free.first() {
        // Under `off` the pool holds any vendor, so the mark is
        // computed; under yes the pool is the author's vendor. An
        // unknown pick is never marked same-vendor.
        let same_vendor = !seat.vendor.is_unknown()
            && (facts.answer != StoredAnswer::Off || !is_other_vendor(&facts.author_vendors, seat));
        return ReviewDecision::of(ReviewChoice::Assign {
            seat: seat.id.clone(),
            same_vendor,
        });
    }
    let mut busy: Vec<&&ChoiceSeat> = pool
        .iter()
        .filter(|seat| seat.state != ChoiceSeatState::Free)
        .collect();
    busy.sort_by(|left, right| {
        (left.state == ChoiceSeatState::Held)
            .cmp(&(right.state == ChoiceSeatState::Held))
            .then_with(|| left.id.cmp(&right.id))
    });
    if let Some(seat) = busy.first() {
        if facts.answer == StoredAnswer::Off && seat.state == ChoiceSeatState::Busy {
            return ReviewDecision::of(ReviewChoice::Assign {
                seat: seat.id.clone(),
                same_vendor: !seat.vendor.is_unknown()
                    && !is_other_vendor(&facts.author_vendors, seat),
            });
        }
        return ReviewDecision::of(ReviewChoice::Wait {
            seat: seat.id.clone(),
        });
    }
    // No seat of the author's vendor at all: tell its seat command. The
    // first known author vendor names it; with none known there is no
    // vendor to name a seat for, so the question is asked instead.
    match facts
        .author_vendors
        .iter()
        .find(|vendor| !vendor.is_unknown())
    {
        Some(vendor) => ReviewDecision::of(ReviewChoice::Tell {
            kind: TellKind::Seat,
            vendor: vendor_name(vendor),
        }),
        None => ReviewDecision::of(ReviewChoice::Tell {
            kind: TellKind::Question,
            vendor: String::new(),
        }),
    }
}

/// The line 5 pool: under yes the author's vendor (a known seat no
/// author proves otherwise), under `off` any known seat. Unknown seats
/// serve only when no known seat is a candidate at all.
fn line5_pool<'a>(facts: &'a ReviewFacts, seats: &[&'a ChoiceSeat]) -> Vec<&'a ChoiceSeat> {
    let known: Vec<&ChoiceSeat> = seats
        .iter()
        .filter(|seat| !seat.vendor.is_unknown())
        .copied()
        .collect();
    if facts.answer == StoredAnswer::Off {
        if !known.is_empty() {
            return known;
        }
    } else {
        let author: Vec<&ChoiceSeat> = known
            .iter()
            .filter(|seat| is_line5_vendor(&facts.author_vendors, seat))
            .copied()
            .collect();
        if !author.is_empty() {
            return author;
        }
    }
    seats
        .iter()
        .filter(|seat| seat.vendor.is_unknown())
        .copied()
        .collect()
}

/// The one review-vendor decision. Pure: the same facts always give the
/// same choice, and no clock is among the facts.
pub fn review_choice(facts: &ReviewFacts) -> ReviewDecision {
    let authors = &facts.author_vendors;
    // An author's own seat is never a candidate anywhere.
    let seats: Vec<&ChoiceSeat> = facts
        .seats
        .iter()
        .filter(|seat| !facts.author_seats.iter().any(|id| id == &seat.id))
        .collect();
    let other_seats: Vec<&ChoiceSeat> = seats
        .iter()
        .filter(|seat| is_other_vendor(authors, seat))
        .copied()
        .collect();
    let mut other_working: Vec<&Vendor> = facts
        .working_vendors
        .iter()
        .filter(|vendor| is_other_working_vendor(authors, vendor))
        .collect();
    other_working.sort_by_key(|vendor| vendor_name(vendor));
    other_working.dedup_by(|left, right| vendor_name(left) == vendor_name(right));

    // Line 1: a free reviewer seat of another vendor, whatever the
    // answer is. Except `off`: there the vendor does not matter and
    // the choice continues with line 5 over any seat.
    if facts.answer != StoredAnswer::Off {
        let mut free: Vec<&&ChoiceSeat> = other_seats
            .iter()
            .filter(|seat| seat.state == ChoiceSeatState::Free)
            .collect();
        // A person's or leader's explicit exact reviewer goes before
        // line 1's pick when it qualifies; otherwise by id.
        let wished = facts.wished.as_deref();
        free.sort_by(|left, right| {
            (Some(left.id.as_str()) != wished)
                .cmp(&(Some(right.id.as_str()) != wished))
                .then_with(|| left.id.cmp(&right.id))
        });
        if let Some(seat) = free.first() {
            return ReviewDecision::of(ReviewChoice::Assign {
                seat: seat.id.clone(),
                same_vendor: false,
            });
        }
    }

    // Line 2: another vendor works and has a busy or held seat: wait for
    // it. Under `off` the vendor does not matter, so no waiting for
    // another vendor's seat: any free seat goes now (line 5).
    if facts.answer != StoredAnswer::Off && !other_working.is_empty() {
        let mut waiting: Vec<&&ChoiceSeat> = other_seats
            .iter()
            .filter(|seat| seat.state != ChoiceSeatState::Free)
            .collect();
        // A busy seat frees by itself; a held one needs its hold to end.
        waiting.sort_by(|left, right| {
            (left.state == ChoiceSeatState::Held)
                .cmp(&(right.state == ChoiceSeatState::Held))
                .then_with(|| left.id.cmp(&right.id))
        });
        if let Some(seat) = waiting.first() {
            return ReviewDecision::of(ReviewChoice::Wait {
                seat: seat.id.clone(),
            });
        }
    }

    // Line 3: another vendor works and has no reviewer seat at all: tell
    // its seat command. Answer yes (or off) continues with line 5,
    // otherwise the review waits for the seat.
    if !other_working.is_empty() && other_seats.is_empty() {
        let vendor = vendor_name(other_working[0]);
        let answered_yes = matches!(facts.answer, StoredAnswer::Yes | StoredAnswer::Off);
        if answered_yes {
            let pool = line5_pool(facts, &seats);
            let mut decision = line5(facts, &pool);
            decision.also_tell_seat = Some(vendor);
            return decision;
        }
        return ReviewDecision::of(ReviewChoice::Tell {
            kind: TellKind::Seat,
            vendor,
        });
    }

    // Under `off` a busy or held seat of another vendor is ignored
    // (line 2 never fires): with only such seats beside it, the choice
    // continues with line 5 instead of waiting for them.
    if facts.answer == StoredAnswer::Off && !other_working.is_empty() && !other_seats.is_empty() {
        let pool = line5_pool(facts, &seats);
        return line5(facts, &pool);
    }

    // Line 4: no other vendor works.
    if other_working.is_empty() {
        match facts.answer {
            StoredAnswer::Unanswered => {
                return ReviewDecision::of(ReviewChoice::Tell {
                    kind: TellKind::Question,
                    vendor: String::new(),
                });
            }
            StoredAnswer::No => {
                return ReviewDecision::of(ReviewChoice::Tell {
                    kind: TellKind::Held,
                    vendor: String::new(),
                });
            }
            StoredAnswer::Yes | StoredAnswer::Off => {
                let pool = line5_pool(facts, &seats);
                return line5(facts, &pool);
            }
        }
    }

    // Unreachable: past line 3 with another vendor working, other
    // seats exist, and every known other seat is free, busy, or held, so
    // lines 1-2 (or the `off` line 5 above) already decided. Tell the
    // question rather than assign blindly.
    ReviewDecision::of(ReviewChoice::Tell {
        kind: TellKind::Question,
        vendor: String::new(),
    })
}
