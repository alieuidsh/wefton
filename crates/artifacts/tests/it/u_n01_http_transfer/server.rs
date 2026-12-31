use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub(super) struct Server {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<usize>>,
    contacts: usize,
}

impl Server {
    pub(super) fn spawn(
        listener: TcpListener,
        start: impl FnOnce(&AtomicBool) + Send + 'static,
        mut handle: impl FnMut(&mut TcpStream, &AtomicBool) + Send + 'static,
    ) -> Self {
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, started) = mpsc::sync_channel(0);
        let worker = thread::spawn(move || {
            ready.send(()).unwrap();
            start(&stopping);
            let mut accepted = 0;
            loop {
                // Only an empty accept queue observed *after* shutdown is final.
                let draining = stopping.load(Ordering::Acquire);
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        accepted += 1;
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(Duration::from_millis(100)))
                            .unwrap();
                        socket
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        handle(&mut socket, &stopping);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        if draining {
                            return accepted;
                        }
                        thread::park_timeout(Duration::from_millis(1));
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => panic!("loopback accept failed: {e}"),
                }
            }
        });
        started.recv().unwrap();
        Self {
            stop,
            worker: Some(worker),
            contacts: 0,
        }
    }

    pub(super) fn finish(&mut self) -> usize {
        if let Some(worker) = self.worker.take() {
            self.stop.store(true, Ordering::Release);
            worker.thread().unpark();
            self.contacts = worker.join().expect("loopback worker panicked");
        }
        self.contacts
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.finish();
    }
}
