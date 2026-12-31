#[derive(Debug)]
pub struct EventQueue<T> {
    _items: std::sync::Mutex<std::collections::VecDeque<T>>,
    _closed: std::sync::atomic::AtomicBool,
    _ready: std::sync::Condvar,
}

fn lock_items<T>(
    queue: &EventQueue<T>,
) -> std::sync::MutexGuard<'_, std::collections::VecDeque<T>> {
    queue
        ._items
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn new_event_queue<T>() -> crate::event_queue::EventQueue<T> {
    crate::event_queue::EventQueue {
        _items: std::sync::Mutex::new(std::collections::VecDeque::new()),
        _closed: std::sync::atomic::AtomicBool::new(false),
        _ready: std::sync::Condvar::new(),
    }
}

pub fn push_event<T>(queue: &crate::event_queue::EventQueue<T>, item: T) -> bool {
    let mut items = lock_items(queue);
    if queue._closed.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    items.push_back(item);
    queue._ready.notify_one();
    true
}

pub fn close_queue<T>(queue: &crate::event_queue::EventQueue<T>) {
    let _guard = lock_items(queue);
    queue
        ._closed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    queue._ready.notify_all();
}

pub fn is_queue_closed<T>(queue: &crate::event_queue::EventQueue<T>) -> bool {
    queue._closed.load(std::sync::atomic::Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEnd {
    Closed,
    DeadlineElapsed,
}

pub fn next_event<T>(
    queue: &crate::event_queue::EventQueue<T>,
    deadline: std::time::Instant,
) -> Result<T, crate::event_queue::QueueEnd> {
    let mut items = lock_items(queue);
    loop {
        if let Some(item) = items.pop_front() {
            return Ok(item);
        }
        if queue._closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(crate::event_queue::QueueEnd::Closed);
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(crate::event_queue::QueueEnd::DeadlineElapsed);
        }
        let (guard, _timed_out) = queue
            ._ready
            .wait_timeout(items, remaining)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        items = guard;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverEventKind {
    TurnCompleted,
    TurnFailed,
    SessionUpdate,
    TurnEvent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriverEvent {
    pub kind: crate::event_queue::DriverEventKind,
    pub turn_id: Option<String>,
    pub data: Option<wefton_foundation::core_error::JsonValue>,
}
