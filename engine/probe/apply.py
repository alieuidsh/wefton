#!/usr/bin/env python3
"""Turn the rehearsal test into the sandbox browser probe (edits test files in
place; undo with `git checkout -- crates/wefton/tests/it` and remove bf_probe.py).
Run from anywhere, then:
  BF_BIN=<built engine program> BF_OUT=<folder for the PNG> WEFTON_REQUIRE_REAL_BWRAP=1 \
  cargo test -p wefton --test it -- real_iso_bf_probe_m0 --nocapture
"""
import pathlib, shutil
here = pathlib.Path(__file__).resolve().parent
it = here.parents[1] / "crates/wefton/tests/it"
def sub(path, old, new):
    text = path.read_text()
    assert old in text, (path, old)
    path.write_text(text.replace(old, new, 1))
prod = it / "linux_prod_path.rs"
sub(prod, "fn seed(root: &Path, workspace: &Path, bwrap: &Path, record_bubblewrap: bool) -> String {",
    "static BF_NET: std::sync::OnceLock<&str> = std::sync::OnceLock::new();\nfn seed(root: &Path, workspace: &Path, bwrap: &Path, record_bubblewrap: bool) -> String {")
text = prod.read_text()
at = text.index('("network", text("none")),', text.index("fn seed("))
old = '("network", text("none")),'
prod.write_text(text[:at] + '("network", text(BF_NET.get().copied().unwrap_or("none"))),' + text[at + len(old):])
vendor = it / "linux_prod_path/rehearsal_vendor.py"
sub(vendor, "def worker(turn, task):\n",
    'def probe(tag):\n    if not os.path.exists("probe.py"):\n        return ""\n'
    '    r = subprocess.run([sys.executable, "probe.py"], capture_output=True, text=True, timeout=150)\n'
    '    return "".join("BF[%s] %s\\n" % (tag, l) for l in (r.stdout + r.stderr).splitlines())\n\n\n'
    'def worker(turn, task):\n    if not os.path.exists("bf-worker.txt"):\n'
    '        with open("bf-worker.txt", "w") as f:\n            f.write(probe("worker"))\n')
rehearsal = it / "linux_prod_path/rehearsal.rs"
text = rehearsal.read_text()
a = text.index("fn start() -> Run {")
b = text.index('    fs::create_dir_all(sample.join("textkit"))', a)
text = text[:a] + '''fn start() -> Run {
    let bwrap = fs::canonicalize("/usr/bin/bwrap").unwrap();
    let folders = [(); 3].map(|()| wefton_testkit::ForceTempDir::new().unwrap());
    let [mut root, mut home, person] = folders
        .each_ref()
        .map(|folder| folder.path().canonicalize().unwrap());
    let mut sample = person.join("sample");
    if let Some([data, at, toy]) = BF_AT.get() {
        (root, home, sample) = (data.clone(), at.clone(), toy.clone());
    }
''' + text[b:]
text = text.replace('wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))',
                    'wefton_testkit::command_from(std::env::var("BF_BIN").unwrap())')
rehearsal.write_text(text + (here / "probe_test.rs.txt").read_text())
shutil.copy(here / "page_probe.py", it / "linux_prod_path/bf_probe.py")
