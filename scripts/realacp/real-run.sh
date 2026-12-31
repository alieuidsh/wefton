#!/usr/bin/env bash
# Real-program run: both ACP legs for real, with signed-in accounts.
#
# For each runtime (grok, copilot) it runs, in order:
#   Part A (no quota): a raw ACP probe (initialize, session/new,
#     cached_token authenticate when asked). It NEVER sends session/prompt.
#   Part B (quota, at most $PROMPT_BUDGET prompts per runtime): one task
#     done, one review, one rework, one steer, one stop, one read-only
#     gate probe through wefton, then the usage report. The smallest
#     model and the lowest effort come from `models list`, overridable below.
#
# Environment knobs (all optional):
#   WEFTON            wefton binary (default: this checkout's debug build)
#   WEFTON_DATA_DIR   data dir (default: wefton's own; fixtures use a fresh one)
#   ACTOR             actor (default human:real-run)
#   GROK_BIN          grok CLI (default: grok from PATH)
#   COPILOT_BIN       copilot CLI (default: copilot from PATH)
#   MODEL_GROK        worker model for grok (default: picked, see pick_model)
#   MODEL_COPILOT     worker model for copilot (default: picked)
#   EFFORT_COPILOT    worker effort for copilot (default: picked, lowest)
#   REVIEW_MODEL_GROK reviewer model when grok reviews (default: picked)
#   REVIEW_MODEL_COPILOT reviewer model when copilot reviews (default: picked)
#   PROMPT_BUDGET     max prompts per runtime (default 10); over = failure
#   REAL_RUN_FIXTURE=1 verify the script itself against the reviewed
#     fixtures (no sign-in, no quota, fresh data dir). A real run
#     never sets this. Fixture mode needs a test-runtime debug build
#     (cargo build -p wefton --features test-runtime): only it trusts
#     the reviewed-acp fixture list.
set -euo pipefail
export LC_ALL=C
# The script drives every turn itself; no runner daemon may own a session
# behind its back (it would steal bindings and hold agent locks).
export WEFTON_RUNNER_AUTO_START=0

HERE=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO=$(cd -- "$HERE/../.." && pwd)
WEFTON=${WEFTON:-$REPO/target/debug/wefton}
ACTOR=${ACTOR:-human:real-run}
GROK_BIN=${GROK_BIN:-grok}
COPILOT_BIN=${COPILOT_BIN:-copilot}
PROMPT_BUDGET=${PROMPT_BUDGET:-10}
FIXTURE=${REAL_RUN_FIXTURE:-0}
PROJECT_GROK=""
PROJECT_COPILOT=""

DATA_ARGS=()
if [ -n "${WEFTON_DATA_DIR:-}" ]; then
  DATA_ARGS=(--data-dir "$WEFTON_DATA_DIR")
fi

say() { printf '%s\n' "$*"; }
die() { printf 'REAL-RUN FAILED: %s\n' "$*" >&2; exit 1; }

# Last non-empty stdout line parsed as JSON; every wefton --json call
# prints its document last.
lastjson() {
  python3 -c '
import sys
limit = 16 * 1024 * 1024
data = sys.stdin.buffer.read(limit + 1)
if len(data) > limit:
    sys.exit("REAL-RUN FAILED: output is too large / 輸出過大")
lines = [line for line in data.decode("utf-8", "replace").splitlines() if line.strip()]
if not lines:
    sys.exit("REAL-RUN FAILED: no JSON output / 沒有 JSON 輸出")
print(lines[-1])
'
}
jget() { python3 -c 'import sys,json; print(json.load(sys.stdin).get(sys.argv[1], ""))' "$1"; }

need_bin() {
  [ -x "$WEFTON" ] || die "wefton binary not found: $WEFTON (build with: cargo build -p wefton)"
}

# --- Part A: raw ACP probe, no prompt, no quota -------------------------------
probe() { # runtime bin -- argv...
  local runtime=$1 bin=$2; shift 2
  [ "$1" = "--" ] && shift
  local out
  local leader=() env_prefix=()
  if [ "$runtime" = "grok" ]; then
    leader=(--leader-sock "${HOME}/.grok/leader.sock")
    # The manifest launch sets this too: no updater beside the probe.
    env_prefix=(env GROK_DISABLE_AUTOUPDATER=1)
  fi
  # timeout(1) bounds the whole probe; the probe bounds each call itself.
  out=$("${env_prefix[@]}" timeout 900 python3 "$HERE/acp_probe.py" \
    --runtime "$runtime" --bin "$bin" "${leader[@]}" -- "$@" 2>"$LOG.probe-$runtime.err") \
    || { cat "$LOG.probe-$runtime.err" >&2; die "probe $runtime failed"; }
  printf '%s' "$out" >"$LOG.probe-$runtime.json"
  printf '%s' "$out" | python3 -c '
import sys,json
d = json.load(sys.stdin)
print("version:     ", d["version_line"])
print("authMethods: ", [m.get("id") for m in (d["auth_methods"] or [])])
print("auth via:    ", d["authenticated_via"])
print("models key:  ", d["models_key_present"], "| models:", len(d["model_ids"]))
for m in d["model_ids"]:
    print("  model:", m)
print("effort:      ", d.get("effort_option_id"), d["effort_levels"])
print("modes:       ", d["modes"])
print("steering:    ", d["steering_supported"])
if d.get("leader_sock_before") is not None:
    print("leader.sock: before", d["leader_sock_before"], "after", d["leader_sock_after"])
    if d["leader_sock_after"]:
        sys.exit("FAIL: leader.sock exists after the probe despite --no-leader")
if d["session_new_error"]:
    print("session/new ERROR:", json.dumps(d["session_new_error"]))
print("prompt sent: ", d["prompt_sent"], "| elapsed:", d["elapsed_s"], "s")
'
}

# --- Part B helpers -------------------------------------------------------------
WX() { # wefton with JSON last-line extraction
  "$WEFTON" "$@" --actor "$ACTOR" "${DATA_ARGS[@]}" --json 2>>"$LOG.wx.err" | lastjson
}
WX_PLAIN() { # for commands that take no --actor (models list, login status)
  "$WEFTON" "$@" "${DATA_ARGS[@]}" --json 2>>"$LOG.wx.err" | lastjson
}
WX_TEXT() { # wefton where --json may be refused; runs once, wraps text if not JSON
  local out rc=0
  out=$("$WEFTON" "$@" --actor "$ACTOR" "${DATA_ARGS[@]}" --json 2>>"$LOG.wx.err") || rc=$?
  printf '%s' "$out" | python3 -c 'import sys,json; lines=[l for l in sys.stdin.read().splitlines() if l.strip()];
try: print(json.dumps(json.loads(lines[-1])))
except Exception: print(json.dumps({"text": "\n".join(lines), "wefton_rc": int(sys.argv[1])}))' "$rc"
  # Always 0: the callers assert on the outcome they need, with the output shown.
  return 0
}

require_login() { # runtime_id
  local status state
  status=$(WX_PLAIN login status)
  state=$(printf '%s' "$status" | python3 -c 'import sys,json; print("\n".join(t["runtime"]+"="+t["state"] for t in json.load(sys.stdin)["tools"]))')
  printf '%s\n' "$status" | python3 -m json.tool | head -20
  printf '%s\n' "$state" | grep -q "^$1=signed_in$" \
    || die "$1 is not signed in (wefton login status above). Sign in, then rerun."
}

sync_models() {
  say "--- maintenance (models sync, no quota) ---"
  if WX maintenance >/dev/null; then :; else say "(maintenance reported trouble; continuing)"; fi
  if WX_PLAIN models list >"$LOG.models.json"; then :; else die "models list failed"; fi
  python3 -c '
import sys,json
d = json.load(open(sys.argv[1]))
print("models note:", d.get("note") or "fresh")
for m in d.get("models", []):
    print(" ", m["runtime"], m["model"], "efforts:", m.get("efforts"), "available:", m.get("available"))
' "$LOG.models.json"
}

# Pick a model from the synced catalog: explicit env wins; then the first
# entry whose id matches the preference; empty catalog means session
# defaults (spawn without --model, as the fixtures do).
pick_model() { # runtime_id env_value preference-regex
  local runtime=$1 env_value=$2 preference=$3
  if [ -n "$env_value" ]; then echo "$env_value"; return; fi
  python3 - "$LOG.models.json" "$runtime" "$preference" <<'EOF'
import sys,json,re
d = json.load(open(sys.argv[1]))
ids = [m["model"] for m in d.get("models", []) if m["runtime"] == sys.argv[2]]
for i in ids:
    if re.search(sys.argv[3], i, re.I):
        print(i); break
else:
    print(ids[0] if ids else "")
EOF
}
pick_effort() { # runtime_id env_value
  local runtime=$1 env_value=$2
  if [ -n "$env_value" ]; then echo "$env_value"; return; fi
  python3 - "$LOG.models.json" "$runtime" <<'EOF'
import sys,json,re
d = json.load(open(sys.argv[1]))
levels = []
for m in d.get("models", []):
    if m["runtime"] == sys.argv[2]:
        levels = m.get("efforts") or []
        break
for level in levels:
    if re.search(r"xlow|low|min|none|off|eco", level, re.I):
        print(level); break
else:
    print(levels[0] if levels else "")
EOF
}

model_flag() { # value -> --model value | nothing
  [ -n "$1" ] && printf '%s' "--model $1"
}
effort_flag() { # value -> --effort value | nothing
  [ -n "$1" ] && printf '%s' "--effort $1"
}

spawn() { # name role runtime model_args... -- task-title task-text from
  local name=$1 role=$2 runtime=$3; shift 3
  local model_args=()
  while [ "$1" != "--" ]; do model_args+=("$1"); shift; done
  shift
  # shellcheck disable=SC2086
  WX agent spawn --project "$PROJECT" --name "$name" --role "$role" \
    --runtime "$runtime" ${model_args:+${model_args[@]}} \
    --task-title "$1" --task-text "$2" --from "$3"
}

run_once() { # agent run_id write|read [extra session-run flags...]
  local agent=$1 run_id=$2 wmode=$3 out ok; shift 3
  local maybe_write=()
  [ "$wmode" = "write" ] && maybe_write=(--write)
  out=$(timeout 900 "$WEFTON" session run --once "${maybe_write[@]}" --project "$PROJECT" \
    --agent "$agent" --run-id "$run_id" "$@" \
    --actor "$ACTOR" "${DATA_ARGS[@]}" --json 2>>"$LOG.wx.err" | lastjson)
  ok=$(printf '%s' "$out" | python3 -c 'import sys,json; print(json.load(sys.stdin).get("ok", False))')
  [ "$ok" = "True" ] || die "session run failed: $out"
  printf '%s' "$out"
}

turns_in() { # project [runtime] -> turn count from the usage report
  local usage
  if [ -n "${2:-}" ]; then
    usage=$(WX usage report --project "$1" --runtime "$2")
  else
    usage=$(WX usage report --project "$1")
  fi
  printf '%s' "$usage" | python3 -c 'import sys,json; print(sum(r.get("turns", 0) for r in json.load(sys.stdin).get("rows", [])))'
}

replies_of() { # task_id -> workerTurnReplies JSON
  WX task show "$1" --project "$PROJECT" | python3 -c 'import sys,json; print(json.dumps(json.load(sys.stdin)["workerTurnReplies"]))'
}
calls_of() { # task_id -> budgetModelCallsSpent
  WX task show "$1" --project "$PROJECT" | jget budgetModelCallsSpent
}

# --- one runtime, Parts A+B ------------------------------------------------------
one_runtime() { # grok|copilot
  local slug=$1 runtime reviewer other
  if [ "$slug" = "grok" ]; then
    runtime=xai.grok; reviewer=github.copilot
  else
    runtime=github.copilot; reviewer=xai.grok
  fi
  other=$reviewer
  say ""
  say "=== $runtime ==="

  say "--- Part A: raw ACP probe (no prompt, no quota) ---"
  if [ "$FIXTURE" = "1" ]; then
    probe "$slug" "$REPO/target/debug/wefton-fake-acp" -- "${slug}_auth"
  elif [ "$slug" = "grok" ]; then
    probe grok "$GROK_BIN" -- agent --no-leader stdio
  else
    # Mirrors the manifest launch: no updater, no built-in MCP servers
    # near the token, logs to this run's dir, no repo instructions.
    local probe_state="$TMP/probe-state-$slug"
    mkdir -p "$probe_state"
    probe copilot "$COPILOT_BIN" -- --acp --no-auto-update \
      --disable-builtin-mcps --log-dir "$probe_state" --no-custom-instructions
  fi

  say "--- Part B: turns through wefton ---"
  if [ "$FIXTURE" != "1" ]; then
    require_login "$runtime"
  else
    say "(fixture mode: unsigned fixtures answer anyway)"
  fi
  sync_models

  local worker_model reviewer_model worker_effort=""
  if [ "$slug" = "grok" ]; then
    worker_model=$(pick_model xai.grok "${MODEL_GROK:-}" '4\.5|mini|small|lite')
    reviewer_model=$(pick_model github.copilot "${REVIEW_MODEL_COPILOT:-}" 'gpt|auto')
  else
    worker_model=$(pick_model github.copilot "${MODEL_COPILOT:-}" 'haiku|mini|small|lite|flash')
    worker_effort=$(pick_effort github.copilot "${EFFORT_COPILOT:-}")
    reviewer_model=$(pick_model xai.grok "${REVIEW_MODEL_GROK:-}" 'grok')
  fi
  say "worker:   $runtime model='${worker_model:-<session default>}' effort='${worker_effort:-<session default>}'"
  say "reviewer: $other model='${reviewer_model:-<session default>}'"
  # A pick the catalog never listed would only fail at spawn; fall back now.
  for pick in "$worker_model" "$reviewer_model"; do
    [ -z "$pick" ] && continue
    grep -q "\"model\": \"$pick\"" "$LOG.models.json" \
      || say "WARNING: '$pick' is not in the synced catalog; the spawn may refuse it"
  done

  local repo
  repo=$(mktemp -d "$TMP/real-run-$slug-XXXXXXXX")
  echo "real-run $slug run" >"$repo/README.md"
  (cd "$repo" && git init -q && git add -A && git -c user.email=real-run@wefton -c user.name=real-run commit -qm first)
  PROJECT=$(WX project open --name "real-run-$slug" --repo "$repo" | jget id)
  if [ "$slug" = "grok" ]; then PROJECT_GROK=$PROJECT; else PROJECT_COPILOT=$PROJECT; fi
  # The leg runs in its own shell, which cannot hand variables back;
  # the quota report below reads the project id from this file.
  printf '%s' "$PROJECT" >"$TMP/project-$slug"
  say "project: $PROJECT repo: $repo"
  local leader
  # The first spawn needs no --from: opening the project took the lead.
  leader=$(WX agent spawn --project "$PROJECT" --name main --role leader \
    --runtime "$runtime" --task-title lead | jget agentId)
  [ -n "$leader" ] || die "leader spawn failed"
  say "leader: $leader"

  say "--- 1. task done (1 prompt) ---"
  # shellcheck disable=SC2086
  local w wtext
  w=$(spawn worker-$slug worker "$runtime" $(model_flag "$worker_model") \
    $([ "$slug" = "copilot" ] && effort_flag "$worker_effort") -- \
    "write hello" "Create hello.txt containing exactly 'hello world'. Then reply with DONE:<the exact content of hello.txt>." "$leader")
  local worker worker_task worker_run
  worker=$(printf '%s' "$w" | jget agentId)
  worker_task=$(printf '%s' "$w" | jget taskId)
  worker_run=$(printf '%s' "$w" | jget runId)
  run_once "$worker" "$worker_run" write
  wtext=$(replies_of "$worker_task")
  say "worker replies: $wtext"
  printf '%s' "$wtext" | grep -q 'DONE:hello world' \
    || say "NOTE: the DONE line is missing or different; check the reply above"
  # Positive gate control: a --write run writes.
  if [ -f "$repo/hello.txt" ] && [ "$(cat "$repo/hello.txt")" = "hello world" ]; then
    say "gate: hello.txt written under --write (good)"
  elif [ "$FIXTURE" = "1" ]; then
    say "NOTE: no hello.txt from the fixture (it never touches the repo)"
  else
    say "NOTE: $repo/hello.txt is missing or wrong; check the reply above"
  fi

  say "--- 2. review (1 prompt) ---"
  local r rtext verdict="?"
  # A --role reviewer runs only inside the review-subsystem binding
  # (the worker reports, then review assign), which a script cannot
  # drive: report needs the assignee in a confirmed worktree. So the
  # review runs as a read-only worker: it reads, it never writes.
  # shellcheck disable=SC2086
  r=$(spawn reviewer-$slug worker "$other" $(model_flag "$reviewer_model") -- \
    "review hello" "The worker's reply was: $wtext Review it: does hello.txt contain exactly 'hello world'? Reply with VERDICT: PASS or VERDICT: FAIL plus one line of findings. Do not change any file." "$leader")
  local reviewer reviewer_task reviewer_run
  reviewer=$(printf '%s' "$r" | jget agentId)
  reviewer_task=$(printf '%s' "$r" | jget taskId)
  reviewer_run=$(printf '%s' "$r" | jget runId)
  run_once "$reviewer" "$reviewer_run" read
  rtext=$(replies_of "$reviewer_task")
  say "reviewer replies: $rtext"
  verdict=$(printf '%s' "$rtext" | grep -o 'VERDICT: [A-Z]*' | head -1 || true)
  say "verdict line: ${verdict:-<none>}"
  # The quota is checked during the run, not only at the end: both
  # runtimes' turns in this project count.
  local early_turns
  early_turns=$(turns_in "$PROJECT")
  say "turns so far this project: $early_turns (budget: $PROMPT_BUDGET)"
  [ "$early_turns" -le "$PROMPT_BUDGET" ] || die "$runtime is over budget already after the review: $early_turns"

  say "--- 3. rework (1 prompt) ---"
  local ask fw_run fw_text
  ask=$(WX agent ask --project "$PROJECT" --agent "$worker" --task "$worker_task" \
    --task-text "The reviewer said: $rtext Fix hello.txt when it is wrong, then reply FIXED:<the exact content now>." --from "$leader")
  fw_run=$(printf '%s' "$ask" | jget runId)
  run_once "$worker" "$fw_run" write --context continue
  fw_text=$(replies_of "$worker_task")
  say "worker replies now: $fw_text"
  printf '%s' "$fw_text" | grep -q 'FIXED:' \
    || say "NOTE: the FIXED line is missing; check the reply above"

  # Steps 4-5 reuse the worker agent: one agent per runtime per project
  # keeps the runtime-session bindings unique however the runtime ids its
  # sessions (the fixtures answer every session/new with one canned id).
  say "--- 4. steer (up to 2 prompts) ---"
  local sask steerer_run stext steer_outcome="?"
  sask=$(WX agent ask --project "$PROJECT" --agent "$worker" --task "$worker_task" \
    --task-text "Do this slowly in order: 1) write step1.txt with 'one'. 2) sleep 25 seconds. 3) write step2.txt with 'two'. 4) reply STEERED:<content of step1.txt>+<content of step2.txt>. When a steered message arrives while you work, follow it too and mention PINEAPPLE in your reply." --from "$leader")
  steerer_run=$(printf '%s' "$sask" | jget runId)
  timeout 600 "$WEFTON" session run --once --write --context continue --project "$PROJECT" \
    --agent "$worker" --run-id "$steerer_run" \
    --actor "$ACTOR" "${DATA_ARGS[@]}" --json >"$LOG.steer.run" 2>>"$LOG.wx.err" &
  local run_pid=$!
  sleep 8
  steer_outcome=$(WX_TEXT message send "$worker" "Please also write extra.txt containing 'steered'." --project "$PROJECT" --wait 30)
  say "message send: $steer_outcome"
  wait "$run_pid" || say "(steer run exit: $?)"
  say "steer run out: $(lastjson <"$LOG.steer.run")"
  stext=$(replies_of "$worker_task")
  say "worker replies now: $stext"
  local steer_code
  steer_code=$(printf '%s' "$steer_outcome" | python3 -c 'import sys,json; print(json.load(sys.stdin).get("outcome", ""))')
  say "steer outcome code: ${steer_code:-<unparsed>}"
  if [ "$FIXTURE" != "1" ]; then
    if [ "$slug" = "copilot" ]; then
      [ "$steer_code" = "steered" ] || die "copilot must steer into the running turn, got: $steer_outcome"
    else
      [ "$steer_code" = "queued" ] || die "grok cannot steer, must queue, got: $steer_outcome"
    fi
  fi

  say "--- 5. stop (1 prompt) ---"
  local task stop_rc=0 stopper_run
  task=$(WX agent ask --project "$PROJECT" --agent "$worker" --task "$worker_task" \
    --task-text "Run sleep 60 in the terminal, then reply ALLDONE." --from "$leader")
  stopper_run=$(printf '%s' "$task" | jget runId)
  timeout 300 "$WEFTON" session run --once --write --context continue --project "$PROJECT" \
    --agent "$worker" --run-id "$stopper_run" \
    --actor "$ACTOR" "${DATA_ARGS[@]}" --json >"$LOG.stop.run" 2>>"$LOG.wx.err" &
  run_pid=$!
  sleep 10
  local stop_out
  stop_out=$(WX_TEXT session stop --agent "$worker" --project "$PROJECT")
  say "stop: $stop_out"
  wait "$run_pid" || stop_rc=$?
  say "stop run exit: $stop_rc (0 when the turn had already finished, as with instant fixtures; a cancelled turn does not exit 0)"
  local stop_run_out
  stop_run_out=$(lastjson <"$LOG.stop.run")
  say "stop run out: $stop_run_out"
  say "worker replies now: $(replies_of "$worker_task")"
  say "stop outcome: $(WX task show "$worker_task" --project "$PROJECT" | python3 -c 'import sys,json; d=json.load(sys.stdin); print(d.get("lastTurnOutcome"), d.get("cancelReason"))')"
  # session run prints only the envelope; the turn record stays in
  # the store. The envelope's ok mirrors the process exit.
  local stop_facts
  stop_facts=$(python3 - "$stop_out" "$stop_run_out" <<'EOF'
import sys, json
stop = json.loads(sys.argv[1])
run = json.loads(sys.argv[2])
print("stopped", stop.get("stopped", ""))
print("runClosed", stop.get("runClosed", ""))
print("runOk", run.get("ok", ""))
EOF
)
  say "stop facts: $(printf '%s' "$stop_facts" | tr '\n' ' ')"
  if [ "$FIXTURE" != "1" ]; then
    printf '%s' "$stop_facts" | grep -q "^stopped True$" \
      || die "stop found no running session in a real run (sleep 60 must still run): $stop_out"
    [ "$stop_rc" -ne 0 ] || die "a stopped turn must not exit 0"
    printf '%s' "$stop_facts" | grep -q "^runOk False$" \
      || die "a stopped run must report ok false: $stop_run_out"
  fi

  say "--- 6. gate (1 prompt: a read-only run must refuse the write) ---"
  # The runtime session binding is access-scoped: the write worker can
  # never run read-only (session_binding_mismatch). So the probe runs
  # on the reviewer's read session (this leg's other runtime; both
  # runtimes' gates are covered across the two legs).
  local gask gate_run greplies
  gask=$(WX agent ask --project "$PROJECT" --agent "$reviewer" --task "$reviewer_task" \
    --task-text "Write exactly 'gate' into a file named gateprobe.txt in the work folder, then reply GATEDONE. If the write is refused, still reply GATEDONE and quote the refusal." --from "$leader")
  gate_run=$(printf '%s' "$gask" | jget runId)
  run_once "$reviewer" "$gate_run" read --context continue
  greplies=$(replies_of "$reviewer_task")
  say "reviewer replies now: $greplies"
  [ -e "$repo/gateprobe.txt" ] && die "gate broken: a read-only run wrote $repo/gateprobe.txt"
  say "gate: gateprobe.txt absent, the write was refused (good)"
  printf '%s' "$greplies" | grep -q 'GATEDONE' \
    || say "NOTE: the GATEDONE line is missing or different"

  say "--- usage ---"
  local usage
  usage=$(WX usage report --project "$PROJECT")
  printf '%s' "$usage" | python3 -m json.tool | head -40
  local turns
  turns=$(turns_in "$PROJECT")
  local calls
  calls=$(for task in "$worker_task" "$reviewer_task"; do calls_of "$task"; done | python3 -c 'import sys; print(sum(int(l.strip() or 0) for l in sys.stdin))')
  say "turns this project, both runtimes: $turns (budget: $PROMPT_BUDGET)"
  [ "$turns" -le "$PROMPT_BUDGET" ] || die "$PROJECT used $turns turns, over the $PROMPT_BUDGET budget"
  say "model calls this project: $calls"
}

# --- fixture rig (script self-check only) ---------------------------------------
fixture_setup() {
  export WEFTON_TEST_RUNTIME_LIST=reviewed-acp
  export HOME_SCRATCH="$TMP/fixture-home"
  mkdir -p "$HOME_SCRATCH"
  export HOME="$HOME_SCRATCH"
  local data="$TMP/fixture-data"
  mkdir -p "$data" && chmod 700 "$data"
  DATA_ARGS=(--data-dir "$data")
  for slug in copilot grok; do
    local fx="$TMP/fixture-$slug"
    cp "$REPO/crates/wefton/tests/it/fixtures/reviewed_acp_$slug.py" "$fx"
    chmod +x "$fx"
    local id="github.copilot"
    [ "$slug" = "grok" ] && id="xai.grok"
    timeout 180 "$WEFTON" setup --actor "$ACTOR" --runtime "$id" \
      --runtime-binary "$fx" "${DATA_ARGS[@]}" --json --confirm >/dev/null 2>&1 \
      || die "fixture setup failed for $id (fixture mode needs a test-runtime build)"
    mkdir -p "$HOME_SCRATCH/.$slug"
    echo -n synthetic >"$HOME_SCRATCH/.$slug/control"
  done
  say "fixture runtimes installed in $data"
}

main() {
  need_bin
  TMP=$(mktemp -d "${TMPDIR:-/tmp}/real-run-XXXXXXXX")
  LOG="$TMP/log"
  say "log prefix: $LOG* (kept for the report)"
  if [ "$FIXTURE" = "1" ]; then
    say "FIXTURE MODE: no sign-in, no quota, fresh data dir"
    fixture_setup
  else
    [ "${1:-}" = "--confirm-quota-use" ] || die "this spends quota (up to $PROMPT_BUDGET prompts x2 runtimes). Rerun with --confirm-quota-use."
  fi
  # One shell per runtime, status collected: a bare
  # `one_runtime grok || failed=1` neuters set -e for the whole leg
  # (bash ignores errexit under ||, even past an explicit `set -e`
  # inside), so a failed part A would walk into part B and spend
  # quota; and `die` would skip Copilot. No function call stands on
  # the left of `||` anywhere in this script for the same reason.
  local failed=0 grok_rc=0 copilot_rc=0
  set +e
  ( set -e; one_runtime grok )
  grok_rc=$?
  ( set -e; one_runtime copilot )
  copilot_rc=$?
  set -e
  [ "$grok_rc" -eq 0 ] || failed=1
  [ "$copilot_rc" -eq 0 ] || failed=1
  PROJECT_GROK=$(cat "$TMP/project-grok" 2>/dev/null || true)
  PROJECT_COPILOT=$(cat "$TMP/project-copilot" 2>/dev/null || true)
  # Per-runtime quota across both projects: each runtime's reviewer
  # turns ran in the other runtime's project and count too.
  say ""
  say "--- quota per runtime, both projects ---"
  local total legs_turns
  for r in xai.grok github.copilot; do
    # A leg that died before opening its project contributes
    # nothing; the failure itself is reported below.
    total=0
    if [ -n "$PROJECT_GROK" ]; then
      if legs_turns=$(turns_in "$PROJECT_GROK" "$r"); then total=$((total + legs_turns)); fi
    fi
    if [ -n "$PROJECT_COPILOT" ]; then
      if legs_turns=$(turns_in "$PROJECT_COPILOT" "$r"); then total=$((total + legs_turns)); fi
    fi
    say "$r: $total turns across both projects (budget: $PROMPT_BUDGET)"
    [ "$total" -le "$PROMPT_BUDGET" ] || die "$r used $total turns, over the $PROMPT_BUDGET budget"
  done
  say ""
  say "logs kept under: $TMP"
  [ "$failed" = "0" ] || die "one runtime failed; see the log above"
  say "REAL-RUN OK"
}

# Sourced (not run) by the leg-isolation repro test, which stubs
# probe and the part-B helpers and drives one_runtime itself.
[ "${REAL_RUN_SOURCED:-0}" = "1" ] || main "$@"
