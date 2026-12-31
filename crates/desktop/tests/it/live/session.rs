//! Session property probes: cookie, private bus, tree/find/act, record checks.
use super::{
    Guard, home_procs, missing_binaries, not_run, runnable, stale_ref_reason, wait_until,
    x11_writable, xvfb_for_runtime,
};
use std::path::Path;
use std::time::{Duration, Instant};

/// The session Xauthority holds only our own display cookie: one entry, our
/// number, our cookie, owner-only.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_xauth_holds_no_host_cookie() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    let xauth = guard.runtime.join("Xauthority");
    let output = std::process::Command::new("/usr/bin/xauth")
        .arg("-f")
        .arg(&xauth)
        .arg("list")
        .output()
        .unwrap();
    assert!(output.status.success());
    let list = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 1, "xauth list: {list}");
    assert!(
        lines[0].starts_with(&format!("{}:{} ", "localhost/unix", guard.number()))
            || lines[0].contains(&format!(":{}", guard.number())),
        "xauth list: {list}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&xauth).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    guard.stop();
}

/// The session bus is a private `unix:path=` socket under our runtime dir;
/// the address file names exactly that socket.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_dbus_private() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    let session = guard.session();
    let address = session["bus_address"].as_str().unwrap().to_owned();
    assert!(address.starts_with("unix:path="), "{address}");
    assert!(!address.contains('\0'), "{address}");
    let socket = address
        .strip_prefix("unix:path=")
        .unwrap()
        .split(',')
        .next()
        .unwrap()
        .to_owned();
    let socket = socket.replace("%2F", "/");
    assert_eq!(
        Path::new(&socket),
        guard.runtime.join("run").join("bus.sock").as_path()
    );
    assert!(guard.runtime.join("run").join("bus.sock").exists());
    guard.stop();
}

const GTK_APP: &str = r#"
import ctypes, sys
gtk = ctypes.CDLL('libgtk-3.so.0')
gobject = ctypes.CDLL('libgobject-2.0.so.0')
ready, clicked = sys.argv[1], sys.argv[2]
gtk.gtk_init.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
gtk.gtk_init(None, None)
gtk.gtk_window_new.restype = ctypes.c_void_p
gtk.gtk_box_new.restype = ctypes.c_void_p
gtk.gtk_button_new_with_label.restype = ctypes.c_void_p
gtk.gtk_button_new_with_label.argtypes = [ctypes.c_char_p]
gtk.gtk_entry_new.restype = ctypes.c_void_p
gtk.gtk_window_set_title.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
gtk.gtk_entry_set_text.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
gtk.gtk_container_add.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
gtk.gtk_widget_show_all.argtypes = [ctypes.c_void_p]
win = gtk.gtk_window_new(0)
gtk.gtk_window_set_title(win, b'WeftonDesk')
box = gtk.gtk_box_new(1, 6)
gtk.gtk_label_new.restype = ctypes.c_void_p
gtk.gtk_label_new.argtypes = [ctypes.c_char_p]
gtk.gtk_label_set_text.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
gtk.gtk_entry_get_text.restype = ctypes.c_char_p
gtk.gtk_entry_get_text.argtypes = [ctypes.c_void_p]
label = gtk.gtk_label_new(b'Locker 47')
gtk.gtk_container_add(box, label)
btn = gtk.gtk_button_new_with_label(b'Submit')
entry = gtk.gtk_entry_new()
gtk.gtk_entry_set_text(entry, b'hello')
gtk.gtk_container_add(box, btn)
gtk.gtk_container_add(box, entry)
gtk.gtk_container_add(win, box)
@ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)
def on_clicked(widget, data):
    with open(clicked, 'ab') as receipt:
        receipt.write(gtk.gtk_entry_get_text(entry))
    gtk.gtk_label_set_text(label, b'Saved K28')
@ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_void_p)
def on_destroy(widget, data):
    gtk.gtk_main_quit()
gobject.g_signal_connect_data.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int]
gobject.g_signal_connect_data.restype = ctypes.c_ulong
gobject.g_signal_connect_data(btn, b'clicked', on_clicked, None, None, 0)
gobject.g_signal_connect_data(win, b'destroy', on_destroy, None, None, 0)
gtk.gtk_widget_show_all(win)
open(ready, 'w').write('ready')
gtk.gtk_main()
"#;

/// A GTK app's accessible tree carries epoch-qualified refs, `find` matches
/// plain text and `/regex/`, `act` clicks the Submit button through AT-SPI
/// Action, and live controls retain refs until a restart.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_gtk_tree_find_act() {
    require_live_x!();
    require_app!("/usr/bin/python3");
    let guard = Guard::blank();
    let scratch = guard.runtime.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    let script = scratch.join("gtk_app.py");
    std::fs::write(&script, GTK_APP).unwrap();
    let ready = scratch.join("ready.txt");
    let clicked = scratch.join("clicked.txt");
    guard.start(Some(&format!(
        "/usr/bin/python3 {} {} {}",
        script.display(),
        ready.display(),
        clicked.display()
    )));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ready.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    if !ready.is_file() {
        let log = std::fs::read_to_string(guard.runtime.join("app.log")).unwrap_or_default();
        panic!("GTK app never showed; app.log:\n{log}");
    }
    // A11y registration can lag the first frame; poll the tree for Submit.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut first_epoch = None;
    let submit = loop {
        let tree = wefton_desktop::tree(&guard.roots()).expect("tree");
        first_epoch.get_or_insert(tree["ref_epoch"].as_u64().unwrap());
        let items = tree["items"].as_array().cloned().unwrap_or_default();
        let hit = items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .find(|line| line.to_lowercase().contains("submit"));
        if let Some(line) = hit {
            break line;
        }
        assert!(
            Instant::now() < deadline,
            "Submit never appeared in the AT-SPI tree"
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    let found = wefton_desktop::find(&guard.roots(), "Locker 47").unwrap();
    assert_eq!(found["matches"][0], r#"label "Locker 47""#);
    let reference = submit.split_whitespace().next().unwrap().to_owned();
    assert!(
        reference.starts_with('e') && reference.contains('@'),
        "refs are epoch-qualified: {submit}"
    );

    let found = wefton_desktop::find(&guard.roots(), "submit").expect("find");
    assert!(!found["matches"].as_array().unwrap().is_empty());
    // Anchored regex matches the element; a non-matching pattern finds none.
    let found = wefton_desktop::find(&guard.roots(), "/^Submit$/").expect("regex find");
    assert!(!found["matches"].as_array().unwrap().is_empty(), "{found}");
    let found = wefton_desktop::find(&guard.roots(), "/^ubmi/").expect("regex miss");
    assert!(found["matches"].as_array().unwrap().is_empty());

    // The same live control keeps its reference through find and tree.
    let tree = wefton_desktop::tree(&guard.roots()).expect("tree");
    let items = tree["items"].as_array().cloned().unwrap_or_default();
    let entry = items
        .iter()
        .filter_map(|item| item.as_str())
        .find(|line| line.contains("hello"))
        .unwrap();
    assert!(entry.contains("type"), "{entry}");
    let field = entry.split_whitespace().next().unwrap();
    let help = wefton_desktop::act(&guard.roots(), field, "").unwrap_err();
    assert!(
        help.message
            .contains(&format!("wefton desktop act {field} type "))
    );
    let type_value =
        |input| wefton_desktop::act_with_value(&guard.roots(), field, "type", Some(input)).unwrap();
    let typed = type_value("Oslo 東京");
    assert_eq!(typed["value"], "Oslo 東京");
    assert_eq!(typed["done"], true);
    assert_eq!(
        type_value("Oslo 東京")["change"],
        "1 lines -> 1 lines, 7 characters -> 7 characters. nothing changed"
    );
    let current = items
        .into_iter()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .find(|line| line.to_lowercase().contains("submit"))
        .expect("Submit after find");
    let current_ref = current.split_whitespace().next().unwrap().to_owned();
    let acted = wefton_desktop::act(&guard.roots(), &current_ref, "click").expect("act");
    assert_eq!(acted["done"], true);
    assert!(
        acted["change"].as_str().unwrap().contains("Saved K28"),
        "{acted}"
    );
    // The callback closes the receipt before publishing the status above.
    assert_eq!(
        wefton_foundation::fs_probe::read_regular_file_bounded(&clicked, 128).unwrap(),
        "Oslo 東京".as_bytes()
    );

    // Refreshing the view must not expire a live button.
    let tree = wefton_desktop::tree(&guard.roots()).expect("tree");
    let now = tree["ref_epoch"].as_u64().unwrap();
    assert!(current_ref.ends_with(&format!("@{now}")));
    assert_eq!(reference, current_ref);

    guard.stop();
    // The click above activated the at-spi bus; nothing from it may outlive.
    assert!(home_procs(&guard.runtime).is_empty());

    // A new bus can reuse exactly the same bus name and object path.
    // An earlier application's reference must never operate its replacement,
    // including before the first tree. Its first epoch must also be new.
    std::fs::remove_file(&ready).unwrap();
    std::fs::remove_file(&clicked).unwrap();
    std::fs::write(&script, GTK_APP.replace("Submit", "Cancel")).unwrap();
    guard.start(Some(&format!(
        "/usr/bin/python3 {} {} {}",
        script.display(),
        ready.display(),
        clicked.display()
    )));
    wait_until(&ready, "ready", Duration::from_secs(10));
    let old = format!("e1@{now}");
    let error = wefton_desktop::act(&guard.roots(), &old, "click").unwrap_err();
    stale_ref_reason(&error);
    let tree = wefton_desktop::tree(&guard.roots()).unwrap();
    assert_ne!(
        tree["ref_epoch"].as_u64(),
        first_epoch,
        "a restart reused the first tree"
    );
    assert!(!clicked.exists());
    guard.stop();
}

/// A forged session record must not get an unrelated host process signalled:
/// `stop` verifies every recorded pid. The real session pids (saved before
/// the forgery) are reaped by hand: without identities the record cannot
/// name them.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_stop_ignores_forged_record() {
    require_live_x!();
    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    let session = guard.session();
    let real: Vec<u32> = ["xvfb_pid", "dbus_pid", "dbus_run_pid", "app_pid"]
        .into_iter()
        .filter_map(|key| {
            session
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .map(|pid| pid as u32)
        })
        .collect();
    assert!(!real.is_empty());
    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            if self.0.id() > 1 {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    let bystander = OwnedChild(
        std::process::Command::new("/bin/sleep")
            .arg("3600")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("bystander"),
    );
    let victim = bystander.0.id();
    std::thread::sleep(Duration::from_millis(300));
    assert!(wefton_desktop::pid_alive(victim));

    // Forge: every recorded pid becomes the bystander, identity dropped.
    let record_path = guard.runtime.join("session.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record_path).unwrap()).unwrap();
    for key in ["xvfb_pid", "dbus_pid", "dbus_run_pid", "app_pid"] {
        record[key] = serde_json::Value::from(victim);
    }
    record.as_object_mut().unwrap().remove("starts");
    std::fs::write(&record_path, serde_json::to_string(&record).unwrap()).unwrap();

    let stopped = guard.stop();
    assert_eq!(stopped["stopped"], false);
    assert!(
        wefton_desktop::pid_alive(victim),
        "stop signalled a forged pid"
    );
    assert!(!record_path.exists());
    drop(bystander);
    // The real session is no longer named by any record: reap by hand.
    for pid in &real {
        assert!(*pid > 1, "refusing to signal pid {pid}");
        let _ = std::process::Command::new("/bin/kill")
            .arg("-KILL")
            .arg(pid.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    for pid in real {
        while wefton_desktop::pid_alive(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!wefton_desktop::pid_alive(pid), "pid {pid} survived");
    }
    assert!(xvfb_for_runtime(&guard.runtime).is_empty());
    assert!(home_procs(&guard.runtime).is_empty());
}

/// Starting a desktop must never terminate an unrelated Xvfb: display
/// allocation skips live numbers and stop only signals verified pids.
#[test]
#[ignore = "needs a live desktop engine; the equipped run takes it with --include-ignored"]
fn real_iso_start_spares_unrelated_xvfb() {
    require_live_x!();
    // A process named Xvfb whose `-auth` path is gone (it loaded its cookie
    // long ago); argv[0] ends in `Xvfb` via a symlink, extra args ignored.
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("Xvfb");
    std::os::unix::fs::symlink("/usr/bin/python3", &fake).unwrap();
    struct OwnedChild(std::process::Child);
    impl Drop for OwnedChild {
        fn drop(&mut self) {
            if self.0.id() > 1 {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }
    let other = OwnedChild(
        std::process::Command::new(&fake)
            .args([
                "-c",
                "import time; time.sleep(3600)",
                ":199",
                "-auth",
                "/nonexistent-g21-probe/runtime/Xauthority",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("unrelated Xvfb"),
    );
    let pid = other.0.id();
    std::thread::sleep(Duration::from_millis(300));
    assert!(wefton_desktop::pid_alive(pid));

    let guard = Guard::blank();
    guard.start(Some("sleep 30"));
    assert!(
        wefton_desktop::pid_alive(pid),
        "desktop start killed an unrelated Xvfb"
    );
    guard.stop();
    assert!(
        wefton_desktop::pid_alive(pid),
        "desktop stop killed an unrelated Xvfb"
    );
    drop(other);
}
