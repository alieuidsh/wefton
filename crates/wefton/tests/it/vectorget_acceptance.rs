//! ACCEPTANCE: The optional parts of search by meaning, through
//! the installed commands, with a stand-in download server and stand-in
//! files (debug builds read `WEFTON_PARTS_CATALOG`; loopback only).

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const MODEL_DIR: &str = "models/embeddinggemma-2-q8/daa72c51";
const ORT: &str = "runtimes/onnxruntime/1.32.0/lib/libonnxruntime.so";

/// What the stand-in server does with the next requests for one path.
#[derive(Clone, Copy)]
enum Fault {
    None,
    /// Same length, other bytes.
    Wrong,
    /// Sends this many bytes and closes.
    Cut(usize),
}

struct Server {
    address: String,
    /// `path` or `path Range: bytes=N-`, in order.
    requests: Arc<Mutex<Vec<String>>>,
    fault: Arc<Mutex<(String, Fault)>>,
}

impl Server {
    fn start(files: Vec<(&'static str, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let fault = Arc::new(Mutex::new((String::new(), Fault::None)));
        let (seen, faults) = (requests.clone(), fault.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut request = [0_u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
                let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
                let from: usize = request
                    .lines()
                    .find_map(|line| line.strip_prefix("range: bytes="))
                    .and_then(|range| range.trim_end_matches('-').trim().parse().ok())
                    .unwrap_or(0);
                seen.lock().unwrap().push(if from > 0 {
                    format!("{path} from {from}")
                } else {
                    path.clone()
                });
                // `/moved/x` sends the request on to `/x`, as a publisher's CDN does.
                if let Some(rest) = path.strip_prefix("/moved") {
                    let own = stream.local_addr().unwrap();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 302 Found\r\nLocation: http://{own}{rest}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    continue;
                }
                let Some((_, body)) = files.iter().find(|(name, _)| *name == path) else {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                };
                let fault = {
                    let fault = faults.lock().unwrap();
                    if fault.0 == path {
                        fault.1
                    } else {
                        Fault::None
                    }
                };
                let mut rest = body[from.min(body.len())..].to_vec();
                if matches!(fault, Fault::Wrong) {
                    rest.iter_mut().for_each(|byte| *byte ^= 1);
                }
                let status = if from > 0 {
                    format!(
                        "206 Partial Content\r\nContent-Range: bytes {from}-{}/{}",
                        body.len() - 1,
                        body.len()
                    )
                } else {
                    "200 OK".to_owned()
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    rest.len()
                );
                if let Fault::Cut(at) = fault {
                    rest.truncate(at);
                }
                let _ = stream.write_all(&rest);
            }
        });
        Self {
            address,
            requests,
            fault,
        }
    }

    fn fail(&self, path: &str, fault: Fault) {
        *self.fault.lock().unwrap() = (path.to_owned(), fault);
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

fn runtime_archive() -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let body = b"stand-in library";
    let mut header = tar::Header::new_gnu();
    header.set_size(body.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(
        &mut header,
        "onnxruntime-x/lib/libonnxruntime.so.1.32.0",
        &body[..],
    )
    .unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("/ort.tgz", runtime_archive()),
        ("/tokenizer.json", vec![b't'; 3000]),
        (
            "/model.onnx_data",
            (0..200_000_u32).map(|n| n as u8).collect(),
        ),
        ("/model.onnx", vec![b'm'; 700]),
        ("/vision.onnx", vec![b'v'; 900]),
        ("/audio.onnx", vec![b'a'; 900]),
    ]
}

struct Rig {
    home: tempfile::TempDir,
    data: PathBuf,
    catalog: PathBuf,
}

impl Rig {
    fn new(address: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let docs = home.path().join("docs");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("note.md"), "# Harbor\ncobalt lantern\n").unwrap();
        let entry = |name: &str, body: &[u8], dest: String| {
            serde_json::json!({
                "url": format!("http://{address}/moved{name}"),
                "bytes": body.len(),
                "sha256": Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect::<String>(),
                "redirect": "127.0.0.1",
                "dest": dest,
            })
        };
        let files = files();
        let mut archive = entry(
            files[0].0,
            &files[0].1,
            "runtimes/onnxruntime/1.32.0/lib".into(),
        );
        archive["members"] = serde_json::json!([
            {"from": "lib/libonnxruntime.so.1.32.0", "to": "libonnxruntime.so",
             "bytes": b"stand-in library".len(),
             "sha256": Sha256::digest(b"stand-in library").iter().map(|b| format!("{b:02x}")).collect::<String>()}
        ]);
        let catalog = home.path().join("parts.json");
        std::fs::write(
            &catalog,
            serde_json::json!({"parts": [
                {"key": "onnxruntime", "name": "Stand-in runtime", "files": [archive]},
                {"key": "text-model", "name": "Stand-in model", "files": [
                    entry(files[1].0, &files[1].1, format!("{MODEL_DIR}/tokenizer.json")),
                    entry(files[2].0, &files[2].1, format!("{MODEL_DIR}/onnx/model_quantized.onnx_data")),
                    entry(files[3].0, &files[3].1, format!("{MODEL_DIR}/onnx/model_quantized.onnx")),
                ]},
                {"key": "vision-model", "name": "Stand-in pictures", "files": [
                    entry(files[4].0, &files[4].1, format!("{MODEL_DIR}/onnx/vision_encoder_quantized.onnx")),
                ]},
                {"key": "audio-model", "name": "Stand-in sound", "files": [
                    entry(files[5].0, &files[5].1, format!("{MODEL_DIR}/onnx/audio_encoder_quantized.onnx")),
                ]},
            ]})
            .to_string(),
        )
        .unwrap();
        let rig = Self {
            home,
            data,
            catalog,
        };
        let root = rig.home.path().join("docs");
        rig.ok(&[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "kb",
            "--scope",
            "global",
        ]);
        rig
    }

    fn output(&self, args: &[&str]) -> std::process::Output {
        crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", self.home.path())
            .env("WEFTON_DATA_DIR", &self.data)
            .env("WEFTON_PARTS_CATALOG", &self.catalog)
            .current_dir(self.home.path())
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.output(args);
        assert!(
            output.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        serde_json::from_str(self.ok(args).lines().last().unwrap()).unwrap()
    }

    fn placed(&self, rel: &str) -> bool {
        self.data.join(rel).is_file()
    }
}

fn notes(answer: &serde_json::Value) -> String {
    answer["parts"].to_string()
}

#[test]
fn index_replays_slow_trial_notice_after_interruption() {
    use wefton_library::embed::{MeaningTrial, apply_slow_trial};
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    let saved = apply_slow_trial(&rig.data, MeaningTrial::Slow { secs: 61 }).unwrap();
    let result = rig.json(&["library", "index", "kb"]);
    assert_eq!(result["embed"], "off");
    assert_eq!(result["embed_notice"], saved);
    assert!(rig.ok(&["library", "find", "cobalt"]).contains("note.md"));
    assert!(server.requests().is_empty());
}

#[test]
fn switched_on_the_first_index_fetches_the_parts_and_says_so_once() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    let changed = rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    assert!(changed.contains("search.meaning: off -> on"), "{changed}");
    assert!(
        server.requests().is_empty(),
        "switching on downloads nothing"
    );
    let shown = rig.ok(&["settings", "show"]);
    assert!(shown.contains("search.meaning = on"), "{shown}");

    let output = rig.output(&["library", "index", "kb"]);
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{said}");
    assert!(
        said.contains("Downloading Stand-in runtime: 1 MB from 127.0.0.1"),
        "{said}"
    );
    assert!(
        said.contains("Downloaded and checked Stand-in model."),
        "{said}"
    );
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        notes(&answer).contains("Downloading Stand-in model"),
        "{answer}"
    );
    assert_eq!(answer["embed_device"], "cpu", "{answer}");
    // The stand-in library cannot run, and the answer does not claim it did.
    assert_eq!(answer["embed"], "unavailable", "{answer}");
    assert_eq!(
        std::fs::read(rig.data.join(ORT)).unwrap(),
        b"stand-in library"
    );
    for file in [
        "tokenizer.json",
        "onnx/model_quantized.onnx",
        "onnx/model_quantized.onnx_data",
    ] {
        assert!(rig.placed(&format!("{MODEL_DIR}/{file}")), "{file}");
    }
    let fetched = server.requests().len();
    let again = rig.json(&["library", "index", "kb"]);
    assert_eq!(server.requests().len(), fetched, "{again}");
    assert!(again.get("parts").is_none(), "{again}");
    // Word search goes on beside a part that does not run.
    let found = rig.ok(&["library", "find", "cobalt"]);
    assert!(found.contains("note.md"), "{found}");
}

#[test]
fn find_first_answers_by_words_and_downloads_nothing() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&["library", "index", "kb"]);
    assert!(server.requests().is_empty(), "{:?}", server.requests());
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    // A search answers by words at once and never waits for the
    // model: even with the catalog serving, find downloads nothing.
    let found = rig.ok(&["library", "find", "cobalt"]);
    assert!(found.contains("note.md"), "{found}");
    assert!(found.contains("keyword-only"), "{found}");
    assert!(
        server.requests().is_empty(),
        "find downloads nothing: {:?}",
        server.requests()
    );
    assert!(!rig.placed(ORT));
    // Indexing still downloads what is missing.
    let indexed = rig.json(&["library", "index", "kb"]);
    assert!(!server.requests().is_empty());
    assert!(notes(&indexed).contains("Download"), "{indexed}");
}

#[test]
fn unasked_or_off_downloads_nothing() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&["library", "index", "kb"]);
    let found = rig.ok(&["library", "find", "cobalt"]);
    assert!(
        found.contains("wefton settings set search.meaning on"),
        "{found}"
    );
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "off",
        "--actor",
        "human:tester",
    ]);
    let answer = rig.json(&["library", "index", "kb"]);
    assert_eq!(answer["embed"], "off", "{answer}");
    rig.ok(&["library", "find", "cobalt"]);
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn wrong_bytes_are_refused_and_a_cut_download_continues() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    server.fail("/model.onnx_data", Fault::Wrong);
    let refused = rig.json(&["library", "index", "kb"]);
    assert!(
        notes(&refused).contains("Download did not finish"),
        "{refused}"
    );
    assert!(notes(&refused).contains("digest"), "{refused}");
    assert!(!rig.placed(&format!("{MODEL_DIR}/onnx/model_quantized.onnx_data")));

    server.fail("/model.onnx_data", Fault::Cut(80_000));
    let cut = rig.json(&["library", "index", "kb"]);
    assert!(notes(&cut).contains("Download did not finish"), "{cut}");
    assert!(!rig.placed(&format!("{MODEL_DIR}/onnx/model_quantized.onnx_data")));

    server.fail("", Fault::None);
    rig.json(&["library", "index", "kb"]);
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.starts_with("/model.onnx_data from ")),
        "{:?}",
        server.requests()
    );
    assert!(rig.placed(&format!("{MODEL_DIR}/onnx/model_quantized.onnx_data")));
}

#[test]
fn without_a_network_words_are_searched_and_the_answer_says_so() {
    // A port that is closed again: nothing answers there.
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let rig = Rig::new(&closed.to_string());
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    let answer = rig.json(&["library", "index", "kb"]);
    assert!(
        notes(&answer).contains("Download did not finish"),
        "{answer}"
    );
    assert_eq!(answer["embed"], "unavailable", "{answer}");
    let found = rig.ok(&["library", "find", "cobalt"]);
    assert!(found.contains("note.md"), "{found}");
}

#[test]
fn one_download_at_a_time_over_all_processes() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    std::fs::create_dir_all(rig.data.join("runtimes")).unwrap();
    let held = std::fs::File::create(rig.data.join("runtimes/.parts.lock")).unwrap();
    held.try_lock().unwrap();
    let answer = rig.json(&["library", "index", "kb"]);
    assert!(
        notes(&answer).contains("another wefton process"),
        "{answer}"
    );
    assert!(server.requests().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_an_agents_search_over_the_channel_downloads_nothing() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&["library", "index", "kb", "--no-embed"]);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    let output = crate::role_boundary_acceptance::ChannelBroker::ask_or_refuse(
        &rig.data,
        "proj-a",
        "agent1",
        "worker",
        b"[\"docs-query\",\"cobalt\",\"--mode\",\"hybrid\"]",
        false,
    );
    let answer = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(answer.contains("note.md"), "{answer}");
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn doctor_says_off_or_missing_with_the_repair_and_never_ready_for_a_stand_in() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    let report = |rig: &Rig| -> serde_json::Value {
        let output = rig.output(&["doctor", "--no-canary"]);
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
            panic!("{}", String::from_utf8_lossy(&output.stderr));
        })
    };
    let off = report(&rig);
    let meaning = &off["parts"]["searchByMeaning"];
    assert_eq!(meaning["status"], "off", "{off}");
    assert_eq!(
        meaning["repair"],
        "wefton settings set search.meaning on --actor human:<name>"
    );
    assert_eq!(off["parts"]["npu"]["status"], "not_supported");
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    let missing = report(&rig);
    assert_eq!(
        missing["parts"]["searchByMeaning"]["status"], "missing",
        "{missing}"
    );
    assert_eq!(
        missing["parts"]["searchByMeaning"]["repair"],
        "wefton library index <id>"
    );
    rig.ok(&["library", "index", "kb"]);
    let broken = report(&rig);
    assert_eq!(
        broken["parts"]["searchByMeaning"]["status"], "missing",
        "{broken}"
    );
    assert!(
        server.requests().len() >= 4,
        "doctor itself fetched nothing before"
    );
}

#[test]
fn picture_and_sound_models_come_only_for_libraries_that_hold_them() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    rig.ok(&["library", "index", "kb"]);
    let asked = |name: &str| server.requests().iter().any(|r| r.starts_with(name));
    assert!(
        !asked("/vision") && !asked("/audio"),
        "{:?}",
        server.requests()
    );
    // A 4 by 4 black PNG.
    std::fs::write(rig.home.path().join("docs/photo.png"), b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x04\x00\x00\x00\x04\x08\x02\x00\x00\x00\x26\x93\x09\x29\x00\x00\x00\x0c\x49\x44\x41\x54\x78\x9c\x63\x60\x20\x1d\x00\x00\x00\x34\x00\x01\x76\x5e\xae\xc3\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82").unwrap();
    rig.ok(&["library", "index", "kb"]);
    assert!(
        asked("/vision") && !asked("/audio"),
        "{:?}",
        server.requests()
    );
}

/// Stand-in vectors: the note about backups is the one that means what the
/// questions mean, the last note is furthest from it.
struct BackupMeaning;

impl wefton_library::embed::Embedder for BackupMeaning {
    fn embed(
        &self,
        texts: &[&str],
        kind: wefton_library::embed::EmbedKind,
    ) -> Result<Vec<Vec<f32>>, wefton_foundation::core_error::WeftonError> {
        Ok(texts
            .iter()
            .map(|text| {
                if kind == wefton_library::embed::EmbedKind::Query || text.contains("Backups") {
                    vec![1.0, 0.0]
                } else if text.contains("Invoices") {
                    vec![0.0, 1.0]
                } else {
                    vec![0.6, 0.8]
                }
            })
            .collect())
    }
}

#[test]
fn filler_words_do_not_put_a_wrong_note_above_the_answer() {
    use wefton_library::search::HybridFindRequest;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir_all(&root).unwrap();
    for (name, body) in [
        ("answer.md", "Backups are kept thirty days.\n"),
        ("cat.md", "我的貓是胖的，牠吃飽了就睡了。\n"),
        ("park.md", "The park was full and the day was long.\n"),
        ("invoice.md", "Invoices go out monthly.\n"),
    ] {
        std::fs::write(root.join(name), body).unwrap();
    }
    let registry = wefton_library::Registry::new(tmp.path().join("data"));
    registry
        .add(wefton_library::AddRequest {
            root,
            scope: "global".into(),
            id: Some("kb".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    registry.index("kb").unwrap();
    let conn = wefton_storage::st_store::open_library_db_write(
        &tmp.path().join("data/libraries/kb"),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap();
    wefton_library::embed::embed_missing(&conn, &BackupMeaning, 100).unwrap();
    let backend =
        wefton_library::keyword::Fts5Backend::new(wefton_context_index::tokenise::tokenise);
    // Chinese: the words are matched in pairs, so 的, 是 and 了 alone match
    // nothing. English: "the", "was" and "for" are left out of the word part.
    for question in [
        "備份的資料是放多久了",
        "what was the retention for the data",
    ] {
        let found = registry
            .hybrid_find(
                &backend,
                Some(&BackupMeaning),
                None,
                &HybridFindRequest::new(question),
            )
            .unwrap();
        assert_eq!(
            found.hits[0].path, "answer.md",
            "{question}: {:?}",
            found.hits
        );
    }
}

/// Every part, one byte changed in the middle with size and time as before,
/// is found by the next command, set aside, said and fetched again.
#[cfg(unix)]
#[test]
fn every_damaged_part_is_set_aside_said_and_fetched_again() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    let root = rig.home.path().join("docs");
    std::fs::write(root.join("p.png"), b"picture").unwrap();
    std::fs::write(root.join("s.wav"), b"sound").unwrap();
    rig.ok(&["library", "index", "kb"]);
    for rel in [
        ORT.to_owned(),
        format!("{MODEL_DIR}/tokenizer.json"),
        format!("{MODEL_DIR}/onnx/model_quantized.onnx"),
        format!("{MODEL_DIR}/onnx/model_quantized.onnx_data"),
        format!("{MODEL_DIR}/onnx/vision_encoder_quantized.onnx"),
        format!("{MODEL_DIR}/onnx/audio_encoder_quantized.onnx"),
    ] {
        let path = rig.data.join(&rel);
        let good = std::fs::read(&path).unwrap();
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let mut bad = good.clone();
        bad[good.len() / 2] ^= 1;
        std::fs::write(&path, &bad).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(written)
            .unwrap();
        let output = rig.output(&["library", "index", "kb"]);
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{rel}: {said}");
        assert!(said.contains("was set aside as"), "{rel}: {said}");
        assert_eq!(std::fs::read(&path).unwrap(), good, "{rel}");
        let aside = format!("{}.damaged", path.display());
        assert_eq!(std::fs::read(aside).unwrap(), bad, "{rel}");
    }
}

#[test]
fn a_library_named_by_the_environment_is_ignored_and_doctor_says_so() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    let other = rig.home.path().join("libonnxruntime.so");
    std::fs::write(&other, b"someone else's library").unwrap();
    let run = |args: &[&str]| {
        crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", rig.home.path())
            .env("WEFTON_DATA_DIR", &rig.data)
            .env("WEFTON_PARTS_CATALOG", &rig.catalog)
            .env("ORT_DYLIB_PATH", &other)
            .current_dir(rig.home.path())
            .args(args)
            .output()
            .unwrap()
    };
    let report = |output: std::process::Output| -> serde_json::Value {
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)))
    };
    let doctor = report(run(&["doctor", "--no-canary"]));
    let message = doctor["parts"]["searchByMeaning"]["message"].to_string();
    assert!(
        message.contains("ORT_DYLIB_PATH is set and is not used"),
        "{doctor}"
    );
    // It stands in for nothing: the pinned library is still fetched.
    let output = run(&["library", "index", "kb"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read(rig.data.join(ORT)).unwrap(),
        b"stand-in library"
    );
}

/// What an update that runs beside us does: a file is another one between the
/// check and the loading. Text, pictures and sound, through the commands.
#[cfg(unix)]
#[test]
fn a_part_replaced_while_it_is_loaded_is_not_used() {
    for name in [
        "tokenizer.json",
        "onnx/vision_encoder_quantized.onnx",
        "onnx/audio_encoder_quantized.onnx",
    ] {
        let server = Server::start(files());
        let rig = Rig::new(&server.address);
        rig.ok(&[
            "settings",
            "set",
            "search.meaning",
            "on",
            "--actor",
            "human:tester",
        ]);
        let root = rig.home.path().join("docs");
        std::fs::write(root.join("p.png"), ONE_PIXEL_PNG).unwrap();
        std::fs::write(root.join("s.wav"), short_wav()).unwrap();
        rig.ok(&["library", "index", "kb", "--no-embed"]);
        let rel = format!("{MODEL_DIR}/{name}");
        let output = crate::harness::ext::wefton_command()
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", rig.home.path())
            .env("WEFTON_DATA_DIR", &rig.data)
            .env("WEFTON_PARTS_CATALOG", &rig.catalog)
            .env("WEFTON_PARTS_REPLACED_ON_LOAD", &rel)
            .current_dir(rig.home.path())
            .args(["library", "index", "kb"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let aside = rig.data.join(format!("{rel}.damaged"));
        assert_eq!(
            std::fs::read(aside).unwrap_or_default(),
            b"another file",
            "{name}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[cfg(unix)]
#[test]
fn no_embed_does_not_download_picture_or_sound_models() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    std::fs::write(rig.home.path().join("docs/p.png"), ONE_PIXEL_PNG).unwrap();
    std::fs::write(rig.home.path().join("docs/s.wav"), short_wav()).unwrap();

    rig.ok(&["library", "index", "kb", "--no-embed"]);
    assert!(server.requests().is_empty(), "{:?}", server.requests());

    // The skipped media remains available for a later embedding run.
    rig.ok(&["library", "index", "kb"]);
    let requests = server.requests();
    assert!(
        requests.iter().any(|path| path == "/vision.onnx"),
        "{requests:?}"
    );
    assert!(
        requests.iter().any(|path| path == "/audio.onnx"),
        "{requests:?}"
    );
}

/// A picture that cannot be read is named by `library status` with its reason
/// and the command that tries it again, and stays counted.
#[test]
fn a_failed_picture_is_counted_named_and_tried_again_on_request() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "on",
        "--actor",
        "human:tester",
    ]);
    std::fs::write(rig.home.path().join("docs/p.png"), b"not a picture").unwrap();
    let first = rig.json(&["library", "index", "kb"]);
    assert_eq!(first["media"]["remaining"], 1, "{first}");
    assert_eq!(
        first["media"]["skipped"][0]["reason"], "corrupt-image",
        "{first}"
    );
    let status = rig.json(&["library", "status", "kb"]);
    let library = &status["libraries"][0];
    assert_eq!(library["media_failed"][0]["path"], "p.png", "{status}");
    assert_eq!(
        library["media_retry"],
        "wefton library index kb --retry-failed"
    );
    let waited = rig.json(&["library", "index", "kb"]);
    assert_eq!(
        waited["media"]["skipped"].as_array().unwrap().len(),
        0,
        "{waited}"
    );
    assert_eq!(waited["media"]["remaining"], 1, "{waited}");
    let again = rig.json(&["library", "index", "kb", "--retry-failed"]);
    assert_eq!(
        again["media"]["skipped"].as_array().unwrap().len(),
        1,
        "{again}"
    );
}

#[cfg(unix)]
#[test]
fn second_index_command_waits_and_names_the_holder() {
    let server = Server::start(files());
    let rig = Rig::new(&server.address);
    rig.ok(&[
        "settings",
        "set",
        "search.meaning",
        "off",
        "--actor",
        "human:tester",
    ]);
    std::fs::write(rig.home.path().join("docs/note.md"), "hello").unwrap();
    rig.ok(&["library", "index", "kb"]);

    let lock_path = rig.data.join("libraries/kb/index.lock");
    let mut lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    write!(lock_file, "pid=424242").unwrap();
    lock_file.flush().unwrap();
    lock_file.try_lock().unwrap();

    let started = std::time::Instant::now();
    let output = rig.output(&["library", "index", "kb"]);
    assert!(!output.status.success());
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(v["error"]["code"], "Conflict", "{v}");
    let msg = v["error"]["message"].as_str().unwrap_or("");
    assert!(msg.contains("424242"), "missing holder pid: {msg}");
    assert!(
        msg.contains("run indexing again") && msg.contains("再次執行索引"),
        "missing retry instructions: {msg}"
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(1),
        "returned too fast without waiting: {:?}",
        started.elapsed()
    );
}

/// A picture and a sound the program can really read, so that it goes on to
/// load the model for them.
#[cfg(unix)]
const ONE_PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];

#[cfg(unix)]
fn short_wav() -> Vec<u8> {
    let samples = 1600_u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    for part in [16_u32, 0x0001_0001, 16_000, 32_000, 0x0010_0002] {
        out.extend_from_slice(&part.to_le_bytes());
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(samples * 2).to_le_bytes());
    out.resize(44 + samples as usize * 2, 0);
    out
}

/// Switching the meaning index is a person-or-leader act, like
/// every other `settings set`. Without an actor, or with an agent
/// that leads nothing, the switch is refused; nothing is downloaded
/// by the switch itself either way.
#[test]
fn w07_meaning_switch_needs_person_or_leader() {
    let home = tempfile::TempDir::new().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let run = |extra: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .env_clear()
            .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
            .env("HOME", home.path())
            .env("WEFTON_DATA_DIR", &data)
            .current_dir(home.path())
            .args(["settings", "set", "search.meaning", "on"]);
        for flag in extra {
            command.arg(flag);
        }
        command.output().unwrap()
    };
    let missing = run(&[]);
    assert!(!missing.status.success(), "actor is required");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("actor"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
    let agent = run(&["--actor", "agent:worker-1"]);
    assert!(!agent.status.success(), "a non-leading agent is refused");
    let human = run(&["--actor", "human:tester"]);
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let out = String::from_utf8_lossy(&human.stdout).into_owned();
    assert!(out.contains("search.meaning: off -> on"), "{out}");
    assert!(
        out.contains("MB"),
        "the switch says the download size before any download: {out}"
    );
}
