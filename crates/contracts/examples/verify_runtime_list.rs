use std::fs::File;
use std::io::{Read, Write};
use std::process::ExitCode;
use wefton_contracts::runtime_list::refresh::verified_payload;
use wefton_contracts::runtime_list::verify::{production_list_keys, public_verification_detail};
use wefton_contracts::runtime_list::{MAX_LIST_BYTES, production_floor};

fn verify() -> Result<(), &'static str> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [flag, path] = &args[..] else {
        return Err(USAGE);
    };
    if flag != "--print-payload" {
        return Err(USAGE);
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_LIST_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| "Cannot read runtime list / 無法讀取執行階段清單")?;
    let floor = production_floor().map_err(|_| "Invalid embedded floor / 內建清單下限無效")?;
    let payload = verified_payload(&floor, &production_list_keys(), &bytes).map_err(|error| {
        public_verification_detail(&error.detail)
            .unwrap_or("Runtime list verification failed / 執行階段清單驗證失敗")
    })?;
    std::io::stdout()
        .lock()
        .write_all(&payload)
        .map_err(|_| "Cannot write payload / 無法寫入清單內容")
}

const USAGE: &str = "Usage / 用法: verify_runtime_list --print-payload <runtime-list.json>";

fn main() -> ExitCode {
    match verify() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
