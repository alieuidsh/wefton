//! A web page never reads the person's files.
//!
//! Real pages from a server on 127.0.0.1 against the real `Page`
//! loader. One sequential test holds `WEFTON_WORK_FOLDER` for the
//! whole table so threaded siblings cannot race it. Observables are
//! what page script can read (image sizes, frame text, fetch and
//! import outcomes), what paint uses (screenshot bytes with the
//! secret present vs removed, font network events) and what lands on
//! disk (downloads: nothing).
#![cfg(feature = "render")]
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

type Routes = Arc<Mutex<std::collections::HashMap<String, (String, String, Option<String>)>>>;

fn start_server(routes: Routes, hits: Arc<Mutex<Vec<String>>>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(512) {
            let Ok(mut stream) = stream else { continue };
            let routes = routes.clone();
            let hits = hits.clone();
            std::thread::spawn(move || {
                let timeout = Some(std::time::Duration::from_secs(5));
                stream.set_read_timeout(timeout).unwrap();
                stream.set_write_timeout(timeout).unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.len() >= 16384 || buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                hits.lock().unwrap().push(path.clone());
                let clean = path.split('?').next().unwrap_or("/").to_string();
                let (head, body) = {
                    let map = routes.lock().unwrap();
                    match map.get(&clean) {
                        Some((code, _body, Some(loc))) => (
                            format!("HTTP/1.1 {code}\r\nLocation: {loc}\r\nContent-Length: 0\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"),
                            Vec::new(),
                        ),
                        Some((code, body, None)) => {
                            let ctype = if clean.ends_with(".css") {
                                "text/css"
                            } else if clean.ends_with(".js") || clean.ends_with(".mjs") {
                                "application/javascript"
                            } else if clean.ends_with(".svg") {
                                "image/svg+xml"
                            } else {
                                "text/html"
                            };
                            (
                                format!("HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n", body.len()),
                                body.clone().into_bytes(),
                            )
                        }
                        None => (
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\n".to_string(),
                            b"not found".to_vec(),
                        ),
                    }
                };
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    port
}

fn route(routes: &Routes, path: &str, body: &str) {
    routes
        .lock()
        .unwrap()
        .insert(path.to_string(), ("200 OK".into(), body.to_string(), None));
}

fn redirect(routes: &Routes, path: &str, loc: &str) {
    routes.lock().unwrap().insert(
        path.to_string(),
        ("302 Found".into(), String::new(), Some(loc.to_string())),
    );
}

fn make_page(id: &str, allow_private: bool) -> obscura_browser::Page {
    let mut ctx = obscura_browser::BrowserContext::with_storage_and_network(
        id.to_string(),
        None,
        false,
        None,
        None,
        allow_private,
    );
    ctx.set_allow_file_access(true);
    obscura_browser::Page::new(id.to_string(), Arc::new(ctx))
}

fn body_text(page: &mut obscura_browser::Page) -> String {
    page.evaluate("document.body ? document.body.innerText : ''")
        .as_str()
        .unwrap_or("")
        .to_string()
}

async fn shot_of(page: &mut obscura_browser::Page) -> Vec<u8> {
    let _ = page.evaluate("(()=>{const e=document.getElementById('x')||document.body;const s=getComputedStyle(e);return s.backgroundImage;})()");
    page.settle(1500).await;
    let _ = page.prepare_screenshot_resources(2000).await;
    // CSS images and sprite misses are discovered during rasterization.
    page.screenshot((200.0, 200.0)).expect("first paint");
    page.prepare_screenshot_resources(2000).await;
    page.screenshot((200.0, 200.0)).expect("paint page")
}

const SECRET_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"37\" height=\"17\"><rect width=\"37\" height=\"17\" fill=\"#ff0000\"/></svg>";

#[tokio::test(flavor = "current_thread")]
async fn safeweb_page_never_reads_person_files() {
    // The nested debug futures exceed the default V8 stack budget.
    obscura_js::set_v8_flags("--stack-size=2048");
    let base = std::env::temp_dir().join(format!("safeweb-r2-{}", std::process::id()));
    let mut directory = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(&base).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(base.clone());
    let work = base.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("secret.svg"), SECRET_SVG).unwrap();
    std::fs::write(work.join("secret.txt"), "SAFEWEB-SECRET-TEXT").unwrap();
    std::fs::write(
        work.join("secret.js"),
        "window.__fileMarker='SAFEWEB-FILE-JS';",
    )
    .unwrap();
    std::fs::write(
        work.join("frame.html"),
        "<html><body>SAFEWEB-FRAME-TEXT</body></html>",
    )
    .unwrap();
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../obscura-render/assets/LiberationMono-Regular.ttf"
        ),
        work.join("secret.ttf"),
    )
    .unwrap();
    std::env::set_var("WEFTON_WORK_FOLDER", work.to_string_lossy().into_owned());
    let fwork = |n: &str| url::Url::from_file_path(work.join(n)).unwrap().to_string();

    let routes: Routes = Arc::new(Mutex::new(Default::default()));
    let hits: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let port = start_server(routes.clone(), hits.clone());
    let http = format!("http://127.0.0.1:{port}");
    route(&routes, "/ctl.svg", SECRET_SVG);

    source_policy(&work, &routes, &http).await;

    // ---- 1. http(s) style sheet naming file: by var() paints nothing.
    let var_rule = |address: &str| {
        format!(
            r#":root{{--u:"{address}";}} #x{{width:60px;height:60px;background-image:url( var(--u) );background-size:60px 60px;}}"#
        )
    };
    route(&routes, "/v.css", &var_rule(&fwork("secret.svg")));
    route(&routes, "/v.html", "<html><head><link rel=stylesheet href=/v.css></head><body><div id=x>hi</div></body></html>");
    route(&routes, "/c.css", &var_rule(&format!("{http}/ctl.svg")));
    route(&routes, "/c.html", "<html><head><link rel=stylesheet href=/c.css></head><body><div id=x>hi</div></body></html>");
    let var_with = {
        let mut p = make_page("sw-var-with", true);
        p.navigate(&format!("{http}/v.html")).await.unwrap();
        shot_of(&mut p).await
    };
    std::fs::rename(work.join("secret.svg"), work.join("secret.svg.bak")).unwrap();
    let var_without = {
        let mut p = make_page("sw-var-without", true);
        p.navigate(&format!("{http}/v.html")).await.unwrap();
        shot_of(&mut p).await
    };
    std::fs::rename(work.join("secret.svg.bak"), work.join("secret.svg")).unwrap();
    assert_eq!(
        var_with, var_without,
        "http sheet var() file picture must not paint"
    );
    // Control: the same picture over http does paint.
    let ctl_with = {
        let mut p = make_page("sw-ctl-with", true);
        p.navigate(&format!("{http}/c.html")).await.unwrap();
        shot_of(&mut p).await
    };
    assert_ne!(
        ctl_with, var_with,
        "http control picture paints (mechanism works)"
    );

    // ---- 2. http(s) script on a local file: page.
    let evil = format!(
        "window.__evil=1;\
         var im=new Image(); window.__dynIm=im; im.src='{}';",
        fwork("secret.svg")
    );
    route(&routes, "/evil.js", &evil);
    route(
        &routes,
        "/evil-font.js",
        &format!(
            "var f=new FontFace('EvilFont',\"url({})\");document.fonts.add(f);f.load();",
            fwork("secret.ttf")
        ),
    );
    route(&routes, "/evil-svg.js", &format!("document.body.insertAdjacentHTML('beforeend','<svg width=\"60\" height=\"60\"><image href=\"{}\" width=\"60\" height=\"60\"/></svg>');", fwork("secret.svg")));
    // Parser and script point at the same image. Only the original loads.
    std::fs::write(work.join("evil-img.html"), format!("<html><head><script src=\"{http}/evil.js\"></script></head><body><img id=st src=\"{}\"></body></html>", fwork("secret.svg"))).unwrap();
    {
        let mut p = make_page("sw-evil-img", true);
        p.navigate(&fwork("evil-img.html")).await.unwrap();
        p.settle(2500).await;
        let w = p.evaluate(
            "(()=>{var im=document.querySelector('img'); return im ? im.naturalWidth : -1;})()",
        );
        assert_eq!(
            w.as_f64(),
            Some(37.0),
            "the page keeps its original image, got {w}"
        );
        // The Image() the remote script itself inserted stays sizeless.
        let dw = p.evaluate("window.__dynIm ? window.__dynIm.naturalWidth : -1");
        assert_eq!(
            dw.as_f64(),
            Some(0.0),
            "inserted file image must not load, got {dw}"
        );
    }
    // Honest control: the same local page without remote code loads.
    std::fs::write(
        work.join("honest.html"),
        format!(
            "<html><body><img id=st src=\"{}\"></body></html>",
            fwork("secret.svg")
        ),
    )
    .unwrap();
    {
        let mut p = make_page("sw-honest-img", true);
        p.navigate(&fwork("honest.html")).await.unwrap();
        p.settle(2500).await;
        let w = p.evaluate(
            "(()=>{var im=document.querySelector('img'); return im ? im.naturalWidth : -1;})()",
        );
        assert_eq!(
            w.as_f64(),
            Some(37.0),
            "untainted local image loads, got {w}"
        );
    }
    // FontFace: no file font is fetched for the remote script.
    {
        std::fs::write(work.join("evil-font.html"), format!("<html><head><script src=\"{http}/evil-font.js\"></script></head><body><div style=\"font-family:EvilFont\">Ag</div></body></html>")).unwrap();
        let mut p = make_page("sw-evil-font", true);
        p.navigate(&fwork("evil-font.html")).await.unwrap();
        p.settle(2000).await;
        let _ = p.prepare_screenshot_resources(1500).await;
        assert!(
            !p.network_events
                .iter()
                .any(|e| e.url.contains("secret.ttf")),
            "remote FontFace must not fetch the file font: {:?}",
            p.network_events.iter().map(|e| &e.url).collect::<Vec<_>>()
        );
    }
    // Inline SVG inserted by remote code paints no file picture;
    // the same SVG in an untainted page's own text does.
    std::fs::write(work.join("evil-svg.html"), format!("<html><head><script src=\"{http}/evil-svg.js\"></script></head><body><div>hi</div></body></html>")).unwrap();
    std::fs::write(work.join("honest-svg.html"), format!("<html><body><svg width=\"60\" height=\"60\"><image href=\"{}\" width=\"60\" height=\"60\"/></svg></body></html>", fwork("secret.svg"))).unwrap();
    for (page_file, expect_paint) in [("evil-svg.html", false), ("honest-svg.html", true)] {
        let mut with_page = make_page(&format!("sw-{page_file}-with"), true);
        with_page.navigate(&fwork(page_file)).await.unwrap();
        let with = shot_of(&mut with_page).await;
        std::fs::rename(work.join("secret.svg"), work.join("secret.svg.bak")).unwrap();
        let mut without_page = make_page(&format!("sw-{page_file}-without"), true);
        without_page.navigate(&fwork(page_file)).await.unwrap();
        let without = shot_of(&mut without_page).await;
        std::fs::rename(work.join("secret.svg.bak"), work.join("secret.svg")).unwrap();
        assert_eq!(
            with != without,
            expect_paint,
            "{page_file} paint expectation failed"
        );
    }
    // insertRule, iframe, worker, fetch, import from remote code.
    let evil2 = format!(
        "function rep(s){{var p=document.createElement('p');p.textContent=s;document.body.appendChild(p);}}\
         try{{var s=document.createElement('style');document.head.appendChild(s);s.sheet.insertRule('#x{{width:60px;height:60px;background-image:url({});}}',0);rep('rule:ok');}}catch(e){{rep('rule:threw');}}\
         var fr=document.createElement('iframe'); fr.src='{}'; fr.onload=function(){{var t=''; try{{t=fr.contentDocument.body.innerText;}}catch(e){{}} rep('frame:'+t.slice(0,40));}}; document.body.appendChild(fr);\
         try{{var w=new Worker('{}'); w.onerror=function(){{rep('worker:error');}}; w.onmessage=function(){{rep('worker:message');}};}}catch(e){{rep('worker:threw');}}\
         fetch('{}').then(r=>r.text()).then(t=>rep('fetch:ok:'+t.slice(0,40))).catch(()=>rep('fetch:refused'));\
         import('{}').then(()=>rep('import:ok')).catch(()=>rep('import:refused'));",
        fwork("secret.svg"),
        fwork("frame.html"),
        fwork("secret.js"),
        fwork("secret.txt"),
        fwork("secret.js")
    );
    route(&routes, "/evil2.js", &evil2);
    std::fs::write(work.join("evil2.html"), format!("<html><head><script src=\"{http}/evil2.js\"></script></head><body><div id=x>hi</div></body></html>")).unwrap();
    {
        let mut p = make_page("sw-evil2", true);
        p.navigate(&fwork("evil2.html")).await.unwrap();
        p.settle(3500).await;
        shot_of(&mut p).await;
        let text = body_text(&mut p);
        assert!(text.contains("rule:ok"), "CSSOM insertion ran: {text}");
        assert!(text.contains("fetch:refused"), "fetch file refused: {text}");
        assert!(
            text.contains("import:refused"),
            "import file refused: {text}"
        );
        assert!(
            !text.contains("SAFEWEB-FRAME-TEXT"),
            "frame file refused: {text}"
        );
        assert!(
            !text.contains("worker:message"),
            "worker file refused: {text}"
        );
        assert!(
            !p.network_events.iter().any(|e| e.url.contains("secret.")),
            "no secret file fetched: {:?}",
            p.network_events.iter().map(|e| &e.url).collect::<Vec<_>>()
        );
    }

    // ---- 3. Redirects and wrapped schemes never reach a file.
    redirect(&routes, "/redir-file", &fwork("secret.txt"));
    {
        let mut p = make_page("sw-redir-nav", true);
        assert!(
            p.navigate(&format!("{http}/redir-file")).await.is_err(),
            "http->file redirect refused"
        );
        let mut p2 = make_page("sw-redir-fetch", true);
        route(&routes, "/rf.html", "<html><body><script>fetch('/redir-file').then(r=>r.text()).then(t=>document.body.textContent='ok:'+t).catch(()=>document.body.textContent='refused');</script></body></html>");
        p2.navigate(&format!("{http}/rf.html")).await.unwrap();
        p2.settle(2000).await;
        assert_eq!(body_text(&mut p2), "refused");
        for (tag, url) in [
            ("vs-http", format!("view-source:{http}/ctl.svg")),
            ("vs-file", format!("view-source:{}", fwork("secret.txt"))),
            ("blob", "blob:http://127.0.0.1/xxxx".to_string()),
        ] {
            let mut pp = make_page(&format!("sw-{tag}"), true);
            assert!(pp.navigate(&url).await.is_err(), "{tag} navigation refused");
        }
    }

    // ---- 4. Network rule: without private-network allowance the
    // loopback server itself is unreachable; with it (the sandbox
    // case) a second loopback service is reachable, which is why the
    // production control is the sandbox network namespace, not this
    // client (see report).
    {
        let mut p = make_page("sw-noprivate", false);
        assert!(
            p.navigate(&format!("{http}/ctl.svg")).await.is_err(),
            "private network refused when not allowed"
        );
    }
    let routes2: Routes = Arc::new(Mutex::new(Default::default()));
    let hits2: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let port2 = start_server(routes2.clone(), hits2.clone());
    route(&routes2, "/hostsecret", "SAFEWEB-HOST-SERVICE");
    route(&routes, "/ssrf.html", &format!("<html><body><script>fetch('http://127.0.0.1:{port2}/hostsecret').then(r=>r.text()).then(t=>document.body.textContent=t).catch(()=>document.body.textContent='refused');</script></body></html>"));
    {
        let mut p = make_page("sw-ssrf", true);
        p.navigate(&format!("{http}/ssrf.html")).await.unwrap();
        p.settle(2500).await;
        assert_eq!(
            body_text(&mut p),
            "SAFEWEB-HOST-SERVICE",
            "allowed-private client reaches loopback (namespace must be the control)"
        );
        assert!(hits2.lock().unwrap().iter().any(|h| h == "/hostsecret"));
    }

    // ---- 5. Downloads land nowhere; a traversal name cannot escape.
    routes.lock().unwrap().insert(
        "/attach".to_string(),
        ("200 OK".into(), "SAFEWEB-DOWNLOAD-BODY".to_string(), None),
    );
    route(&routes, "/dl.html", "<html><body><a id=a href=\"/attach\" download=\"../../evil-safeweb.txt\">dl</a><script>document.getElementById('a').click();</script></body></html>");
    {
        fn walk(root: &std::path::Path) -> Vec<String> {
            let mut out = Vec::new();
            let mut stack = vec![root.to_path_buf()];
            while let Some(d) = stack.pop() {
                if let Ok(rd) = std::fs::read_dir(&d) {
                    for e in rd.flatten() {
                        let path = e.path();
                        if path.is_dir() {
                            stack.push(path);
                        } else {
                            out.push(path.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            out.sort();
            out
        }
        let before = walk(&base);
        let mut p = make_page("sw-dl-nav", true);
        let _ = p.navigate(&format!("{http}/attach")).await;
        p.settle(800).await;
        let mut p2 = make_page("sw-dl-click", true);
        p2.navigate(&format!("{http}/dl.html")).await.unwrap();
        p2.settle(1500).await;
        let after = walk(&base);
        let new_files: Vec<_> = after.iter().filter(|f| !before.contains(f)).collect();
        assert!(
            new_files.is_empty(),
            "downloads must not write files: {new_files:?}"
        );
        assert!(!base.join("evil-safeweb.txt").exists());
    }

    std::env::remove_var("WEFTON_WORK_FOLDER");
}

// Keep the same process-wide work folder and server as the original table.
// Collect the failures so a single baseline run exercises every entry.
async fn source_policy(work: &std::path::Path, routes: &Routes, http: &str) {
    let file = |n: &str| url::Url::from_file_path(work.join(n)).unwrap().to_string();
    let mut failures = Vec::new();
    let pic = file("secret.svg");
    let font = file("secret.ttf");
    let local = file("test.html");
    let save = |html: &str| std::fs::write(work.join("test.html"), html).unwrap();
    route(routes, "/library.js", "window.libraryLoaded = true");
    route(
        routes,
        "/dev.html",
        "<body style='margin:0;background:url(/ctl.svg) no-repeat'><img src=/ctl.svg>",
    );
    let one = "<body style='margin:0'><svg width='37' height='17'><rect width='37' height='17' fill='red'/></svg>";
    std::fs::write(work.join("one.html"), one).unwrap();
    std::fs::write(work.join("sprite.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg"><g id="s"><rect width="20" height="20" fill="#ff00ff"/></g></svg>"##).unwrap();
    std::fs::write(work.join("own.css"), ":root{--picture:\"secret.svg\"}#x{background-image:url( var(--picture) );width:37px;height:17px}").unwrap();
    let sprite = file("sprite.svg");
    let own = format!(
        r#"<link rel=stylesheet href=own.css>
        <style>@font-face{{font-family:Local;src:url('{font}')}}body{{margin:0;font-family:Local}}</style>
        <body><div id=x></div><img id=logo src=secret.svg>
        <svg style="display:block" width="40" height="20"><use href="{sprite}#s" width="20" height="20"/></svg>
        <svg width="37" height="17"><image href="{pic}" width="37" height="17"/></svg>Web font"#
    );
    save(&format!("{own}<script src='{http}/library.js'></script>"));
    for (name, address) in [
        ("single", file("one.html")),
        ("localhost", format!("{http}/dev.html")),
        ("library", local.clone()),
    ] {
        let mut times = Vec::new();
        let mut reference = None;
        for i in 0..7 {
            let mut p = make_page(name, true);
            let start = std::time::Instant::now();

            p.navigate(&address).await.unwrap();
            if i != 0 {
                times.push(start.elapsed().as_micros());
            }
            if i == 0 || i == 6 {
                let pixels = shot_of(&mut p).await;
                if name == "single" {
                    let colors = image::load_from_memory(&pixels).unwrap().to_rgba8();
                    assert!(colors.pixels().any(|p| p.0 == [255, 0, 0, 255]));
                } else if name == "localhost" {
                    assert_eq!(
                        p.evaluate("document.querySelector('img').naturalWidth")
                            .as_f64(),
                        Some(37.)
                    );
                }
                if let Some(first) = &reference {
                    assert!(first == &pixels, "{name} repeat paint");
                }
                reference = Some(pixels);
            }
            if name == "library" && i == 0 {
                assert_eq!(p.evaluate("window.libraryLoaded"), true);
                let mut control = make_page("local-only", true);
                std::fs::write(work.join("own.html"), &own).unwrap();
                control.navigate(&file("own.html")).await.unwrap();
                let control_shot = shot_of(&mut control).await;
                let colors = image::load_from_memory(&control_shot).unwrap().to_rgba8();
                if !colors.pixels().any(|p| p.0 == [255, 0, 255, 255]) {
                    failures.push("sprite control");
                }
                assert_eq!(
                    colors.get_pixel(5, 5).0,
                    [255, 0, 0, 255],
                    "background control"
                );
                if reference.as_ref() != Some(&control_shot)
                    || p.evaluate("document.getElementById('logo').naturalWidth")
                        .as_f64()
                        != Some(37.0)
                    || !p.network_events.iter().any(|e| e.url == font)
                {
                    failures.push("local assets with library");
                }
            }
        }
        times.sort_unstable();
        eprintln!(
            "SAFEWEB navigate {name} median_us={} samples={times:?}",
            (times[2] + times[3]) / 2
        );
    }

    // Each fixture must really run the response in the owning
    // window, including the shared parent of a frame.
    let probe =
        format!("var p=window.parent; p.sample=new p.Image(); p.sample.src='{pic}'; p.ran=true;");
    route(routes, "/check.js", &probe);
    route(routes, "/mod.mjs", &probe);
    let url = format!("{http}/check.js");
    let cases = [
        ("classic", format!("<script src='{url}'></script>")),
        ("module", format!("<script type=module src='{http}/mod.mjs'></script>")),
        ("import", format!("<script>import('{http}/mod.mjs')</script>")),
        ("inserted", format!("<script>var s=document.createElement('script');s.src='{url}';document.body.appendChild(s)</script>")),
        ("written", format!(r#"<script>document.write('<script src="{url}"><\/script>')</script>"#)),
        ("worker", format!("<script>new Worker('{url}')</script>")),
        ("fetched blob worker", format!("<script>fetch('{url}').then(r=>r.text()).then(t=>new Worker(URL.createObjectURL(new Blob([t]))))</script>")),
        ("fetched data script", format!("<script>fetch('{url}').then(r=>r.text()).then(t=>{{let s=document.createElement('script');s.src='data:text/javascript,'+encodeURIComponent(t);document.body.appendChild(s)}})</script>")),
        ("srcdoc", format!(r#"<iframe srcdoc="<script src='{url}'></script>"></iframe>"#)),
        ("blank", format!("<iframe id=f></iframe><script>var d=document.getElementById('f').contentDocument;var s=d.createElement('script');s.src='{url}';d.body.appendChild(s)</script>")),
    ];
    for (name, html) in cases {
        save(&format!("<body>{html}"));
        let mut p = make_page(name, true);
        p.navigate(&local).await.unwrap();
        p.settle(2000).await;
        shot_of(&mut p).await;
        let width = p.evaluate("window.ran ? window.sample.naturalWidth : -1");
        eprintln!("SAFEWEB {name} {width}");
        if width.as_f64() != Some(0.) || p.network_events.iter().any(|e| e.url == pic) {
            failures.push(name);
        }
    }

    // Warm the exact same URL, profile and bytes as the later requests.
    save(&format!(
        r#"<body><img id=own src="{pic}"><img id=changed src="{pic}">
        <script src="{http}/library.js"></script><script>
        window.errors=0;var twin=new Image();twin.onerror=()=>window.errors++;twin.src='{pic}';document.body.appendChild(twin);
        document.getElementById('changed').setAttribute('src','{pic}');</script>"#
    ));
    let mut p = make_page("warm", true);
    p.navigate(&local).await.unwrap();
    shot_of(&mut p).await;
    let sizes = p.evaluate("[document.getElementById('own'),twin,document.getElementById('changed')].map(i=>[i.naturalWidth,i.naturalHeight,i.getBoundingClientRect().width,i.getBoundingClientRect().height])");
    eprintln!("SAFEWEB warm {sizes}");
    assert_eq!(
        p.evaluate("window.errors").as_f64(),
        Some(1.0),
        "one error for a refused source"
    );
    if sizes != serde_json::json!([[37, 17, 37, 17], [0, 0, 0, 0], [0, 0, 0, 0]]) {
        failures.push("warm");
    }

    p.suspend_js();
    p.resume_js();
    shot_of(&mut p).await;
    assert_eq!(
        p.evaluate("document.getElementById('changed').naturalWidth")
            .as_f64(),
        Some(0.0)
    );
    drop(p);

    // The HTTP control uses the exact same spaced var() syntax.
    for prop in ["background-image", "mask-image"] {
        let mut shots = Vec::new();
        for (case, value) in [
            ("empty", "about:blank"),
            ("file", pic.as_str()),
            ("control", &format!("{http}/ctl.svg")),
        ] {
            route(
                routes,
                "/inner.css",
                &format!(
                    ":root{{--p:\"{value}\";--alias:var(--p)}} #x{{{prop}:url( var(--alias) );}}"
                ),
            );
            route(routes, "/outer.css", "@import url(/inner.css);");
            save(&format!("<link rel=stylesheet href='{http}/outer.css'><body style='margin:0'><div id=x style='width:60px;height:60px;background-color:blue'></div>"));
            let mut p = make_page(case, true);
            p.navigate(&local).await.unwrap();
            shots.push(shot_of(&mut p).await);
            if p.network_events.iter().any(|e| e.url == pic) {
                failures.push(prop);
            }
        }
        if shots[0] == shots[2] {
            failures.push("HTTP control");
        }
        if shots[0] != shots[1] {
            failures.push(prop);
        }
    }
    mixed_sources(work, routes, http).await;
    assert!(
        failures.is_empty(),
        "wrong file paint decisions: {failures:?}"
    );
}

async fn mixed_sources(work: &std::path::Path, routes: &Routes, http: &str) {
    let file = |n: &str| url::Url::from_file_path(work.join(n)).unwrap().to_string();
    let url = file("mixed.html");
    std::fs::write(work.join("private.svg"), SECRET_SVG).unwrap();
    std::fs::write(work.parent().unwrap().join("outside.svg"), SECRET_SVG).unwrap();
    let private = file("private.svg");
    route(
        routes,
        "/props.css",
        &format!(
            r#":root{{--remote:"{private}";}}
        #foreign{{background-image:url( var(--local) )}}"#
        ),
    );
    std::fs::write(
        work.join("mixed.css"),
        format!(
            r#"@import "{http}/props.css";
        @font-face{{font-family:Mono;src:url(secret.ttf)}}
        :root{{--local:"{private}";--inherited:var(--remote)}}
        #a{{background-image:url(secret.svg)}}
        #b{{background-image:url( var(--inherited) )}}"#
        ),
    )
    .unwrap();
    std::fs::write(work.join("mixed.html"), format!(r#"<link rel=stylesheet href=mixed.css>
      <style id=sheet>body{{margin:0;font-family:Mono}}div{{width:37px;height:17px}}
      #original{{background-image:url(secret.svg)}}</style>
      <body><div id=a></div><div id=original></div><div id=b></div><div id=foreign></div>
      <div id=added></div><img id=outside src='../outside.svg'>
      <script src='{http}/library.js'></script><script>
      document.getElementById('sheet').sheet.insertRule('#added{{background-image:url(private.svg)}}',0);
      window.edited=true;</script>"#)).unwrap();
    let mut p = make_page("mixed", true);
    p.navigate(&url).await.unwrap();
    let pixels = image::load_from_memory(&shot_of(&mut p).await)
        .unwrap()
        .to_rgba8();
    assert_eq!(p.evaluate("window.edited"), true);
    assert_eq!(
        p.evaluate(
            "getComputedStyle(document.documentElement).getPropertyValue('--remote').trim()"
        ),
        format!("\"{private}\"")
    );
    assert_eq!(
        p.evaluate("document.getElementById('outside').naturalWidth")
            .as_f64(),
        Some(0.)
    );
    for y in [5, 22] {
        assert_eq!(
            pixels.get_pixel(5, y).0,
            [255, 0, 0, 255],
            "original at {y}"
        );
    }
    for y in [39, 56, 73] {
        assert_eq!(pixels.get_pixel(5, y).0, [255; 4], "refused at {y}");
    }
    assert!(p
        .network_events
        .iter()
        .any(|e| e.url.ends_with("/secret.ttf")));
    assert!(!p
        .network_events
        .iter()
        .any(|e| e.url == private || e.url.ends_with("/outside.svg")));
    // A fresh local document can still use its own script to set an image.
    std::fs::write(
        work.join("mixed.html"),
        "<body><script>window.pic=new Image();pic.src='secret.svg'</script>",
    )
    .unwrap();
    p.navigate(&url).await.unwrap();
    p.settle(1500).await;
    assert_eq!(p.evaluate("window.pic.naturalWidth").as_f64(), Some(37.0));
}
