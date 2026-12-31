pub const ENVIRONMENT_RID: u32 = 1000;
pub const LOGIN_RID_BASE: u32 = 2000;
pub const AGENT_RID_BASE: u32 = 100_000;

pub const MASK_LIST_ONLY: u32 = 0x0010_00a1;
pub const MASK_TRAVERSE_ONLY: u32 = 0x0010_00a0;
pub const MASK_READ_EXECUTE: u32 = 0x0012_00a9;
pub const MASK_FULL: u32 = 0x001f_01ff;
pub const MASK_MODIFY: u32 = 0x0013_01bf;
pub const MASK_KEY_ALL: u32 = 0x000f_003f;
pub const LABEL_NO_WRITE_UP: u32 = 0x1;
pub const LABEL_LOW_RID: u32 = 0x1000;

pub const INHERIT_NONE: u8 = 0;
pub const OBJECT_INHERIT: u8 = 0x1;
pub const CONTAINER_INHERIT: u8 = 0x2;
pub const INHERIT_DIR: u8 = OBJECT_INHERIT | CONTAINER_INHERIT;

pub const DEFAULT_REGISTRY_KEYS: [&str; 4] = [
    "Environment",
    "Software\\SimonTatham\\PuTTY",
    "Software\\Martin Prikryl\\WinSCP 2",
    "Software\\OpenSSH\\Agent",
];

const MAX_ID_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstallPrefix([u32; 3]);

impl InstallPrefix {
    pub fn new(parts: [u32; 3]) -> Option<Self> {
        parts.iter().all(|p| *p != 0).then_some(Self(parts))
    }

    pub fn from_random(bytes: [u8; 12]) -> Self {
        let part = |i: usize| {
            let v = u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
            v.max(1)
        };
        Self([part(0), part(4), part(8)])
    }

    pub fn parts(&self) -> [u32; 3] {
        self.0
    }

    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("S-1-5-21-")?;
        let mut parts = [0u32; 3];
        let mut items = rest.split('-');
        for slot in &mut parts {
            *slot = parse_u32(items.next()?)?;
        }
        if items.next().is_some() {
            return None;
        }
        Self::new(parts)
    }

    pub fn text(&self) -> String {
        format!("S-1-5-21-{}-{}-{}", self.0[0], self.0[1], self.0[2])
    }

    pub fn sid_text(&self, rid: u32) -> String {
        format!("{}-{rid}", self.text())
    }

    pub fn sid_bytes(&self, rid: u32) -> Vec<u8> {
        let mut out = vec![1u8, 5, 0, 0, 0, 0, 0, 5];
        for part in [21, self.0[0], self.0[1], self.0[2], rid] {
            out.extend_from_slice(&part.to_le_bytes());
        }
        out
    }

    pub fn rid_of(&self, sid: &[u8]) -> Option<u32> {
        let full = self.sid_bytes(0);
        (sid.len() == full.len() && sid[..full.len() - 4] == full[..full.len() - 4])
            .then(|| u32::from_le_bytes([sid[24], sid[25], sid[26], sid[27]]))
    }

    pub fn rid_of_text(&self, sid: &str) -> Option<u32> {
        let rest = sid.strip_prefix(&self.text())?.strip_prefix('-')?;
        parse_u32(rest)
    }
}

fn parse_u32(text: &str) -> Option<u32> {
    if text.is_empty() || text.len() > 10 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

pub fn sid_bytes_to_text(sid: &[u8]) -> Option<String> {
    let count = usize::from(*sid.get(1)?);
    if sid.first() != Some(&1) || sid.len() != 8 + 4 * count || count > 15 {
        return None;
    }
    let mut auth = 0u64;
    for b in &sid[2..8] {
        auth = (auth << 8) | u64::from(*b);
    }
    let mut out = format!("S-1-{auth}");
    for i in 0..count {
        let at = 8 + 4 * i;
        let part = u32::from_le_bytes([sid[at], sid[at + 1], sid[at + 2], sid[at + 3]]);
        out.push_str(&format!("-{part}"));
    }
    Some(out)
}

pub fn sid_text_to_bytes(text: &str) -> Option<Vec<u8>> {
    let mut items = text.strip_prefix("S-1-")?.split('-');
    let auth: u64 = items.next()?.parse().ok()?;
    if auth >= 1 << 48 {
        return None;
    }
    let subs: Vec<u32> = items.map(parse_u32).collect::<Option<_>>()?;
    if subs.is_empty() || subs.len() > 15 {
        return None;
    }
    let mut out = vec![1u8, u8::try_from(subs.len()).ok()?];
    out.extend_from_slice(&auth.to_be_bytes()[2..]);
    for s in subs {
        out.extend_from_slice(&s.to_le_bytes());
    }
    Some(out)
}

pub fn agent_rid(index: u32) -> Option<u32> {
    AGENT_RID_BASE.checked_add(index)
}

pub fn login_rid(index: u32) -> Option<u32> {
    LOGIN_RID_BASE
        .checked_add(index)
        .filter(|rid| *rid < AGENT_RID_BASE)
}

pub fn valid_folder_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AclTarget {
    File(String),
    RegistryKey(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AclRowKind {
    Allow,
    Deny,
    Label,
    Protect,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RowOwner {
    Install,
    Login(String),
    Agent(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AclRow {
    pub target: AclTarget,
    pub kind: AclRowKind,
    pub rid: Option<u32>,
    pub mask: u32,
    pub inherit: u8,
    pub owner: RowOwner,
}

impl AclRow {
    pub fn kind_name(&self) -> &'static str {
        kind_name(&self.target, self.kind)
    }
}

pub fn kind_name(target: &AclTarget, kind: AclRowKind) -> &'static str {
    match (kind, target) {
        (AclRowKind::Allow, _) => "allow",
        (AclRowKind::Deny, AclTarget::RegistryKey(_)) => "deny-regkey",
        (AclRowKind::Deny, AclTarget::File(_)) => "deny",
        (AclRowKind::Label, _) => "label",
        (AclRowKind::Protect, _) => "protect",
    }
}

pub fn parse_kind_name(text: &str) -> Option<AclRowKind> {
    Some(match text {
        "allow" => AclRowKind::Allow,
        "deny" | "deny-regkey" => AclRowKind::Deny,
        "label" => AclRowKind::Label,
        "protect" => AclRowKind::Protect,
        _ => return None,
    })
}

pub fn control_dir(data: &str) -> String {
    join(data, "control")
}

pub fn spaces_dir(data: &str) -> String {
    join(data, "spaces")
}

pub fn runtimes_dir(data: &str) -> String {
    join(data, "runtimes")
}

pub fn logins_dir(data: &str) -> String {
    join(data, "logins")
}

pub fn space_dir(data: &str, agent: &str) -> String {
    join(&spaces_dir(data), agent)
}

pub fn login_dir(data: &str, runtime: &str) -> String {
    join(&logins_dir(data), runtime)
}

fn join(base: &str, name: &str) -> String {
    format!("{}\\{name}", base.trim_end_matches('\\'))
}
