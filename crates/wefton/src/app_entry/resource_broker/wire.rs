use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Instant;
use wefton_contracts::stall_zero::ResourceKind;
use wefton_execution_ports::resource_grant::*;

const LIMIT: usize = 4096;

pub(in crate::app_entry) fn label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
}

fn remaining(deadline: Instant) -> io::Result<std::time::Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

pub(in crate::app_entry) fn connect(path: &str) -> io::Result<UnixStream> {
    use rustix::net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
    };
    let fd = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    connect(&fd, &SocketAddrUnix::new(path)?)?;
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false)?;
    Ok(stream)
}

pub(in crate::app_entry) fn write(
    socket: &mut UnixStream,
    frame: &Value,
    deadline: Instant,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(frame).map_err(io::Error::other)?;
    if bytes.len() >= LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    bytes.push(b'\n');
    let mut rest = bytes.as_slice();
    while !rest.is_empty() {
        socket.set_write_timeout(Some(remaining(deadline)?))?;
        match socket.write(rest) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => rest = &rest[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(in crate::app_entry) fn read(socket: &mut UnixStream, deadline: Instant) -> io::Result<Value> {
    let mut bytes = [0; LIMIT];
    let mut used = 0;
    while used < LIMIT {
        socket.set_read_timeout(Some(remaining(deadline)?))?;
        match socket.read(&mut bytes[used..]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                let end = used + count;
                if let Some(line_end) = bytes[used..end].iter().position(|b| *b == b'\n') {
                    if used + line_end + 1 != end {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    return serde_json::from_slice(&bytes[..end - 1]).map_err(io::Error::other);
                }
                used = end;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

pub(in crate::app_entry) fn call(call: &BrokerCallV1) -> Value {
    let ResourceKind::WindowsBuild = call.resource;
    json!({"version":1,"nonce":call.nonce,"resource":"windows-build",
        "operation": if call.operation == BrokerOperation::Require { "require" } else { "consume" },
        "action":call.action})
}

pub(in crate::app_entry) fn decode_call(frame: &Value) -> Option<BrokerCallV1> {
    if frame.as_object()?.len() != 5
        || frame["version"] != 1
        || frame["resource"] != "windows-build"
    {
        return None;
    }
    let nonce = frame["nonce"].as_str().filter(|value| label(value))?;
    let (operation, action) = match (frame["operation"].as_str()?, frame.get("action")?) {
        ("require", Value::Null) => (BrokerOperation::Require, None),
        ("consume", Value::String(value)) if label(value) => {
            (BrokerOperation::Consume, Some(value.clone()))
        }
        _ => return None,
    };
    Some(BrokerCallV1 {
        nonce: nonce.into(),
        operation,
        action,
        resource: ResourceKind::WindowsBuild,
    })
}

fn allowed_reason(reason: &str) -> bool {
    matches!(
        reason,
        "windows_grant_denied" | "windows_grant_unavailable" | "windows_grant_timeout"
    )
}

pub(in crate::app_entry) fn reply(reply: &BrokerReplyV1, call: &BrokerCallV1) -> Value {
    let (decision, value) = match &reply.outcome {
        BrokerOutcomeV1::Available if call.operation == BrokerOperation::Require => {
            ("available", Value::Null)
        }
        BrokerOutcomeV1::Started { job_ref }
            if call.operation == BrokerOperation::Consume && label(job_ref) =>
        {
            ("started", json!(job_ref))
        }
        BrokerOutcomeV1::Refused(refusal) if allowed_reason(&refusal.code) => {
            ("refused", json!(refusal.code))
        }
        _ => ("refused", json!("windows_grant_unavailable")),
    };
    json!({"version":1,"nonce":reply.nonce,"decision":decision,"value":value})
}

pub(in crate::app_entry) fn decode_reply(
    frame: &Value,
    call: &BrokerCallV1,
) -> Option<BrokerReplyV1> {
    let nonce = frame["nonce"].as_str()?;
    if frame.as_object()?.len() != 4 || frame["version"] != 1 || nonce != call.nonce {
        return None;
    }
    let outcome = match (frame["decision"].as_str()?, frame.get("value")?) {
        ("available", Value::Null) if call.operation == BrokerOperation::Require => {
            BrokerOutcomeV1::Available
        }
        ("started", Value::String(value))
            if call.operation == BrokerOperation::Consume && label(value) =>
        {
            BrokerOutcomeV1::Started {
                job_ref: value.clone(),
            }
        }
        ("refused", Value::String(code)) if allowed_reason(code) => {
            BrokerOutcomeV1::Refused(GrantRefusalV1 {
                code: code.clone(),
                authority: "host build grant controller".into(),
                action: "windows_grant_next_action: Ask the host for an authorized build grant. / 請向主機申請授權的 Windows 建置許可。".into(),
            })
        }
        _ => return None,
    };
    Some(BrokerReplyV1 {
        nonce: nonce.into(),
        outcome,
    })
}
