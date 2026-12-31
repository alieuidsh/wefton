//! `mcp` in the command table: the binary pre-dispatches
//! `wefton mcp` to the stdio server, so this entry only lists the command in
//! help and answers registry invocations with its usage.
use super::{GroupEntry, WindowsState};
use crate::n01_commands::shared::io_failure;
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::WeftonError;

const MCP_USAGE: &str = "Usage: wefton mcp [--profile <role>] [--mcp-surface v1|legacy]\nRun MCP over stdin/stdout. Remote use: ssh user@host wefton mcp\nWEFTON_MCP_MAX_CALLS caps tool calls per session / 每個工作階段的呼叫上限由 WEFTON_MCP_MAX_CALLS 控制";

fn mcp(
    _argv: &[String],
    _context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    writeln!(out, "{MCP_USAGE}").map_err(io_failure)?;
    Ok(ExitCode::Success)
}

pub(super) fn entry() -> GroupEntry {
    GroupEntry {
        group: "mcp",
        linux: Some(mcp),
        windows: Some(mcp),
        windows_state: WindowsState::Native,
    }
}
