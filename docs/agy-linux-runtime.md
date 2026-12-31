# Antigravity on Linux

The canonical runtime ID is `google.agy`. The CLI and saved data also accept
`agy` and `community.agy`. The short transport profile ID remains `agy`.

The Linux worker uses the installed Antigravity CLI in non-interactive print
mode. It uses the native default model and high effort. The local catalog
names that selection `antigravity-default`. Authentication belongs to the
vendor CLI. Wefton feeds the prompt on stdin to the sandboxed launcher,
which passes it to the CLI as the trailing print argument inside the
verified bubblewrap sandbox. There is no alternative API path.

## Setup

Run `wefton setup --runtime google.agy` to download the approved program,
then `wefton login agy` to sign in and `wefton setup` to continue.
On a machine without a browser, `wefton login agy` runs the sign-in with
`agy login --no-browser`: it prints a link to open on a machine with a browser,
then reads the code pasted back into the terminal.

To supply your own program, set `AGY_BINARY` to its absolute path and point
`RUNTIME_LIST` to a signed runtime list containing a Linux row for this exact executable
and the `google.agy.print.v1` protocol. For an existing project, set
`DATA_DIR`, `RUNTIME_LIST`, `ANSWERS` and `ACTOR` to your local values.

```bash
wefton setup --machine --confirm --answers-file "$ANSWERS" \
  --runtime google.agy --runtime-binary "$AGY_BINARY" \
  --runtime-list-file "$RUNTIME_LIST" --data-dir "$DATA_DIR" --actor "$ACTOR"
```

Setup checks the signed hash before probing the version, then requires
`antigravity login --status` to succeed inside an isolated probe. A missing
row yields `runtime_not_offered`. An unlisted executable cannot be confirmed
with the unsigned option. A failed login check leaves the runtime unready.

Use `--role worker --runtime google.agy --effort high` with `agent spawn`
and run the assigned agent with `session run --once --write`. The worker
gets private Git metadata. On Linux, `google.agy` also serves `--role reviewer`
(write mode inside a disposable review copy under bubblewrap): cross-vendor
review is preferred when a second vendor is set up, and same-vendor review
works when agy is alone. Windows dispatch (`agy_dispatch_not_in_first_release`)
and read-only roles (`researcher`, `dispatcher`, `integrator`) stay
unsupported in this release. Verify the review before promotion. Doctor
reports file and sandbox checks without starting a vendor conversation or
checking live login status.
