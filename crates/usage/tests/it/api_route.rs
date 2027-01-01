use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::local_time::{local_day, next_local_day};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
use wefton_usage::api_route::{
    self, Answer, Book, Limit, Limits, Reserve, Runner, Spent, Teller, TurnStop, Used,
};
use wefton_usage::runtime_holds;

const NOW: u64 = 1_766_550_000;

fn ports(dir: &Path) -> Arc<dyn StatePorts> {
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    Arc::new(storage_state_ports(
        open_file_store(FileStoreOptions {
            dir: dir.to_path_buf(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        }),
        open_audit_log(AuditLogOptions {
            file: dir.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 1024 * 1024,
        }),
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(dir).unwrap()),
        Box::new(wefton_host_state::signin_store::host_credential_store(dir, vec![]).unwrap()),
    ))
}

fn string(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn provider(store: &dyn StorePort, id: &str, model: &str, day: Limit) {
    store
        .insert(
            api_route::PROVIDERS,
            &InsertRecord {
                id: id.into(),
                fields: [
                    ("baseUrl".into(), string("https://a.example.com/v1/")),
                    ("model".into(), string(model)),
                    ("dayTokens".into(), day.field()),
                ]
                .into(),
            },
        )
        .unwrap();
}

fn route(store: &dyn StorePort, name: &str, entries: &[(&str, &str)]) {
    let entries = entries
        .iter()
        .map(|(provider, model)| {
            JsonValue::Object(
                [
                    ("provider".to_string(), string(provider)),
                    ("model".to_string(), string(model)),
                ]
                .into(),
            )
        })
        .collect();
    store
        .insert(
            api_route::LISTS,
            &InsertRecord {
                id: name.into(),
                fields: [("entries".into(), JsonValue::Array(entries))].into(),
            },
        )
        .unwrap();
}

fn book(id: &str, route: &str) -> Book {
    Book {
        id: id.into(),
        route: route.into(),
        runner: Runner {
            pid: 1,
            started: "gone".into(),
        },
        fixed: None,
    }
}

fn ask(attempt: u64, provider: &str, input: u64, want: u64) -> Reserve<'_> {
    Reserve {
        attempt,
        provider,
        model: "m",
        input,
        want,
        taken: 0,
        free: false,
    }
}

/// Book one ended request of `counted` tokens on an account of its own.
fn use_up(store: &dyn StorePort, name: &str, counted: u64) {
    let book = Book {
        fixed: Some(Limits {
            turn: Limit::Off,
            day: Limit::Off,
            single: true,
        }),
        ..book("used", name)
    };
    let ask = ask(1, name, 0, 1);
    api_route::reserve(store, &book, &ask, NOW)
        .unwrap()
        .unwrap();
    let used = Used {
        counted,
        input: counted,
        requests: 1,
        ..Used::default()
    };
    api_route::settle(store, "used", 1, &used).unwrap();
}

fn set_limit(store: &dyn StorePort, collection: &str, name: &str, field: &str, limit: Limit) {
    store
        .update(collection, name, None, &mut |row| {
            row.fields.insert(field.into(), limit.field());
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn held(store: &dyn StorePort, now: u64) -> Vec<String> {
    runtime_holds::peek_all(store, now * 1_000)
        .unwrap()
        .iter()
        .map(|hold| hold.quota_group().to_owned())
        .collect()
}

#[test]
fn removed_routes_release_only_their_own_day_holds() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Tokens(1000));
    provider(store, "b", "m", Limit::Tokens(1000));
    route(store, "mix", &[("a", "m"), ("b", "m")]);
    use_up(store, "a", 1000);
    use_up(store, "b", 1000);
    let refresh = || api_route::refresh_all(store, NOW * 1000, &mut || Ok(())).unwrap();
    refresh();
    assert_eq!(held(store, NOW).len(), 4);
    store.delete(api_route::LISTS, "mix", None).unwrap();
    store.delete(api_route::PROVIDERS, "b", None).unwrap();
    refresh();
    let mut names = held(store, NOW);
    names.sort();
    assert_eq!(names, ["a", "all-keys"]);
    store.delete(api_route::PROVIDERS, "a", None).unwrap();
    refresh();
    refresh();
    assert!(held(store, NOW).is_empty());
}

/// The four answers in the order work meets them: go, go because an earlier
/// entry is at its limit, wait for the day, and go again after a raise or when
/// the day has turned.
#[test]
fn a_spent_entry_makes_room_and_a_spent_route_waits_for_the_day_or_a_raise() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Tokens(1_000));
    provider(store, "b", "m", Limit::Tokens(1_000));
    route(store, "mix", &[("a", "m"), ("b", "m")]);
    let answer = |now| api_route::answer(store, "mix", now).unwrap();
    let mut relay = || Ok(());
    assert_eq!(
        answer(NOW),
        Answer::Go {
            entry: 0,
            skipped: vec![]
        }
    );
    use_up(store, "a", 1_000);
    assert_eq!(
        answer(NOW),
        Answer::Go {
            entry: 1,
            skipped: vec!["a".into()]
        }
    );
    api_route::refresh_all(store, NOW * 1_000, &mut relay).unwrap();
    assert_eq!(
        held(store, NOW),
        ["a"],
        "the key's own route waits, mix goes on"
    );
    use_up(store, "b", 1_000);
    let until = next_local_day(NOW);
    let wait = Answer::WaitDay {
        until,
        spent: vec!["a".into(), "b".into()],
    };
    assert_eq!(answer(NOW), wait);
    api_route::refresh_all(store, NOW * 1_000, &mut relay).unwrap();
    let mut names = held(store, NOW);
    names.sort();
    assert_eq!(names, ["a", "all-keys", "b", "mix"]);
    // The day turns: every hold has run out by itself.
    assert!(held(store, until).is_empty());
    assert_eq!(
        answer(until),
        Answer::Go {
            entry: 0,
            skipped: vec![]
        }
    );
    // Or somebody raises a limit: the hold goes at once.
    set_limit(
        store,
        api_route::PROVIDERS,
        "b",
        "dayTokens",
        Limit::Tokens(5_000),
    );
    api_route::refresh_all(store, NOW * 1_000, &mut relay).unwrap();
    assert_eq!(held(store, NOW), ["a"]);
    set_limit(store, api_route::PROVIDERS, "a", "dayTokens", Limit::Off);
    api_route::refresh_all(store, NOW * 1_000, &mut relay).unwrap();
    assert!(held(store, NOW).is_empty());
}

/// A model known to cost nothing has no limit of ours: it takes over when the
/// paid ones, or the route itself, are at theirs.
#[test]
fn a_free_entry_takes_over_whatever_limit_is_spent() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "openrouter", "paid", Limit::Tokens(10));
    route(
        store,
        "mix",
        &[("openrouter", "paid"), ("openrouter", "x/y:free")],
    );
    use_up(store, "openrouter", 10);
    let go = |name: &str| Answer::Go {
        entry: 1,
        skipped: vec![name.into()],
    };
    assert_eq!(
        api_route::answer(store, "mix", NOW).unwrap(),
        go("openrouter")
    );
    set_limit(
        store,
        api_route::LISTS,
        "mix",
        "dayTokens",
        Limit::Tokens(5),
    );
    use_up(store, "mix", 5);
    assert_eq!(api_route::answer(store, "mix", NOW).unwrap(), go("mix"));
}

/// Too little left for one more request is spent too: otherwise the turn would
/// be started and refused again and again. A raise reopens the account.
#[test]
fn a_refusal_closes_the_day_at_that_limit_only() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    let limit = Limit::Tokens(1_000);
    provider(store, "a", "m", limit);
    let take = |attempt, want| {
        api_route::reserve(
            store,
            &book("t", "a"),
            &ask(attempt, "a", want - 1, want),
            NOW,
        )
        .unwrap()
        .map(|got| got.tokens)
    };
    assert_eq!(take(1, 900), Ok(900));
    assert_eq!(take(2, 200), Err(Spent::RouteDay(1_000)));
    let goes = || {
        matches!(
            api_route::answer(store, "a", NOW).unwrap(),
            Answer::Go { .. }
        )
    };
    assert!(goes());
    api_route::refused(store, "a", limit, NOW).unwrap();
    assert!(!goes());
    set_limit(
        store,
        api_route::PROVIDERS,
        "a",
        "dayTokens",
        Limit::Tokens(1_001),
    );
    assert!(goes());
}

/// Off takes whatever is asked and still counts it exactly.
#[test]
fn a_limit_that_is_off_counts_without_refusing() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    let take = |attempt, want| {
        api_route::reserve(store, &book("t", "a"), &ask(attempt, "a", 0, want), NOW)
            .unwrap()
            .unwrap()
            .tokens
    };
    let all = 9_007_199_254_740_991;
    set_limit(store, api_route::PROVIDERS, "a", "turnTokens", Limit::Off);
    assert_eq!(take(1, all), all);
    assert_eq!(take(2, 5), 5, "no number is the end of off");
    let used = Used {
        counted: 1_000,
        input: 1_000,
        cache_read: Some(7),
        ..Used::default()
    };
    api_route::settle(store, "t", 1, &used).unwrap();
    api_route::settle(store, "t", 2, &Used::default()).unwrap();
    let seen = api_route::day_use(store, "a", NOW).unwrap();
    assert_eq!((seen.used, seen.cached), (1_000, 7));
    assert!(!seen.spent(Limit::Off));
}

#[test]
fn reservation_reports_whether_the_selected_attempt_has_a_limit() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    set_limit(store, api_route::PROVIDERS, "a", "turnTokens", Limit::Off);
    let reserve = |id, free| {
        let mut request = ask(id, "a", 0, 10);
        request.free = free;
        api_route::reserve(store, &book("t", "a"), &request, NOW)
            .unwrap()
            .unwrap()
            .limited
    };
    assert!(!reserve(1, false));
    set_limit(
        store,
        api_route::PROVIDERS,
        "a",
        "turnTokens",
        Limit::Tokens(100),
    );
    assert!(reserve(2, false));
    assert!(!reserve(3, true));
    set_limit(store, api_route::PROVIDERS, "a", "turnTokens", Limit::Off);
    set_limit(
        store,
        api_route::PROVIDERS,
        "a",
        "dayTokens",
        Limit::Tokens(100),
    );
    assert!(reserve(4, false));
}

/// A stop at the turn limit is one agent's: a new day does not lift it, a
/// higher limit or none does.
#[test]
fn a_turn_stop_lasts_until_the_turn_limit_is_raised() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    set_limit(
        store,
        api_route::PROVIDERS,
        "a",
        "turnTokens",
        Limit::Tokens(500),
    );
    let stop = TurnStop {
        project: "p".into(),
        agent: "w1".into(),
        route: "a".into(),
        limit: 500,
        at: NOW,
    };
    api_route::stop_turn(store, &stop).unwrap();
    let waits = |agent: &str| {
        api_route::turn_stop_of(store, "p", agent, "a")
            .unwrap()
            .is_some()
    };
    let mut relay = || Ok(());
    api_route::refresh_all(store, (NOW + 5 * 86_400) * 1_000, &mut relay).unwrap();
    assert!(waits("w1") && !waits("w2"));
    for raised in [Limit::Tokens(501), Limit::Off] {
        set_limit(store, api_route::PROVIDERS, "a", "turnTokens", raised);
        api_route::refresh_all(store, NOW * 1_000, &mut relay).unwrap();
        assert!(!waits("w1"), "{raised:?}");
        set_limit(
            store,
            api_route::PROVIDERS,
            "a",
            "turnTokens",
            Limit::Tokens(500),
        );
        assert!(!waits("w1"), "a lifted stop does not come back");
        api_route::stop_turn(store, &stop).unwrap();
    }
}

/// One notice a day for a name and one more after a raise: the key says so.
#[test]
fn the_notice_begins_at_80_percent_and_names_whose_limit_it_is() {
    let at = |used, limit| api_route::notice_of("mix", used, limit, NOW);
    let limit = Limit::Tokens(1_000);
    assert!(at(799, limit).is_none());
    assert!(at(u64::MAX, Limit::Off).is_none());
    let first = at(800, limit).unwrap();
    assert_eq!(first.key, at(990, limit).unwrap().key);
    let raised = at(1_700, Limit::Tokens(2_000)).unwrap();
    assert_ne!(first.key, raised.key);
    let (en, zh) = first.text();
    let date =
        wefton_foundation::local_time::day_text(wefton_foundation::local_time::local_day(NOW));
    assert!(en.contains(&date) && zh.contains(&date), "{en} / {zh}");
    for part in [
        "80% of the limit set in wefton",
        "800 of 1000 tokens",
        "route-limits --route mix --day-tokens 2000",
    ] {
        assert!(en.contains(part), "{part}: {en}");
    }
    assert!(zh.contains("wefton 所設上限的 80%"), "{zh}");
}

/// A provider that names cached input once is known to; one that never does in
/// answers large enough to be cached is known not to, over however many turns.
/// The advice names the route whose limit stops the turn.
#[test]
fn whether_a_provider_reports_cached_input_is_learned_over_turns() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    provider(store, "b", "m", Limit::Off);
    route(store, "mix", &[("b", "m"), ("a", "m")]);
    set_limit(
        store,
        api_route::LISTS,
        "mix",
        "turnTokens",
        Limit::Tokens(1_000_000),
    );
    // One answer in a turn of its own.
    let turn = |id: &str, input, cache_read| {
        api_route::reserve(store, &book(id, "mix"), &ask(1, "a", 0, 1), NOW)
            .unwrap()
            .unwrap();
        let used = Used {
            counted: input,
            input,
            cache_read,
            reported: true,
            ..Used::default()
        };
        api_route::settle(store, id, 1, &used).unwrap();
    };
    let known = || api_route::cache_reported(store, "a", "m").unwrap();
    for small in ["1", "2", "3", "4"] {
        turn(small, 300, None);
    }
    assert_eq!(known(), None, "small answers say nothing");
    for large in ["5", "6", "7"] {
        assert_eq!(known(), None);
        turn(large, 30_000, None);
    }
    assert_eq!(known(), Some(false));
    let mix = api_route::load(store, "mix").unwrap().unwrap();
    let (en, _) = api_route::no_cache_of(store, &mix).unwrap().unwrap();
    assert!(en.contains("a/m"), "{en}");
    assert!(
        en.contains("route-limits --route mix --turn-tokens 2000000"),
        "{en}"
    );
    turn("8", 30_000, Some(0));
    turn("9", 30_000, None);
    assert_eq!(known(), Some(true), "seen once, it stays");
}

/// Every request asks for the limits as they stand: lower and higher ones
/// count from the next one on, those of the turn, the route and the provider.
#[test]
fn a_changed_limit_counts_from_the_next_request_of_a_running_turn() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    route(store, "mix", &[("a", "m")]);
    let running = book("t", "mix");
    let next = std::cell::Cell::new(0);
    let take = || {
        next.set(next.get() + 1);
        let ask = Reserve {
            taken: 100 * (next.get() - 1),
            ..ask(next.get(), "a", 99, 100)
        };
        api_route::reserve(store, &running, &ask, NOW)
            .unwrap()
            .map(|got| got.tokens)
    };
    assert_eq!(take(), Ok(100));
    for (name, field, spent) in [
        ("mix", "turn", Spent::Turn(1)),
        ("mix", "day", Spent::RouteDay(1)),
        ("a", "day", Spent::ProviderDay(1)),
    ] {
        let set = |limit| {
            let (turn, day) = if field == "turn" {
                (Some(limit), None)
            } else {
                (None, Some(limit))
            };
            api_route::set_limits(store, name, turn, day)
                .unwrap()
                .unwrap();
        };
        set(Limit::Tokens(1));
        assert_eq!(take(), Err(spent), "{name} {field}");
        set(Limit::Off);
        assert_eq!(take(), Ok(100), "{name} {field}");
    }
}

/// The route of all keys keeps its limits in a row of its own, under either
/// word, and stays the route of all keys.
#[test]
fn limits_of_the_route_of_all_keys_leave_it_whole() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    provider(store, "b", "m", Limit::Off);
    let limits = |name| {
        let route = api_route::load(store, name).unwrap().unwrap();
        assert_eq!(route.entries.len(), 2);
        (route.turn, route.day)
    };
    api_route::set_limits(store, "default", None, Some(Limit::Tokens(1_000))).unwrap();
    api_route::set_limits(store, "all-keys", Some(Limit::Off), None).unwrap();
    assert_eq!(limits("all-keys"), (Limit::Off, Limit::Tokens(1_000)));
    assert_eq!(limits("default"), limits("all-keys"));
    let listed = api_route::all(store).unwrap();
    let every = listed.iter().find(|route| route.name == "all-keys");
    assert_eq!(every.unwrap().day, Limit::Tokens(1_000));
    use_up(store, "all-keys", 1_000);
    assert!(matches!(
        api_route::answer(store, "all-keys", NOW).unwrap(),
        Answer::WaitDay { .. }
    ));
    // Nothing is made for a route that is not there.
    let none = api_route::set_limits(store, "nope", None, Some(Limit::Off)).unwrap();
    assert!(none.is_none());
    assert!(api_route::load(store, "nope").unwrap().is_none());
}

#[test]
fn pending_route_turns_refuse_an_over_limit_project_without_truncation() {
    use wefton_usage::scorecard::MAX_TURN_ROWS;
    let ports = crate::read_state_fakes::FakePorts::working();
    let store = &ports.store;
    let insert = |index: usize, project: &str| {
        store
            .insert(
                api_route::TURNS,
                &InsertRecord {
                    id: format!("book-{index}"),
                    fields: [
                        ("project".into(), string(project)),
                        ("turnId".into(), string("host")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    };
    insert(0, "other");
    for i in 1..=MAX_TURN_ROWS {
        insert(i, "p");
    }
    assert_eq!(
        api_route::unrecorded(store, "p").unwrap().len(),
        MAX_TURN_ROWS
    );
    insert(MAX_TURN_ROWS + 1, "p");
    assert_eq!(
        api_route::unrecorded(store, "p").unwrap_err().code,
        wefton_foundation::core_error::ErrorCode::LimitExceeded
    );
    assert_eq!(
        api_route::unrecorded(store, "other").unwrap()[0].turn_id,
        "host"
    );
    // Recovery must still be able to scan beyond the report's match cap.
    api_route::settle_dead(store, &|_| true, NOW).unwrap();
}

/// A process that ended with a request on its way: whoever starts next books
/// the whole reservation, on the route, the provider and in the turn, once.
#[test]
fn what_a_dead_process_left_open_is_booked_once_and_stays_in_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    route(store, "mix", &[("a", "m")]);
    let turn = book("t", "mix");
    api_route::name_turn(store, &turn, "p", "w1", "original", &["msg".into()], NOW).unwrap();
    api_route::reserve(store, &turn, &ask(1, "a", 10, 100), NOW)
        .unwrap()
        .unwrap();
    api_route::settle(
        store,
        "t",
        1,
        &Used {
            counted: 30,
            requests: 1,
            input: 10,
            output: 20,
            ..Used::default()
        },
    )
    .unwrap();
    api_route::reserve(store, &turn, &ask(2, "a", 10, 100), NOW)
        .unwrap()
        .unwrap();
    let day = |name| {
        let seen = api_route::day_use(store, name, NOW).unwrap();
        (seen.used, seen.estimated)
    };
    api_route::settle_dead(store, &|_| true, NOW).unwrap();
    assert_eq!(day("mix"), (130, 0), "a live process settles its own");
    for _ in 0..2 {
        api_route::settle_dead(store, &|_| false, NOW).unwrap();
        assert_eq!(day("mix"), (130, 100));
        assert_eq!(day("a"), (130, 100));
    }
    // The end that comes after all changes nothing.
    api_route::settle(store, "t", 2, &Used::default()).unwrap();
    assert_eq!(day("mix"), (130, 100));
    let left = api_route::unrecorded(store, "p").unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].messages, ["msg"]);
    let JsonValue::Object(line) = &left[0].used[0] else {
        panic!("{left:?}");
    };
    let count = |name: &str| line[name].clone();
    let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    assert_eq!(count("tokensIn"), number(20));
    assert_eq!(count("tokensOut"), number(110));
    assert_eq!(count("tokensEstimated"), number(100));
    assert_eq!(count("day"), number(local_day(NOW)));
    // A successful retry of the same message cannot clear the first receipt.
    let retry = book("t2", "mix");
    api_route::name_turn(store, &retry, "p", "w1", "retry", &["msg".into()], NOW).unwrap();
    api_route::recorded(store, "p", "w1", "retry").unwrap();
    assert_eq!(api_route::unrecorded(store, "p").unwrap(), left);
    api_route::recorded(store, "p", "w1", "original").unwrap();
    assert!(api_route::unrecorded(store, "p").unwrap().is_empty());
}

/// Requests of several turns at once: every account is the exact sum, and no
/// limit is passed.
#[test]
fn turns_at_once_share_the_accounts_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Tokens(1_000));
    route(store, "mix", &[("a", "m")]);
    let got: u64 = std::thread::scope(|scope| {
        let turns: Vec<_> = (0..4)
            .map(|turn| {
                scope.spawn(move || {
                    let turn = book(&format!("t{turn}"), "mix");
                    let mut got = 0;
                    for attempt in 1..=10 {
                        let ask = ask(attempt, "a", 0, 40);
                        let one = api_route::reserve(store, &turn, &ask, NOW).unwrap();
                        got += one.map_or(0, |one| one.tokens);
                    }
                    got
                })
            })
            .collect();
        turns.into_iter().map(|turn| turn.join().unwrap()).sum()
    });
    assert_eq!(got, 1_000);
    for name in ["a", "mix"] {
        assert_eq!(api_route::day_use(store, name, NOW).unwrap().used, 1_000);
    }
}

/// The project that crosses the line is kept in the transaction that crosses
/// it: a process that ends right after, or with the request still open, leaves
/// a notice that any later round can send.
#[test]
fn who_crossed_the_line_outlives_the_process_that_did() {
    for dies_with_it_open in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let ports = ports(dir.path());
        let store = ports.store();
        provider(store, "a", "m", Limit::Tokens(1_000));
        route(store, "mix", &[("a", "m")]);
        let turn = book("t", "mix");
        api_route::name_turn(store, &turn, "p", "w1", "original", &["msg".into()], NOW).unwrap();
        api_route::reserve(store, &turn, &ask(1, "a", 10, 900), NOW)
            .unwrap()
            .unwrap();
        assert!(api_route::untold(store, NOW).unwrap().is_empty());
        if dies_with_it_open {
            api_route::settle_dead(store, &|_| false, NOW).unwrap();
        } else {
            let used = Used {
                counted: 800,
                input: 800,
                ..Used::default()
            };
            api_route::settle(store, "t", 1, &used).unwrap();
        }
        let due = api_route::untold(store, NOW).unwrap();
        assert_eq!(due.len(), 1, "the named route has no limit of its own");
        assert_eq!(due[0].0.project, "p");
        assert_eq!(due[0].0.agent, "w1");
        assert_eq!(due[0].1.name, "a");
        api_route::told(store, &due[0].1, NOW).unwrap();
        assert!(api_route::untold(store, NOW).unwrap().is_empty());
    }
}

/// One notice for each account, day and limit, from the project that crossed
/// the line. Until it went out it is due again, also while the route waits.
#[test]
fn one_project_tells_of_an_account_until_the_message_went_out() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Tokens(1_000));
    use_up(store, "a", 1_000);
    let teller = |project: &str| Teller {
        project: project.into(),
        agent: "w1".into(),
    };
    let notice = || api_route::notices(store, "a", NOW).unwrap().remove(0);
    let first = notice();
    assert!(api_route::to_tell(store, &first, &teller("p"), NOW).unwrap());
    assert!(!api_route::to_tell(store, &first, &teller("q"), NOW).unwrap());
    // It failed: due again, and only there.
    assert_eq!(
        api_route::untold(store, NOW).unwrap(),
        [(teller("p"), first.clone())]
    );
    api_route::told(store, &first, NOW).unwrap();
    assert!(!api_route::to_tell(store, &first, &teller("p"), NOW).unwrap());
    assert!(api_route::untold(store, NOW).unwrap().is_empty());
    // A raise makes one more line to cross.
    api_route::set_limits(store, "a", None, Some(Limit::Tokens(1_200))).unwrap();
    assert!(api_route::to_tell(store, &notice(), &teller("q"), NOW).unwrap());
}

/// `default` means every model to the runtime holds, so no route bears it.
#[test]
fn the_route_of_all_keys_is_not_called_default() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Off);
    let route = api_route::load(store, "default").unwrap().unwrap();
    assert_eq!(route.name, "all-keys");
    let names = || -> Vec<String> {
        let routes = api_route::all(store).unwrap();
        routes.into_iter().map(|route| route.name).collect()
    };
    assert_eq!(names(), ["a"], "one key is one route");
    provider(store, "b", "m", Limit::Off);
    assert_eq!(names(), ["a", "all-keys", "b"]);
}

/// A count that cannot be read stops a limited route instead of freeing it.
#[test]
fn an_unreadable_count_is_spent() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Tokens(1_000));
    let fields = [("used".to_string(), string("many"))].into();
    let id = format!("a.{}", local_day(NOW));
    store
        .insert("api-usage", &InsertRecord { id, fields })
        .unwrap();
    assert!(matches!(
        api_route::answer(store, "a", NOW).unwrap(),
        Answer::WaitDay { .. }
    ));
    assert_eq!(
        Limit::stored(Some(&JsonValue::Number(JsonNumber::Unsigned(0)))),
        None
    );
}

/// A busy route is asked again at the time its providers name; without one the
/// waits double up to a quarter of an hour. Another ending starts anew.
#[test]
fn a_busy_route_waits_longer_each_time_and_tells_what_needs_a_person_once() {
    use wefton_contracts::turn_contract::RouteBusy;
    use wefton_usage::api_route::{Teller, begin_wait, end_wait, wait_secs};
    let busy = |named, unnamed, others: &str| RouteBusy {
        named,
        unnamed,
        others: others.to_owned(),
        others_zh: others.to_owned(),
    };
    let nameless = busy(None, true, "");
    for (attempt, wanted) in [(1, 30), (2, 60), (3, 120), (5, 480), (6, 900), (99, 900)] {
        assert_eq!(wait_secs(attempt, &nameless), wanted, "attempt {attempt}");
    }
    assert_eq!(wait_secs(1, &busy(Some(7), false, "")), 7);
    assert_eq!(wait_secs(1, &busy(Some(3_600), false, "")), 3_600);
    assert_eq!(wait_secs(1, &busy(Some(3_600), true, "")), 30);
    assert_eq!(
        wait_secs(5, &busy(Some(0), false, "")),
        16,
        "never a circle"
    );

    // The reason of a turn carries it whole, also with colons in the text,
    // in both languages.
    let failed = RouteBusy {
        others_zh: "a/m 失敗，狀態 404：沒有此模型".to_owned(),
        ..busy(Some(9), true, "a/m failed with status 404: no such model")
    };
    assert_eq!(RouteBusy::of_reason(&failed.reason()), Some(failed.clone()));
    assert_eq!(
        RouteBusy::of_reason(&nameless.reason()),
        Some(nameless.clone())
    );
    assert_eq!(RouteBusy::of_reason("api_route_day_limit"), None);
    assert_eq!(RouteBusy::of_reason("api_route_busy:-:1:oops"), None);

    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    let who = Teller {
        project: "p".into(),
        agent: "w".into(),
    };
    let relay = &mut || Ok(());
    let start = 1_800_000_000_000_u64;
    let first = begin_wait(store, &who, "mix", "m1", &nameless, start, relay).unwrap();
    assert_eq!(first.until, start / 1_000 + 30);
    assert_eq!(first.error().details["reason"], string("runtime_rate_held"));
    // The leader hears of a wait once, also when all entries only wait.
    let told_first = first.notices("w");
    assert_eq!(told_first.len(), 1);
    assert!(
        told_first[0].0.contains("route-busy:wait:"),
        "{}",
        told_first[0].0
    );
    assert!(
        told_first[0].1.0.contains("w waits for route mix"),
        "{}",
        told_first[0].1.0
    );
    // Another turn that ends in the same wait does not make it longer.
    let other = Teller {
        agent: "x".into(),
        ..who.clone()
    };
    let same = begin_wait(
        store,
        &other,
        "mix",
        "other",
        &nameless,
        start + 1_000,
        relay,
    )
    .unwrap();
    assert_eq!(same.until, first.until + 1);
    let later = start + 40_000;
    let second = begin_wait(store, &who, "mix", "m1", &failed, later, relay).unwrap();
    assert_eq!(second.since, first.since, "it is one wait");
    let told = second.notices("w");
    assert_eq!(told.len(), 2, "the wait and the failed entry");
    assert_eq!(
        told[0].0, told_first[0].0,
        "the same wait notice, sent once"
    );
    assert!(told[1].1.0.contains("a/m failed with status 404"));
    assert!(
        told[1].1.1.contains("a/m 失敗，狀態 404"),
        "{}",
        told[1].1.1
    );

    // A day later, with no wait in between, the old row is over even though
    // it was never ended: whoever finds it starts a new wait, and the leader
    // hears the new wait — never a day notice for a wait that ended a day ago.
    let day = start + 86_400_000;
    let anew_day = begin_wait(store, &who, "mix", "m1", &failed, day, relay).unwrap();
    assert_eq!(anew_day.since, day / 1_000);
    let told_new = anew_day.notices("w");
    assert_eq!(told_new.len(), 2, "the new wait and the failed entry");
    assert_ne!(told_new[0].0, told_first[0].0, "a new wait notice");
    assert_ne!(told_new[1].0, told[1].0, "a new notice");
    // Within the hour past the hold's end the wait goes on, with its keys.
    let after = day + 3_600_000;
    let more = begin_wait(store, &who, "mix", "m1", &failed, after, relay).unwrap();
    assert_eq!(more.since, anew_day.since, "the wait goes on");
    assert_eq!(more.notices("w")[0].0, told_new[0].0);
    assert_eq!(more.notices("w")[1].0, told_new[1].0);

    // Served again: the next wait is a new one and begins with the first time.
    let end = after + 3_600_000;
    wefton_usage::runtime_holds::load(
        store,
        &wefton_usage::runtime_holds::HoldKey::for_model("pi.pi", Some("mix")).unwrap(),
        end,
        relay,
    )
    .unwrap();
    end_wait(store, &who, "mix", relay).unwrap();
    let anew = begin_wait(store, &who, "mix", "m1", &nameless, end, relay).unwrap();
    assert_eq!(anew.since, end / 1_000);
    assert_eq!(anew.until, end / 1_000 + 30);
}

#[test]
fn a_new_message_starts_its_own_wait_on_a_still_busy_route() {
    use wefton_contracts::turn_contract::RouteBusy;
    use wefton_usage::api_route::{Teller, begin_wait};

    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    let who = Teller {
        project: "p".into(),
        agent: "w".into(),
    };
    let other = Teller {
        agent: "other".into(),
        ..who.clone()
    };
    let relay = &mut || Ok(());
    let busy = RouteBusy {
        named: None,
        unnamed: true,
        others: String::new(),
        others_zh: String::new(),
    };
    let start = 1_800_000_000_000;
    let day = start + 86_400_000;
    let previous = begin_wait(store, &who, "mix", "old", &busy, start, relay).unwrap();
    begin_wait(store, &other, "mix", "other", &busy, day - 1_000, relay).unwrap();
    let next = begin_wait(store, &who, "mix", "new", &busy, day, relay).unwrap();
    let notices = next.notices("w");
    assert_eq!(next.since, day / 1_000);
    assert_eq!(notices.len(), 1, "this message has waited for one turn");
    assert_ne!(notices[0].0, previous.notices("w")[0].0);
    let again = begin_wait(store, &who, "mix", "new", &busy, day + 1_000, relay).unwrap();
    assert_eq!(again.notices("w")[0].0, notices[0].0);
}

#[test]
fn setlive_bounded_route_inventory_keeps_the_same_route_names() {
    let root = tempfile::tempdir().unwrap();
    let state = ports(root.path());
    let store = state.store();
    for name in ["test-a", "test-b"] {
        provider(store, name, "model-fixture", Limit::Off);
    }
    route(
        store,
        "group",
        &[("test-a", "model-fixture"), ("test-b", "model-fixture")],
    );
    assert_eq!(
        api_route::all_bounded(store, 2).unwrap(),
        api_route::all(store).unwrap()
    );
    assert_eq!(
        api_route::all_bounded(store, 1).unwrap_err().code,
        wefton_foundation::core_error::ErrorCode::LimitExceeded,
    );
}

#[test]
fn deleted_route_loses_its_day_hold_without_waiting_for_midnight() {
    let dir = tempfile::tempdir().unwrap();
    let ports = ports(dir.path());
    let store = ports.store();
    provider(store, "a", "m", Limit::Tokens(1000));
    route(store, "mix", &[("a", "m")]);
    use_up(store, "a", 1000);
    let refresh = || api_route::refresh_all(store, NOW * 1000, &mut || Ok(())).unwrap();
    refresh();
    assert!(held(store, NOW).iter().any(|name| name == "mix"));
    store.delete(api_route::LISTS, "mix", None).unwrap();
    refresh();
    refresh();
    assert_eq!(held(store, NOW), ["a"]);
}
