use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_foundation::core_error::JsonValue;
use wefton_transports::event_queue::{
    DriverEvent, DriverEventKind, EventQueue, QueueEnd, close_queue, is_queue_closed,
    new_event_queue, next_event, push_event,
};

fn ms_ahead(ms: u64) -> Instant {
    Instant::now() + Duration::from_millis(ms.max(60_000))
}

#[test]
fn t11_event_queue_keeps_buffered_items_after_close() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(push_event(&queue, 1));
    close_queue(&queue);
    assert!(!push_event(&queue, 2));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(1));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Err(QueueEnd::Closed));
    assert!(is_queue_closed(&queue));
}

#[test]
fn t11_event_queue_fifo_for_waiting_consumer() {
    let queue: Arc<EventQueue<&'static str>> = Arc::new(new_event_queue());
    let consumer_queue = Arc::clone(&queue);
    let (entering_tx, entering_rx) = std::sync::mpsc::channel::<()>();
    let (first_tx, first_rx) = std::sync::mpsc::channel();
    let consumer = std::thread::spawn(move || {
        let deadline = ms_ahead(5000);
        entering_tx.send(()).expect("signal consumer entry");
        let first = next_event(&consumer_queue, deadline);
        first_tx.send(first).expect("send first event");
        let second = next_event(&consumer_queue, deadline);
        let end = next_event(&consumer_queue, deadline);
        (first, second, end)
    });
    entering_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("consumer entered next_event");
    assert!(push_event(&queue, "a"));
    let first_seen = first_rx.recv_timeout(Duration::from_secs(60));
    if first_seen.is_err() {
        close_queue(&queue);
    }
    assert_eq!(first_seen, Ok(Ok("a")));
    assert!(push_event(&queue, "b"));
    close_queue(&queue);
    let (first, second, end) = consumer.join().expect("consumer thread");
    assert_eq!(first, Ok("a"));
    assert_eq!(second, Ok("b"));
    assert_eq!(end, Err(QueueEnd::Closed));
}

#[test]
fn t11_event_queue_new_is_open_and_close_idempotent() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(!is_queue_closed(&queue));
    assert!(push_event(&queue, 7));
    close_queue(&queue);
    assert!(is_queue_closed(&queue));
    close_queue(&queue);
    assert!(is_queue_closed(&queue));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(7));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Err(QueueEnd::Closed));
}

#[test]
fn t11_event_queue_deadline_on_open_empty_queue() {
    let queue: EventQueue<u32> = new_event_queue();
    let start = Instant::now();
    let result = next_event(&queue, start + Duration::from_millis(50));
    let elapsed = start.elapsed();
    assert_eq!(result, Err(QueueEnd::DeadlineElapsed));
    assert!(elapsed >= Duration::from_millis(50));
    assert!(!is_queue_closed(&queue));
    assert!(push_event(&queue, 1));
}

#[test]
fn t11_event_queue_close_wakes_blocked_consumer() {
    let queue: Arc<EventQueue<u32>> = Arc::new(new_event_queue());
    let consumer_queue = Arc::clone(&queue);
    let (entering_tx, entering_rx) = std::sync::mpsc::channel::<()>();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let consumer = std::thread::spawn(move || {
        entering_tx.send(()).expect("signal consumer entry");
        let result = next_event(&consumer_queue, Instant::now() + Duration::from_secs(3600));
        result_tx.send(result).expect("send consumer result");
    });
    entering_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("consumer entered next_event");
    std::thread::sleep(Duration::from_millis(100));
    close_queue(&queue);
    let result = result_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("timed out: close did not wake the consumer");
    consumer.join().expect("consumer thread");
    assert_eq!(result, Err(QueueEnd::Closed));
    assert!(is_queue_closed(&queue));
}

#[test]
fn t11_event_queue_concurrent_producers_keep_all_items() {
    let queue: Arc<EventQueue<(u32, u32)>> = Arc::new(new_event_queue());
    let mut producers = Vec::new();
    for producer in 0..4u32 {
        let shared = Arc::clone(&queue);
        producers.push(std::thread::spawn(move || {
            for n in 0..100u32 {
                assert!(push_event(&shared, (producer, n)));
            }
        }));
    }
    for handle in producers {
        handle.join().expect("producer thread");
    }
    close_queue(&queue);
    let mut received = Vec::new();
    loop {
        match next_event(&queue, ms_ahead(5000)) {
            Ok(item) => received.push(item),
            Err(end) => {
                assert_eq!(end, QueueEnd::Closed);
                break;
            }
        }
    }
    assert_eq!(received.len(), 400);
    let mut sorted = received.clone();
    sorted.sort();
    let expected: Vec<(u32, u32)> = (0..4u32)
        .flat_map(|p| (0..100u32).map(move |n| (p, n)))
        .collect();
    assert_eq!(sorted, expected);
    for producer in 0..4u32 {
        let own: Vec<u32> = received
            .iter()
            .filter(|(p, _)| *p == producer)
            .map(|(_, n)| *n)
            .collect();
        assert_eq!(own, (0..100u32).collect::<Vec<u32>>());
    }
}

#[test]
fn t4_event_queue_late_subscriber_gets_earlier_events() {
    let queue: EventQueue<DriverEvent> = new_event_queue();
    let first = DriverEvent {
        kind: DriverEventKind::SessionUpdate,
        turn_id: None,
        data: Some(JsonValue::String("update-1".to_string())),
    };
    let second = DriverEvent {
        kind: DriverEventKind::SessionUpdate,
        turn_id: Some("turn_1".to_string()),
        data: Some(JsonValue::String("update-2".to_string())),
    };
    let third = DriverEvent {
        kind: DriverEventKind::TurnCompleted,
        turn_id: Some("turn_1".to_string()),
        data: Some(JsonValue::String("completed".to_string())),
    };
    assert!(push_event(&queue, first.clone()));
    assert!(push_event(&queue, second.clone()));
    assert!(push_event(&queue, third.clone()));
    assert_event(next_event(&queue, ms_ahead(5000)), &first);
    assert_event(next_event(&queue, ms_ahead(5000)), &second);
    assert_event(next_event(&queue, ms_ahead(5000)), &third);
}

fn assert_event(got: Result<DriverEvent, QueueEnd>, want: &DriverEvent) {
    match got {
        Ok(got) => {
            assert!(got.kind == want.kind, "kind");
            assert!(got.turn_id == want.turn_id, "turn_id");
            assert!(got.data == want.data, "data");
        }
        Err(_) => panic!("expected a driver event"),
    }
}

#[test]
fn edge_new_event_queue_starts_open_and_empty() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(!is_queue_closed(&queue));
    assert_eq!(
        next_event(&queue, Instant::now()),
        Err(QueueEnd::DeadlineElapsed)
    );
    assert!(!is_queue_closed(&queue));
    assert!(push_event(&queue, 1));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(1));
}

#[test]
fn edge_push_event_open_queue_returns_true_and_stores() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(push_event(&queue, 1));
    assert!(push_event(&queue, 2));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(1));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(2));
}

#[test]
fn edge_push_event_empty_string_item_is_kept() {
    let queue: EventQueue<String> = new_event_queue();
    assert!(push_event(&queue, String::new()));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(String::new()));
}

#[test]
fn edge_push_event_empty_list_item_is_kept() {
    let queue: EventQueue<Vec<u32>> = new_event_queue();
    assert!(push_event(&queue, Vec::new()));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(Vec::new()));
}

#[test]
fn edge_push_event_whitespace_item_is_kept() {
    let queue: EventQueue<String> = new_event_queue();
    assert!(push_event(&queue, " \t ".to_string()));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(" \t ".to_string()));
}

#[test]
fn edge_push_event_zero_item_is_kept() {
    let queue: EventQueue<u64> = new_event_queue();
    assert!(push_event(&queue, 0));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(0));
}

#[test]
fn edge_push_event_absent_item_is_kept() {
    let queue: EventQueue<Option<u32>> = new_event_queue();
    assert!(push_event(&queue, None));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(None));
}

#[test]
fn edge_push_event_negative_item_is_kept() {
    let queue: EventQueue<i64> = new_event_queue();
    assert!(push_event(&queue, -1));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(-1));
}

#[test]
fn edge_push_event_non_ascii_item_is_kept() {
    let queue: EventQueue<String> = new_event_queue();
    assert!(push_event(&queue, "こんにちは é".to_string()));
    assert_eq!(
        next_event(&queue, ms_ahead(5000)),
        Ok("こんにちは é".to_string())
    );
}

#[test]
fn edge_push_event_duplicate_items_are_kept_in_order() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(push_event(&queue, 9));
    assert!(push_event(&queue, 9));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(9));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(9));
    close_queue(&queue);
    assert_eq!(next_event(&queue, ms_ahead(5000)), Err(QueueEnd::Closed));
}

#[test]
fn edge_next_event_open_queue_with_item_returns_item() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(push_event(&queue, 3));
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(3));
}

#[test]
fn edge_next_event_closed_queue_with_item_returns_item() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(push_event(&queue, 3));
    close_queue(&queue);
    assert_eq!(next_event(&queue, ms_ahead(5000)), Ok(3));
}

#[test]
fn edge_next_event_closed_empty_queue_returns_closed() {
    let queue: EventQueue<u32> = new_event_queue();
    close_queue(&queue);
    assert_eq!(next_event(&queue, ms_ahead(5000)), Err(QueueEnd::Closed));
}

#[test]
fn edge_next_event_zero_deadline_returns_buffered_item_first() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(push_event(&queue, 4));
    assert_eq!(next_event(&queue, Instant::now()), Ok(4));
    assert_eq!(
        next_event(&queue, Instant::now()),
        Err(QueueEnd::DeadlineElapsed)
    );
    assert!(!is_queue_closed(&queue));
}

#[test]
fn edge_is_queue_closed_reports_false_then_true() {
    let queue: EventQueue<u32> = new_event_queue();
    assert!(!is_queue_closed(&queue));
    close_queue(&queue);
    assert!(is_queue_closed(&queue));
}
