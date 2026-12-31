use std::collections::BTreeMap;
use wefton_contracts::win_acl_records::{
    AclRow, AclRowKind, AclTarget, InstallPrefix, RowOwner, agent_rid, kind_name, login_rid,
    parse_kind_name,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[cfg(windows)]
#[path = "win_rt_acl_ops.rs"]
pub mod ops;
#[cfg(windows)]
#[path = "win_rt_acl_os.rs"]
#[allow(unsafe_code)]
mod os;

pub const LEDGER_FILE: &str = "acl-ledger";
pub const LEDGER_LOCK_FILE: &str = "acl-ledger.lock";
pub const INSTALL_FILE: &str = "acl-install.json";
const LEDGER_FORMAT: &str = "wefton-acl-ledger/1";
const INSTALL_FORMAT: &str = "wefton-acl-install/1";
pub const MAX_LEDGER_BYTES: usize = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRow {
    pub seq: u64,
    pub target: AclTarget,
    pub volume: u64,
    pub file_id: u128,
    pub kind: AclRowKind,
    pub sid: Option<String>,
    pub mask: u32,
    pub inherit: u8,
    pub owner: RowOwner,
    pub prior: Option<String>,
}

impl LedgerRow {
    pub fn matches(&self, row: &AclRow, prefix: &InstallPrefix) -> bool {
        same_target(&self.target, &row.target)
            && self.kind == row.kind
            && self.sid == row.rid.map(|rid| prefix.sid_text(rid))
            && self.mask == row.mask
            && self.inherit == row.inherit
    }
}

pub fn same_target(a: &AclTarget, b: &AclTarget) -> bool {
    match (a, b) {
        (AclTarget::File(x), AclTarget::File(y))
        | (AclTarget::RegistryKey(x), AclTarget::RegistryKey(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Intent,
    Done,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerView {
    pub prefix: InstallPrefix,
    pub rows: Vec<(LedgerRow, RowState)>,
    pub valid_len: u64,
    pub torn: bool,
}

impl LedgerView {
    pub fn next_seq(&self) -> u64 {
        self.rows.iter().map(|(r, _)| r.seq).max().unwrap_or(0) + 1
    }

    pub fn live(&self) -> impl Iterator<Item = &(LedgerRow, RowState)> {
        self.rows.iter().filter(|(_, s)| *s != RowState::Removed)
    }

    pub fn live_match(&self, row: &AclRow) -> Option<&(LedgerRow, RowState)> {
        self.live().find(|(r, _)| r.matches(row, &self.prefix))
    }
}

pub fn encode_header(prefix: &InstallPrefix) -> String {
    let line = Line::Object(serde_json::Map::from_iter([
        ("format".to_string(), text(LEDGER_FORMAT)),
        ("prefix".to_string(), text(&prefix.text())),
    ]));
    format!("{}\n", line_json(&line))
}

pub fn encode_intent(row: &LedgerRow) -> String {
    let (target, path) = match &row.target {
        AclTarget::File(p) => ("file", p),
        AclTarget::RegistryKey(k) => ("regkey", k),
    };
    let mut map = BTreeMap::from([
        ("op".to_string(), text("intent")),
        ("seq".to_string(), num(row.seq)),
        ("target".to_string(), text(target)),
        ("path".to_string(), text(path)),
        ("volume".to_string(), text(&format!("{:016x}", row.volume))),
        ("fileId".to_string(), text(&format!("{:032x}", row.file_id))),
        ("kind".to_string(), text(kind_name(&row.target, row.kind))),
        ("mask".to_string(), num(u64::from(row.mask))),
        ("inherit".to_string(), num(u64::from(row.inherit))),
        ("owner".to_string(), text(&owner_text(&row.owner))),
    ]);
    if let Some(sid) = &row.sid {
        map.insert("sid".to_string(), text(sid));
    }
    if let Some(prior) = &row.prior {
        map.insert("prior".to_string(), text(prior));
    }
    format!("{}\n", line_json(&Line::Object(map.into_iter().collect())))
}

pub fn encode_mark(seq: u64, state: RowState) -> String {
    let op = match state {
        RowState::Intent => "intent",
        RowState::Done => "done",
        RowState::Removed => "removed",
    };
    let line = Line::Object(serde_json::Map::from_iter([
        ("op".to_string(), text(op)),
        ("seq".to_string(), num(seq)),
    ]));
    format!("{}\n", line_json(&line))
}

pub fn parse_ledger(bytes: &[u8]) -> Result<LedgerView, WeftonError> {
    if bytes.len() > MAX_LEDGER_BYTES {
        return Err(failure(
            ErrorCode::LimitExceeded,
            "acl_ledger_too_large",
            "",
        ));
    }
    let complete = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    let torn = complete < bytes.len();
    let corrupt = |n: usize| {
        failure(
            ErrorCode::IntegrityFailure,
            "acl_ledger_corrupt",
            &format!("line {n}"),
        )
    };
    let body = std::str::from_utf8(&bytes[..complete]).map_err(|_| corrupt(0))?;
    let mut lines = body.lines().enumerate();
    let Some((_, header)) = lines.next() else {
        return Err(corrupt(1));
    };
    let header: serde_json::Value = serde_json::from_str(header).map_err(|_| corrupt(1))?;
    if header.get("format").and_then(|v| v.as_str()) != Some(LEDGER_FORMAT) {
        return Err(corrupt(1));
    }
    let prefix = header
        .get("prefix")
        .and_then(|v| v.as_str())
        .and_then(InstallPrefix::parse)
        .ok_or_else(|| corrupt(1))?;
    let mut rows: Vec<(LedgerRow, RowState)> = Vec::new();
    let mut index: BTreeMap<u64, usize> = BTreeMap::new();
    for (n, line) in lines {
        let n = n + 1;
        if line.len() > MAX_LINE_BYTES {
            return Err(corrupt(n));
        }
        let value: serde_json::Value = serde_json::from_str(line).map_err(|_| corrupt(n))?;
        let seq = value
            .get("seq")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| corrupt(n))?;
        match value.get("op").and_then(|v| v.as_str()) {
            Some("intent") => {
                if index.contains_key(&seq) {
                    return Err(corrupt(n));
                }
                let row = parse_intent(&value, seq, &prefix).ok_or_else(|| corrupt(n))?;
                index.insert(seq, rows.len());
                rows.push((row, RowState::Intent));
            }
            Some("done") => {
                let at = *index.get(&seq).ok_or_else(|| corrupt(n))?;
                if rows[at].1 != RowState::Intent {
                    return Err(corrupt(n));
                }
                rows[at].1 = RowState::Done;
            }
            Some("removed") => {
                let at = *index.get(&seq).ok_or_else(|| corrupt(n))?;
                if rows[at].1 == RowState::Removed {
                    return Err(corrupt(n));
                }
                rows[at].1 = RowState::Removed;
            }
            _ => return Err(corrupt(n)),
        }
    }
    Ok(LedgerView {
        prefix,
        rows,
        valid_len: complete as u64,
        torn,
    })
}

fn parse_intent(value: &serde_json::Value, seq: u64, prefix: &InstallPrefix) -> Option<LedgerRow> {
    let get = |k: &str| value.get(k).and_then(|v| v.as_str());
    let path = get("path")?.to_string();
    let target = match get("target")? {
        "file" => AclTarget::File(path),
        "regkey" => AclTarget::RegistryKey(path),
        _ => return None,
    };
    let kind_text = get("kind")?;
    let kind = parse_kind_name(kind_text)?;
    if kind_name(&target, kind) != kind_text {
        return None;
    }
    let sid = get("sid").map(str::to_string);
    let sid_row = matches!(kind, AclRowKind::Allow | AclRowKind::Deny);
    if sid_row != sid.is_some()
        || sid
            .as_deref()
            .is_some_and(|s| prefix.rid_of_text(s).is_none())
    {
        return None;
    }
    Some(LedgerRow {
        seq,
        target,
        volume: u64::from_str_radix(get("volume")?, 16).ok()?,
        file_id: u128::from_str_radix(get("fileId")?, 16).ok()?,
        kind,
        sid,
        mask: u32::try_from(value.get("mask")?.as_u64()?).ok()?,
        inherit: u8::try_from(value.get("inherit")?.as_u64()?).ok()?,
        owner: parse_owner(get("owner")?)?,
        prior: get("prior").map(str::to_string),
    })
}

pub fn owner_text(owner: &RowOwner) -> String {
    match owner {
        RowOwner::Install => "install".to_string(),
        RowOwner::Login(id) => format!("login:{id}"),
        RowOwner::Agent(id) => format!("agent:{id}"),
    }
}

fn parse_owner(text: &str) -> Option<RowOwner> {
    if text == "install" {
        return Some(RowOwner::Install);
    }
    if let Some(id) = text.strip_prefix("login:") {
        return Some(RowOwner::Login(id.to_string()));
    }
    text.strip_prefix("agent:")
        .map(|id| RowOwner::Agent(id.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRecord {
    pub prefix: InstallPrefix,
    pub agents: BTreeMap<String, u32>,
    pub logins: BTreeMap<String, u32>,
    pub next_agent: u32,
    pub next_login: u32,
}

impl InstallRecord {
    pub fn new(prefix: InstallPrefix) -> Self {
        Self {
            prefix,
            agents: BTreeMap::new(),
            logins: BTreeMap::new(),
            next_agent: 0,
            next_login: 0,
        }
    }

    pub fn agent_rid(&mut self, agent: &str) -> Result<u32, WeftonError> {
        if let Some(rid) = self.agents.get(agent) {
            return Ok(*rid);
        }
        let rid = agent_rid(self.next_agent)
            .ok_or_else(|| failure(ErrorCode::LimitExceeded, "acl_rid_exhausted", agent))?;
        self.next_agent += 1;
        self.agents.insert(agent.to_string(), rid);
        Ok(rid)
    }

    pub fn login_rid(&mut self, runtime: &str) -> Result<u32, WeftonError> {
        if let Some(rid) = self.logins.get(runtime) {
            return Ok(*rid);
        }
        let rid = login_rid(self.next_login)
            .ok_or_else(|| failure(ErrorCode::LimitExceeded, "acl_rid_exhausted", runtime))?;
        self.next_login += 1;
        self.logins.insert(runtime.to_string(), rid);
        Ok(rid)
    }

    pub fn encode(&self) -> String {
        let ids = |m: &BTreeMap<String, u32>| {
            Line::Object(
                m.iter()
                    .map(|(k, v)| (k.clone(), num(u64::from(*v))))
                    .collect(),
            )
        };
        let value = Line::Object(serde_json::Map::from_iter([
            ("format".to_string(), text(INSTALL_FORMAT)),
            ("prefix".to_string(), text(&self.prefix.text())),
            ("agents".to_string(), ids(&self.agents)),
            ("logins".to_string(), ids(&self.logins)),
            ("nextAgent".to_string(), num(u64::from(self.next_agent))),
            ("nextLogin".to_string(), num(u64::from(self.next_login))),
        ]));
        format!("{}\n", line_json(&value))
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, WeftonError> {
        let corrupt = || {
            failure(
                ErrorCode::IntegrityFailure,
                "acl_install_corrupt",
                INSTALL_FILE,
            )
        };
        if bytes.len() > 1024 * 1024 {
            return Err(corrupt());
        }
        let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| corrupt())?;
        if value.get("format").and_then(|v| v.as_str()) != Some(INSTALL_FORMAT) {
            return Err(corrupt());
        }
        let prefix = value
            .get("prefix")
            .and_then(|v| v.as_str())
            .and_then(InstallPrefix::parse)
            .ok_or_else(corrupt)?;
        let ids = |key: &str| -> Option<BTreeMap<String, u32>> {
            value
                .get(key)?
                .as_object()?
                .iter()
                .map(|(k, v)| Some((k.clone(), u32::try_from(v.as_u64()?).ok()?)))
                .collect()
        };
        let counter = |key: &str| -> Option<u32> { u32::try_from(value.get(key)?.as_u64()?).ok() };
        Ok(Self {
            prefix,
            agents: ids("agents").ok_or_else(corrupt)?,
            logins: ids("logins").ok_or_else(corrupt)?,
            next_agent: counter("nextAgent").ok_or_else(corrupt)?,
            next_login: counter("nextLogin").ok_or_else(corrupt)?,
        })
    }
}

type Line = serde_json::Value;

fn text(value: &str) -> Line {
    Line::String(value.to_string())
}

fn num(value: u64) -> Line {
    Line::from(value)
}

fn line_json(value: &Line) -> String {
    value.to_string()
}

pub fn failure(code: ErrorCode, reason: &str, subject: &str) -> WeftonError {
    let (en, zh) = reason_text(reason);
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    if !subject.is_empty() {
        details.insert(
            "subject".to_string(),
            JsonValue::String(subject.to_string()),
        );
    }
    wefton_error(
        code,
        &format!("{en} / {zh}"),
        &details,
        &held_value_registry(),
    )
}

pub fn reason_text(reason: &str) -> (&'static str, &'static str) {
    match reason {
        "acl_ledger_corrupt" => (
            "the access ledger cannot be read; nothing was changed",
            "存取帳本無法讀取；未做任何變更",
        ),
        "acl_ledger_too_large" => (
            "the access ledger is larger than its limit",
            "存取帳本超過大小上限",
        ),
        "acl_ledger_busy" => (
            "another wefton process holds the access ledger; try again",
            "另一個 wefton 程序正在使用存取帳本，請稍後再試",
        ),
        "acl_ledger_io" => ("the access ledger could not be written", "存取帳本無法寫入"),
        "acl_install_missing" => (
            "the sandbox identities are not set up; run: wefton sandbox setup",
            "沙盒身分尚未建立，請執行：wefton sandbox setup",
        ),
        "sandbox_setup_required" => (
            "this data folder is not set up for agent launches; run: wefton sandbox setup",
            "此資料夾尚未設定代理啟動；請執行：wefton sandbox setup",
        ),
        "acl_install_corrupt" => (
            "the sandbox identity record cannot be read",
            "沙盒身分紀錄無法讀取",
        ),
        "acl_rid_exhausted" => (
            "no identity number is left in this range",
            "此範圍已無可用的身分編號",
        ),
        "acl_object_unsafe" => (
            "the folder is a link or reparse point and is refused",
            "此資料夾是連結或重新剖析點，已拒絕",
        ),
        "acl_object_missing" => ("the folder or key does not exist", "資料夾或機碼不存在"),
        "leader_key_unreadable" => (
            "the leader key cannot be read back; nothing was changed",
            "主控端金鑰無法讀回；未做任何變更",
        ),
        "acl_os_call_failed" => ("a Windows security call failed", "Windows 安全性呼叫失敗"),
        "acl_apply_unverified" => (
            "the written access entry did not read back as planned",
            "寫入的存取項目讀回後與計畫不符",
        ),
        "acl_unexpected_ace" => (
            "a wefton access entry with another shape is already there; run: wefton doctor --fix",
            "已存在形狀不同的 wefton 存取項目，請執行：wefton doctor --fix",
        ),
        "acl_plan_refused" => ("the access plan was refused", "存取計畫被拒絕"),
        "data_dir_acl_open" => (
            "the data folder grants a broad group access; remove that entry, then run setup again",
            "資料資料夾授權給廣泛群組；請移除該項目後重新執行設定",
        ),
        "space_acl_drift" => (
            "the ledger and the disk disagree for this path; run: wefton doctor --fix",
            "此路徑的帳本與磁碟不一致，請執行：wefton doctor --fix",
        ),
        "acl_space_unknown" => ("this agent has no sandbox space", "此代理沒有沙盒空間"),
        "acl_object_replaced" => (
            "the folder was replaced since its access entry was recorded; nothing was deleted",
            "資料夾在記錄存取項目後已被替換；未刪除任何東西",
        ),
        "acl_revoke_incomplete" => (
            "wefton access entries are still present after revoke",
            "撤銷後仍有 wefton 存取項目殘留",
        ),
        "acl_orphan_ace" => (
            "a wefton access entry whose ledger row is closed is still on disk; run: wefton doctor --fix",
            "有 wefton 存取項目的帳本紀錄已關閉，但項目仍留在磁碟上，請執行：wefton doctor --fix",
        ),
        "acl_unrecorded_ace" => (
            "an access entry with this install's identity is not in the ledger; doctor never removes it: find out who added it, then remove it by hand",
            "有帶本安裝身分的存取項目不在帳本中；doctor 不會移除它：請先查明是誰加入的，再手動移除",
        ),
        "acl_walk_truncated" => (
            "the scan stopped at its limit; the result is incomplete",
            "掃描達到上限而停止；結果不完整",
        ),
        _ => ("sandbox access operation refused", "沙盒存取操作被拒絕"),
    }
}

pub const REASONS: &[&str] = &[
    "acl_ledger_corrupt",
    "acl_ledger_too_large",
    "acl_ledger_busy",
    "acl_ledger_io",
    "acl_install_missing",
    "sandbox_setup_required",
    "acl_install_corrupt",
    "acl_rid_exhausted",
    "acl_object_unsafe",
    "acl_object_missing",
    "acl_os_call_failed",
    "acl_apply_unverified",
    "acl_unexpected_ace",
    "acl_plan_refused",
    "data_dir_acl_open",
    "space_acl_drift",
    "acl_space_unknown",
    "acl_object_replaced",
    "acl_revoke_incomplete",
    "acl_orphan_ace",
    "acl_unrecorded_ace",
    "acl_walk_truncated",
    "leader_key_unreadable",
];
