"""Check matrix selection on compiled tests and output capture on a tiny crate."""
import pathlib
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
XTASK = ["cargo", "run", "--frozen", "--quiet", "--manifest-path",
         str(ROOT / "xtask/Cargo.toml"), "--", "ci-tests"]


@unittest.skipUnless(shutil.which("cargo-nextest"), "ci.yml installs cargo-nextest")
class RealIsoParity(unittest.TestCase):
    def test_parity_from_the_compiled_test_binaries(self):
        done = subprocess.run(XTASK + ["parity"], cwd=ROOT, capture_output=True,
                              text=True, timeout=2400)
        # Every excluded name and reason must be public on successful jobs too.
        print(done.stdout, flush=True)
        self.assertEqual(done.returncode, 0, (done.stdout + done.stderr)[-3000:])
        self.assertIn("ci-tests parity: OK", done.stdout)
        self.assertIn("ci-tests parity: sum:", done.stdout)
        for name in ("desktop_env_acceptance::", "wefton-desktop::it live::",
                     "desktop_switch_acceptance::real_iso_desktop_",
                     "real_iso_worker_copy_measures_three_gb_and_three_hundred_thousand_commits"):
            self.assertIn(name, done.stdout)

    def test_passing_ignored_pdf_tests_report_skips(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            # --manifest-path selects xtask, but rustup selects the compiler
            # from the working directory of this temporary workspace.
            shutil.copyfile(ROOT / "rust-toolchain.toml", root / "rust-toolchain.toml")
            (root / "Cargo.toml").write_text("""[workspace]
members = ["wefton-library", "wefton-isolation-backends"]
[package]
name = "wefton"
version = "0.0.1"
edition = "2021"
[features]
test-runtime = []
pdf = []
[lib]
path = "lib.rs"
""")
            # Nextest validates all binary_id selectors even for excluded classes.
            stubs = {"wefton-library": ["real_parts", "udb14_npu"],
                     "wefton-isolation-backends": ["it"]}
            for name, tests in stubs.items():
                package = root / name
                (package / "tests").mkdir(parents=True)
                (package / "Cargo.toml").write_text(
                    f'[package]\nname = "{name}"\nversion = "0.0.1"\nedition = "2021"\n')
                for test in tests:
                    (package / "tests" / (test + ".rs")).write_text("")
            (root / "Cargo.lock").write_text("version = 4\n" + "".join(
                f'[[package]]\nname = "{name}"\nversion = "0.0.1"\n'
                for name in ["wefton", *stubs]))
            (root / "lib.rs").write_text("""
/// ```compile_fail
/// let number: i32 = "string";
/// ```
pub struct Example;
#[test] #[ignore] fn serial() {}
#[test] fn base() {}
""")
            (root / "tests").mkdir()
            (root / "tests/it.rs").write_text("""
#[cfg(feature = "pdf")]
mod pi_real_turn {
    #[test] #[ignore]
    fn real_iso_pi_fetch_admits_the_reviewed_archive() {
        eprintln!("SKIPPED: no archive");
    }
    #[test] #[ignore]
    fn unexpected() { println!("SKIPPED: missing fixture"); }
    #[test]
    fn ordinary() {}
}
""")
            def run(*args):
                return subprocess.run(XTASK + ["run", *args], cwd=root,
                                      capture_output=True, text=True, timeout=600)

            rows = root / "missing.tsv"
            done = run("pdf-only", "--write-missing", str(rows))
            self.assertEqual(done.returncode, 1)
            self.assertIn("NOT RUN wefton::it pi_real_turn::real_iso_pi_fetch", done.stdout,
                          done.stderr[-2000:])
            self.assertEqual(rows.read_text(),
                             "wefton::it\tpi_real_turn::unexpected\tSKIPPED: missing fixture\n")
            test = root / "tests/it.rs"
            test.write_text(test.read_text().replace('println!("SKIPPED: missing fixture");', ''))
            done = run("pdf-only")
            self.assertEqual(done.returncode, 0, done.stderr[-2000:])
            self.assertIn("NOT RUN wefton::it pi_real_turn::real_iso_pi_fetch", done.stdout)

            # A red name runs once more alone. An ignored test still runs
            # on retry, and a listed skip cannot turn a failure green.
            test.write_text(test.read_text() + """
#[cfg(feature = "pdf")]
#[test] #[ignore]
fn transient() {
    if std::fs::File::create_new("first-attempt").is_ok() {
        panic!("first failure evidence");
    }
}
#[cfg(feature = "pdf")]
#[test]
fn once() { std::fs::File::create_new("ran-once").unwrap(); }
""")
            done = run("pdf-only")
            self.assertEqual(done.returncode, 0, done.stderr[-2000:])
            self.assertIn("FLAKY wefton::it transient", done.stdout)
            self.assertIn("first failure evidence", done.stdout)
            self.assertNotIn("FLAKY wefton::it pi_real_turn", done.stdout)
            test.write_text(test.read_text().replace(
                'eprintln!("SKIPPED: no archive");',
                'if std::fs::File::create_new("before-skip").is_ok() { panic!("failed"); }'
                'eprintln!("SKIPPED: no archive");'))
            (root / "ran-once").unlink()
            done = run("pdf-only")
            self.assertEqual(done.returncode, 1)
            self.assertIn("NOT RUN wefton::it pi_real_turn", done.stdout)
            self.assertNotIn("FLAKY", done.stdout)

            # A failure on the retry stays red and never prints FLAKY.
            test.write_text(test.read_text().replace(
                'if std::fs::File::create_new("before-skip").is_ok() { panic!("failed"); }',
                ''))
            test.write_text(test.read_text() + """
#[cfg(feature = "pdf")]
#[test]
fn stubborn() { panic!("still red"); }
""")
            (root / "ran-once").unlink()
            done = run("pdf-only")
            self.assertEqual(done.returncode, 1)
            self.assertIn("NOT RUN wefton::it pi_real_turn", done.stdout)
            self.assertNotIn("FLAKY", done.stdout)

            (root / ".config").mkdir()
            (root / ".config/nextest.toml").write_text("[profile.ci-real-iso]\n")
            done = run("doctests")
            self.assertEqual(done.returncode, 0, (done.stdout + done.stderr)[-2000:])
            self.assertIn("rustdoc: 1 examples", done.stdout)

            library = root / "lib.rs"
            library.write_text(library.read_text() + """
/// ```
/// if std::fs::File::create_new("doc-first").is_ok() { panic!("doc evidence"); }
/// ```
pub struct FlakyExample;
""")
            done = run("doctests")
            self.assertEqual(done.returncode, 0, (done.stdout + done.stderr)[-3000:])
            self.assertIn("FLAKY rustdoc", done.stdout)
            self.assertIn("doc evidence", done.stdout)

            # A doctest that fails twice stays red.
            library.write_text(library.read_text() + """
/// ```
/// panic!("always red");
/// ```
pub struct AlwaysRed;
""")
            done = run("doctests")
            self.assertEqual(done.returncode, 1)
            self.assertIn("rustdoc failed twice", done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
