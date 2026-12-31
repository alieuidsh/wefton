//! Window-station and desktop DACL decisions of the restricted launch, made from SDDL (pure).
//! Every "already protected / already safe" decision compares ACCESS MASKS, never mere presence:
//! a right is parsed from hex or SDDL aliases, generic rights are mapped with the object type's
//! generic mapping, and an ACE that cannot be parsed fails closed.

use super::restricted::{session_station_in_use, session_station_unsafe, validate_environment_sid};
use wefton_foundation::core_error::{JsonValue, WeftonError};

/// The kind of USER object an ACE applies to (station and desktop rights differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserObject {
    Station,
    Desktop,
}

const DELETE: u32 = 0x0001_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
/// STANDARD_RIGHTS_REQUIRED: delete, read control, write DAC, write owner.
const STANDARD_RIGHTS_REQUIRED: u32 = DELETE | READ_CONTROL | WRITE_DAC | WRITE_OWNER;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;

impl UserObject {
    /// Every right of the object: the specific rights (WINSTA_ALL_ACCESS 0x37F, DESKTOP 0x1FF)
    /// plus STANDARD_RIGHTS_REQUIRED (0xF0000) = what GENERIC_ALL maps to. A deny that is to
    /// close the object to E must cover all of it: 0xF037F for a station, 0xF01FF for a desktop.
    pub(crate) fn full(self) -> u32 {
        match self {
            UserObject::Station => STANDARD_RIGHTS_REQUIRED | 0x37F,
            UserObject::Desktop => STANDARD_RIGHTS_REQUIRED | 0x1FF,
        }
    }

    /// The object's generic mapping (read, write, execute), as Windows maps it for window
    /// stations and desktops.
    fn generic(self) -> [u32; 3] {
        match self {
            // ENUMDESKTOPS | READATTRIBUTES | ENUMERATE | READSCREEN; ACCESSCLIPBOARD |
            // CREATEDESKTOP | WRITEATTRIBUTES; ACCESSGLOBALATOMS | EXITWINDOWS.
            UserObject::Station => [
                READ_CONTROL | 0x0001 | 0x0002 | 0x0100 | 0x0200,
                READ_CONTROL | 0x0004 | 0x0008 | 0x0010,
                READ_CONTROL | 0x0020 | 0x0040,
            ],
            // READOBJECTS | ENUMERATE; CREATEWINDOW | CREATEMENU | HOOKCONTROL | JOURNALRECORD |
            // JOURNALPLAYBACK | WRITEOBJECTS; SWITCHDESKTOP.
            UserObject::Desktop => [
                READ_CONTROL | 0x0001 | 0x0040,
                READ_CONTROL | 0x0002 | 0x0004 | 0x0008 | 0x0010 | 0x0020 | 0x0080,
                READ_CONTROL | 0x0100,
            ],
        }
    }

    /// GENERIC_MAPPING {read, write, execute, all} of the object, for AccessCheck.
    pub(crate) fn generic_mapping(self) -> [u32; 4] {
        let [read, write, execute] = self.generic();
        [read, write, execute, self.full()]
    }

    fn map_generic(self, mask: u32) -> u32 {
        let [read, write, execute] = self.generic();
        let mut mapped = mask & !(GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE | GENERIC_ALL);
        for (bit, rights) in [
            (GENERIC_READ, read),
            (GENERIC_WRITE, write),
            (GENERIC_EXECUTE, execute),
            (GENERIC_ALL, self.full()),
        ] {
            if mask & bit != 0 {
                mapped |= rights;
            }
        }
        mapped
    }
}

/// The access mask of an SDDL rights field for `object`: hex (`0x...`) or two-letter aliases;
/// generic rights mapped. `None` for anything not understood (callers fail closed).
pub(crate) fn ace_mask(rights: &str, object: UserObject) -> Option<u32> {
    if let Some(hex) = rights
        .strip_prefix("0x")
        .or_else(|| rights.strip_prefix("0X"))
    {
        return u32::from_str_radix(hex, 16)
            .ok()
            .map(|mask| object.map_generic(mask));
    }
    if rights.is_empty() || !rights.len().is_multiple_of(2) || !rights.is_ascii() {
        return None;
    }
    let mut mask = 0u32;
    for token in rights.as_bytes().chunks(2) {
        mask |= match token {
            b"GA" => GENERIC_ALL,
            b"GR" => GENERIC_READ,
            b"GW" => GENERIC_WRITE,
            b"GX" => GENERIC_EXECUTE,
            b"RC" => READ_CONTROL,
            b"SD" => DELETE,
            b"WD" => WRITE_DAC,
            b"WO" => WRITE_OWNER,
            b"CC" => 0x0001,
            b"DC" => 0x0002,
            b"LC" => 0x0004,
            b"SW" => 0x0008,
            b"RP" => 0x0010,
            b"WP" => 0x0020,
            b"DT" => 0x0040,
            b"LO" => 0x0080,
            b"CR" => 0x0100,
            _ => return None,
        };
    }
    Some(object.map_generic(mask))
}

/// One parsed ACE of an SDDL `D:` or `S:` section.
struct Ace<'a> {
    kind: &'a str,
    flags: &'a str,
    rights: &'a str,
    object: &'a str,
    inherited_object: &'a str,
    trustee: &'a str,
}

impl Ace<'_> {
    /// Inherit-only ACEs do not apply to the object itself.
    fn effective(&self) -> bool {
        !self.flags.contains("IO")
    }
}

/// ACEs of one section; `Err(text)` names the first ACE that is not six fields.
fn aces(section: &str) -> Result<Vec<Ace<'_>>, &str> {
    let at = section.find('(').unwrap_or(section.len());
    section[at..]
        .split('(')
        .skip(1)
        .map(|text| {
            let Some(body) = text.strip_suffix(')') else {
                return Err(text);
            };
            let fields: Vec<&str> = body.split(';').collect();
            match fields.as_slice() {
                [kind, flags, rights, object, inherited_object, trustee] => Ok(Ace {
                    kind,
                    flags,
                    rights,
                    object,
                    inherited_object,
                    trustee,
                }),
                _ => Err(text),
            }
        })
        .collect()
}

/// The body of one SDDL section (`O:`, `G:`, `D:` or `S:`), empty when absent.
pub(crate) fn sddl_part<'a>(sddl: &'a str, tag: &str) -> &'a str {
    let Some(start) = sddl.find(tag) else {
        return "";
    };
    let rest = &sddl[start + tag.len()..];
    let end = ["O:", "G:", "D:", "S:"]
        .iter()
        .filter_map(|next| rest.find(next))
        .min()
        .unwrap_or(rest.len());
    &rest[..end]
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Whether the `S:` section carries a Low mandatory label with the no-write-up policy.
fn labelled_low(sddl: &str) -> bool {
    aces(sddl_part(sddl, "S:")).is_ok_and(|labels| {
        labels
            .iter()
            .any(|ace| ace.kind == "ML" && ace.trustee == "LW" && ace.rights.contains("NW"))
    })
}

/// What a restricted child needs on the shared station, and all E may have there:
/// READATTRIBUTES 0x2, ACCESSGLOBALATOMS 0x20, EXITWINDOWS 0x40 and READ_CONTROL 0x20000 =
/// 0x20062. Measured per bit (a deny for E on that bit, two launches each, on both hosts):
/// without 0x20, 0x40 or READ_CONTROL the child dies at DLL init (0xc0000142); without 0x2 the
/// test child starts but cannot read its station's name and PowerShell (.NET) dies with
/// 0xe0434352; without ENUMDESKTOPS 0x1 or ENUMERATE 0x100 (each alone and both) the test child
/// and PowerShell start and behave, so those two are not granted. The job's UI limits
/// (GLOBALATOMS, EXITWINDOWS) still confine what the child does with 0x20 and 0x40.
pub(crate) const STATION_AGENT_MASK: u32 = 0x0002_0062;
/// Everything else on a station: a deny for E on these rights is put first, so whatever the
/// rest of the DACL grants (Windows' template grants RESTRICTED and the logon SID 0xF037F, both
/// of which an agent token carries) the agent's effective rights never exceed the mask: the
/// restricting pass of a restricted token meets the deny for E before any allow.
pub(crate) const STATION_AGENT_DENY: u32 = (STANDARD_RIGHTS_REQUIRED | 0x37F) & !STATION_AGENT_MASK;
/// E's (and the owner's) grant written by earlier builds of this row (0x20163, 0x103, and
/// 0x20060 of an intermediate build that only ran on the test hosts): replaced.
const LEGACY_AGENT_MASKS: [u32; 3] = [0x0002_0163, 0x0000_0103, 0x0002_0060];
/// Windows' template for the logon-session station grants ALL (RESTRICTED) APP PACKAGES 0x20327;
/// the kept AppContainer launch grants its package SID 0x103.
const APPCONTAINER_STATION_MASK: u32 = 0x0002_0327;

/// Principals of Windows' own logon-session station template (measured on 26300.10251 and
/// 26200: the station exists before wefton runs): SYSTEM, Administrators, RESTRICTED, THIS logon
/// session's SID (exact match, read from the host token) and the per-session system accounts
/// Window Manager (S-1-5-90-0-n), Font Driver Host (S-1-5-96-0-n) and S-1-5-101-0-n. A
/// different logon session's SID is not a template principal.
fn station_template_principal(trustee: &str, logon: &str) -> bool {
    matches!(trustee, "SY" | "BA" | "RC")
        || same(trustee, logon)
        || ["S-1-5-90-0-", "S-1-5-96-0-", "S-1-5-101-0-"]
            .iter()
            .any(|prefix| trustee.starts_with(prefix))
}

/// The logon-session station as the launch leaves it: `dacl` is the `D:` SDDL to write (equal to
/// the current one when nothing changes), `raise_label` is true when a Low label (left by a build
/// of an earlier version) must go back to the default medium no-write-up label.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StationPlan {
    pub(crate) dacl: String,
    pub(crate) changed: bool,
    pub(crate) raise_label: bool,
    pub(crate) dropped: Vec<String>,
}

fn other_install(trustee: &str, owner: &str, logon: &str, environment: &str) -> bool {
    validate_environment_sid(trustee).is_ok()
        && !same(trustee, environment)
        && !same(trustee, owner)
        && !same(trustee, logon)
}

pub(crate) fn other_installs(
    sddl: &str,
    owner: &str,
    logon: &str,
    environment: &str,
) -> Vec<String> {
    let Ok(entries) = aces(sddl_part(sddl, "D:")) else {
        return Vec::new();
    };
    let mut found: Vec<String> = Vec::new();
    for ace in entries {
        if other_install(ace.trustee, owner, logon, environment)
            && !found.iter().any(|known| same(known, ace.trustee))
        {
            found.push(ace.trustee.to_string());
        }
    }
    found
}

/// Plans the logon-session station from its current SDDL to one shape (wefton's or Windows'
/// template): E's deny of STATION_AGENT_DENY first, other entries kept, E's allow of exactly
/// STATION_AGENT_MASK, and an owner allow of the mask unless the owner or logon session covers it
/// (implicit READ_CONTROL does not count for a restricted token). Older E and owner entries and E
/// denies outside the mask are replaced (inside it they stay). Idempotent. Another install's E:
/// refused while `live` holds it, else a plain allow of a mask wefton itself writes (the agent
/// mask or a legacy one) is dropped as its inert leftover and its deny kept; an allow of any
/// other mask, or a flagged one, still refuses (a SID shaped like E is not proven ours).
/// Refuses `session_station_unsafe` (naming the principal) for a foreign owner, a NULL or empty
/// DACL, an unparsable ACE, an app-package SID above 0x20327, or any other principal's allow.
pub(crate) fn plan_session_station(
    sddl: &str,
    owner: &str,
    logon: &str,
    environment: &str,
    live: &[(String, u32)],
) -> Result<StationPlan, WeftonError> {
    let unsafe_with = |field: &'static str, principal: &str| {
        let mut error = session_station_unsafe(field);
        // SIDs and SDDL aliases only: names the principal that made the station unsafe.
        let principal: String = principal.chars().take(80).collect();
        error
            .details
            .insert("principal".to_string(), JsonValue::String(principal));
        error
    };
    let found_owner = sddl_part(sddl, "O:");
    if !same(found_owner, owner) {
        return Err(unsafe_with("owner", found_owner));
    }
    let dacl = sddl_part(sddl, "D:");
    if dacl.is_empty() || dacl.contains("NO_ACCESS_CONTROL") {
        return Err(session_station_unsafe("dacl"));
    }
    let entries = aces(dacl).map_err(|text| unsafe_with("dacl", text))?;
    let at = dacl.find('(').unwrap_or(dacl.len());
    let deny = format!("(D;;{STATION_AGENT_DENY:#x};;;{environment})");
    let mut kept = String::new();
    let mut owner_mask = 0u32;
    let mut dropped: Vec<String> = Vec::new();
    for ace in &entries {
        let text = format!(
            "({};{};{};{};{};{})",
            ace.kind, ace.flags, ace.rights, ace.object, ace.inherited_object, ace.trustee
        );
        if !matches!(ace.kind, "A" | "D") {
            return Err(unsafe_with("dacl", ace.kind));
        }
        let Some(mask) = ace_mask(ace.rights, UserObject::Station) else {
            return Err(unsafe_with("dacl", ace.trustee));
        };
        let plain =
            ace.flags.is_empty() && ace.object.is_empty() && ace.inherited_object.is_empty();
        if same(ace.trustee, environment) {
            // E's own entries: a plain deny that takes away part of the agent mask is kept (a
            // later build or the operator tightened the station; the pre-launch check refuses if
            // the child could then not start); a deny only of rights the canonical deny already
            // covers (an older build's canonical deny) and every allow are written again below.
            if ace.kind == "D" && plain && mask & STATION_AGENT_MASK != 0 {
                kept.push_str(&text);
            } else if ace.kind == "D" && !plain {
                return Err(unsafe_with("dacl", ace.trustee));
            }
            continue;
        }
        if other_install(ace.trustee, owner, logon, environment) {
            if let Some((_, pid)) = live.iter().find(|(sid, _)| same(sid, ace.trustee)) {
                return Err(session_station_in_use(ace.trustee, *pid));
            }
            if ace.kind == "A" {
                // Only a genuine leftover goes: a plain allow of a mask wefton writes.
                // Anything else shaped like E refuses, exactly as before this repair path.
                let genuine =
                    plain && (mask == STATION_AGENT_MASK || LEGACY_AGENT_MASKS.contains(&mask));
                if !genuine {
                    return Err(unsafe_with("dacl", ace.trustee));
                }
                if !dropped.iter().any(|known| same(known, ace.trustee)) {
                    dropped.push(ace.trustee.to_string());
                }
            } else {
                kept.push_str(&text);
            }
            continue;
        }
        let install_owner = ace.kind == "A"
            && plain
            && same(ace.trustee, owner)
            && (mask == WRITE_OWNER
                || mask == STATION_AGENT_MASK
                || LEGACY_AGENT_MASKS.contains(&mask));
        if install_owner {
            continue;
        }
        kept.push_str(&text);
        if ace.kind == "D" {
            continue;
        }
        let package = ace.trustee.starts_with("S-1-15-2-") || ace.trustee == "AC";
        if !ace.effective() {
            // Inherit-only entries do not apply to the station itself, but still name nobody
            // outside the template.
            let known = package
                || same(ace.trustee, owner)
                || station_template_principal(ace.trustee, logon);
            if !known {
                return Err(unsafe_with("dacl", ace.trustee));
            }
            continue;
        }
        if package {
            if mask & !APPCONTAINER_STATION_MASK != 0 {
                return Err(unsafe_with("dacl", ace.trustee));
            }
        } else if same(ace.trustee, owner) || same(ace.trustee, logon) {
            owner_mask |= mask;
        } else if !station_template_principal(ace.trustee, logon) {
            return Err(unsafe_with("dacl", ace.trustee));
        }
    }
    let mut planned = format!(
        "D:{}{deny}{kept}(A;;{STATION_AGENT_MASK:#x};;;{environment})",
        &dacl[..at]
    );
    if owner_mask & STATION_AGENT_MASK != STATION_AGENT_MASK {
        planned.push_str(&format!("(A;;{STATION_AGENT_MASK:#x};;;{owner})"));
    }
    // Compared by meaning: Windows reads masks back as aliases or hex and SIDs as aliases.
    let changed = normalised(&planned) != normalised(&format!("D:{dacl}"));
    Ok(StationPlan {
        dacl: if changed {
            planned
        } else {
            format!("D:{dacl}")
        },
        changed,
        raise_label: labelled_low(sddl),
        dropped,
    })
}

/// A DACL as (flags, then each ACE as kind, flags, station mask, object, inherited object,
/// trustee), case-folded; `None` when an ACE does not parse.
#[allow(clippy::type_complexity)]
fn normalised(sddl: &str) -> Option<(String, Vec<(String, String, u32, String, String, String)>)> {
    let dacl = sddl_part(sddl, "D:");
    let at = dacl.find('(').unwrap_or(dacl.len());
    let entries = aces(dacl).ok()?;
    let mut out = Vec::with_capacity(entries.len());
    for ace in entries {
        out.push((
            ace.kind.to_ascii_uppercase(),
            ace.flags.to_ascii_uppercase(),
            ace_mask(ace.rights, UserObject::Station)?,
            ace.object.to_ascii_uppercase(),
            ace.inherited_object.to_ascii_uppercase(),
            ace.trustee.to_ascii_uppercase(),
        ));
    }
    Some((dacl[..at].to_ascii_uppercase(), out))
}

/// A tree desktop is as planned only with a protected DACL whose effective allows name nobody
/// but the owner, SYSTEM and the tree's agent A, A holding every desktop right (0xF01FF), and a
/// Low no-write-up label.
pub(crate) fn tree_desktop_as_planned(sddl: &str, owner: &str, agent: &str) -> bool {
    let dacl = sddl_part(sddl, "D:");
    let Ok(entries) = aces(dacl) else {
        return false;
    };
    let protected = dacl[..dacl.find('(').unwrap_or(dacl.len())].contains('P');
    let mut agent_full = false;
    for ace in entries.iter().filter(|ace| ace.effective()) {
        if ace.kind == "D" {
            continue;
        }
        if ace.kind != "A" {
            return false;
        }
        let Some(mask) = ace_mask(ace.rights, UserObject::Desktop) else {
            return false;
        };
        if same(ace.trustee, agent) {
            agent_full |= mask & UserObject::Desktop.full() == UserObject::Desktop.full();
        } else if !(same(ace.trustee, owner) || ace.trustee == "SY") {
            return false;
        }
    }
    protected && agent_full && labelled_low(sddl)
}

/// Whether the FIRST effective ACE of the DACL is a plain deny for `environment` whose mask covers
/// every right of `object` (`UserObject::full`). A narrower deny, an object or callback deny, an
/// inherit-only deny or a deny after any allow is not protection.
pub(crate) fn interactive_denied(sddl: &str, environment: &str, object: UserObject) -> bool {
    let Ok(entries) = aces(sddl_part(sddl, "D:")) else {
        return false;
    };
    entries
        .iter()
        .find(|ace| ace.effective())
        .is_some_and(|ace| {
            ace.kind == "D"
                && same(ace.trustee, environment)
                && ace_mask(ace.rights, object)
                    .is_some_and(|mask| mask & object.full() == object.full())
        })
}

/// The `D:` SDDL with a full deny for `environment` inserted before every other ACE.
pub(crate) fn with_full_deny_first(sddl: &str, environment: &str, object: UserObject) -> String {
    let dacl = sddl_part(sddl, "D:");
    let at = dacl.find('(').unwrap_or(dacl.len());
    format!(
        "D:{}(D;;{:#x};;;{environment}){}",
        &dacl[..at],
        object.full(),
        &dacl[at..]
    )
}

/// Revocation: the `D:` SDDL without any ACE naming `environment` and without the owner's
/// agent-mask grant (added for the restricted token's normal pass) and
/// WRITE_OWNER-only ACE the station grant added; returns the new SDDL and how many were removed.
pub(crate) fn without_install_aces(sddl: &str, environment: &str, owner: &str) -> (String, usize) {
    let dacl = sddl_part(sddl, "D:");
    let at = dacl.find('(').unwrap_or(dacl.len());
    let mut kept = format!("D:{}", &dacl[..at]);
    let mut removed = 0;
    for text in dacl[at..].split('(').skip(1) {
        let fields: Vec<&str> = text.trim_end_matches(')').split(';').collect();
        let names_install = fields.len() == 6 && same(fields[5], environment);
        let owner_write_owner = fields.len() == 6
            && fields[0] == "A"
            && fields[1].is_empty()
            && same(fields[5], owner)
            && matches!(
                ace_mask(fields[2], UserObject::Station),
                Some(mask) if mask == WRITE_OWNER
                    || mask == STATION_AGENT_MASK
                    || LEGACY_AGENT_MASKS.contains(&mask)
            );
        if names_install || owner_write_owner {
            removed += 1;
        } else {
            kept.push('(');
            kept.push_str(text);
        }
    }
    (kept, removed)
}

/// How many ACEs of the DACL name `sid` (leak checks).
pub(crate) fn aces_naming(sddl: &str, sid: &str) -> usize {
    aces(sddl_part(sddl, "D:"))
        .map(|entries| entries.iter().filter(|ace| same(ace.trustee, sid)).count())
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const E: &str = "S-1-5-21-11-22-33-1000";
    const A: &str = "S-1-5-21-11-22-33-100001";
    const OWNER: &str = "S-1-5-21-9-9-9-1001";

    fn reason(error: &WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            other => panic!("reason missing: {other:?}"),
        }
    }

    #[test]
    fn masks_parse_hex_aliases_and_generic_rights_per_object() {
        use UserObject::{Desktop, Station};
        assert_eq!(ace_mask("0xf037f", Station), Some(0xF037F));
        assert_eq!(ace_mask("GA", Station), Some(0xF037F));
        assert_eq!(ace_mask("GA", Desktop), Some(0xF01FF));
        assert_eq!(ace_mask("CCDCCR", Station), Some(0x103));
        assert_eq!(
            ace_mask("CCDCLCSWRPWPDTLOCRSDRCWDWO", Desktop),
            Some(0xF01FF)
        );
        assert_eq!(ace_mask("0x10000000", Desktop), Some(0xF01FF));
        assert_eq!(ace_mask("GR", Station), Some(0x20303));
        assert_eq!(ace_mask("GX", Desktop), Some(0x20100));
        for bad in ["", "C", "ZZ", "0xzz", "GAX", "FA"] {
            assert_eq!(ace_mask(bad, Station), None, "{bad}");
        }
    }

    #[test]
    fn partial_deny_is_not_full_protection() {
        use UserObject::{Desktop, Station};
        for (sddl, object) in [
            (format!("D:(D;;0x1;;;{E})(A;;0xf037f;;;RC)"), Station),
            (format!("D:(D;;CC;;;{E})(A;;GA;;;RC)"), Station),
            (format!("D:(D;;0x37f;;;{E})(A;;GA;;;RC)"), Station),
            (format!("D:(D;;0x100;;;{E})(A;;0xf01ff;;;RC)"), Desktop),
            (format!("D:(D;;CR;;;{E})(A;;GA;;;RC)"), Desktop),
            (format!("D:(D;;0x1ff;;;{E})(A;;GA;;;RC)"), Desktop),
        ] {
            assert!(
                !interactive_denied(&sddl, E, object),
                "partial deny accepted as full protection: {sddl}"
            );
        }
        // A station-sized deny does not cover a desktop's rights either.
        assert!(!interactive_denied(
            &format!("D:(D;;0xf037f;;;{E})"),
            E,
            Desktop
        ));
    }

    #[test]
    fn full_deny_must_be_the_first_effective_plain_deny_for_e() {
        use UserObject::{Desktop, Station};
        assert!(interactive_denied(
            &format!("D:(D;;0xf037f;;;{E})(A;;GA;;;RC)"),
            E,
            Station
        ));
        assert!(interactive_denied(
            &format!("D:(D;;GA;;;{E})(A;;GA;;;RC)"),
            E,
            Desktop
        ));
        assert!(interactive_denied(
            &format!("D:(D;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;{E})"),
            E,
            Desktop
        ));
        // Inherit-only ACEs in front do not count; an allow in front does.
        assert!(interactive_denied(
            &format!("D:(A;OICIIO;GA;;;WD)(D;;0xf01ff;;;{E})"),
            E,
            Desktop
        ));
        for sddl in [
            format!("D:(A;;0x37f;;;SY)(D;;0xf037f;;;{E})"),
            format!("D:(A;;0x1;;;RC)(D;;GA;;;{E})"),
            format!("D:(D;OICIIO;GA;;;{E})(A;;GA;;;RC)"),
            format!("D:(OD;;GA;;;{E})(A;;GA;;;RC)"),
            format!("D:(XD;;GA;;;{E})(A;;GA;;;RC)"),
            "D:(D;;GA;;;S-1-5-21-11-22-33-1001)(A;;GA;;;RC)".to_string(),
            format!("D:(D;;GA;;;{E}"),
            "D:".to_string(),
        ] {
            assert!(!interactive_denied(&sddl, E, Station), "{sddl}");
            assert!(!interactive_denied(&sddl, E, Desktop), "{sddl}");
        }
        let stamped = with_full_deny_first(
            &format!("O:{OWNER}D:P(D;;0x200;;;{E})(A;NP;0xf037f;;;RC)"),
            E,
            Station,
        );
        assert_eq!(
            stamped,
            format!("D:P(D;;0xf037f;;;{E})(D;;0x200;;;{E})(A;NP;0xf037f;;;RC)")
        );
        assert!(interactive_denied(&stamped, E, Station));
        let stamped = with_full_deny_first(&format!("D:(D;;CR;;;{E})"), E, Desktop);
        assert!(interactive_denied(&stamped, E, Desktop));
    }

    const LOGON: &str = "S-1-5-5-0-436851";

    /// Windows' own template for the logon-session station (measured on win11-test2, 26200,
    /// and on the 26300.10251 host), without any wefton entry.
    fn template() -> String {
        format!(
            "O:{OWNER}G:{OWNER}D:(A;NP;LCWP;;;{OWNER})(A;OICIIO;GAGXGWGR;;;{LOGON})(A;NP;0xf037f;;;{LOGON})(A;OICIIO;GAGXGWGR;;;S-1-5-101-0-1)(A;NP;0xf037f;;;S-1-5-101-0-1)(A;NP;0x20363;;;S-1-5-96-0-1)(A;NP;0xf037f;;;S-1-5-90-0-1)(A;OICIIO;GAGXGWGR;;;RC)(A;NP;0xf037f;;;RC)(A;OICIIO;CCDCLCDTLOGX;;;BA)(A;NP;DCLCWPDTCRRC;;;BA)(A;OICIIO;GAGXGWGR;;;SY)(A;NP;0xf037f;;;SY)(A;OICIIO;GXGR;;;S-1-15-2-2)(A;NP;0x20327;;;S-1-15-2-2)(A;OICIIO;GXGR;;;AC)(A;NP;0x20327;;;AC)"
        )
    }

    fn body(sddl: &str) -> &str {
        sddl_part(sddl, "D:")
    }

    #[test]
    fn agent_mask_and_deny_cover_every_station_right_once() {
        assert_eq!(STATION_AGENT_MASK, 0x20062);
        assert_eq!(STATION_AGENT_DENY, 0xD031D);
        assert_eq!(STATION_AGENT_MASK & STATION_AGENT_DENY, 0);
        assert_eq!(
            STATION_AGENT_MASK | STATION_AGENT_DENY,
            UserObject::Station.full()
        );
        // The reviewer's write-class set 0xD021C (WRITE_OWNER, WRITE_DAC, DELETE, READSCREEN,
        // WRITEATTRIBUTES, CREATEDESKTOP, ACCESSCLIPBOARD), bit by bit, is all denied.
        for bit in [0x8_0000u32, 0x4_0000, 0x1_0000, 0x200, 0x10, 0x8, 0x4] {
            assert_eq!(0xD021C & bit, bit);
            assert_eq!(STATION_AGENT_DENY & bit, bit, "{bit:#x}");
        }
        assert_eq!(0xD021Cu32.count_ones(), 7);
    }

    #[test]
    fn station_plan_bounds_the_agent_on_every_starting_state_and_is_idempotent() {
        let plan = |sddl: &str| plan_session_station(sddl, OWNER, LOGON, E, &[]).unwrap();
        let deny = format!("(D;;0xd031d;;;{E})");
        let grant = format!("(A;;0x20062;;;{E})");
        // 1. Windows' template (on a virtualized test machine): deny first, template kept, E's grant appended; the
        // logon SID covers the normal pass, so no owner entry.
        let fresh_template = plan(&template());
        assert!(fresh_template.changed && !fresh_template.raise_label);
        assert!(body(&fresh_template.dacl).starts_with(&deny));
        assert!(fresh_template.dacl.ends_with(&grant));
        assert!(
            fresh_template
                .dacl
                .contains(&format!("(A;NP;0xf037f;;;{LOGON})"))
        );
        // 2. The template as a build of an earlier version left it: 0x20163 grants, owner WO, Low label.
        let older = format!(
            "{}(A;;CCDCWPDTCRRC;;;{E})(A;;CCDCWPDTCRRC;;;{OWNER})(A;;WO;;;{OWNER})S:(ML;;NW;;;LW)",
            template()
        );
        let tightened = plan(&older);
        assert!(tightened.changed && tightened.raise_label);
        assert_eq!(tightened.dacl, fresh_template.dacl);
        // 3. What wefton creates on a fresh station plans to itself.
        let created = format!("O:{OWNER}D:{deny}(A;;0xf037f;;;{OWNER})(A;;GA;;;SY){grant}");
        assert_eq!(
            plan(&created),
            StationPlan {
                dacl: format!("D:{}", body(&created)),
                changed: false,
                raise_label: false,
                dropped: Vec::new(),
            }
        );
        // 4. The fresh station of a build of an earlier version (no deny, 0x20163, Low label).
        let older_fresh = format!(
            "O:{OWNER}D:(A;;0xf037f;;;{OWNER})(A;;0xf037f;;;SY)(A;;CCDCWPDTCRRC;;;{E})S:(ML;;NW;;;LW)"
        );
        let planned = plan(&older_fresh);
        assert!(planned.raise_label);
        assert_eq!(
            planned.dacl,
            format!("D:{deny}(A;;0xf037f;;;{OWNER})(A;;0xf037f;;;SY){grant}")
        );
        // 5. A plain-path station (owner 0x37f, no READ_CONTROL) also gets the owner's grant.
        let plain = plan(&format!("O:{OWNER}G:{OWNER}D:(A;;0x37f;;;{OWNER})"));
        assert_eq!(
            plain.dacl,
            format!("D:{deny}(A;;0x37f;;;{OWNER}){grant}(A;;0x20062;;;{OWNER})")
        );
        // Idempotent: planning any planned DACL again changes nothing.
        for done in [&fresh_template, &tightened, &planned, &plain] {
            let again = plan(&format!("O:{OWNER}{}", done.dacl));
            assert!(!again.changed && !again.raise_label, "{}", done.dacl);
        }
        // An older build's canonical deny (rights outside today's mask only) is replaced.
        let older_deny = plan(&format!(
            "O:{OWNER}D:(D;;0xd021c;;;{E})(A;;0xf037f;;;{OWNER}){grant}"
        ));
        assert_eq!(
            older_deny.dacl,
            format!("D:{deny}(A;;0xf037f;;;{OWNER}){grant}")
        );
        // 6. A station a later build tightened (an extra deny for E) stays tight.
        let later = format!("O:{OWNER}D:{deny}(D;;0x40;;;{E})(A;;0xf037f;;;{OWNER}){grant}");
        let kept = plan(&later);
        assert!(!kept.changed, "{}", kept.dacl);
        assert!(kept.dacl.contains(&format!("(D;;0x40;;;{E})")));
    }

    #[test]
    fn station_plan_refuses_looser_stations_naming_the_principal() {
        for (sddl, field, principal) in [
            (format!("O:BAD:(A;;0x37f;;;{OWNER})"), "owner", "BA"),
            (format!("O:{OWNER}D:NO_ACCESS_CONTROL"), "dacl", ""),
            (format!("O:{OWNER}D:"), "dacl", ""),
            (format!("O:{OWNER}D:(A;;0x2;;;WD)"), "dacl", "WD"),
            (format!("O:{OWNER}D:(A;;GR;;;BU)"), "dacl", "BU"),
            (format!("O:{OWNER}D:(A;;0x2;;;AU)"), "dacl", "AU"),
            (format!("O:{OWNER}D:(A;OICIIO;GA;;;WD)"), "dacl", "WD"),
            (
                format!("O:{OWNER}D:(A;;0x37f;;;S-1-5-21-9-9-9-1002)"),
                "dacl",
                "S-1-5-21-9-9-9-1002",
            ),
            // Another logon session's SID (for example a runas logon of the same user).
            (
                format!("O:{OWNER}D:(A;;0xf037f;;;S-1-5-5-0-999999)"),
                "dacl",
                "S-1-5-5-0-999999",
            ),
            (
                format!("O:{OWNER}D:(A;;0x37f;;;S-1-15-2-1-2)"),
                "dacl",
                "S-1-15-2-1-2",
            ),
            (format!("O:{OWNER}D:(A;;GA;;;AC)"), "dacl", "AC"),
            (format!("O:{OWNER}D:(A;;ZZ;;;{OWNER})"), "dacl", OWNER),
            (format!("O:{OWNER}D:(XA;;0x1;;;{OWNER})"), "dacl", "XA"),
            (format!("O:{OWNER}D:(D;OICIIO;0x1;;;{E})"), "dacl", E),
        ] {
            let error = plan_session_station(&sddl, OWNER, LOGON, E, &[]).unwrap_err();
            assert_eq!(reason(&error), "session_station_unsafe", "{sddl}");
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String(field.to_string())),
                "{sddl}"
            );
            if !principal.is_empty() {
                assert_eq!(
                    error.details.get("principal"),
                    Some(&JsonValue::String(principal.to_string())),
                    "{sddl}"
                );
            }
        }
        // The exact current logon SID is a template principal; the planned DACL keeps it.
        assert!(plan_session_station(&template(), OWNER, LOGON, E, &[]).is_ok());
        let error = plan_session_station(&template(), OWNER, "S-1-5-5-0-1", E, &[]).unwrap_err();
        assert_eq!(
            error.details.get("principal"),
            Some(&JsonValue::String(LOGON.to_string()))
        );
    }

    #[test]
    fn another_install_refuses_while_live_and_its_inert_allow_is_dropped() {
        let other = "S-1-5-21-11-22-34-1000";
        let deny = format!("(D;;0xd031d;;;{E})");
        let grant = format!("(A;;0x20062;;;{E})");
        let leftover = format!(
            "O:{OWNER}D:{deny}(D;;0xd031d;;;{other})(A;;0xf037f;;;{OWNER})(A;;GA;;;SY){grant}(A;;0x20062;;;{other})"
        );
        assert_eq!(
            other_installs(&leftover, OWNER, LOGON, E),
            vec![other.to_string()]
        );
        let planned = plan_session_station(&leftover, OWNER, LOGON, E, &[]).unwrap();
        assert!(planned.changed);
        assert_eq!(planned.dropped, vec![other.to_string()]);
        assert_eq!(
            planned.dacl,
            format!("D:{deny}(D;;0xd031d;;;{other})(A;;0xf037f;;;{OWNER})(A;;GA;;;SY){grant}")
        );
        let again =
            plan_session_station(&format!("O:{OWNER}{}", planned.dacl), OWNER, LOGON, E, &[])
                .unwrap();
        assert!(!again.changed && again.dropped.is_empty(), "{}", again.dacl);
        let live = [(other.to_string(), 4242u32)];
        for sddl in [leftover.clone(), format!("O:{OWNER}{}", planned.dacl)] {
            let error = plan_session_station(&sddl, OWNER, LOGON, E, &live).unwrap_err();
            assert_eq!(reason(&error), "session_station_unsafe", "{sddl}");
            for (key, value) in [
                ("field", "live_install"),
                ("principal", other),
                ("pid", "4242"),
            ] {
                assert_eq!(
                    error.details.get(key),
                    Some(&JsonValue::String(value.to_string())),
                    "{sddl}"
                );
            }
        }
        let owner_shaped = "S-1-5-21-9-9-9-1000";
        assert!(
            other_installs(
                &format!("O:{owner_shaped}D:(A;;0x37f;;;{owner_shaped})"),
                owner_shaped,
                LOGON,
                E
            )
            .is_empty()
        );
        let error = plan_session_station(
            &format!("O:{OWNER}D:(A;;0x37f;;;S-1-5-21-9-9-9-1002)"),
            OWNER,
            LOGON,
            E,
            &[],
        )
        .unwrap_err();
        assert_eq!(
            error.details.get("principal"),
            Some(&JsonValue::String("S-1-5-21-9-9-9-1002".to_string()))
        );
        // A legacy-mask leftover of a dead install is still dropped.
        let legacy = format!("O:{OWNER}D:{deny}(A;;0x20163;;;{other})");
        let planned = plan_session_station(&legacy, OWNER, LOGON, E, &[]).unwrap();
        assert_eq!(planned.dropped, vec![other.to_string()]);
        assert!(
            !planned.dacl.contains(&format!(";;;{other}")),
            "{}",
            planned.dacl
        );
        // A SID shaped like E is not proven ours: an allow of a mask wefton never
        // writes, or a flagged one, still refuses instead of being dropped.
        for rights in ["0xf037f", "0x37f", "GA", "0x20063"] {
            let foreign = format!("O:{OWNER}D:{deny}(A;;{rights};;;{other}){grant}");
            let error = plan_session_station(&foreign, OWNER, LOGON, E, &[]).unwrap_err();
            assert_eq!(reason(&error), "session_station_unsafe", "{foreign}");
            assert_eq!(
                error.details.get("field"),
                Some(&JsonValue::String("dacl".to_string())),
                "{foreign}"
            );
            assert_eq!(
                error.details.get("principal"),
                Some(&JsonValue::String(other.to_string())),
                "{foreign}"
            );
        }
        let flagged = format!("O:{OWNER}D:{deny}(A;OICIIO;0x20062;;;{other}){grant}");
        let error = plan_session_station(&flagged, OWNER, LOGON, E, &[]).unwrap_err();
        assert_eq!(reason(&error), "session_station_unsafe", "{flagged}");
        assert_eq!(
            error.details.get("principal"),
            Some(&JsonValue::String(other.to_string())),
            "{flagged}"
        );
    }

    #[test]
    fn tree_desktop_needs_protected_dacl_full_agent_and_low_label() {
        let good = format!(
            "O:{OWNER}D:P(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;{OWNER})(A;;GA;;;SY)(A;;0xf01ff;;;{A})S:(ML;;NW;;;LW)"
        );
        assert!(tree_desktop_as_planned(&good, OWNER, A));
        for bad in [
            good.replace("D:P", "D:"),
            good.replace(&format!("(A;;0xf01ff;;;{A})"), &format!("(A;;0x1;;;{A})")),
            good.replace(&format!("(A;;0xf01ff;;;{A})"), ""),
            format!("{}(A;;0x1;;;WD)", good.replace("S:(ML;;NW;;;LW)", "")) + "S:(ML;;NW;;;LW)",
            good.replace("S:(ML;;NW;;;LW)", "S:(ML;;NW;;;ME)"),
            good.replace("S:(ML;;NW;;;LW)", ""),
        ] {
            assert!(!tree_desktop_as_planned(&bad, OWNER, A), "{bad}");
        }
    }

    #[test]
    fn revocation_removes_every_install_ace_and_the_owner_write_owner_grant() {
        let stamped = format!(
            "O:{OWNER}D:P(D;;0xf037f;;;{E})(D;;0x200;;;{E})(A;NP;0xf037f;;;RC)(A;;CCDCCR;;;{E})(A;;WO;;;{OWNER})(A;;0x20163;;;{OWNER})(A;NP;LCWP;;;{OWNER})(D;;0xd031d;;;{E})(A;;0x20062;;;{E})(A;;0x20062;;;{OWNER})"
        );
        assert_eq!(aces_naming(&stamped, E), 5);
        let (clean, removed) = without_install_aces(&stamped, E, OWNER);
        assert_eq!(removed, 8);
        assert_eq!(
            clean,
            format!("D:P(A;NP;0xf037f;;;RC)(A;NP;LCWP;;;{OWNER})")
        );
        assert_eq!(aces_naming(&clean, E), 0);
        assert_eq!(without_install_aces(&clean, E, OWNER).1, 0);
    }
}
