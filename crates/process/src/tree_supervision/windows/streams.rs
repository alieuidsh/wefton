use super::{ChildHandle, Lease, ProcessTreeIdentity, WeftonError};
use std::fs::File;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

struct Pipe {
    _owner: Arc<Lease>,
    pipe: Arc<Mutex<File>>,
}
impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.pipe
            .lock()
            .map_err(|_| std::io::Error::other("process pipe poisoned"))?
            .read(buffer)
    }
}
impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.pipe
            .lock()
            .map_err(|_| std::io::Error::other("process pipe poisoned"))?
            .write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.pipe
            .lock()
            .map_err(|_| std::io::Error::other("process pipe poisoned"))?
            .flush()
    }
}
pub(super) fn handle(
    tree: ProcessTreeIdentity,
    lease: Arc<Lease>,
    pipes: Vec<Arc<Mutex<File>>>,
) -> Result<ChildHandle, WeftonError> {
    let mut pipes = pipes.into_iter();
    let mut pipe = || {
        pipes
            .next()
            .map(|pipe| Pipe {
                _owner: lease.clone(),
                pipe,
            })
            .ok_or_else(|| super::error("process_pipes_unavailable"))
    };
    Ok(ChildHandle {
        tree,
        stdin: Box::new(pipe()?),
        stdout: Box::new(pipe()?),
        stderr: Box::new(pipe()?),
    })
}
