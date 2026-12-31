//! Disk usage walker shared by every system.
//!
//! The implementation lives in `wefton-process` next to the scope sampler
//! (the process crate cannot depend on this one), and is re-exported here so
//! launch and measurement code on every system shares one walker.

pub use wefton_process::space_disk::*;
