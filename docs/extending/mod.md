# Write a mod

A mod is a folder with texts and settings. It changes how wefton works with
you: the words your agents read and review settings. A mod contains text and settings only.

## What you add

One folder with ten files:

```
my-mod/
  mod.toml
  roles/worker.md
  roles/reviewer.md
  roles/researcher.md
  roles/dispatcher.md
  details/shared.md
  details/worker.md
  details/reviewer.md
  details/researcher.md
  details/dispatcher.md
```

`mod.toml` names the mod and carries its settings:

```toml
format_version = 1
id = "my-mod"
min_wefton = "0.1.0"
[review]
mode = "standard"            # standard | t3-only | off
max_rework_rounds = 3        # 0 to 20
second_look_percent = 0      # 0 to 100, one extra review per sampled PASS
confirm_repair = true        # ask the original worker to confirm a reviewer repair
repair_files = 3             # 0 to 100 existing files
repair_lines = 60            # 0 to 5000 added or deleted lines, excluding test files
blocks_after_first = "serious"  # serious | all
[checks]
rerun_failed_once = true     # run a red required check once more, alone
```

The `roles/*.md` files hold each role's working style, and the
`details/*.md` files the longer how-to pages. Every file must be UTF-8
text. Each file can take up to 64 KiB and the whole mod up to 512 KiB.

Keep the first line of each copied role file and use LF line endings.
Keep the bracketed headers on rule bullets. Put longer guidance in
`details/`. The role text, including the core rules and any repair limits
wefton adds, must fit in 4096 bytes and 12 rules, with at most 240 bytes
per rule. Run `wefton mod check my-mod` to check the assembled roles.

## What a mod can do

- Reword how each role works: the tone, the method, the checklists, what a
  good report looks like.
- Set the rework limit (`max_rework_rounds`, 0 to 20). Review stays
  `standard` unless setup or the project explicitly selects `t3-only`
  or `off`. A mod can declare a preferred mode but cannot reduce review.
- Sample PASS verdicts with `second_look_percent`. The default is 0, including
  projects saved without this field. The same task ID draws the same sample
  after restart. The project setting `review.second_look_percent` overrides
  the mod. Set it to 0 to stop. Review mode `off` also disables sampling.
  Each sample costs one additional review. The runner uses a free independent
  reviewer, preferring another vendor, then another model. It skips unavailable
  seats and closes unfinished samples after 15 minutes. Delivery proceeds
  while the reviewer checks the same commit in a fresh conversation.
  `wefton optimize stats --project <id>` shows agreement, misses and extra
  weighted tokens by original reviewer model. Missing usage is unknown.
  A FAIL sends the leader the findings. Only the leader decides whether
  to return the original task before promotion.
- Set the reviewer repair file and line limits (`repair_files` and
  `repair_lines`) and whether the original worker confirms the repair
  (`confirm_repair`). The built-in defaults are 3 files, 60 lines and
  confirmation required. Required checks and the core safety restrictions
  still apply when confirmation is disabled.
- Say what blocks from the second review round on. With `serious` (the
  built-in value) a finding sends the work back when it is marked `must` and
  is about an open earlier finding or changed code. It names one impact word
  (`wrong-result`, `data-loss`, `security`, `crash`, `hang`,
  `does-not-do-the-goal`, `wait-without-end`, `refused-right-input`,
  `broken-required-check`) and carries a proof; a `must` row without them is
  asked for once more, and a FAIL never becomes a PASS because a word is
  missing. Security and data loss also block in the task’s own change, even if unchanged since the last review; outside it they are existing follow-ups. If the task change cannot be read, they block. The
  rest is recorded as follow-ups. With `all` every finding sends it back.
- Say whether a red required check is run once more, alone
  (`rerun_failed_once`); a check that then passes is recorded as unstable.

## What a mod cannot do

- Grant rights. Isolation, identity, quotas, records, signature checks and
  every permission stay decided by the program, exactly as before. Words in
  a mod that promise rights change nothing.
- Change the shape of work: no new roles, no new steps, no order changes.
- Run anything: no programs, hooks or downloads.
- Replace the core rules: the program adds its own rules (report shapes,
  verdict words, the red-check rule) after your text, for every role.

The project's own review mode, rework limit and other supported review
settings, when set, win over the corresponding mod settings. Reviewer repair
limits and confirmation come from the task's recorded mod. `status` and
`task show` say which side won for the settings they show.

## Steps / 操作步驟

1. Copy the built-in mod as a starting point:
   `wefton mod copy builtin my-mod` (add `--id <id>` to name it).
2. Edit the texts and `mod.toml` in `my-mod/`.
3. Check it without installing: `wefton mod check my-mod`.
4. Choose it for one project: `wefton mod use my-mod --project <id> --actor human:you`.
   Replace `<id>` with the project ID. A human or the project's current
   leader can choose the mod. Use your own actor ID.
5. List what is installed: `wefton mod list --project <id>`.
6. To return to the built-in mod, run `wefton mod use builtin --project <id> --actor human:you`.
   To select a local folder named `builtin`, use `./builtin` instead.

A task keeps the mod it started with until it ends, even when you choose
another mod meanwhile. Pick a different mod per project; never two at once.

先複製內建模組，依範例編輯文字和 `mod.toml`，再用 `mod check` 驗證。
選用與列出模組時，請將 `<id>` 換成專案編號。選用時將 `human:you` 改成自己的身分，
僅限本人或專案目前的主控操作。每個專案同時只用一個模組。既有任務沿用開始時的版本。
檢查失敗不會安裝模組。

## Tests to add

None in the program: `mod check` is the test. A failed check leaves the mod uninstalled.
