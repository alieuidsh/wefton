pub const INITIALIZE: &str = "initialize";

pub const THREAD_START: &str = "thread/start";

pub const THREAD_RESUME: &str = "thread/resume";

pub const THREAD_COMPACT_START: &str = "thread/compact/start";

pub const THREAD_COMPACTED: &str = "thread/compacted";

pub const THREAD_TOKEN_USAGE: &str = "thread/tokenUsage/updated";

pub const TURN_START: &str = "turn/start";

pub const TURN_STEER: &str = "turn/steer";

pub const TURN_INTERRUPT: &str = "turn/interrupt";

pub const TURN_STARTED: &str = "turn/started";

pub const TURN_COMPLETED: &str = "turn/completed";

pub const TURN_DIFF_UPDATED: &str = "turn/diff/updated";

pub const TURN_PLAN_UPDATED: &str = "turn/plan/updated";

pub const TURN_MODERATION_METADATA: &str = "turn/moderationMetadata";

pub const ITEM_STARTED: &str = "item/started";

pub const ITEM_AUTO_APPROVAL_REVIEW_STARTED: &str = "item/autoApprovalReview/started";

pub const ITEM_AUTO_APPROVAL_REVIEW_COMPLETED: &str = "item/autoApprovalReview/completed";

pub const ITEM_COMPLETED: &str = "item/completed";

pub const ITEM_AGENT_MESSAGE_DELTA: &str = "item/agentMessage/delta";

pub const ITEM_PLAN_DELTA: &str = "item/plan/delta";

pub const ITEM_COMMAND_EXECUTION_OUTPUT_DELTA: &str = "item/commandExecution/outputDelta";

pub const ITEM_COMMAND_EXECUTION_TERMINAL_INTERACTION: &str =
    "item/commandExecution/terminalInteraction";

pub const ITEM_FILE_CHANGE_OUTPUT_DELTA: &str = "item/fileChange/outputDelta";

pub const ITEM_FILE_CHANGE_PATCH_UPDATED: &str = "item/fileChange/patchUpdated";

pub const ITEM_MCP_TOOL_CALL_PROGRESS: &str = "item/mcpToolCall/progress";

pub const ITEM_REASONING_SUMMARY_TEXT_DELTA: &str = "item/reasoning/summaryTextDelta";

pub const ITEM_REASONING_SUMMARY_PART_ADDED: &str = "item/reasoning/summaryPartAdded";

pub const ITEM_REASONING_TEXT_DELTA: &str = "item/reasoning/textDelta";
