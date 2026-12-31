#!/bin/sh
# provider-live-trial.sh: the live-provider routing trial.
# Run with real keys. Takes the keys by the NAME of the environment variable
# (OPENROUTER_API_KEY, NIM_API_KEY, GROQ_API_KEY, GEMINI_API_KEY); key VALUES
# are never printed or stored. At most 20 requests per provider, or fewer with
# --cap, only free models from each provider's own model list at run time.
#   scripts/provider-live-trial.sh [--key-env PROVIDER=NAME]... [--cap PROVIDER=N]... [--only CASE]
# A provider that is busy is not judged. The last lines name the counts, the
# log file and the exit code: 0 is a trial with nothing failed.
set -eu
cd "$(dirname "$0")/.."
log="${WEFTON_LIVE_TRIAL_LOG:-${CARGO_TARGET_DIR:-target}/provider-live-trial-$(date +%Y%m%d-%H%M%S).log}"
mkdir -p "$(dirname "$log")"
rc=0
WEFTON_LIVE_TRIAL=1 WEFTON_LIVE_TRIAL_ARGS="$*" cargo test -q -p wefton --features test-runtime --test it provider_live_trial -- --nocapture --test-threads=1 >"$log" 2>&1 || rc=$?
echo "live-trial: rc=$rc" >>"$log"
cat "$log"
echo "live-trial: log $log"
exit "$rc"
