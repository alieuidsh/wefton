//! One fault, one repair: the command that re-syncs the model catalog.
//!
//! Every naming of the repair for a failed or empty model sync (the
//! `model_sync_failed` platform fault, the setup `models` step's next
//! command, the `dispatch_no_model` refusal) comes from this one function.
//! `wefton maintenance` re-runs the catalog sync and applies it; the repair
//! test breaks the sync and runs this command.

/// The command that repairs a failed model sync.
pub(crate) fn command() -> &'static str {
    "wefton maintenance"
}
