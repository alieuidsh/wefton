use crate::process::ChildHandle;
use std::io::{self, Read, Write};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Tracked<T> {
    inner: Option<T>,
    remaining: Arc<AtomicUsize>,
}
impl<T> Drop for Tracked<T> {
    fn drop(&mut self) {
        drop(self.inner.take());
        self.remaining.fetch_sub(1, Ordering::Release);
    }
}
impl<T: Read> Read for Tracked<T> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.inner.as_mut().expect("stream present").read(buffer)
    }
}
impl<T: Write> Write for Tracked<T> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.inner.as_mut().expect("stream present").write(buffer)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.as_mut().expect("stream present").flush()
    }
}
pub fn track(child: ChildHandle) -> (ChildHandle, Arc<AtomicUsize>) {
    let remaining = Arc::new(AtomicUsize::new(3));
    let child = ChildHandle {
        tree: child.tree,
        stdin: Box::new(Tracked {
            inner: Some(child.stdin),
            remaining: remaining.clone(),
        }),
        stdout: Box::new(Tracked {
            inner: Some(child.stdout),
            remaining: remaining.clone(),
        }),
        stderr: Box::new(Tracked {
            inner: Some(child.stderr),
            remaining: remaining.clone(),
        }),
    };
    (child, remaining)
}
