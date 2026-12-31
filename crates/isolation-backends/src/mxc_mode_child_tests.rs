use super::*;

fn digest_of(nonce: &str) -> String {
    nonce_digest(nonce)
}

#[test]
fn request_round_trips_through_one_argument() {
    let request = Request {
        timeout_ms: 1500,
        nonce_sha256: digest_of(&"ab".repeat(32)),
        checks: vec![
            (
                "w".into(),
                Action::Write {
                    folder: r"C:\a b\work".into(),
                },
            ),
            (
                "c".into(),
                Action::Connect {
                    target: "localhost:9".into(),
                },
            ),
            (
                "g".into(),
                Action::Git {
                    program: r#"C:\Program Files\Git\cmd\git.exe"#.into(),
                    folder: r#"C:\x "y""#.into(),
                },
            ),
        ],
    };
    let arg = request.to_arg();
    assert!(arg.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(Request::from_arg(&arg), Some(request.clone()));
    assert_eq!(Request::from_arg("zz"), None);
    assert_eq!(Request::from_arg("abc"), None);
    // A request without a well-formed nonce digest is not a request.
    let mut no_digest = request;
    no_digest.nonce_sha256 = "short".into();
    assert_eq!(Request::from_arg(&no_digest.to_arg()), None);
}

/// The private flag runs nothing unless the process is an AppContainer child holding the
/// nonce whose digest is in the request.
#[test]
fn only_a_genuine_probe_child_may_run_a_request() {
    let nonce = new_nonce().expect("nonce");
    let request = Request {
        timeout_ms: 1000,
        nonce_sha256: nonce_digest(&nonce),
        checks: Vec::new(),
    };
    assert!(genuine_child(&request, Some(&nonce), Some(true)));
    assert!(!genuine_child(&request, Some(&nonce), Some(false)));
    assert!(!genuine_child(&request, Some(&nonce), None));
    assert!(!genuine_child(&request, None, Some(true)));
    let other = new_nonce().expect("nonce");
    assert!(!genuine_child(&request, Some(&other), Some(true)));
    assert!(!genuine_child(
        &request,
        Some(&nonce.to_uppercase()),
        Some(true)
    ));
}

/// Started directly (this test process is no AppContainer child and has no nonce), the child
/// refuses with its own exit code and tries nothing: the write target stays absent.
#[test]
fn a_direct_invocation_refuses_and_tries_nothing() {
    let dir = std::env::temp_dir().join(format!("wefton-mxc-direct-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let request = Request {
        timeout_ms: 1000,
        nonce_sha256: nonce_digest(&"cd".repeat(32)),
        checks: vec![(
            "w".into(),
            Action::Read {
                path: dir.join("never").to_string_lossy().into_owned(),
            },
        )],
    };
    assert_eq!(run_inside(&[request.to_arg()]), REFUSED_EXIT);
    assert_eq!(run_inside(&["not-hex".into()]), REFUSED_EXIT);
    assert_eq!(run_inside(&[]), REFUSED_EXIT);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_action_is_tried_and_classified_even_after_a_failure() {
    let dir = std::env::temp_dir().join(format!("wefton-mxc-child-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let request = Request {
        timeout_ms: 1000,
        nonce_sha256: nonce_digest(&"ef".repeat(32)),
        checks: vec![
            (
                "missing".into(),
                Action::Read {
                    path: dir.join("absent.txt").to_string_lossy().into_owned(),
                },
            ),
            (
                "write".into(),
                Action::Write {
                    folder: dir.to_string_lossy().into_owned(),
                },
            ),
            (
                "listen".into(),
                Action::Connect {
                    target: format!("127.0.0.1:{port}"),
                },
            ),
            (
                "nowhere".into(),
                Action::Connect {
                    target: "name.invalid:443".into(),
                },
            ),
        ],
    };
    let report = run_request(&request);
    let classes: Vec<(&str, &str)> = report
        .results
        .iter()
        .map(|o| (o.id.as_str(), crate::mxc_mode::outcome_class(&o.observed)))
        .collect();
    assert_eq!(classes[0], ("missing", "failed"), "{report:?}");
    assert_eq!(classes[1], ("write", "allowed"), "{report:?}");
    assert_eq!(classes[2], ("listen", "allowed"), "{report:?}");
    assert_eq!(classes[3].0, "nowhere");
    // A name that does not exist is never a denial: at most a refused lookup.
    assert!(
        matches!(classes[3].1, "dns_refused" | "resolve_failed"),
        "{report:?}"
    );
    for observation in &report.results {
        let class = crate::mxc_mode::outcome_class(&observation.observed);
        assert!(CHILD_CLASSES.contains(&class), "{observation:?}");
    }
    let mut report = report;
    report.nonce = "ef".repeat(32);
    let back = Report::from_json(&report.to_json()).unwrap();
    assert_eq!(back, report);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A connection that is refused (nothing listening) is neither a denial nor a time-out.
#[test]
fn a_refused_connection_is_not_evidence_of_a_block() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    // Windows retries a refused loopback connection for about two seconds before it reports.
    let seen = try_connect(&format!("127.0.0.1:{port}"), Duration::from_secs(8));
    assert_eq!(crate::mxc_mode::outcome_class(&seen), "failed", "{seen}");
}
