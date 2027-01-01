//! A person starts in a checkout with an empty home. The shell receives each
//! printed line verbatim. Only the task and the names come from the person.
use super::*;
use std::fs;
use wefton_foundation::next_command::quote;

fn id(text: &str, prefix: &str) -> String {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|word| word.starts_with(prefix) && word.len() == prefix.len() + 32)
        .unwrap_or_else(|| panic!("missing {prefix} in {text}"))
        .to_owned()
}

const UBUNTU_HINT: &str = "Ubuntu: sudo apt update && sudo apt install git curl bubblewrap xvfb xauth dbus-daemon x11-apps at-spi2-core";

// The optional package hint is separate from the one next step.
fn check_trailer(text: &str, prefix: &str, next: &str, flag: &str) {
    let mut lines = text.lines();
    assert!(text.matches(UBUNTU_HINT).count() <= 1, "{text}");
    let step = format!("{prefix}{next}");
    assert!(lines.any(|line| line == step), "{text}");
    if next.starts_with("wefton login ") {
        let (intro, key) = if prefix == "Next: " {
            (
                "Without that account, fetch another tool instead:",
                "your own API key",
            )
        } else {
            ("沒有該帳號時，請改用其他工具：", "您自己的 API 金鑰")
        };
        assert_eq!(lines.next(), Some(intro), "{text}");
        for _ in 0..4 {
            let fetch = lines.next().expect("another vendor");
            assert!(
                fetch.starts_with("wefton setup fetch --runtime ") && fetch.ends_with(flag),
                "{text}"
            );
        }
        assert_eq!(
            lines.next().unwrap(),
            format!("{key}: wefton setup fetch --runtime pi.pi{flag}")
        );
    }
    if let Some(line) = lines.next() {
        assert_eq!(line, UBUNTU_HINT, "{text}");
        assert_eq!(lines.next(), None, "{text}");
    }
}

#[test]
fn firstday_with_and_without_desktop_packages() {
    for suffix in [String::new(), format!("\n{UBUNTU_HINT}")] {
        let text = format!("Ready.\nNext: wefton guide{suffix}");
        check_trailer(&text, "Next: ", "wefton guide", "");
    }
}

fn walk(lang: &str, outside: bool) {
    let fixture = codex_fixture();
    let program = String::from_utf8(table_script(&fixture)).unwrap().replacen(
        "#!/bin/sh\n",
        r#"#!/bin/sh
for arg in "$@"; do
    if [ "$arg" = login ]; then
        dir="${CODEX_HOME:-$HOME/.codex}"
        mkdir -p "$dir"
        echo '{}' > "$dir/auth.json"
        exit 0
    fi
done
for arg in "$@"; do
if [ "$arg" = models ]; then
    echo '{"models":[{"slug":"gpt-5","display_name":"GPT-5"}]}'
    exit 0
fi
done
"#,
        1,
    );
    let body = fixture_tarball(&fixture, program.as_bytes());
    let server = Router::start(HashMap::from([(
        "/artifact".into(),
        Route::Bytes(body.clone()),
    )]));
    let url = format!("{}/artifact", server.url);
    let table = table_for(&fixture, &url, &body);
    let list = signed_list(
        &fixture,
        &sha256_hex(program.as_bytes()),
        None,
        false,
        Some(&sri(&body)),
    );
    let run = Run::open(&fixture, &table, &signed_envelope(&list));
    let home = run.home.path().join("empty");
    let repo = run.home.path().join("demo");
    let bin = run.home.path().join("bin");
    for dir in [&home, &repo, &bin] {
        fs::create_dir(dir).unwrap();
    }
    std::os::unix::fs::symlink(wefton_binary(), bin.join("wefton")).unwrap();
    let data = run.data.join("person's data");
    let flag = format!("--data-dir {}", quote(data.to_str().unwrap()));
    let canary = TcpListener::bind("127.0.0.1:0").unwrap();
    let paste = |line: &str| {
        let mut command = wefton_testkit::command_from("/usr/bin/script");
        command
            .current_dir(if outside && line.starts_with("wefton setup --runtime ") {
                &home
            } else {
                &repo
            })
            .env_clear()
            .env("HOME", &home)
            .env("USER", "tester")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("WEFTON_LANG", lang)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env(
                "WEFTON_CANARY_CONNECT",
                canary.local_addr().unwrap().to_string(),
            )
            .env("WEFTON_TEST_FETCH_TABLE", &run.table_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("file://{}", run.list_file.display()),
            )
            .env(
                "WEFTON_TEST_SIGNED_FETCH_PORT",
                server.url.rsplit_once(':').unwrap().1,
            )
            .args(["-qefc", line, "/dev/null"]);
        let result =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
                .unwrap();
        let text = String::from_utf8_lossy(&result.stdout).replace('\r', "");
        assert!(text.len() < 512 * 1024);
        if line.starts_with("wefton usage ") || line.starts_with("wefton agent spawn --name early ")
        {
            assert!(!result.status.success(), "{line}: {text}");
        } else if !line.starts_with("wefton setup ")
            || line.starts_with("wefton setup fetch ")
            || line.starts_with("wefton setup --runtime ")
        {
            assert!(result.status.success(), "{line}: {text}");
        }
        text
    };
    paste(
        "git init -q -b main && echo demo > README.md && git add README.md && git -c user.name=t -c user.email=t@example.invalid commit -qm seed",
    );
    let (missing, ready, prefix) = if lang == "en" {
        ("Not ready yet:", "Ready.", "Next: ")
    } else {
        ("尚未就緒：", "已就緒。", "下一步：")
    };
    let next = |text: &str| {
        let lines = text
            .lines()
            .filter_map(|x| x.strip_prefix(prefix))
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 1, "{text}");
        let line = lines[0];
        check_trailer(text, prefix, line, &format!(" {flag}"));
        assert!(
            !line.contains(['<', '>']) && line.ends_with(&flag),
            "{line}"
        );
        line.to_owned()
    };
    let screen = |line: &str, state: &str| {
        let output = paste(line);
        // The person sees the plan before setup's short readiness screen.
        let text = if line.starts_with("wefton setup ") {
            let (plan, screen) = output
                .split_once(state)
                .unwrap_or_else(|| panic!("{output}"));
            assert!(
                plan.starts_with("Setup plan:") || plan.starts_with("設定計畫："),
                "{output}"
            );
            format!("{state}{screen}")
        } else {
            output
        };
        assert!(
            text.lines()
                .skip_while(|row| !row.starts_with(state))
                .take(7)
                .any(|row| row.starts_with(prefix))
                && !text.contains('{'),
            "{text}"
        );
        let command = next(&text);
        if command.starts_with("wefton setup fetch --runtime openai.codex ")
            && (line.starts_with("wefton setup --data-dir") || line.starts_with("wefton status "))
        {
            let hint = if lang == "en" {
                "To choose another tool"
            } else {
                "若要選用其他工具"
            };
            assert_eq!(text.matches(hint).count(), 1, "{text}");
        }
        command
    };
    let setup = screen(&format!("wefton status {flag}"), missing);
    assert_eq!(
        screen(&format!("wefton doctor --no-canary {flag}"), missing),
        setup
    );
    let fetch = screen(&setup, missing);
    for query in ["status", "doctor --no-canary", "setup"] {
        let machine = paste(&format!("wefton {query} --json {flag}"));
        let json: serde_json::Value =
            serde_json::from_str(&machine[machine.find('{').unwrap()..]).unwrap();
        assert_eq!(json["next"], fetch, "{query}: {machine}");
        assert_eq!(json["ready"], false);
        assert!(!machine.lines().any(|line| line.starts_with(prefix)));
    }
    assert_eq!(
        fetch,
        format!("wefton setup fetch --runtime openai.codex {flag}")
    );
    for query in ["status", "doctor --no-canary", "login status"] {
        assert_eq!(screen(&format!("wefton {query} {flag}"), missing), fetch);
    }
    for failed in [
        "usage",
        "agent spawn --name early --role leader --seat --actor human:tester",
    ] {
        assert_eq!(screen(&format!("wefton {failed} {flag}"), missing), fetch);
    }
    let fetched = paste(&fetch);
    assert!(
        fetched
            .lines()
            .any(|line| [fixture.id, fixture.table_version, &url, "1048576"]
                .iter()
                .all(|s| line.contains(s))),
        "{fetched}"
    );
    let login = next(&fetched);
    assert!(login.starts_with("wefton login codex "), "{login}");
    assert_eq!(screen(&format!("wefton status {flag}"), missing), login);
    let finish = next(&paste(&login));
    let guide = if outside {
        // After setup outside a checkout, follow the instruction from the
        // repository just initialized. No edits to the printed command.
        let open = screen(&finish, missing);
        assert!(
            open.starts_with("wefton project open --actor human:tester "),
            "{open}"
        );
        assert_eq!(screen(&format!("wefton status {flag}"), missing), open);
        next(&paste(&open))
    } else {
        screen(&finish, ready)
    };
    let status = paste(&format!("wefton status {flag}"));
    assert_eq!(next(&status), guide);
    let project = id(&status, "proj_");
    assert_eq!(
        screen(&format!("wefton doctor --no-canary {flag}"), ready),
        guide
    );
    assert!(paste(&guide).contains("wefton task create"));
    let leader = id(
        &paste(&format!(
            "wefton agent spawn --name lead --role leader --seat --project {project} --actor human:tester {flag}"
        )),
        "agent_",
    );
    let acting = format!("--project {project} --actor agent:{leader} {flag}");
    paste(&format!("wefton leader acquire --agent lead {acting}"));
    let brief = run.home.path().join("brief.md");
    fs::write(&brief, "TIER: T1\nGOAL: Document the demo.\nENTRIES: README.md\nCHECKS: demo mentioned.\nLIMITS: single file.\nREPORT: commit id.\n").unwrap();
    let task = id(
        &paste(&format!(
            "wefton task create --brief-file {} --tier T1 {acting}",
            quote(brief.to_str().unwrap())
        )),
        "task_",
    );
    paste(&format!(
        "wefton agent spawn --name builder --task-title 'Document the demo' {acting}"
    ));
    paste(&format!(
        "wefton agent ask --agent builder --task {task} {acting}"
    ));
    assert_eq!(server.total_hits(), 1);
}

#[test]
fn real_iso_firstday_paste_en() {
    walk("en", false);
}
#[test]
fn real_iso_firstday_paste_zh_tw() {
    walk("zh-TW", false);
}

#[test]
fn real_iso_firstday_paste_project_open() {
    walk("en", true);
}

/// The origin withholds both replies until it has inspected the notice.
/// The signed URL is routed to loopback by the installed test transport.
/// A 404 falls back to the table and an interrupted second request fails.
#[test]
fn real_iso_firstday_notices_signed_then_table_before_request() {
    use std::os::unix::fs::FileExt;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let fixture = codex_fixture();
    let body = b"fixture";
    let table_url = format!("http://127.0.0.1:{port}/fallback");
    let table = table_for(&fixture, &table_url, body);
    let signed = codex_signed_download(&fixture, body, body);
    let run = Run::open(&fixture, &table, &signed_envelope(&signed));
    let screen = tempfile::tempfile().unwrap();
    let mut command = wefton_testkit::command_from(wefton_binary());
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", run.home.path())
        .env("WEFTON_LANG", "en")
        .env("WEFTON_TEST_FETCH_TABLE", &run.table_file)
        .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
        .env(
            "WEFTON_RUNTIME_LIST_URL",
            format!("file://{}", run.list_file.display()),
        )
        .env("WEFTON_TEST_SIGNED_FETCH_PORT", port.to_string())
        .args([
            "setup",
            "fetch",
            "--runtime",
            fixture.id,
            "--json",
            "--data-dir",
        ])
        .arg(&run.data)
        .stderr(screen.try_clone().unwrap());
    let stdout = tempfile::tempfile().unwrap();
    command.stdout(stdout.try_clone().unwrap());
    let child = command.spawn().unwrap();
    let mut observations = vec![];
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while observations.len() < 2 && std::time::Instant::now() < end {
        let Ok((mut socket, _)) = listener.accept() else {
            thread::sleep(Duration::from_millis(10));
            continue;
        };
        let mut visible = [0u8; 8192];
        let n = screen.read_at(&mut visible, 0).unwrap();
        observations.push(String::from_utf8_lossy(&visible[..n]).into_owned());
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let _ = socket.read(&mut [0; 4096]);
        if observations.len() == 1 {
            socket
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        } else {
            socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    }
    let (status, timeout) = crate::harness::ext::wait_for_command(child, Duration::from_secs(60));
    let stdout = crate::harness::ext::command_output(stdout, 65536);
    assert!(!timeout && !status.success(), "{observations:?}");
    let row: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(row["ok"], false);
    assert_eq!(observations.len(), 2, "{observations:?} {row}");
    let signed = "downloading openai.codex 0.200.0 (7 bytes) from https://registry.npmjs.org/@openai/codex/-/signed.tgz";
    assert!(
        observations[0].contains(signed) && !observations[0].contains(&table_url),
        "{observations:?}"
    );
    assert!(
        observations[1].contains(&format!(
            "downloading openai.codex 0.164.0 (up to 1048576 bytes) from {table_url}"
        )),
        "{observations:?}"
    );
    assert!(!install_dir(&run.data, &fixture).exists());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    Empty,
    Linked,
    Expired,
    Rejected,
    Denied,
    Killed,
}

/// Wefton's own start-at-login unit name inside the
/// fixture home (the installer writes `wefton-resume-<12 hex>.service`
/// under `.config/systemd/user/`).
fn is_own_resume_unit(rel: &str) -> bool {
    let Some(name) = rel.strip_prefix(".config/systemd/user/") else {
        return false;
    };
    let Some(digest) = name
        .strip_prefix(wefton_process::runner_unit::RESUME_UNIT_PREFIX)
        .and_then(|rest| rest.strip_suffix(".service"))
    else {
        return false;
    };
    digest.len() == 12 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Listing with sizes and hashes of the fixture person's
/// home, so a walk that leaks the person's HOME to a vendor program
/// (a marker or a sign-in below `$HOME`) turns red.
fn snapshot_home(home: &std::path::Path) -> std::collections::BTreeMap<String, (u64, String)> {
    let mut out = std::collections::BTreeMap::new();
    let mut stack = vec![home.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            seen += 1;
            assert!(seen <= 512, "fixture home too large to snapshot");
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let rel = path
                    .strip_prefix(home)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let bytes = std::fs::read(&path).unwrap_or_default();
                assert!(bytes.len() <= (1 << 20), "fixture file too large: {rel}");
                out.insert(rel, (bytes.len() as u64, sha256_hex(&bytes)));
            }
        }
    }
    out
}

fn vendor_fixture(tool: &str) -> (Fixture, Vec<u8>) {
    let (fixture, location) = match tool {
        "codex" => (codex_fixture(), ".codex/auth.json"),
        "muse" => (muse_fixture(), ".config/muse/auth.json"),
        "agy" => (
            agy_fixture(),
            ".gemini/antigravity-cli/antigravity-oauth-token-unified",
        ),
        "grok" => (
            Fixture {
                id: "xai.grok",
                table_version: "2.0.22",
                newer_version: "2.0.23",
                entry: "grok",
                npm_layout: false,
                table_kind: "https_binary",
                table_line: "grok 2.0.22".into(),
                newer_line: String::new(),
            },
            ".grok/auth.json",
        ),
        "copilot" => (
            Fixture {
                id: "github.copilot",
                table_version: "1.0.128",
                newer_version: "1.0.129",
                entry: "copilot",
                npm_layout: false,
                table_kind: "npm_tarball",
                table_line: "GitHub Copilot CLI 1.0.128.".into(),
                newer_line: String::new(),
            },
            ".copilot/config.json",
        ),
        _ => unreachable!(),
    };
    if matches!(tool, "grok" | "copilot") {
        // These vendors enumerate models through ACP session/new.
        // Like the real programs, the stand-in honors the vendor's
        // sign-in variable first (wefton points it at the own store).
        let (var, home, name) = match tool {
            "grok" => ("GROK_HOME", ".grok", "auth.json"),
            _ => ("COPILOT_HOME", ".copilot", "config.json"),
        };
        let script = include_str!("../fixtures/onevendor2_standin.py")
            .replace(
                "VENDOR_OVERRIDE = None",
                &format!("VENDOR_OVERRIDE = '{tool}'"),
            )
            .replace("2.0.21", "2.0.22")
            .replace("1.0.127", "1.0.128")
            .replace(
                "handler()",
                &format!(
                    r#"
standin_log = os.environ.get("WEFTON_TEST_STANDIN_LOG")
if standin_log:
    with open(standin_log, "a") as file:
        file.write("argv=%s\n" % " ".join(sys.argv[1:]))
        for key in ["HOME", "BROWSER", "CODEX_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "GROK_HOME", "COPILOT_HOME", "GEMINI_HOME"]:
            file.write("%s=%s\n" % (key, os.environ.get(key, "unset")))
if sys.argv[1:2] == ["login"]:
    path = os.path.join(os.environ.get("{var}") or os.path.expanduser("~/{home}"), "{name}")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as file:
        file.write("{{}}")
    count = os.environ.get("WEFTON_TEST_COUNT")
    if count:
        with open(count, "a") as file:
            file.write("sign-in\n")
    # The module-level marker (like the real program: $HOME fallback
    # plus Grok's runtime/ and Copilot's cache) already ran.
elif sys.argv[1:2] == ["logout"]:
    path = os.path.join(os.environ.get("{var}") or os.path.expanduser("~/{home}"), "{name}")
    try:
        os.remove(path)
    except OSError:
        pass
else:
    handler()"#
                ),
            );
        return (fixture, script.into_bytes());
    }
    let script = if tool == "codex" {
        codex_script(fixture.table_version)
    } else {
        plain_script(&fixture.table_line, tool == "muse")
    };
    let extra = if tool == "agy" {
        "echo session > \"$file-session\""
    } else {
        ":"
    };
    // The stand-in honors the vendor's sign-in variable first, like the
    // real program: wefton points it at the own store, so the sign-in
    // lands where the presence check looks. `$HOME` stays the fallback.
    let resolve = match tool {
        "codex" => "file=\"${CODEX_HOME:-$HOME/.codex}/auth.json\"".to_owned(),
        "muse" => "file=\"${XDG_CONFIG_HOME:-$HOME/.config}/muse/auth.json\"".to_owned(),
        _ => format!(
            // The real agy 1.5.30 looks at the home folder only.
            "file=\"$HOME/{location}\""
        ),
    };
    // Like the real program, the stand-in leaves a marker
    // below `$HOME` when the vendor's sign-in variable is absent (agy:
    // always, since the real agy knows no variable; muse also models
    // its data base). A marker in the person's home proves a start
    // that leaked the person's HOME.
    let marker = match tool {
        "codex" => {
            "if [ -z \"$CODEX_HOME\" ]; then umask 077; mkdir -p \"$HOME/.codex\" && printf standin-marker > \"$HOME/.codex/standin-marker\"; fi"
        }
        "muse" => {
            "if [ -z \"$XDG_CONFIG_HOME\" ]; then umask 077; mkdir -p \"$HOME/.config/muse\" && printf standin-marker > \"$HOME/.config/muse/standin-marker\"; fi; if [ -z \"$XDG_DATA_HOME\" ]; then umask 077; mkdir -p \"$HOME/.local/share/muse\" && printf standin-marker > \"$HOME/.local/share/muse/standin-marker\"; fi"
        }
        _ => {
            "umask 077; mkdir -p \"$HOME/.gemini/antigravity-cli\" && printf standin-marker > \"$HOME/.gemini/antigravity-cli/standin-marker\""
        }
    };
    let logout_rm = match tool {
        "agy" => "rm -f \"$file\" \"$file-session\"",
        _ => "rm -f \"$file\"",
    };
    // Discovery answers in the shape each vendor's parser reads:
    // codex JSON, muse bare ids, agy tab-separated id/label rows.
    let models_answer = match tool {
        "agy" => "printf 'standinagy1\\tStandin AG1\\n'",
        _ => "echo '{\"models\":[{\"slug\":\"gpt-5\",\"display_name\":\"GPT-5\"}]}'",
    };
    let login = format!(
        r#"#!/bin/sh
{marker}
if [ -n "$WEFTON_TEST_STANDIN_LOG" ]; then {{ echo "argv=$*"; echo "HOME=$HOME"; echo "BROWSER=${{BROWSER-unset}}"; echo "CODEX_HOME=${{CODEX_HOME-unset}}"; echo "XDG_CONFIG_HOME=${{XDG_CONFIG_HOME-unset}}"; echo "XDG_DATA_HOME=${{XDG_DATA_HOME-unset}}"; echo "XDG_CACHE_HOME=${{XDG_CACHE_HOME-unset}}"; echo "GROK_HOME=${{GROK_HOME-unset}}"; echo "COPILOT_HOME=${{COPILOT_HOME-unset}}"; echo "GEMINI_HOME=${{GEMINI_HOME-unset}}"; }} >> "$WEFTON_TEST_STANDIN_LOG"; fi
saw_login=0
saw_logout=0
saw_status=0
for arg in "$@"; do
    if [ "$arg" = login ]; then saw_login=1; fi
    if [ "$arg" = logout ]; then saw_logout=1; fi
    if [ "$arg" = --status ]; then saw_status=1; fi
done
if [ "$saw_logout" = 1 ]; then
    {resolve}
    {logout_rm}
    exit 0
fi
if [ "$saw_login" = 1 ]; then
    {resolve}
    if [ "$saw_status" = 1 ]; then test -s "$file"; exit $?; fi
    if [ -n "$WEFTON_TEST_COUNT" ]; then echo sign-in >> "$WEFTON_TEST_COUNT"; fi
    mkdir -p "$(dirname "$file")"
    echo '{{}}' > "$file"
    {extra}
    exit 0
fi
for arg in "$@"; do
    if [ "$arg" = --list-models ]; then
        echo standinmuse1
        exit 0
    fi
    if [ "$arg" = models ]; then
        {models_answer}
        exit 0
    fi
done
"#
    );
    let script = String::from_utf8(script)
        .unwrap()
        .replacen("#!/bin/sh\n", &login, 1);
    (fixture, script.into_bytes())
}

fn vendor_list(fixture: &Fixture, script: &[u8], body: &[u8]) -> ListDocument {
    use wefton_contracts::runtime_list::document::FileEntry;
    let hash = sha256_hex(script);
    if matches!(fixture.id, "github.copilot" | "xai.grok") {
        let mut document = crate::harness::time_fmt::list_for_signing();
        document.sequence += 1;
        let block = document
            .clis
            .iter_mut()
            .find(|block| block.runtime_id == fixture.id)
            .unwrap();
        block.min_version = fixture.table_version.into();
        block.vendor_evidence_kind = EvidenceKind::None;
        block.npm_package = None;
        block.versions = vec![VersionRow {
            version: fixture.table_version.into(),
            admission: "signed".into(),
            platforms: vec![PlatformRow {
                download: None,
                os: "linux".into(),
                arch: std::env::consts::ARCH.into(),
                npm_platform_version: None,
                archive_sri: None,
                package_root: None,
                manifest_sha256: None,
                manifest_url: None,
                executable: FileEntry {
                    relpath: fixture.entry.into(),
                    sha256: hash,
                },
                helpers: Vec::new(),
                egress_hosts: Vec::new(),
                fallback_models: None,
                replaces: None,
            }],
        }];
        return document;
    }
    let mut document = signed_list(fixture, &hash, None, false, Some(&sri(body)));
    let block = document
        .clis
        .iter_mut()
        .find(|block| block.runtime_id == fixture.id)
        .unwrap();
    block
        .versions
        .retain(|row| row.version != fixture.newer_version);
    document
}

/// Advance the signed cache between fetch and login. The next setup or
/// fetch sees a newer valid release list from the fixture origin.
fn replace_list(
    run: &Run,
    fixture: &Fixture,
    mut document: ListDocument,
    start: Start,
) -> Option<Router> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::StorePort;
    use wefton_storage::st_store::{FileStoreOptions, open_file_store};
    let store = open_file_store(FileStoreOptions {
        dir: run.data.clone(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    });
    let row = store.get("runtime-lists", "current").unwrap().unwrap();
    document.sequence += 1;
    let mut fresh = document.clone();
    let replacement = if start == Start::Rejected {
        None
    } else if start == Start::Expired {
        document.issued_at = "2020-01-01T00:00:00Z".into();
        document.expires_at = "2020-02-01T00:00:00Z".into();
        None
    } else {
        document
            .deny
            .push(wefton_contracts::runtime_list::document::DenyEntry {
                runtime_id: fixture.id.into(),
                version: Some(fixture.table_version.into()),
                executable_sha256: None,
            });
        // A fresh list can never withdraw a denial. Offer a newer build,
        // keeping the first build denied even after the upgrade.
        let (_, tool, _) = wefton_contracts::runtime_list::aliases::LOGIN_TOOLS
            .iter()
            .find(|(id, _, _)| *id == fixture.id)
            .unwrap();
        let (mut newer, script) = vendor_fixture(tool);
        let script = String::from_utf8(script)
            .unwrap()
            .replace(fixture.table_version, fixture.newer_version)
            .into_bytes();
        newer.table_version = fixture.newer_version;
        newer.newer_version = "100.0.0";
        let body = fixture_tarball(&newer, &script);
        fresh = vendor_list(&newer, &script, &body);
        fresh.deny = document.deny.clone();
        let server = Router::start(HashMap::from([(
            "/newer".into(),
            Route::Bytes(body.clone()),
        )]));
        fs::write(
            &run.table_file,
            table_for(&newer, &format!("{}/newer", server.url), &body),
        )
        .unwrap();
        Some(server)
    };
    fresh.sequence = document.sequence + 1;
    fs::write(&run.list_file, signed_envelope(&fresh)).unwrap();
    let envelope = if start == Start::Rejected {
        // Keep the high-water mark but roll the signed envelope back.
        let mut stale = document.clone();
        stale.sequence -= 1;
        signed_envelope(&stale)
    } else {
        signed_envelope(&document)
    };
    let envelope = String::from_utf8(envelope).unwrap();
    store
        .update("runtime-lists", "current", Some(row.version), &mut |row| {
            row.fields
                .insert("envelope".into(), JsonValue::String(envelope.clone()));
            row.fields.insert(
                "sequence".into(),
                JsonValue::String(document.sequence.to_string()),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    replacement
}

// One immutable download and empty Git history per vendor. Each walk has its own server,
// hit counter, signed cache, home, repository and installed program.
struct WalkFixture {
    seed: wefton_testkit::ForceTempDir,
    fixture: Fixture,
    script: Vec<u8>,
    body: Vec<u8>,
    list: ListDocument,
    envelope: Vec<u8>,
}

impl WalkFixture {
    fn new(tool: &str) -> Self {
        let seed = wefton_testkit::ForceTempDir::new().unwrap();
        let mut init = wefton_testkit::command_from("/bin/sh");
        init.env_clear()
            .env("HOME", seed.path())
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(seed.path())
            .args(["-c", "git init --template= -q -b main && git -c user.name=test -c user.email=t@example.invalid commit --allow-empty -qm initial"]);
        assert!(
            crate::harness::ext::run_command_timeout(&mut init, Duration::from_secs(20))
                .unwrap()
                .status
                .success()
        );
        let (fixture, script) = vendor_fixture(tool);
        let body = fixture_tarball(&fixture, &script);
        let list = vendor_list(&fixture, &script, &body);
        let envelope = signed_envelope(&list);
        Self {
            seed,
            fixture,
            script,
            body,
            list,
            envelope,
        }
    }
}

/// Only the first command is provided here. The terminal supplies every
/// other line, including recovery. There is no agent or vendor account.
fn vendor_walk(tool: &str, package: &WalkFixture, lang: &str, start: Start) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let WalkFixture {
        seed,
        fixture,
        script,
        body,
        list,
        envelope,
    } = package;
    let server = Router::start(HashMap::from([(
        "/package".into(),
        Route::Bytes(body.clone()),
    )]));
    let table = table_for(fixture, &format!("{}/package", server.url), body);
    let mut run = Run::open(fixture, &table, envelope);
    run.data = run.data.join("private data");
    let home = run.home.path().join("empty");
    let bin = run.home.path().join("bin");
    let repo = run.home.path().join("repo");
    for dir in [&home, &bin, &repo] {
        fs::create_dir(dir).unwrap();
    }
    symlink(wefton_binary(), bin.join("wefton")).unwrap();
    if start == Start::Linked {
        let root = run.home.path().join("elsewhere");
        let path = root.join(fixture.entry);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        if tool == "codex" {
            for (file, bytes) in helper_files() {
                let helper = root.join(file);
                fs::create_dir_all(helper.parent().unwrap()).unwrap();
                fs::write(helper, bytes).unwrap();
            }
        }
        symlink(&path, bin.join(path.file_name().unwrap())).unwrap();
    }
    // Copy the tiny seed without sharing writable files or adding a remote.
    let mut copy = wefton_testkit::command_from("/bin/cp");
    copy.env_clear()
        .args(["-R", "--"])
        .arg(seed.path().join(".git"))
        .arg(repo.join(".git"));
    assert!(
        crate::harness::ext::run_command_timeout(&mut copy, Duration::from_secs(20))
            .unwrap()
            .status
            .success()
    );
    let canary = TcpListener::bind("127.0.0.1:0").unwrap();
    let (prefix, ready) = if lang == "en" {
        ("Next: ", "Ready.")
    } else {
        ("下一步：", "已就緒。")
    };
    let paste = |line: &str, kill: bool| {
        let mut command = wefton_testkit::command_from("/usr/bin/script");
        let invocation = if kill {
            format!("WEFTON_TEST_FIRSTDAY_STOP_PID=$$ exec {line}")
        } else {
            line.into()
        };
        command
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("WEFTON_TEST_COUNT", run.data.join("standin-login-count"))
            .env("USER", "tester")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("WEFTON_LANG", lang)
            .env("WEFTON_DATA_DIR", &run.data)
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env(
                "WEFTON_CANARY_CONNECT",
                canary.local_addr().unwrap().to_string(),
            )
            .env("WEFTON_TEST_FETCH_TABLE", &run.table_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("file://{}", run.list_file.display()),
            )
            .env(
                "WEFTON_TEST_SIGNED_FETCH_PORT",
                server.url.rsplit_once(':').unwrap().1,
            )
            .args(["-qefc", &invocation, "/dev/null"]);
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(90))
                .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        if kill {
            assert_eq!(output.status.code(), Some(137), "{tool} {line} {text}");
        }
        assert!(
            text.len() < 65536
                && !text.contains("human_login_required")
                && !text.contains("login_unverified"),
            "{tool} {line} {text}"
        );
        let commands = text
            .lines()
            .filter_map(|s| s.strip_prefix(prefix))
            .collect::<Vec<_>>();
        assert_eq!(commands.len(), 1, "{tool} {lang} {start:?} {line}: {text}");
        let next = commands[0];
        let flag = format!(" --data-dir {}", quote(run.data.to_str().unwrap()));
        check_trailer(&text, prefix, next, &flag);
        assert!(
            next.starts_with("wefton ") && !next.contains(['<', '>']),
            "{line} {text}"
        );
        (next.to_owned(), text)
    };
    let mut line = String::from("wefton");
    // The person's home before the walk, and the
    // sign-in count beside the data (never in the home): nothing
    // but wefton's own start-at-login unit may appear or change.
    let home_before = snapshot_home(&home);
    let count_hook = run.data.join("standin-login-count");
    let mut screens = std::collections::BTreeSet::new();
    let mut injected = false;
    let mut replacement = None;
    for _ in 0..10 {
        let refusing = matches!(start, Start::Expired | Start::Rejected | Start::Denied)
            && !injected
            && line.starts_with("wefton login ");
        if refusing {
            replacement = replace_list(&run, fixture, list.clone(), start);
            injected = true;
        }
        let kill = start == Start::Killed;
        if line.starts_with("wefton login ") {
            assert!(
                !count_hook.exists(),
                "second login {tool} {lang} {start:?}: {screens:?}"
            );
        }
        let (next, text) = paste(&line, kill);
        if refusing {
            assert!(!count_hook.exists(), "{tool} {line} {text}");
            assert!(next.starts_with("wefton setup "), "{tool} {line} {text}");
        }
        assert!(
            screens.insert(text.clone()),
            "repeated {tool} {lang} {start:?} {line} {text}"
        );
        if kill {
            let (recovered, _) = paste("wefton", false);
            assert_eq!(recovered, next, "restart {tool} {line}: {text}");
        }
        if next.starts_with("wefton guide") {
            assert!(text.lines().any(|s| s == ready), "{tool} {line} {text}");
            assert_eq!(
                injected,
                matches!(start, Start::Denied | Start::Rejected | Start::Expired)
            );
            assert_eq!(server.total_hits(), 1, "{tool} {start:?}");
            if let Some(server) = replacement {
                assert_eq!(server.total_hits(), 1, "one upgrade after the denial");
            }
            assert_eq!(
                fs::metadata(&count_hook).unwrap().len(),
                8,
                "{tool} {lang} {start:?}: {screens:?}"
            );
            // The person's home holds not one new or changed
            // byte besides wefton's own start-at-login unit (verified
            // by its header: a vendor marker may not hide behind the
            // name). The count hook lives beside the data, not here.
            let mut after = snapshot_home(&home);
            for rel in after.keys().cloned().collect::<Vec<_>>() {
                if is_own_resume_unit(&rel) {
                    let body = fs::read(home.join(&rel)).unwrap();
                    assert!(
                        body.starts_with(
                            wefton_process::runner_unit::RESUME_UNIT_HEADER.as_bytes()
                        ),
                        "{tool} {lang} {start:?}: {rel} is not wefton's own unit"
                    );
                    after.remove(&rel);
                }
            }
            assert_eq!(
                after, home_before,
                "{tool} {lang} {start:?}: person's home changed"
            );
            return;
        }
        line = next;
    }
    panic!("{tool} {lang} {start:?} did not reach ready: {screens:?}");
}

macro_rules! vendor_walks {
    ($name:ident,$tool:literal) => {
        #[test]
        fn $name() {
            let package = WalkFixture::new($tool);
            for lang in ["en", "zh-TW"] {
                for start in [
                    Start::Empty,
                    Start::Linked,
                    Start::Expired,
                    Start::Rejected,
                    Start::Denied,
                    Start::Killed,
                ] {
                    vendor_walk($tool, &package, lang, start);
                }
            }
        }
    };
}
vendor_walks!(real_iso_firstday_codex, "codex");
vendor_walks!(real_iso_firstday_muse, "muse");
vendor_walks!(real_iso_firstday_agy, "agy");
vendor_walks!(real_iso_firstday_grok, "grok");
vendor_walks!(real_iso_firstday_copilot, "copilot");

/// The class test for real, one per vendor. An admitted
/// stand-in is fetched into the data folder; then setup, login,
/// models, usage, logout, doctor and status run against it. Every
/// command that starts a vendor program must really start the
/// stand-in (its log and the models catalog prove it: the test fails
/// when a stand-in was not started); afterwards the person's home is
/// byte-identical, with no exception list.
fn ownjoin_class_run(tool: &str) {
    use std::os::unix::fs::symlink;
    // The slug the stand-in answers, as `models list` shows it.
    let (runtime, var, primary, slug) = match tool {
        "codex" => (
            "openai.codex",
            "CODEX_HOME",
            "logins/openai.codex/auth.json",
            "gpt 5",
        ),
        "muse" => (
            "meta.muse",
            "XDG_CONFIG_HOME",
            "logins/meta.muse/muse/auth.json",
            "standinmuse1",
        ),
        "agy" => (
            "google.agy",
            "HOME",
            "logins/google.agy/antigravity-oauth-token-unified",
            "standin ag1",
        ),
        "grok" => (
            "xai.grok",
            "GROK_HOME",
            "logins/xai.grok/auth.json",
            "grok-4",
        ),
        "copilot" => (
            "github.copilot",
            "COPILOT_HOME",
            "logins/github.copilot/config.json",
            "gpt-6.1",
        ),
        _ => unreachable!(),
    };
    let (fixture, script) = vendor_fixture(tool);
    assert_eq!(fixture.id, runtime);
    let body = fixture_tarball(&fixture, &script);
    let server = Router::start(HashMap::from([(
        "/package".into(),
        Route::Bytes(body.clone()),
    )]));
    let table = table_for(&fixture, &format!("{}/package", server.url), &body);
    let list = vendor_list(&fixture, &script, &body);
    let mut run = Run::open(&fixture, &table, &signed_envelope(&list));
    run.data = run.data.join("class data");
    let home = run.home.path().join("person");
    let bin = run.home.path().join("bin");
    let repo = run.home.path().join("repo");
    for dir in [&home, &bin, &repo] {
        fs::create_dir(dir).unwrap();
    }
    symlink(wefton_binary(), bin.join("wefton")).unwrap();
    // No start-at-login unit in this fixture: the walks pin wefton's
    // own unit by its header, so the class home stays strictly
    // vendor-clean. Private modes, like setup would make them.
    {
        use std::os::unix::fs::DirBuilderExt;
        let config = run.data.join("config");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&config)
            .unwrap();
        std::fs::write(
            config.join("runner-login.json"),
            "{\"startAtLogin\":false}\n",
        )
        .unwrap();
    }
    // The person's own vendor folders with writable decoys, like a
    // real login shell that also carries the person's folder
    // variables: any leak rewrites a decoy or writes a marker.
    for (rel, mark) in [
        (".codex/auth.json", "PERSON-CODEX-DO-NOT-TOUCH"),
        (".config/muse/auth.json", "PERSON-MUSE-DO-NOT-TOUCH"),
        (".grok/auth.json", "PERSON-GROK-DO-NOT-TOUCH"),
        (".copilot/config.json", "PERSON-COPILOT-DO-NOT-TOUCH"),
        (
            ".gemini/antigravity-cli/antigravity-oauth-token-unified",
            "PERSON-AGY-DO-NOT-TOUCH",
        ),
    ] {
        let path = home.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, mark).unwrap();
    }
    let standin_log = run.data.join("standin-log");
    let port = server.url.rsplit_once(':').unwrap().1.to_owned();
    let run_cmd = |args: &[&str], pty: bool| {
        let mut command = if pty {
            let mut script = wefton_testkit::command_from("/usr/bin/script");
            let line = format!(
                "wefton {} --data-dir {}",
                args.join(" "),
                quote(run.data.to_str().unwrap())
            );
            script.args(["-qefc", &line, "/dev/null"]);
            script
        } else {
            let mut direct = wefton_testkit::command_from(wefton_binary());
            direct.args(args).args(["--data-dir"]).arg(&run.data);
            direct
        };
        command
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("USER", "tester")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_FETCH_TABLE", &run.table_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("file://{}", run.list_file.display()),
            )
            .env("WEFTON_TEST_SIGNED_FETCH_PORT", &port)
            .env("WEFTON_TEST_STANDIN_LOG", &standin_log)
            .env("CODEX_HOME", home.join(".codex"))
            .env("GROK_HOME", home.join(".grok"))
            .env("COPILOT_HOME", home.join(".copilot"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_STATE_HOME", home.join(".local/state"));
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
                .unwrap();
        let mut text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        assert!(text.len() < 512 * 1024, "{tool} {args:?}: output too large");
        (output.status.success(), text)
    };

    // Setup fetches the admitted stand-in and discovers its models.
    let (ok, text) = run_cmd(
        &[
            "setup",
            "fetch",
            "--runtime",
            runtime,
            "--actor",
            "human:test",
        ],
        false,
    );
    // Fetch checks the binary; the sign-in is still missing, so the
    // exit status is the vendor's, but the binary must be placed.
    assert!(text.contains("placed"), "{tool} setup fetch: {text}");
    let _ = ok;
    // The snapshot precedes every vendor spawn but the fetch probes
    // (sandboxed); agy needs its sign-in before setup admits, so
    // login runs first for every vendor, uniformly.
    let before = snapshot_home(&home);
    assert!(before.len() >= 5, "{tool}: decoys planted: {before:?}");
    let check_home = |why: &str| {
        let after = snapshot_home(&home);
        assert!(
            !after.keys().any(|rel| rel.contains("standin-marker")),
            "{tool} {why}: a vendor marker leaked into the person's home: {after:?}"
        );
        assert_eq!(after, before, "{tool} {why}: person's home changed");
    };

    // Login really starts the stand-in, under the own home.
    let (ok, text) = run_cmd(&["login", tool], true);
    let signed = ok
        && (text.contains(&format!("{tool}: signed in"))
            || text.contains(&format!(
                "{tool}: the sign-in command ended; not proven yet"
            )));
    assert!(signed, "{tool} login: {text}");
    assert!(
        text.contains("open this link in your browser"),
        "{tool} login prints the link line: {text}"
    );
    assert!(
        run.data.join(primary).is_file(),
        "{tool}: the sign-in lands at the earlier build's path"
    );
    check_home("login");
    let log = fs::read_to_string(&standin_log).unwrap();
    let own_home = run.data.join(format!("logins/{runtime}/home"));
    assert!(
        log.contains("argv=")
            && log
                .split("argv=")
                .skip(1)
                .any(|block| block.contains("login")
                    && block.contains(&format!("HOME={}", own_home.display()))),
        "{tool}: no login run under the own home in the stand-in log: {log}"
    );
    assert!(
        log.contains("BROWSER=/bin/true"),
        "{tool}: the vendor start keeps no browser: {log}"
    );
    if tool != "agy" {
        let store = run.data.join(format!("logins/{runtime}"));
        assert!(
            log.contains(&format!("{var}={}", store.display())),
            "{tool}: the vendor variable names the own store: {log}"
        );
    }
    assert!(
        !log.contains(&home.to_string_lossy().into_owned()),
        "{tool}: the stand-in saw the person's home: {log}"
    );

    // With the sign-in, setup admits, discovers and finishes.
    let (ok, text) = run_cmd(
        &[
            "setup",
            "--defaults",
            "--confirm",
            "--actor",
            "human:test",
            "--runtime",
            runtime,
            "--json",
        ],
        false,
    );
    assert!(
        text.contains(&format!("\"status\":\"ready\",\"tool\":\"{tool}\"")),
        "{tool} setup admits: {text}"
    );
    assert!(
        text.contains(r#""ok":true,"step":"models""#),
        "{tool} setup discovers: {text}"
    );
    assert!(ok, "{tool} setup finishes: {text}");
    check_home("setup");

    // Models lists what the discovery read from the stand-in: the
    // catalog content proves the stand-in ran.
    let (ok, text) = run_cmd(&["models", "list"], false);
    assert!(ok, "{tool} models list: {text}");
    assert!(
        text.contains(slug),
        "{tool}: models list lacks the stand-in's slug {slug}: {text}"
    );
    check_home("models");

    // Usage needs a project: open the fixture checkout first.
    {
        let mut seed = wefton_testkit::command_from("/bin/sh");
        seed.env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&repo)
            .args([
                "-c",
                "git init -q -b main && git -c user.name=test -c user.email=t@example.invalid commit --allow-empty -qm initial",
            ]);
        assert!(
            crate::harness::ext::run_command_timeout(&mut seed, Duration::from_secs(20))
                .unwrap()
                .status
                .success()
        );
    }
    // Approve the fixture root for the real `project open`.
    {
        use std::os::unix::fs::PermissionsExt;
        let sandbox = run.data.join("sandbox");
        fs::create_dir_all(&sandbox).unwrap();
        let approved = sandbox.join("approved-roots.json");
        let root = fs::canonicalize(run.home.path()).unwrap();
        let data_root = fs::canonicalize(&run.data).unwrap();
        fs::write(
            &approved,
            serde_json::json!({"write": [root.to_str().unwrap(), data_root.to_str().unwrap()]})
                .to_string(),
        )
        .unwrap();
        fs::set_permissions(&approved, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let repo_str = fs::canonicalize(&repo)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let (ok, text) = run_cmd(
        &[
            "project",
            "open",
            "--repo",
            repo_str.as_str(),
            "--actor",
            "human:test",
        ],
        false,
    );
    assert!(ok, "{tool} project open: {text}");
    check_home("project");

    // Usage engages the signed-in vendor; the home stays clean.
    let (ok, text) = run_cmd(&["usage", "status"], false);
    assert!(ok, "{tool} usage status: {text}");
    assert!(
        text.contains(runtime),
        "{tool}: usage status names no {runtime} row: {text}"
    );
    check_home("usage");

    // Logout really starts the stand-in and takes the sign-in back.
    let (ok, text) = run_cmd(&["login", "logout", tool], false);
    assert!(ok, "{tool} logout: {text}");
    assert!(
        !run.data.join(primary).exists(),
        "{tool}: logout takes the sign-in back"
    );
    check_home("logout");
    let log = fs::read_to_string(&standin_log).unwrap();
    assert!(
        log.split("argv=").skip(1).any(|block| block
            .lines()
            .next()
            .is_some_and(|argv| argv.contains("logout"))),
        "{tool}: no logout run in the stand-in log: {log}"
    );

    // Doctor and status start nothing; the home stays byte-identical.
    let (ok, text) = run_cmd(&["doctor", "--no-canary"], false);
    assert!(ok, "{tool} doctor: {text}");
    check_home("doctor");
    let (ok, text) = run_cmd(&["login", "status"], false);
    assert!(ok, "{tool} login status: {text}");
    check_home("status");

    // What no variable moves landed in the own home, like the real
    // programs write it.
    match tool {
        "grok" => assert!(
            own_home
                .join(".grok/runtime/standin-hash/standin-marker")
                .is_file(),
            "{tool}: Grok's runtime write is missing from the own home"
        ),
        "copilot" => assert!(
            own_home.join(".cache/copilot/pkg/standin-marker").is_file(),
            "{tool}: Copilot's cache write is missing from the own home"
        ),
        "agy" => assert!(
            own_home
                .join(".gemini/antigravity-cli/standin-marker")
                .is_file(),
            "{tool}: agy's home write is missing from the own home"
        ),
        _ => {}
    }
    assert_eq!(server.total_hits(), 1, "{tool}");
}

#[test]
fn real_iso_ownjoin_class_codex() {
    ownjoin_class_run("codex");
}

#[test]
fn real_iso_ownjoin_class_muse() {
    ownjoin_class_run("muse");
}

#[test]
fn real_iso_ownjoin_class_agy() {
    ownjoin_class_run("agy");
}

#[test]
fn real_iso_ownjoin_class_grok() {
    ownjoin_class_run("grok");
}

#[test]
fn real_iso_ownjoin_class_copilot() {
    ownjoin_class_run("copilot");
}

/// A codex stand-in that signs in both ways: with `--device-auth` it
/// writes the sign-in at once; otherwise it listens on localhost,
/// prints the link, runs `$BROWSER` (wefton points it at a harmless
/// program), and finishes when the link is opened.
fn codex_callback_script(version: &str) -> Vec<u8> {
    let login = r#"#!/bin/sh
if [ "$1" = debug ] && [ "$2" = models ]; then
    echo '{"models":[{"slug":"gpt-5.6-terra","supported_reasoning_levels":[{"effort":"high"}]}]}'
    exit 0
fi
if [ -n "$WEFTON_TEST_STANDIN_LOG" ]; then { echo "argv=$*"; echo "HOME=$HOME"; echo "BROWSER=${BROWSER-unset}"; echo "CODEX_HOME=${CODEX_HOME-unset}"; } >> "$WEFTON_TEST_STANDIN_LOG"; fi
saw_login=0
saw_device=0
saw_status=0
for arg in "$@"; do
    if [ "$arg" = login ]; then saw_login=1; fi
    if [ "$arg" = logout ]; then saw_logout=1; fi
    if [ "$arg" = --device-auth ]; then saw_device=1; fi
    if [ "$arg" = --status ]; then saw_status=1; fi
done
if [ "$saw_logout" = 1 ]; then
    file="${CODEX_HOME:-$HOME/.codex}/auth.json"
    rm -f "$file"
    exit 0
fi
if [ "$saw_login" = 1 ]; then
    file="${CODEX_HOME:-$HOME/.codex}/auth.json"
    if [ "$saw_status" = 1 ]; then test -s "$file"; exit $?; fi
    mkdir -p "$(dirname "$file")"
    if [ "$saw_device" = 1 ]; then
        echo '{}' > "$file"
        exit 0
    fi
    export CODEX_STANDIN_AUTH="$file"
    export CODEX_STANDIN_URLDIR="$(dirname "$WEFTON_TEST_STANDIN_LOG")"
    exec python3 -c '
import os, socket, subprocess, sys
auth = os.environ["CODEX_STANDIN_AUTH"]
urldir = os.environ["CODEX_STANDIN_URLDIR"]
server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", 0))
server.listen(1)
server.settimeout(25)
url = "http://127.0.0.1:%d/callback?code=standin-code" % server.getsockname()[1]
with open(os.path.join(urldir, "codex-callback-url"), "w") as file:
    file.write(url)
print("finish sign-in at the printed link: " + url, flush=True)
browser = os.environ.get("BROWSER") or "true"
subprocess.run([browser, url])
conn, _ = server.accept()
conn.settimeout(10)
request = b""
while b"\r\n\r\n" not in request and len(request) < 65536:
    chunk = conn.recv(4096)
    if not chunk:
        break
    request += chunk
conn.sendall(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok")
conn.close()
if b"/callback?code=" not in request:
    sys.exit(3)
with open(auth, "w") as file:
    file.write("{}")
'
fi
for arg in "$@"; do
    if [ "$arg" = models ]; then
        echo '{"models":[{"slug":"gpt-5","display_name":"GPT-5"}]}'
        exit 0
    fi
done
"#;
    String::from_utf8(codex_script(version))
        .unwrap()
        .replacen("#!/bin/sh\n", login, 1)
        .into_bytes()
}

/// With a home of wefton's own the vendor program never
/// opens a browser itself, and both codex ways still work: the
/// localhost callback (the person opens the printed link by hand)
/// and the pasted code.
#[test]
#[allow(unsafe_code)]
fn real_iso_ownjoin_codex_sign_in_ways() {
    use std::io::{Read, Write};
    use std::os::unix::fs::symlink;
    use std::os::unix::process::CommandExt;
    let tool = "codex";
    let runtime = "openai.codex";
    let fixture = codex_fixture();
    let script = codex_callback_script(fixture.table_version);
    let body = fixture_tarball(&fixture, &script);
    let server = Router::start(HashMap::from([(
        "/package".into(),
        Route::Bytes(body.clone()),
    )]));
    let table = table_for(&fixture, &format!("{}/package", server.url), &body);
    let list = vendor_list(&fixture, &script, &body);
    let mut run = Run::open(&fixture, &table, &signed_envelope(&list));
    run.data = run.data.join("ways data");
    let home = run.home.path().join("person");
    let bin = run.home.path().join("bin");
    let repo = run.home.path().join("repo");
    for dir in [&home, &bin, &repo] {
        fs::create_dir(dir).unwrap();
    }
    symlink(wefton_binary(), bin.join("wefton")).unwrap();
    let decoy = home.join(".codex/auth.json");
    fs::create_dir_all(decoy.parent().unwrap()).unwrap();
    fs::write(&decoy, "PERSON-CODEX-DO-NOT-TOUCH").unwrap();
    let standin_log = run.data.join("standin-log");
    let url_file = run.data.join("codex-callback-url");
    let port = server.url.rsplit_once(':').unwrap().1.to_owned();
    let base_env = |command: &mut std::process::Command, display: bool| {
        command
            .current_dir(&repo)
            .env_clear()
            .env("HOME", &home)
            .env("USER", "tester")
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("WEFTON_LANG", "en")
            .env("WEFTON_RUNNER_AUTO_START", "0")
            .env("WEFTON_TEST_FETCH_TABLE", &run.table_file)
            .env("WEFTON_TEST_RUNTIME_LIST", "sr-rp-05")
            .env(
                "WEFTON_RUNTIME_LIST_URL",
                format!("file://{}", run.list_file.display()),
            )
            .env("WEFTON_TEST_SIGNED_FETCH_PORT", &port)
            .env("WEFTON_TEST_STANDIN_LOG", &standin_log)
            .env("CODEX_HOME", home.join(".codex"));
        if display {
            command.env("DISPLAY", ":9");
        }
    };
    let run_cmd = |args: &[&str]| {
        let mut command = wefton_testkit::command_from(wefton_binary());
        command.args(args).args(["--data-dir"]).arg(&run.data);
        base_env(&mut command, false);
        let output =
            crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(120))
                .unwrap();
        let mut text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        (output.status.success(), text)
    };
    let (ok, text) = run_cmd(&[
        "setup",
        "fetch",
        "--runtime",
        runtime,
        "--actor",
        "human:test",
    ]);
    assert!(ok, "setup fetch: {text}");
    let (_, text) = run_cmd(&[
        "setup",
        "--defaults",
        "--confirm",
        "--actor",
        "human:test",
        "--runtime",
        runtime,
        "--json",
    ]);
    assert!(text.contains(r#""admissionPassed":true"#), "setup: {text}");
    let before = snapshot_home(&home);

    let model_revision = || {
        use wefton_state_ports::store::StorePort;
        crate::harness::review_loop::bind(&run.data)
            .get("runtime-model-lists", runtime)
            .unwrap()
            .unwrap()
            .version
    };
    let before_login = model_revision();
    // The code way (headless): the stand-in writes the sign-in.
    let mut pty = wefton_testkit::command_from("/usr/bin/script");
    pty.args([
        "-qefc",
        &format!(
            "wefton login {tool} --data-dir {}",
            quote(run.data.to_str().unwrap())
        ),
        "/dev/null",
    ]);
    base_env(&mut pty, false);
    let output =
        crate::harness::ext::run_command_timeout(&mut pty, Duration::from_secs(60)).unwrap();
    let text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
    assert!(
        output.status.success() && text.contains(&format!("{tool}: signed in")),
        "code way: {text}"
    );
    let primary = run.data.join("logins/openai.codex/auth.json");
    assert!(primary.is_file(), "the code way signs in");
    assert!(
        model_revision() > before_login,
        "a new login must read models again"
    );
    let log = fs::read_to_string(&standin_log).unwrap();
    assert!(
        log.split("argv=").skip(1).any(|block| block
            .lines()
            .next()
            .is_some_and(|argv| argv.contains("login") && argv.contains("--device-auth"))),
        "the code way runs --device-auth: {log}"
    );
    let (ok, text) = run_cmd(&["login", "logout", tool]);
    assert!(ok && !primary.exists(), "logout resets: {text}");

    // The browser way (a display): the stand-in prints the link and
    // finishes when the person opens it; `$BROWSER` stays harmless.
    let _ = fs::remove_file(&url_file);
    let mut pty = wefton_testkit::command_from("/usr/bin/script");
    pty.args([
        "-qefc",
        &format!(
            "wefton login {tool} --data-dir {}",
            quote(run.data.to_str().unwrap())
        ),
        "/dev/null",
    ]);
    base_env(&mut pty, true);
    pty.process_group(0);
    let mut child = pty.spawn().unwrap();
    let group = i32::try_from(child.id()).unwrap();
    assert!(group > 1, "the login child must have its own group");
    let end = std::time::Instant::now() + Duration::from_secs(50);
    let url = loop {
        if let Ok(url) = fs::read_to_string(&url_file)
            && url.starts_with("http://127.0.0.1:")
        {
            break url;
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            panic!("login ended before printing the link");
        }
        if std::time::Instant::now() >= end {
            // SAFETY: this group was created for this child, not the test runner.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = child.wait();
            panic!("the stand-in printed no link");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // The person opens the printed link in their browser.
    let port: u16 = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap();
    let mut conn = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_secs(10),
    )
    .unwrap();
    conn.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    conn.write_all(b"GET /callback?code=standin-code HTTP/1.0\r\nHost: x\r\n\r\n")
        .unwrap();
    let mut answer = Vec::new();
    conn.read_to_end(&mut answer).unwrap();
    assert!(answer.starts_with(b"HTTP/1.0 200"), "callback: {answer:?}");
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= end {
            // SAFETY: this group was created for this child, not the test runner.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = child.wait();
            panic!("login did not finish after the callback");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "the callback way signs in");
    assert!(primary.is_file(), "the callback way writes the sign-in");
    let log = fs::read_to_string(&standin_log).unwrap();
    let own_home = run.data.join("logins/openai.codex/home");
    assert!(
        log.split("argv=").skip(1).any(|block| {
            block
                .lines()
                .next()
                .is_some_and(|argv| argv.contains("login") && !argv.contains("--device-auth"))
                && block.contains(&format!("HOME={}", own_home.display()))
                && block.contains("BROWSER=/bin/true")
        }),
        "the callback way runs login under the own home with no browser: {log}"
    );
    assert!(
        !log.contains(&home.to_string_lossy().into_owned()),
        "the stand-in saw the person's home: {log}"
    );
    assert_eq!(snapshot_home(&home), before, "person's home changed");
}
