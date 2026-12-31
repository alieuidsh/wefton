//! The table test of the one review-vendor decision: vendors 1/2 x
//! seats none/busy/free x answers none/yes/no/off x author's own seat.
//! Every row names the facts and the exact choice; the first table line
//! that fits decides.

use wefton_contracts::review_choice::{
    ChoiceSeat, ChoiceSeatState, ReviewChoice, ReviewFacts, StoredAnswer, TellKind,
    reviewer_seat_command, tell_key,
};
use wefton_contracts::runtime_list::vendor::Vendor;
use wefton_review_rules::review_choice::review_choice;

fn seat(id: &str, vendor: &str, model: &str, state: ChoiceSeatState) -> ChoiceSeat {
    ChoiceSeat {
        id: id.to_string(),
        vendor: Vendor::from_label(vendor),
        model: model.to_string(),
        state,
    }
}

fn facts(
    working: &[&str],
    seats: Vec<ChoiceSeat>,
    authors: &[&str],
    author_seats: &[&str],
    author_models: &[&str],
    answer: StoredAnswer,
) -> ReviewFacts {
    ReviewFacts {
        working_vendors: working.iter().map(|v| Vendor::from_label(v)).collect(),
        seats,
        author_vendors: authors.iter().map(|v| Vendor::from_label(v)).collect(),
        author_seats: author_seats.iter().map(|s| s.to_string()).collect(),
        author_models: author_models.iter().map(|s| s.to_string()).collect(),
        answer,
        wished: None,
    }
}

fn answered(answer: StoredAnswer) -> ReviewFacts {
    facts(&["openai"], vec![], &["openai"], &[], &["gpt-6"], answer)
}

#[test]
fn review_choice_answer_mapping_stored_prefer_is_yes_off_is_answered() {
    assert_eq!(StoredAnswer::of_diversity(None), StoredAnswer::Unanswered);
    assert_eq!(
        StoredAnswer::of_diversity(Some("auto")),
        StoredAnswer::Unanswered
    );
    assert_eq!(
        StoredAnswer::of_diversity(Some("prefer")),
        StoredAnswer::Yes
    );
    assert_eq!(
        StoredAnswer::of_diversity(Some("require")),
        StoredAnswer::No
    );
    assert_eq!(StoredAnswer::of_diversity(Some("off")), StoredAnswer::Off);
    assert_eq!(
        StoredAnswer::of_diversity(Some("runtime")),
        StoredAnswer::Off
    );
    assert_eq!(StoredAnswer::of_diversity(Some("model")), StoredAnswer::Off);
    assert_eq!(StoredAnswer::of_diversity(Some("keep")), StoredAnswer::Off);
    assert_eq!(
        StoredAnswer::of_diversity(Some("nonsense")),
        StoredAnswer::Unanswered
    );
    assert!(!StoredAnswer::Unanswered.answered());
    assert!(StoredAnswer::Yes.answered());
    assert!(StoredAnswer::No.answered());
    assert!(StoredAnswer::Off.answered());
}

#[test]
fn review_choice_line1_free_other_seat_wins_unanswered_yes_no() {
    for answer in [
        StoredAnswer::Unanswered,
        StoredAnswer::Yes,
        StoredAnswer::No,
    ] {
        let mut fx = answered(answer);
        fx.working_vendors.push(Vendor::from_label("xai"));
        fx.seats = vec![
            seat("rev-same", "openai", "gpt-6", ChoiceSeatState::Free),
            seat("rev-b", "xai", "grok-4", ChoiceSeatState::Free),
            seat("rev-a", "xai", "grok-3", ChoiceSeatState::Free),
        ];
        let decision = review_choice(&fx);
        // First by id among the free other-vendor seats.
        assert_eq!(
            decision.choice,
            ReviewChoice::Assign {
                seat: "rev-a".to_string(),
                same_vendor: false,
            },
            "{answer:?}"
        );
        assert_eq!(decision.also_tell_seat, None, "{answer:?}");
    }
    // Off skips line 1 (the vendor does not matter): line 5 over any
    // seat reaches the same seat here, another model first, then by id.
    let mut fx = answered(StoredAnswer::Off);
    fx.working_vendors.push(Vendor::from_label("xai"));
    fx.seats = vec![
        seat("rev-same", "openai", "gpt-6", ChoiceSeatState::Free),
        seat("rev-b", "xai", "grok-4", ChoiceSeatState::Free),
        seat("rev-a", "xai", "grok-3", ChoiceSeatState::Free),
    ];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-a".to_string(),
            same_vendor: false,
        }
    );
    assert_eq!(decision.also_tell_seat, None);
}

#[test]
fn review_choice_line1_author_own_seat_is_never_taken() {
    // The only free other-vendor seat did the work (multi-author task):
    // it differs from one author but not from all, so line 1 skips it.
    // Every working vendor shares an author, so no other vendor works:
    // line 4 asks the question.
    let fx = facts(
        &["openai", "xai"],
        vec![seat("w2", "xai", "grok-4", ChoiceSeatState::Free)],
        &["openai", "xai"],
        &["w2"],
        &["gpt-6", "grok-4"],
        StoredAnswer::Unanswered,
    );
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Question,
            vendor: String::new(),
        }
    );
    assert_eq!(decision.also_tell_seat, None);
}

#[test]
fn review_choice_line2_busy_other_seat_waits_unanswered_yes_no() {
    for answer in [
        StoredAnswer::Unanswered,
        StoredAnswer::Yes,
        StoredAnswer::No,
    ] {
        let mut fx = answered(answer);
        fx.working_vendors.push(Vendor::from_label("xai"));
        fx.seats = vec![
            seat("rev-z", "xai", "grok-4", ChoiceSeatState::Held),
            seat("rev-b", "xai", "grok-3", ChoiceSeatState::Busy),
        ];
        let decision = review_choice(&fx);
        // A busy seat before a held one, then by id.
        assert_eq!(
            decision.choice,
            ReviewChoice::Wait {
                seat: "rev-b".to_string(),
            },
            "{answer:?}"
        );
        assert_eq!(decision.also_tell_seat, None, "{answer:?}");
    }
}

#[test]
fn review_choice_line2_off_never_waits_for_another_vendor() {
    // Off: the vendor does not matter, any free seat goes now, even
    // with another vendor's seat busy beside it.
    let mut fx = answered(StoredAnswer::Off);
    fx.working_vendors.push(Vendor::from_label("xai"));
    fx.seats = vec![
        seat("rev-x", "xai", "grok-4", ChoiceSeatState::Busy),
        seat("rev-s", "openai", "gpt-6", ChoiceSeatState::Free),
    ];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-s".to_string(),
            same_vendor: true,
        }
    );
    assert_eq!(decision.also_tell_seat, None);
}

#[test]
fn review_choice_line3_no_seat_tells_and_waits_unanswered_or_no() {
    for answer in [StoredAnswer::Unanswered, StoredAnswer::No] {
        let mut fx = answered(answer);
        fx.working_vendors.push(Vendor::from_label("xai"));
        let decision = review_choice(&fx);
        assert_eq!(
            decision.choice,
            ReviewChoice::Tell {
                kind: TellKind::Seat,
                vendor: "xai".to_string(),
            },
            "{answer:?}"
        );
        assert_eq!(decision.also_tell_seat, None, "{answer:?}");
    }
}

#[test]
fn review_choice_line3_yes_continues_with_line5_and_tells_the_seat() {
    // Yes, another vendor works with no seat, free same-vendor seat:
    // assigned same-vendor, and the other vendor's seat command is
    // still told.
    let mut fx = answered(StoredAnswer::Yes);
    fx.working_vendors.push(Vendor::from_label("xai"));
    fx.seats = vec![seat("rev-s", "openai", "gpt-5", ChoiceSeatState::Free)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-s".to_string(),
            same_vendor: true,
        }
    );
    assert_eq!(decision.also_tell_seat, Some("xai".to_string()));
}

#[test]
fn review_choice_line3_first_working_vendor_names_the_seat() {
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.working_vendors
        .extend([Vendor::from_label("xai"), Vendor::from_label("google")]);
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Seat,
            vendor: "google".to_string(),
        }
    );
}

#[test]
fn review_choice_line4_no_other_vendor_asks_holds_or_continues() {
    // Unanswered: the question with its two commands.
    let decision = review_choice(&answered(StoredAnswer::Unanswered));
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Question,
            vendor: String::new(),
        }
    );
    assert_eq!(decision.also_tell_seat, None);
    // No: held with its reason.
    let decision = review_choice(&answered(StoredAnswer::No));
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Held,
            vendor: String::new(),
        }
    );
    // A signed-out other vendor is no other vendor that works.
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.seats = vec![seat("rev-s", "openai", "gpt-6", ChoiceSeatState::Free)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Question,
            vendor: String::new(),
        }
    );
}

#[test]
fn review_choice_line5_free_same_seat_another_model_first() {
    for answer in [StoredAnswer::Yes, StoredAnswer::Off] {
        let mut fx = answered(answer);
        fx.seats = vec![
            seat("rev-own", "openai", "gpt-6", ChoiceSeatState::Free),
            seat("rev-other", "openai", "gpt-5", ChoiceSeatState::Free),
        ];
        let decision = review_choice(&fx);
        assert_eq!(
            decision.choice,
            ReviewChoice::Assign {
                seat: "rev-other".to_string(),
                same_vendor: true,
            },
            "{answer:?}"
        );
        // Same model is the last resort of the author's vendor.
        fx.seats
            .retain(|seat| seat.model == "gpt-6" || seat.id == "rev-own");
        let decision = review_choice(&fx);
        assert_eq!(
            decision.choice,
            ReviewChoice::Assign {
                seat: "rev-own".to_string(),
                same_vendor: true,
            },
            "{answer:?}"
        );
    }
}

#[test]
fn review_choice_line5_author_own_seat_is_never_assigned() {
    let mut fx = answered(StoredAnswer::Yes);
    fx.seats = vec![
        seat("w1", "openai", "gpt-5", ChoiceSeatState::Free),
        seat("rev-s", "openai", "gpt-6", ChoiceSeatState::Free),
    ];
    fx.author_seats = vec!["w1".to_string()];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-s".to_string(),
            same_vendor: true,
        }
    );
    // Only the author's own seat: no seat of the author's vendor.
    fx.seats.retain(|seat| seat.id == "w1");
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Seat,
            vendor: "openai".to_string(),
        }
    );
}

#[test]
fn review_choice_line5_busy_same_seat_waits_none_tells() {
    // Yes waits for the busy seat of the author's vendor; off assigns
    // it quietly instead (the vendor does not matter, no notice owed).
    let mut fx = answered(StoredAnswer::Yes);
    fx.seats = vec![seat("rev-s", "openai", "gpt-6", ChoiceSeatState::Busy)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Wait {
            seat: "rev-s".to_string(),
        }
    );
    fx.seats.clear();
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Seat,
            vendor: "openai".to_string(),
        }
    );
    // Off: the busy seat is assigned quietly, with the same mark.
    fx.answer = StoredAnswer::Off;
    fx.seats = vec![seat("rev-s", "openai", "gpt-6", ChoiceSeatState::Busy)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-s".to_string(),
            same_vendor: true,
        }
    );
    assert_eq!(decision.also_tell_seat, None);
}

#[test]
fn review_choice_unknown_seat_is_assigned_when_no_known_seat_exists() {
    // No known seat at all: yes and off assign the free unknown seat
    // through line 5. Unanswered asks (line 4); under require an
    // unknown vendor proves nothing.
    for answer in [StoredAnswer::Yes, StoredAnswer::Off] {
        let mut fx = answered(answer);
        fx.seats = vec![seat("rev-u", "", "mystery-1", ChoiceSeatState::Free)];
        let decision = review_choice(&fx);
        assert_eq!(
            decision.choice,
            ReviewChoice::Assign {
                seat: "rev-u".to_string(),
                same_vendor: false,
            },
            "{answer:?}"
        );
    }
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.seats = vec![seat("rev-u", "", "mystery-1", ChoiceSeatState::Free)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Question,
            vendor: String::new(),
        }
    );
    // Under require an unknown vendor proves nothing: held.
    let mut fx = answered(StoredAnswer::No);
    fx.seats = vec![seat("rev-u", "", "mystery-1", ChoiceSeatState::Free)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Held,
            vendor: String::new(),
        }
    );
}

#[test]
fn review_choice_line5_unknown_author_serves_a_known_seat() {
    // The worker's vendor is unknown: no seat is proven another
    // vendor's, so unanswered asks and yes assigns the known seat,
    // marked (the road records the actual relation).
    let mut fx = answered(StoredAnswer::Yes);
    fx.author_vendors = vec![Vendor::from_label("")];
    fx.seats = vec![seat("rev-k", "openai", "gpt-6", ChoiceSeatState::Free)];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-k".to_string(),
            same_vendor: true,
        }
    );
    fx.answer = StoredAnswer::Unanswered;
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Tell {
            kind: TellKind::Question,
            vendor: String::new(),
        }
    );
}

#[test]
fn review_choice_unknown_seat_loses_to_a_known_other_vendor() {
    // A free unknown seat beside a busy other-vendor seat: line 2 waits
    // for the known seat.
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.working_vendors.push(Vendor::from_label("xai"));
    fx.seats = vec![
        seat("rev-u", "", "mystery-1", ChoiceSeatState::Free),
        seat("rev-x", "xai", "grok-4", ChoiceSeatState::Busy),
    ];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Wait {
            seat: "rev-x".to_string(),
        }
    );
    // A free unknown seat beside a free known seat of the author's
    // vendor: yes takes the known seat through line 5.
    let mut fx = answered(StoredAnswer::Yes);
    fx.seats = vec![
        seat("rev-u", "", "mystery-1", ChoiceSeatState::Free),
        seat("rev-k", "openai", "gpt-5", ChoiceSeatState::Free),
    ];
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-k".to_string(),
            same_vendor: true,
        }
    );
}

#[test]
fn review_choice_time_never_turns_unanswered_into_yes() {
    // There is no clock among the facts: the same facts decide the
    // same, however long the review has waited. Unanswered with another
    // vendor working but seatless always tells and waits.
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.working_vendors.push(Vendor::from_label("xai"));
    for _ in 0..3 {
        let decision = review_choice(&fx);
        assert_eq!(
            decision.choice,
            ReviewChoice::Tell {
                kind: TellKind::Seat,
                vendor: "xai".to_string(),
            }
        );
    }
}

#[test]
fn review_choice_tell_key_names_task_revision_kind_vendor() {
    assert_eq!(
        tell_key("task_1", 2, TellKind::Question, ""),
        "review-choice:task_1:2:question:"
    );
    assert_eq!(
        tell_key("task_1", 2, TellKind::Seat, "xai"),
        "review-choice:task_1:2:seat:xai"
    );
    assert_eq!(
        tell_key("task_1", 1, TellKind::Held, ""),
        "review-choice:task_1:1:held:"
    );
}

#[test]
fn review_choice_wished_seat_goes_first_on_line_1_when_it_qualifies() {
    // Two free other-vendor seats: the wished one wins despite its id;
    // without a wish the lower id wins. A wish that does not qualify
    // (same vendor, busy) still loses.
    let seats = || {
        vec![
            seat("rev-a", "anthropic", "claude-1", ChoiceSeatState::Free),
            seat("rev-b", "xai", "grok-1", ChoiceSeatState::Free),
        ]
    };
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.seats = seats();
    fx.wished = Some("rev-b".to_string());
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-b".to_string(),
            same_vendor: false,
        }
    );
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.seats = seats();
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-a".to_string(),
            same_vendor: false,
        }
    );
    // Same-vendor wish: line 1 takes the other vendor anyway.
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.seats = vec![
        seat("rev-s", "openai", "gpt-1", ChoiceSeatState::Free),
        seat("rev-b", "xai", "grok-1", ChoiceSeatState::Free),
    ];
    fx.wished = Some("rev-s".to_string());
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-b".to_string(),
            same_vendor: false,
        }
    );
    // Busy wish: line 1 takes the free seat.
    let mut fx = answered(StoredAnswer::Unanswered);
    fx.seats = vec![
        seat("rev-a", "anthropic", "claude-1", ChoiceSeatState::Busy),
        seat("rev-b", "xai", "grok-1", ChoiceSeatState::Free),
    ];
    fx.wished = Some("rev-a".to_string());
    let decision = review_choice(&fx);
    assert_eq!(
        decision.choice,
        ReviewChoice::Assign {
            seat: "rev-b".to_string(),
            same_vendor: false,
        }
    );
}

#[test]
fn review_choice_seat_command_is_the_one_printed_everywhere() {
    assert_eq!(
        reviewer_seat_command("proj", "agent:lead", "xai.grok"),
        "wefton agent spawn --project proj --actor agent:lead --name reviewer-xai --role reviewer --runtime xai.grok --seat"
    );
    assert_eq!(
        reviewer_seat_command("proj", "human:you", "openai.codex"),
        "wefton agent spawn --project proj --actor human:you --name reviewer-openai --role reviewer --runtime openai.codex --seat"
    );
}
