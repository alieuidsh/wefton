use wefton_contracts::runtime_list::protocol::{
    Access, JsonType, ObjectCheck, PathCheck, ProtocolContract,
};

pub const PROTOCOL_ID: &str = "openai.codex.app-server.v2";

pub const AGY_PROTOCOL_ID: &str = "google.agy.print.v1";
pub const MUSE_PROTOCOL_ID: &str = "meta.muse.one-shot.v1";
pub const PI_PROTOCOL_ID: &str = "pi.pi.one-shot.v1";

pub const COPILOT_ACP_PROTOCOL_ID: &str = "github.copilot.acp.v1";

const fn read(file: &'static str, path: &'static [&'static str], ty: JsonType) -> PathCheck {
    PathCheck {
        file,
        path,
        ty,
        access: Access::Read,
        values: &[],
    }
}

const fn write(file: &'static str, path: &'static [&'static str], ty: JsonType) -> PathCheck {
    PathCheck {
        file,
        path,
        ty,
        access: Access::Write,
        values: &[],
    }
}

const fn write_values(
    file: &'static str,
    path: &'static [&'static str],
    values: &'static [&'static str],
) -> PathCheck {
    PathCheck {
        file,
        path,
        ty: JsonType::String,
        access: Access::Write,
        values,
    }
}

const INIT_P: &str = "v1/InitializeParams.json";
const INIT_R: &str = "v1/InitializeResponse.json";
const START_P: &str = "v2/ThreadStartParams.json";
const START_R: &str = "v2/ThreadStartResponse.json";
const RESUME_P: &str = "v2/ThreadResumeParams.json";
const RESUME_R: &str = "v2/ThreadResumeResponse.json";
const TURN_P: &str = "v2/TurnStartParams.json";
const TURN_R: &str = "v2/TurnStartResponse.json";
const INTERRUPT_P: &str = "v2/TurnInterruptParams.json";
const STARTED_N: &str = "v2/TurnStartedNotification.json";
const COMPLETED_N: &str = "v2/TurnCompletedNotification.json";
const ITEM_N: &str = "v2/ItemCompletedNotification.json";
const DELTA_N: &str = "v2/AgentMessageDeltaNotification.json";

const SANDBOXES: &[&str] = &["read-only", "workspace-write", "danger-full-access"];
const APPROVALS: &[&str] = &["untrusted", "on-request", "never"];

const PATHS: &[PathCheck] = &[
    write(INIT_P, &["clientInfo", "name"], JsonType::String),
    write(INIT_P, &["clientInfo", "version"], JsonType::String),
    read(INIT_R, &["codexHome"], JsonType::String),
    read(INIT_R, &["platformFamily"], JsonType::String),
    read(INIT_R, &["platformOs"], JsonType::String),
    read(INIT_R, &["userAgent"], JsonType::String),
    write(START_P, &["cwd"], JsonType::String),
    write_values(START_P, &["sandbox"], SANDBOXES),
    write_values(START_P, &["approvalPolicy"], APPROVALS),
    write(START_P, &["model"], JsonType::String),
    write(START_P, &["config"], JsonType::Object),
    write(
        START_P,
        &["config", "model_reasoning_effort"],
        JsonType::String,
    ),
    write(START_P, &["ephemeral"], JsonType::Boolean),
    write(START_P, &["developerInstructions"], JsonType::String),
    read(START_R, &["thread", "id"], JsonType::String),
    write(RESUME_P, &["threadId"], JsonType::String),
    write(RESUME_P, &["cwd"], JsonType::String),
    write_values(RESUME_P, &["sandbox"], SANDBOXES),
    write_values(RESUME_P, &["approvalPolicy"], APPROVALS),
    write(RESUME_P, &["model"], JsonType::String),
    write(
        RESUME_P,
        &["config", "model_reasoning_effort"],
        JsonType::String,
    ),
    read(RESUME_R, &["thread", "id"], JsonType::String),
    write(TURN_P, &["threadId"], JsonType::String),
    write(TURN_P, &["input"], JsonType::Array),
    write_values(TURN_P, &["input", "[]", "type"], &["text"]),
    write(TURN_P, &["input", "[]", "text"], JsonType::String),
    read(TURN_R, &["turn", "id"], JsonType::String),
    write(INTERRUPT_P, &["threadId"], JsonType::String),
    write(INTERRUPT_P, &["turnId"], JsonType::String),
    read(STARTED_N, &["threadId"], JsonType::String),
    read(STARTED_N, &["turn", "id"], JsonType::String),
    read(STARTED_N, &["turn", "status"], JsonType::String),
    read(STARTED_N, &["turn", "items"], JsonType::Array),
    read(COMPLETED_N, &["threadId"], JsonType::String),
    read(COMPLETED_N, &["turn", "id"], JsonType::String),
    read(COMPLETED_N, &["turn", "status"], JsonType::String),
    read(COMPLETED_N, &["turn", "items"], JsonType::Array),
    read(
        COMPLETED_N,
        &["turn", "items", "[]", "type"],
        JsonType::String,
    ),
    read(
        COMPLETED_N,
        &["turn", "items", "[]", "id"],
        JsonType::String,
    ),
    read(
        COMPLETED_N,
        &["turn", "items", "[]", "text"],
        JsonType::String,
    ),
    read(COMPLETED_N, &["turn", "error", "message"], JsonType::String),
    read(
        COMPLETED_N,
        &["turn", "error", "codexErrorInfo"],
        JsonType::Any,
    ),
    read(ITEM_N, &["threadId"], JsonType::String),
    read(ITEM_N, &["turnId"], JsonType::String),
    read(ITEM_N, &["item", "type"], JsonType::String),
    read(ITEM_N, &["item", "id"], JsonType::String),
    read(ITEM_N, &["item", "text"], JsonType::String),
    read(DELTA_N, &["threadId"], JsonType::String),
    read(DELTA_N, &["turnId"], JsonType::String),
    read(DELTA_N, &["itemId"], JsonType::String),
    read(DELTA_N, &["delta"], JsonType::String),
];

const OBJECTS: &[ObjectCheck] = &[
    ObjectCheck {
        file: INIT_P,
        path: &[],
        discriminator: None,
        always_written: &["clientInfo"],
    },
    ObjectCheck {
        file: INIT_P,
        path: &["clientInfo"],
        discriminator: None,
        always_written: &["name", "version"],
    },
    ObjectCheck {
        file: START_P,
        path: &[],
        discriminator: None,
        always_written: &["cwd", "sandbox", "approvalPolicy", "ephemeral"],
    },
    ObjectCheck {
        file: RESUME_P,
        path: &[],
        discriminator: None,
        always_written: &["threadId", "cwd", "sandbox", "approvalPolicy"],
    },
    ObjectCheck {
        file: TURN_P,
        path: &[],
        discriminator: None,
        always_written: &["threadId", "input"],
    },
    ObjectCheck {
        file: TURN_P,
        path: &["input", "[]"],
        discriminator: Some(("type", "text")),
        always_written: &["type", "text"],
    },
    ObjectCheck {
        file: INTERRUPT_P,
        path: &[],
        discriminator: None,
        always_written: &["threadId", "turnId"],
    },
];

pub const CODEX_CONTRACT: ProtocolContract = ProtocolContract {
    protocol_id: PROTOCOL_ID,
    paths: PATHS,
    objects: OBJECTS,
};

pub const AGY_CONTRACT: ProtocolContract = ProtocolContract {
    protocol_id: AGY_PROTOCOL_ID,
    paths: &[],
    objects: &[],
};

pub const MUSE_CONTRACT: ProtocolContract = ProtocolContract {
    protocol_id: MUSE_PROTOCOL_ID,
    paths: &[],
    objects: &[],
};

// pi speaks its own JSON event stream on stdout (`pi -p --mode json`);
// there are no dumped schema files to pin paths against, as with the
// Muse one-shot contract above. Admission still requires a signed row
// at or above the block's version floor.
pub const PI_CONTRACT: ProtocolContract = ProtocolContract {
    protocol_id: PI_PROTOCOL_ID,
    paths: &[],
    objects: &[],
};

// Copilot speaks ACP (protocolVersion 1, JSON-RPC) via `copilot --acp`;
// there are no dumped schema files to pin paths against, as with the
// Muse one-shot contract above. Admission still requires a signed row
// at or above the block's version floor.
pub const COPILOT_ACP_CONTRACT: ProtocolContract = ProtocolContract {
    protocol_id: COPILOT_ACP_PROTOCOL_ID,
    paths: &[],
    objects: &[],
};

// Grok runs through ACP (`grok agent stdio`), without a schema dump either.
pub const GROK_ACP_PROTOCOL_ID: &str = "xai.grok.acp.v1";
pub const GROK_ACP_CONTRACT: ProtocolContract = ProtocolContract {
    protocol_id: GROK_ACP_PROTOCOL_ID,
    paths: &[],
    objects: &[],
};
pub fn protocol_contract_for(protocol_id: &str) -> Option<&'static ProtocolContract> {
    if protocol_id == GROK_ACP_PROTOCOL_ID {
        Some(&GROK_ACP_CONTRACT)
    } else if protocol_id == PROTOCOL_ID {
        Some(&CODEX_CONTRACT)
    } else if protocol_id == AGY_PROTOCOL_ID {
        Some(&AGY_CONTRACT)
    } else if protocol_id == MUSE_PROTOCOL_ID {
        Some(&MUSE_CONTRACT)
    } else if protocol_id == PI_PROTOCOL_ID {
        Some(&PI_CONTRACT)
    } else if protocol_id == COPILOT_ACP_PROTOCOL_ID {
        Some(&COPILOT_ACP_CONTRACT)
    } else {
        None
    }
}

#[cfg(test)]
#[path = "codex_contract_tests.rs"]
mod tests;
