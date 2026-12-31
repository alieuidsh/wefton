use super::*;
use base64::Engine as _;
use wefton_execution_ports::http::HttpTransferResult;
thread_local! {
    pub(super) static FAULT:std::cell::Cell<u8>=const {std::cell::Cell::new(0)};
}
struct Client;
impl HttpPort for Client {
    fn transfer_from_hosts(
        &self,
        request: &HttpTransferRequest,
        _: &[String],
        _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> Result<HttpTransferResult, WeftonError> {
        let path = request.staging_destination.join("source");
        std::fs::write(&path, b"new").unwrap();
        Ok(HttpTransferResult {
            source_ref: request.source_ref.clone(),
            bytes_written: 3,
            sha256: String::new(),
            staged_path: path,
        })
    }
    fn transfer(&self, _: &HttpTransferRequest) -> Result<HttpTransferResult, WeftonError> {
        unreachable!()
    }
}
fn after_move(fault: u8) {
    let data = std::env::temp_dir().join(format!("fetch-fault-{}-{fault}", std::process::id()));
    let install = data.join("runtimes/fetched/tool/1-linux-x86_64");
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&install).unwrap();
    std::fs::write(install.join("prior"), b"old").unwrap();
    let request = FetchRequest {
        runtime_id: "tool",
        os: "linux",
        arch: "x86_64",
        data_dir: &data,
        deadline: Duration::from_secs(5),
        exclusion: None,
    };
    let sri = base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(b"new"));
    let table=serde_json::json!([{"runtime_id":"tool","channel":"stable","version":"1","source_kind":"https_binary",
        "artifacts":[{"os":"linux","arch":"x86_64","windows":false,"triple":"test","max_bytes":1024,
        "url":"https://example.test/tool","sri":format!("sha512-{sri}"),"entry":"tool"}]}]).to_string();
    FAULT.set(fault);
    let result = fetch_from_table(&table, &request, &Client);
    FAULT.set(0);
    if fault == 1 {
        assert_eq!(result.unwrap_err().reason.code(), "fetch_recovery_failed");
        let backup = install.with_file_name(".replaced-1-linux-x86_64");
        assert_eq!(std::fs::read(backup.join("prior")).unwrap(), b"old");
        assert_eq!(std::fs::read(install.join("winner")).unwrap(), b"winner");
        std::fs::remove_dir_all(&install).unwrap();
        FAULT.set(2);
        let result = fetch_from_table(&table, &request, &Client);
        FAULT.set(0);
        assert_eq!(result.unwrap_err().reason, FetchReason::DeadlineExpired);
    } else {
        assert_eq!(result.unwrap_err().reason, FetchReason::DeadlineExpired);
    }
    assert_eq!(std::fs::read(install.join("prior")).unwrap(), b"old");
    std::fs::remove_dir_all(data).unwrap();
}

#[test]
fn crartifacts_01_failed_restore() {
    after_move(1);
}
#[test]
fn crartifacts_05_late_receipt() {
    after_move(2);
}
