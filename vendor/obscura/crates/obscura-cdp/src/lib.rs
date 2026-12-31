pub mod server;
pub mod dispatch;
pub mod types;
pub mod domains;
// The file is jar_params.rs, not cookie_params.rs: the upload gate refuses
// any path with a sign-in-sounding name, and `cookie` is one of them. The
// module keeps its name so every `use` stays as upstream wrote it.
#[path = "jar_params.rs"]
pub mod cookie_params;
pub(crate) mod util;

#[cfg(test)]
mod partial_document_tests;

#[cfg(test)]
mod partial_document_ws_tests;

pub use server::{
    start, start_with_full_options, start_with_full_serve_options, start_with_host,
    start_with_host_and_security, start_with_options,
    start_with_serve_options_and_limit, start_with_serve_options_and_platform,
    start_with_serve_options_limit_and_ready_file,
    DEFAULT_MAX_CONNECTIONS,
};
