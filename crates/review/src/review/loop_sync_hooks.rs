use std::sync::Arc;

#[derive(Clone, Default)]
pub struct LoopSyncTestHooks {
    /// Runs in the command, after the verdict and before its loop.
    pub pause_before_loop: Option<Arc<dyn Fn() + Send + Sync>>,

    /// How many more times the loop's step fails.
    pub failures: Arc<std::sync::atomic::AtomicU32>,

    /// Fail after the last part verdict has committed, before aggregation.
    pub fault_after_part_verdict: bool,
}
