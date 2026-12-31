#!/bin/bash
# Offline fixture bootstrap adapted from the drill rig (rig.sh) and
# linux_prod_path/rehearsal.rs. Only a fresh directory is accepted.
set -eu
umask 077
BASE="$1"
: "${WEFTON_BIN:?}" "${RIG_VENDOR_FILE:?}"
VENDOR_SRC=$RIG_VENDOR_FILE
DATA="$BASE/data"; HOME_DIR="$BASE/home"; SAMPLE="$BASE/sample"
mkdir "$DATA" "$HOME_DIR" "$SAMPLE" "$BASE/bin"
chmod 700 "$DATA"
ln -s "$WEFTON_BIN" "$BASE/bin/wefton"
# --- admission files (rehearsal admit_stand_ins / seed_global, codex row only) ---
python3 - "$DATA" "$VENDOR_SRC" <<'PY'
import hashlib, json, pathlib, platform, sys
data, vendor_src = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
with vendor_src.open() as source:
    template = source.read(131073)
    if len(template) > 131072:
        raise ValueError("oversize fixture")
prog = template.replace("VERSION_LINE", '"codex-cli 0.171.0"').replace("MUSE_FRAMES", "[]")
codex = data / "runtimes/codex/bin/codex"; codex.parent.mkdir(parents=True, exist_ok=True)
codex.write_text(prog); codex.chmod(0o700)
digest = hashlib.sha256(prog.encode()).hexdigest()
helpers = []
for name, rel in [("codex-code-mode-host", "bin/codex-code-mode-host"), ("bwrap", "codex-resources/bwrap"), ("rg", "codex-path/rg")]:
    f = data / "runtimes/codex" / rel; f.parent.mkdir(parents=True, exist_ok=True)
    c = f"#!/bin/sh\n# {name} unused fixture companion\nexit 99\n"; f.write_text(c); f.chmod(0o700)
    helpers.append({"name": name, "relpath": rel, "sha256": hashlib.sha256(c.encode()).hexdigest()})
(data / "runtimes/registry.json").write_text(json.dumps({"version": 1, "runtimes": [
    {"id": "openai.codex", "state": "READY", "path": str(codex), "plugin_version": "0.171.0", "digest": digest}]}))
with open("/etc/machine-id") as identity:
    machine = identity.read(128).strip().lower()
adm = [{"runtime_id": "openai.codex", "version": "0.171.0", "os": "linux", "arch": platform.machine(),
        "admission": "local_verified", "executable_sha256": digest, "helpers": helpers,
        "protocol_id": "openai.codex.app-server.v2",
        "contract_digest": hashlib.sha256(b"openai.codex.app-server.v2").hexdigest(),
        "vendor_evidence": {"kind": "npm-registry-signature", "package": "@openai/codex",
                            "npm_platform_version": "0.171.0-linux-fixture", "integrity": "sha512-fixture",
                            "keyid": "fixture", "signature": "fixture"},
        "data_dir_identity": str(data), "machine_id": machine, "actor": "human:test",
        "confirmed_warning": None, "snapshot": None, "admitted_at": "2026-01-01T00:00:00Z"}]
(data / "runtimes/local-admissions.json").write_text(json.dumps(adm, indent=2) + "\n")
(data / "sandbox.json").write_text(json.dumps({"kind": "container", "runtime": "bubblewrap", "backend": "bubblewrap",
    "executable": "/usr/bin/bwrap", "image": "name:tag", "network": "none",
    "write": [str(data), str(data.parent / "sample")], "read_only": ["/usr", "/bin"]}))
(data / "logins").mkdir(exist_ok=True)
fixture_file = data / "logins/fixture.json"; fixture_file.write_text("{}"); fixture_file.chmod(0o600)
(data / "context.json").write_text(json.dumps({"answers": {"cliUpdates": "off"}, "codexSignInFile": str(fixture_file)}))
home_auth = data.parent / "home/.codex/auth.json"; home_auth.parent.mkdir(parents=True, exist_ok=True)
home_auth.write_text("{}"); home_auth.chmod(0o600)
PY
# --- real setup for the sandbox evidence + data-dir init (later steps fail on
# the stand-in sign-in; the sandbox step is what `project open` gates on) ---
export HOME="$HOME_DIR" PATH="$BASE/bin:/usr/bin:/bin" WEFTON_LANG=en WEFTON_RUNNER_AUTO_START=0 WEFTON_TEST_FETCH_TABLE=loopback-only
cd "$SAMPLE"
"$WEFTON_BIN" setup --defaults --no-project --data-dir "$DATA" --actor human:test > /dev/null 2>&1 || true
[ -f "$DATA/sandbox/approved-roots.json" ] || { echo "rig: setup wrote no approved-roots" >&2; exit 1; }
# --- seed the model catalog (rehearsal seed_project / start) ---
python3 - "$DATA" <<'PY'
import json, sqlite3, sys
data = sys.argv[1]
c = sqlite3.connect(f"{data}/wefton.db")
def put(coll, rid, fields):
    c.execute("INSERT INTO records(collection,id,version,body,protected_pending) VALUES(?,?,?,?,0) "
              "ON CONFLICT(collection,id) DO UPDATE SET body=excluded.body, version=version+1",
              (coll, rid, 1, json.dumps(fields, separators=(",", ":"))))
put("effect-authorization", "current", {"authorizationRevision": 1, "roleGrants": {}})
put("model-policy", "policy", {"catalog": [{"model": "gpt-5.6-terra", "cli": "openai.codex",
    "cliId": "gpt-5.6-terra", "efforts": ["low", "medium", "high"]}]})
c.commit()
PY
