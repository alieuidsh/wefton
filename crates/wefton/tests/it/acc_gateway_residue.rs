//! Runtime residue probe for the embedded gateway.
//!
//! Takes a before/after observation of child processes and LISTEN sockets
//! owned by the test process, so a child or listener made through another
//! path is still seen. Used by the launch test and the streaming-stop test.

use std::collections::BTreeSet;
#[cfg(target_os = "linux")]
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub struct ResidueSnapshot {
    pub children: BTreeSet<u32>,
    pub listeners: BTreeSet<(String, u16)>,
}

pub fn snapshot() -> ResidueSnapshot {
    ResidueSnapshot {
        children: child_pids_recursive(),
        listeners: listening_sockets_owned(),
    }
}

pub fn assert_probe_sees_gateway(during: &ResidueSnapshot, port: u16) {
    let ours = ("127.0.0.1".to_string(), port);
    assert!(
        during.listeners.contains(&ours),
        "the snapshot sees the gateway listener on 127.0.0.1:{port}: {:?}",
        during.listeners
    );
}

pub enum Verdict {
    Clean,
    Unstable,
    Leaked(String),
}

pub fn check_no_residue(
    before: &ResidueSnapshot,
    _during: &ResidueSnapshot,
    after: &ResidueSnapshot,
    gateway_port: u16,
) -> Verdict {
    let ours = ("127.0.0.1".to_string(), gateway_port);
    if after.listeners.contains(&ours) {
        return Verdict::Leaked(format!(
            "the gateway listener is released after stop: {:?}",
            after.listeners
        ));
    }
    if after.children != before.children {
        return Verdict::Leaked(format!(
            "child processes changed: before={:?} after={:?}",
            before.children, after.children
        ));
    }
    if after.listeners != before.listeners {
        return Verdict::Leaked(format!(
            "listeners changed: before={:?} after={:?}",
            before.listeners, after.listeners
        ));
    }
    Verdict::Clean
}

pub fn assert_no_residue(
    before: &ResidueSnapshot,
    during: &ResidueSnapshot,
    after: &ResidueSnapshot,
    gateway_port: u16,
) {
    match check_no_residue(before, during, after, gateway_port) {
        Verdict::Clean => {}
        Verdict::Leaked(detail) => panic!("{detail}"),
        Verdict::Unstable => panic!(
            "listener churn never settled (before={:?} during={:?} after={:?})",
            before.listeners, during.listeners, after.listeners
        ),
    }
}

#[cfg(target_os = "linux")]
fn child_pids_recursive() -> BTreeSet<u32> {
    let me = std::process::id();
    let mut parent_of: HashMap<u32, u32> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten().take(1 << 22) {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|t| t.parse::<u32>().ok()) else {
                continue;
            };
            if pid == me {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some(tail) = stat.rsplit_once(')') else {
                continue;
            };
            let Some(ppid) = tail
                .1
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            parent_of.insert(pid, ppid);
        }
    }
    let mut out = BTreeSet::new();
    for &pid in parent_of.keys() {
        let mut cur = pid;
        for _ in 0..64 {
            let Some(&ppid) = parent_of.get(&cur) else {
                break;
            };
            if ppid == me {
                out.insert(pid);
                break;
            }
            if ppid == 0 || ppid == cur {
                break;
            }
            cur = ppid;
        }
    }
    out
}

#[cfg(windows)]
fn child_pids_recursive() -> BTreeSet<u32> {
    let me = std::process::id();
    let mut out = BTreeSet::new();
    let mut stack = vec![me];
    while let Some(ppid) = stack.pop() {
        let children = wefton_process::win_process::child_processes(ppid).expect("child snapshot");
        for (pid, _name) in children {
            if out.insert(pid) {
                stack.push(pid);
            }
        }
    }
    out
}

#[cfg(not(any(target_os = "linux", windows)))]
fn child_pids_recursive() -> BTreeSet<u32> {
    panic!("the residue snapshots support Linux and Windows only");
}

#[cfg(target_os = "linux")]
fn decode_proc_ip(hex: &str) -> String {
    assert!(
        hex.len() == 8 || hex.len() == 32,
        "unexpected address field: {hex}"
    );
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex address"))
        .collect();
    if bytes.len() == 4 {
        return std::net::Ipv4Addr::new(bytes[3], bytes[2], bytes[1], bytes[0]).to_string();
    }
    let mut octets = [0u8; 16];
    for group in 0..4 {
        octets[group * 4] = bytes[group * 4 + 3];
        octets[group * 4 + 1] = bytes[group * 4 + 2];
        octets[group * 4 + 2] = bytes[group * 4 + 1];
        octets[group * 4 + 3] = bytes[group * 4];
    }
    std::net::Ipv6Addr::from(octets).to_string()
}

#[cfg(target_os = "linux")]
fn own_socket_inodes() -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
        for entry in entries.flatten().take(1 << 20) {
            let Ok(target) = std::fs::read_link(entry.path()) else {
                continue;
            };
            let text = target.to_string_lossy().into_owned();
            if let Some(inner) = text
                .strip_prefix("socket:[")
                .and_then(|t| t.strip_suffix(']'))
                && let Ok(inode) = inner.parse::<u64>()
            {
                out.insert(inode);
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn listening_sockets_owned() -> BTreeSet<(String, u16)> {
    let owned = own_socket_inodes();
    let mut out = BTreeSet::new();
    for table in ["/proc/self/net/tcp", "/proc/self/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(table) else {
            continue;
        };
        for line in text.lines().skip(1).take(1 << 20) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 || fields[3] != "0A" {
                continue;
            }
            let Ok(inode) = fields[9].parse::<u64>() else {
                continue;
            };
            if !owned.contains(&inode) {
                continue;
            }
            let Some((ip_hex, port_hex)) = fields[1].split_once(':') else {
                continue;
            };
            let Ok(port) = u16::from_str_radix(port_hex, 16) else {
                continue;
            };
            out.insert((decode_proc_ip(ip_hex), port));
        }
    }
    out
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn listening_sockets_owned() -> BTreeSet<(String, u16)> {
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    const MIB_TCP_STATE_LISTEN: u8 = 2;
    let me = std::process::id();
    let mut out = BTreeSet::new();
    // SAFETY: size probe first, then walk rows inside the caller-owned buffer the API just
    // filled; a table that grows mid-call fails sizing and is retried, never walked short.
    unsafe {
        for _ in 0..4 {
            let mut size = 0u32;
            let sized = GetExtendedTcpTable(
                None,
                &mut size,
                false,
                AF_INET.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if sized != ERROR_INSUFFICIENT_BUFFER.0 || size == 0 {
                break;
            }
            let mut buf = vec![0u8; size as usize];
            if GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast::<std::ffi::c_void>()),
                &mut size,
                false,
                AF_INET.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            ) != NO_ERROR.0
            {
                continue;
            }
            let table = buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
            let rows = std::slice::from_raw_parts(
                (*table).table.as_ptr().cast::<MIB_TCPROW_OWNER_PID>(),
                (*table).dwNumEntries as usize,
            );
            for row in rows.iter().take(1 << 20) {
                if row.dwState as u8 == MIB_TCP_STATE_LISTEN && row.dwOwningPid == me {
                    let ip = std::net::Ipv4Addr::from(u32::from_be(row.dwLocalAddr)).to_string();
                    out.insert((ip, u16::from_be((row.dwLocalPort & 0xFFFF) as u16)));
                }
            }
            break;
        }
        for _ in 0..4 {
            let mut size = 0u32;
            let sized = GetExtendedTcpTable(
                None,
                &mut size,
                false,
                AF_INET6.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if sized != ERROR_INSUFFICIENT_BUFFER.0 || size == 0 {
                break;
            }
            let mut buf = vec![0u8; size as usize];
            if GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast::<std::ffi::c_void>()),
                &mut size,
                false,
                AF_INET6.0 as u32,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            ) != NO_ERROR.0
            {
                continue;
            }
            let table = buf.as_ptr().cast::<MIB_TCP6TABLE_OWNER_PID>();
            let rows = std::slice::from_raw_parts(
                (*table).table.as_ptr().cast::<MIB_TCP6ROW_OWNER_PID>(),
                (*table).dwNumEntries as usize,
            );
            for row in rows.iter().take(1 << 20) {
                if row.dwState as u8 == MIB_TCP_STATE_LISTEN && row.dwOwningPid == me {
                    let ip = std::net::Ipv6Addr::from(row.ucLocalAddr).to_string();
                    out.insert((ip, u16::from_be((row.dwLocalPort & 0xFFFF) as u16)));
                }
            }
            break;
        }
    }
    out
}

#[cfg(not(any(target_os = "linux", windows)))]
fn listening_sockets_owned() -> BTreeSet<(String, u16)> {
    panic!("the residue snapshots support Linux and Windows only");
}

#[test]
fn residue_detects_listener_present_during_and_after() {
    let before = ResidueSnapshot::default();
    let mut during = before.clone();
    during.listeners.insert(("127.0.0.1".into(), 12345));
    let after = during.clone();
    assert!(matches!(
        check_no_residue(&before, &during, &after, 54321),
        Verdict::Leaked(_)
    ));
}
