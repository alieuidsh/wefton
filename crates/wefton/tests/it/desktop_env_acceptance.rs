//! A program started any way lands on the worker's private desktop: the
//! launch presets the display in the sandbox environment, so a plain
//! `python3 form.py` as the very first command opens on the private
//! display with no wrapper and no DISPLAY of its own. Each test drives one
//! bwrap sandbox through the installed program, exactly like the desktop
//! sandbox suite, with the sandbox environment built by the production
//! launch helper (never a copy in the test).
#![cfg(target_os = "linux")]

use std::path::Path;

fn said(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The production preset display environment for an enabled launch, as
/// `--setenv` triples for the test sandbox argv. The literal pins the list
/// the test proves; the list itself comes from the launch helper, so the
/// sandbox proves production's environment, not the test's own copy.
fn desktop_env_argv() -> Vec<String> {
    use wefton_isolation_backends::desktop_launch as launch;
    let mut argv = Vec::new();
    launch::append_env(&mut argv, launch::DesktopLaunch::Enabled);
    assert_eq!(
        argv,
        [
            "--setenv",
            "DISPLAY",
            ":10",
            "--setenv",
            "XAUTHORITY",
            "/tmp/wefton-desktop/Xauthority",
            "--setenv",
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/tmp/wefton-desktop/run/bus.sock",
            "--setenv",
            "GDK_BACKEND",
            "x11",
            "--setenv",
            "WEFTON_DESKTOP_DISPLAY",
            "10",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>()
    );
    argv
}

fn require_bwrap_and_desktop() -> bool {
    if !Path::new("/usr/bin/bwrap").exists() {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_REAL_BWRAP").as_deref(),
            Ok("1"),
            "bubblewrap required"
        );
        eprintln!("SKIP: bubblewrap missing");
        return false;
    }
    let missing = wefton_desktop::packages::missing_packages();
    if !missing.is_empty() {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_DESKTOP").as_deref(),
            Ok("1"),
            "desktop packages required: {missing:?}"
        );
        eprintln!("SKIP: desktop packages missing: {missing:?}");
        return false;
    }
    if !Path::new("/usr/lib/x86_64-linux-gnu/libgtk-3.so.0").exists() {
        assert_ne!(
            std::env::var("WEFTON_REQUIRE_DESKTOP").as_deref(),
            Ok("1"),
            "libgtk-3 required"
        );
        eprintln!("SKIP: libgtk-3 missing");
        return false;
    }
    true
}

/// Run one desktop-env case: a single bwrap sandbox (private /tmp, the
/// desktop markers and the production preset environment) under the turn
/// supervisor, driving the installed program. `case` names the worker.
fn run_case(case: &str) {
    let out = wefton_testkit::command_from("/usr/bin/python3")
        .args(["-c", DESKTOP_ENV, env!("CARGO_BIN_EXE_wefton"), case])
        .env("WEFTON_DESKTOP_ENV", desktop_env_argv().join("\n"))
        .env("DESKTOP_JOBS", include_str!("fixtures/desktop_jobs.py"))
        .env(
            "DESKTOP_WINDOWS",
            include_str!("fixtures/desktop_windows.py"),
        )
        .output()
        .unwrap();
    assert!(out.status.success(), "{case}: {}", said(&out));
    if !out.stdout.is_empty() {
        eprintln!("{case}: {}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_plain_program_lands_on_private_display() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("plain");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_two_windows_share_the_private_display() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("two");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_desktop_app_argv_reaches_gtk_after_global_flags() {
    if require_bwrap_and_desktop() {
        run_case("argv");
    }
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_start_accepts_unquoted_app() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("unquoted");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_shot_keeps_twelve_pixel_digits_readable() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("digits");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_unquoted_arg_keeps_its_space() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("spacearg");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_spaced_program_path_runs() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("spacepath");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_flag_reaches_the_program() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("appflag");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_dash_c_runs() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("dashc");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_dollar_stays_literal() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("dollar");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_quoted_dollar_stays_literal() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("quoteddollar");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_unquoted_substitution_never_runs() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("subst");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_app_quoted_substitution_never_runs() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("quotedsubst");
}

#[test]
#[ignore = "needs a live desktop engine in a sandbox; the equipped run takes it with --include-ignored"]
fn real_iso_desktop_app_name_resolves_each_key() {
    if !require_bwrap_and_desktop() {
        return;
    }
    run_case("appname");
}

// One sandbox per job, so a failed job never supplies a file to another.
macro_rules! replay_job {
    ($name:ident, $case:literal, $($app:literal),+) => {
        #[test]
        #[ignore = "needs a live desktop and the named application"]
        fn $name() {
            if !require_bwrap_and_desktop() {
                return;
            }
            if let Some(missing) = [$( $app ),+].iter().find(|app| !Path::new("/usr/bin").join(app).exists()) {
                eprintln!("SKIP {}: {} missing", $case, missing);
                assert_ne!(
                    std::env::var("WEFTON_REQUIRE_DESKTOP_JOBS").as_deref(),
                    Ok("1")
                );
                return;
            }
            run_case($case);
        }
    };
}

replay_job!(
    real_iso_desktop_slow_first_window_and_front_keys,
    "Wfront",
    "python3"
);
replay_job!(
    real_iso_desktop_tree_retries_stalled_bridge,
    "Wstall",
    "python3"
);
replay_job!(
    real_iso_desktop_tree_retries_late_registration,
    "Wretry",
    "python3"
);
replay_job!(
    real_iso_desktop_mousepad_200_characters_ten_times,
    "Rtext",
    "mousepad"
);
replay_job!(
    real_iso_desktop_galculator_named_presses,
    "Rpress",
    "galculator"
);
replay_job!(
    real_iso_desktop_galculator_empty_tree_and_aliases,
    "Rsnap",
    "galculator"
);
replay_job!(
    real_iso_desktop_galculator_twelve_digits_ten_times,
    "Rdigits",
    "galculator"
);
replay_job!(
    real_iso_desktop_galculator_buttons_and_paper_entry,
    "Rbuttons",
    "galculator"
);
replay_job!(
    real_iso_desktop_galculator_product_twenty_times,
    "Rproduct",
    "galculator"
);
replay_job!(
    real_iso_desktop_standalone_button_opens_modal,
    "Wmodal",
    "python3"
);
replay_job!(real_iso_desktop_spin_and_save_as_dialog, "Wsave", "python3");
replay_job!(
    real_iso_desktop_batch_validates_all_and_stops,
    "Wbatch",
    "python3"
);
replay_job!(
    real_iso_desktop_batch_missing_operands,
    "Woperands",
    "python3"
);
replay_job!(real_iso_desktop_choices_stay_in_scope, "Wscope", "python3");
replay_job!(real_iso_desktop_menu_stays_in_scope, "Wmenu", "python3");
replay_job!(real_iso_desktop_point_needs_window, "Wmiss", "python3");
replay_job!(real_iso_desktop_point_after_tab, "Wpoint", "python3");
replay_job!(real_iso_desktop_utf8_window_title, "Wtitle", "python3");
replay_job!(
    real_iso_desktop_insert_inside_same_text,
    "Winsert",
    "python3"
);
replay_job!(
    real_iso_desktop_plain_first_activates_with_no_command,
    "Wlazy",
    "python3"
);
replay_job!(
    real_iso_desktop_selection_keys_and_front_window,
    "Wkeys",
    "python3"
);
replay_job!(
    real_iso_desktop_wait_and_multiple_windows,
    "Wwindows",
    "python3"
);
replay_job!(real_iso_desktop_password_type_by_ref, "Wvault", "python3");
replay_job!(real_iso_desktop_job_r01_mousepad, "R01", "mousepad");
replay_job!(real_iso_desktop_job_r02_mousepad, "R02", "mousepad");
replay_job!(
    real_iso_desktop_mousepad_save_as_without_tree,
    "RnoTree",
    "mousepad"
);
replay_job!(
    real_iso_desktop_job_r03_galculator,
    "R03",
    "galculator",
    "mousepad"
);
replay_job!(real_iso_desktop_job_r04_pcmanfm, "R04", "pcmanfm");
replay_job!(real_iso_desktop_job_r05_pcmanfm, "R05", "pcmanfm");
replay_job!(real_iso_desktop_job_r06_xterm, "R06", "xterm");
replay_job!(real_iso_desktop_job_r07_gpicview, "R07", "gpicview");
replay_job!(real_iso_desktop_job_r08_mtpaint, "R08", "mtpaint");
replay_job!(real_iso_desktop_job_r09_xarchiver, "R09", "xarchiver");
replay_job!(real_iso_desktop_job_r10_zenity, "R10", "zenity");
replay_job!(real_iso_desktop_job_r11_zenity, "R11", "zenity");
replay_job!(
    real_iso_desktop_mousepad_insert_receipt,
    "Rinsert",
    "mousepad"
);
replay_job!(real_iso_desktop_mousepad_caret, "Rcaret", "mousepad");
replay_job!(real_iso_desktop_partial_selection, "Wpartial", "python3");
replay_job!(real_iso_desktop_warn_on_line_loss, "Wloss", "python3");
replay_job!(real_iso_desktop_spin_labels, "Wspins", "python3");
replay_job!(real_iso_desktop_gtk3_toggle_cell, "Wcells", "python3");
replay_job!(real_iso_desktop_zenity_radiolist, "Rradio", "zenity");
replay_job!(real_iso_desktop_zenity_checklist, "Rcheck", "zenity");
replay_job!(real_iso_desktop_job_r12_meld, "R12", "meld");
replay_job!(real_iso_desktop_job_w01_list, "W01", "python3");
replay_job!(real_iso_desktop_job_w02_options, "W02", "python3");
replay_job!(real_iso_desktop_job_w03_volume, "W03", "python3");
replay_job!(real_iso_desktop_job_w04_booking, "W04", "python3");
replay_job!(real_iso_desktop_job_w05_orders, "W05", "python3");
replay_job!(real_iso_desktop_job_w06_install, "W06", "python3");
replay_job!(real_iso_desktop_job_w07_panel, "W07", "python3");
replay_job!(real_iso_desktop_job_w08_export, "W08", "python3");

replay_job!(
    real_iso_desktop_late_x11_popup_repaints_and_gets_keys,
    "Wx11",
    "python3"
);
replay_job!(
    real_iso_desktop_clicked_window_stays_in_front,
    "Wstack",
    "python3"
);
replay_job!(real_iso_desktop_gtk_entry_popup_tree, "Wpopup", "python3");
replay_job!(real_iso_desktop_zenity_popup_tree, "Rpopup", "zenity");
replay_job!(real_iso_desktop_picture_gnumeric, "Rgnumeric", "gnumeric");
replay_job!(real_iso_desktop_picture_thunar, "Rthunar", "thunar");
// Xt installs the widget layout and key bindings separately from the
// executable. A binaries-only host cannot run these two applications.
replay_job!(
    real_iso_desktop_picture_bitmap,
    "Rbitmap",
    "bitmap",
    "/etc/X11/app-defaults/Bitmap"
);
replay_job!(
    real_iso_desktop_picture_xedit,
    "Rxedit",
    "xedit",
    "/etc/X11/app-defaults/Xedit"
);
replay_job!(real_iso_desktop_picture_drawing, "Rdrawing", "drawing");
replay_job!(real_iso_desktop_picture_mousepad, "Rplainpad", "mousepad");
replay_job!(real_iso_desktop_picture_xterm, "Rplainterm", "xterm");
replay_job!(real_iso_desktop_picture_zenity, "Rplainzen", "zenity");

const DESKTOP_ENV: &str = r#"
import os, socket, subprocess, sys, tempfile, time
from pathlib import Path
panel = '''
import ctypes as c, sys
gtk = c.CDLL("libgtk-3.so.0")
P,S = c.c_void_p,c.c_char_p
def call(name, result, *args):
    f = getattr(gtk, "gtk_" + name)
    f.restype, f.argtypes = result, [type(a) for a in args]
    return f(*args)
call("init", None, P(), P())
win = P(call("window_new", P, c.c_int(0)))
box = P(call("box_new", P, c.c_int(1), c.c_int(4)))
entry = P(call("entry_new", P))
button = P(call("button_new_with_label", P, S(sys.argv[1].encode())))
call("container_add",None,win,box)
for child in (entry,button): call("container_add",None,box,child)
call("widget_show_all",None,win)
call("main",None)
'''
digits = '''
import ctypes as c, sys
gtk = c.CDLL("libgtk-3.so.0")
gdk = c.CDLL("libgdk-3.so.0")
P,S = c.c_void_p,c.c_char_p
def call(name, result, *args):
    f = getattr(gtk, "gtk_" + name)
    f.restype, f.argtypes = result, [type(a) for a in args]
    return f(*args)
call("init", None, P(), P())
provider = P(call("css_provider_new", P))
css = b"label { font-size: 12px; }"
gtk.gtk_css_provider_load_from_data.restype = c.c_int
gtk.gtk_css_provider_load_from_data.argtypes = [P, S, c.c_long, P]
assert gtk.gtk_css_provider_load_from_data(provider, S(css), c.c_long(-1), P())
screen = P(gdk.gdk_screen_get_default())
gtk.gtk_style_context_add_provider_for_screen.restype = None
gtk.gtk_style_context_add_provider_for_screen.argtypes = [P, P, c.c_uint]
gtk.gtk_style_context_add_provider_for_screen(screen, provider, c.c_uint(600))
win = P(call("window_new", P, c.c_int(0)))
label = P(call("label_new", P, S(sys.argv[1].encode())))
call("container_add",None,win,label)
call("widget_show_all",None,win)
call("main",None)
'''
flagpanel = '''
import sys
if "--title" in sys.argv:
    sys.argv[1] = sys.argv[sys.argv.index("--title") + 1]
exec(open("panel.py").read())
'''
worker = '''
import json, os, subprocess, sys, time
from pathlib import Path
os.umask(0o002)
assert os.environ.get("DISPLAY") == ":10", os.environ.get("DISPLAY")
assert os.environ.get("XAUTHORITY") == "/tmp/wefton-desktop/Xauthority"
assert os.environ.get("DBUS_SESSION_BUS_ADDRESS") == "unix:path=/tmp/wefton-desktop/run/bus.sock"
assert os.environ.get("GDK_BACKEND") == "x11"
assert os.environ.get("WEFTON_DESKTOP_DISPLAY") == "10"
assert "WAYLAND_DISPLAY" not in os.environ
case = sys.argv[1]
def command(*args, expected=0):
    done = subprocess.run(["wefton","desktop",*args],
                          capture_output=True, text=True, timeout=25)
    assert done.returncode == expected, (args,done.stdout,done.stderr)
    return done.stdout if expected == 0 else done.stderr
def tree_with(word, tries=100):
    for _ in range(tries):
        view = command("tree")
        if word in view: return view
        time.sleep(.1)
    raise AssertionError("no %r in tree: %s" % (word, view))
plain_apps = []
def plain(*args):
    app = subprocess.Popen(["python3",*args], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL)
    plain_apps.append(app)
    return app
try:
    if case.startswith(("W", "R")):
        from jobs import replay
        replay(case)
    elif case == "plain":
        out = command("start")
        assert ":10" in out, out
        assert "wefton desktop shot" in out, out
        assert "wefton desktop act" in out, out
        plain("panel.py", "PlainWin")
        tree_with("PlainWin")
    elif case == "two":
        command("start", "--app", "python3 panel.py FirstWin")
        tree_with("FirstWin")
        plain("panel.py", "SecondWin")
        view = tree_with("SecondWin")
        assert "FirstWin" in view, view
    elif case == "unquoted":
        command("start", "--app", "python3", "panel.py", "UnquotedWin")
        tree_with("UnquotedWin")
    elif case == "argv":
        command("start", "--app", "python3 'unfinished", expected=2)
        assert not Path("/tmp/wefton-desktop/session.json").exists()
        Path("my python").symlink_to("/usr/bin/python3")
        done = subprocess.run(["wefton", "--json", "desktop", "start", "--app=./my python",
                               "spaced panel.py", "--help", "-h"],
                              capture_output=True, text=True, timeout=25)
        assert done.returncode == 0 and json.loads(done.stdout)["ok"], (done.stdout, done.stderr)
        tree_with("--help")
        command("start", "--app", "python3 'spaced panel.py' #ff0022")
        tree_with('#ff0022')
    elif case == "digits":
        command("start", "--app", "python3 digits.py 6057")
        tree_with("6057")
        first = json.loads(command("shot", "--json"))
        assert (first["width"], first["height"]) == (1280, 800), first
        assert first["nonblank"] is True, first
        command("stop")
        command("start", "--app", "python3 digits.py 1851")
        tree_with("1851")
        second = json.loads(command("shot", "--json"))
        assert (second["width"], second["height"]) == (1280, 800), second
        a = Path(first["path"]).read_bytes()
        b = Path(second["path"]).read_bytes()
        assert a != b, "the digits never reached the picture"
    elif case == "spacearg":
        command("start", "--app", "python3", "panel.py", "Unquoted Space")
        tree_with("Unquoted Space")
    elif case == "spacepath":
        command("start", "--app", "python3", "spaced panel.py", "FileSpace")
        tree_with("FileSpace")
    elif case == "appflag":
        command("start", "--app", "python3", "flagpanel.py", "--title", "FlagVal")
        tree_with("FlagVal")
    elif case == "dashc":
        command("start", "--app", "python3", "-c", "import sys;sys.argv=['p','DashCWin'];exec(open('panel.py').read())")
        tree_with("DashCWin")
    elif case == "dollar":
        command("start", "--app", "python3", "panel.py", "$HOME")
        view = tree_with("$HOME")
        assert "/tmp/wefton-desktop/home" not in view, view
    elif case == "quoteddollar":
        command("start", "--app", 'python3 panel.py "Price $100"')
        view = tree_with("Price $100")
        assert "Price 00" not in view, view
    elif case == "subst":
        command("start", "--app", "python3", "panel.py", "$(touch /work/pwn_unquoted)")
        tree_with("$(touch /work/pwn_unquoted)")
        assert not Path("/work/pwn_unquoted").exists()
    elif case == "quotedsubst":
        command("start", "--app", 'python3 panel.py "$(touch /work/pwn_quoted)"')
        tree_with("$(touch /work/pwn_quoted)")
        assert not Path("/work/pwn_quoted").exists()
    elif case == "appname":
        Path("apps").mkdir()
        def app(stem, name, prog, label, extra=""):
            Path("apps/%s.desktop" % stem).write_text(
                "[Desktop Entry]\\nType=Application\\nName=%s\\n%sExec=/work/%s %%U\\n" % (name, extra, prog))
            Path(prog).write_text(
                '#!/usr/bin/python3\\nimport sys\\nsys.argv=["a","%s"]\\nexec(open("panel.py").read())\\n' % label)
            os.chmod(prog, 0o755)
        app("stemprog", "Irrelevant One", "stemprog_run.py", "StemWin")
        app("zzexec", "Irrelevant Two", "execprog.py", "ExecWin")
        app("zzname", "NameProg", "zznamerun.py", "NameWin")
        app("zzfold", "FoldMe", "zzfoldrun.py", "FoldWin")
        app("zzloc", "Irrelevant Five", "zzlocrun.py", "LocaleWin", "Name[de]=Ansicht\\n")
        command("start", "--app", "stemprog")
        tree_with("StemWin")
        command("start", "--app", "execprog.py")
        tree_with("ExecWin")
        command("start", "--app", "NameProg")
        tree_with("NameWin")
        command("start", "--app", "foldme")
        tree_with("FoldWin")
        command("start", "--app", "Ansicht")
        tree_with("LocaleWin")
        # Two equal matches: named all, none started.
        app("amb1", "Twin", "amb1.py", "TwinOne")
        app("amb2", "Twin", "amb2.py", "TwinTwo")
        err = command("start", "--app", "Twin", expected=1)
        assert "matches several programs" in err and "amb1.py (Twin)" in err and "amb2.py (Twin)" in err, err
        view = command("tree")
        assert "TwinOne" not in view and "TwinTwo" not in view, view
        # Unknown: the available list shows the word that starts each.
        err = command("start", "--app", "nosuchprogram", expected=1)
        assert "available: amb1.py, amb2.py, execprog.py, stemprog_run.py, zzfoldrun.py, zzlocrun.py, zznamerun.py" in err, err
    else:
        raise AssertionError("unknown case " + case)
finally:
    for app in plain_apps:
        app.terminate()
    for app in plain_apps:
        try: app.wait(timeout=5)
        except subprocess.TimeoutExpired: app.kill()
    command("stop")
'''
with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
    work = Path(tmp)/"work"
    work.mkdir()
    (work/"jobs.py").write_text(os.environ["DESKTOP_JOBS"])
    (work/"windows.py").write_text(os.environ["DESKTOP_WINDOWS"])
    (work/"panel.py").write_text(panel)
    (work/"digits.py").write_text(digits)
    (work/"spaced panel.py").write_text(panel)
    (work/"flagpanel.py").write_text(flagpanel)
    channel = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    channel.bind(str(Path(tmp)/"cli.sock"))
    env = os.environ["WEFTON_DESKTOP_ENV"].split("\n")
    assert env[0::3] == ["--setenv"] * (len(env)//3) and len(env) % 3 == 0, env
    # The appname case resolves through a fixture folder the worker
    # writes: the engine runs in the supervisor's re-exec, so the
    # override rides the sandbox environment, outside the asserted
    # production preset above.
    extra_env = ["--setenv","WEFTON_TEST_DESKTOP_APPS_DIR","/work/apps"] if sys.argv[2] == "appname" else []
    argv = ["bwrap","--unshare-all","--die-with-parent","--clearenv",
        "--ro-bind","/usr","/usr","--ro-bind","/etc","/etc",
        "--symlink","usr/bin","/bin","--symlink","usr/lib","/lib",
        "--symlink","usr/lib64","/lib64","--proc","/proc","--dev","/dev",
        "--tmpfs","/tmp","--dir","/tmp/wefton-desktop",
        "--ro-bind","/dev/null","/run/wefton-desktop/enabled",
        "--ro-bind",str(Path(tmp)/"cli.sock"),"/run/wefton-worker/cli.sock",
        "--ro-bind",sys.argv[1],"/run/wefton-worker/bin/wefton",
        "--bind",str(work),"/work","--chdir","/work",
        "--setenv","PATH","/run/wefton-worker/bin:/usr/bin",
        "--setenv","HOME","/tmp","--setenv","LANG","C.UTF-8",
        *env,
        *extra_env,
        "wefton","--wefton-turn-supervise","--turn-dir","/run/wefton-turn/wefton-turn-browser",
        "--","python3","-c",worker,sys.argv[2]]
    done = subprocess.run(argv, capture_output=True, text=True, timeout=180)
    assert done.returncode == 0, (done.returncode, done.stdout, done.stderr)
    print(done.stdout, end="")
"#;
