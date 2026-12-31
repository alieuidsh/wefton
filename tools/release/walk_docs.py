#!/usr/bin/env python3
"""Rehearse explicitly marked shell blocks in one offline shell.

``list`` reports the blocks and ``exits`` reports their accepted exit codes.
With ``run``, variables assigned in one block carry into the next. The walk
stops when a block exits with a code that the page did not allow. Use a fresh
working folder and a binary directory populated with local stand-ins.
"""

import argparse
import csv
import itertools
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path

MARKER = re.compile(r"^<!-- WALK: ([a-z0-9-]+) -->\s*$")
# The page's own words promising a nonzero exit for a step: "exit code is
# 3", "exits 3", "exit 3" and the Traditional Chinese "結束碼為 3".
EXIT_WORDS = [
    re.compile(r"exit(?: code)?(?: is)? (\d+)"),
    re.compile(r"exits? (\d+)"),
    re.compile(r"結束碼(?:為|是)?\s*(\d+)"),
]


def read_steps(page: str):
    """Marker ids with their walk blocks, in document order.

    A step is the marker plus the FIRST fenced ``sh`` block after it; the
    marker is cleared when that fence closes, so a later fence (attestation,
    prose) never leaks into the step.
    """
    steps = []
    current = None
    in_fence = False
    fence_lang = ""
    for number, raw in enumerate(bounded_text(Path(page)).splitlines(), start=1):
        line = raw.rstrip("\n")
        match = MARKER.match(line.strip())
        if match and not in_fence:
            current = {"id": match.group(1), "line": number, "commands": []}
            steps.append(current)
            continue
        stripped = line.strip()
        if stripped.startswith("```"):
            if not in_fence:
                in_fence = True
                fence_lang = stripped[3:].strip().lower()
            else:
                in_fence = False
                fence_lang = ""
                current = None
            continue
        if in_fence and current is not None and fence_lang in ("sh", "bash", ""):
            text = line.strip()
            if text and not text.startswith("#"):
                current["commands"].append(text)
    return [step for step in steps if step["commands"]]


def twin_of(page: str):
    if os.path.basename(page) == "README.md":
        twin = os.path.join(os.path.dirname(page), "README.zh-TW.md")
        if os.path.isfile(twin):
            return twin
    return None


def check_twins(page: str):
    """Both READMEs must carry the same marker ids in the same order."""
    twin = twin_of(page)
    if twin is None:
        return read_steps(page)
    en = read_steps(page)
    zh = read_steps(twin)
    en_ids = [step["id"] for step in en]
    zh_ids = [step["id"] for step in zh]
    if en_ids != zh_ids:
        only_en = [i for i in en_ids if i not in zh_ids]
        only_zh = [i for i in zh_ids if i not in en_ids]
        raise SystemExit(
            "marker mismatch: EN=%s ZH=%s only_en=%s only_zh=%s"
            % (en_ids, zh_ids, only_en, only_zh)
        )
    return en


def step_prose(page: str, steps):
    """The page words between each step's fence and the next marker."""
    lines = bounded_text(Path(page)).splitlines()
    out = {}
    for index, step in enumerate(steps):
        start = step["line"]
        depth = 0
        fence_end = len(lines)
        for number in range(start, len(lines) + 1):
            text = lines[number - 1].strip()
            if text.startswith("```"):
                depth += 1
                if depth == 2:
                    fence_end = number
                    break
        following = []
        for number in range(fence_end + 1, len(lines) + 1):
            text = lines[number - 1]
            if MARKER.match(text.strip()):
                break
            following.append(text)
        out[step["id"]] = "\n".join(following)
    return out


def expected_exits(page: str, steps):
    """Codes a step may end with: 0, plus what the page promises it.

    The page says which command may end with another code than 0 (the admit
    step exits 3 while the rest is unset; an idle wait exits 3), so the
    allowed set is read from those very words and only those may.
    """
    prose = step_prose(page, steps)
    out = {}
    for step in steps:
        codes = {0}
        # The page wraps its sentences: join the words before listening
        # for the promised codes.
        words = re.sub(r"\s+", " ", prose[step["id"]])
        for pattern in EXIT_WORDS:
            for found in pattern.findall(words):
                codes.add(int(found))
        out[step["id"]] = sorted(codes)
    return out


def build_script(steps, exits):
    """One shell for all blocks: names set in one block live in the next.

    No `set -e`: each step's own exit is recorded and matched against the
    codes the page promises for that step; anything else fails the step
    and skips the rest.
    """
    parts = ["__walk_failed=0"]
    for step in steps:
        allowed = " ".join(str(code) for code in exits[step["id"]])
        parts.append("if [ $__walk_failed -eq 0 ]; then")
        parts.extend(step["commands"])
        parts.append("__walk_code=$?")
        parts.append('echo "__WALK__ %s exit=$__walk_code"' % step["id"])
        parts.append('case " %s " in' % allowed)
        parts.append("  *\" $__walk_code \"*) ;;")
        parts.append("  *) __walk_failed=1;;")
        parts.append("esac")
        parts.append("fi")
    parts.append('echo "__WALK__ done failed=$__walk_failed"')
    parts.append("exit $__walk_failed")
    return "\n".join(parts) + "\n"


def cmd_list(args: argparse.Namespace) -> int:
    steps = check_twins(args.page)
    print(json.dumps(steps, indent=2))
    return 0


def cmd_exits(args: argparse.Namespace) -> int:
    steps = check_twins(args.page)
    print(json.dumps(expected_exits(args.page, steps), indent=2))
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    steps = check_twins(args.page)
    exits = expected_exits(args.page, steps)
    work = os.path.abspath(args.work)
    os.makedirs(work, exist_ok=True)
    script = build_script(steps, exits)
    try:
        with (tempfile.TemporaryDirectory(prefix="walk-home-", dir=work) as home,
              tempfile.TemporaryFile() as capture):
            path = "/usr/bin:/bin"
            if args.bin_dir:
                path = os.path.abspath(args.bin_dir) + ":" + path
            done = subprocess.run(
                ["/usr/bin/unshare", "--user", "--map-current-user", "--net", "--",
                 "/bin/sh", "-c", script],
                cwd=work,
                env={"HOME": home, "PATH": path, "WEFTON_RUNNER_AUTO_START": "0"},
                stdin=subprocess.DEVNULL,
                stdout=capture,
                stderr=subprocess.STDOUT,
                timeout=args.timeout,
            )
            capture.seek(0)
            output = bounded_output(capture, "walk output").splitlines()
    except subprocess.TimeoutExpired:
        print(json.dumps([{"id": step["id"], "ok": False,
                           "detail": "timeout after %ss" % args.timeout}
                          for step in steps], indent=2))
        return 1
    seen = {}
    for line in output:
        match = re.match(r"^__WALK__ (\S+) exit=(\d+)$", line.strip())
        if match:
            seen[match.group(1)] = int(match.group(2))
    report = []
    failed = done.returncode != 0
    earlier_ok = True
    for step in steps:
        row = {"id": step["id"], "line": step["line"], "ok": False, "detail": ""}
        if step["id"] in seen:
            code = seen[step["id"]]
            row["detail"] = "exit=%d (page allows %s)" % (code, exits[step["id"]])
            row["ok"] = code in exits[step["id"]]
        elif earlier_ok:
            row["detail"] = "the shell ended inside this step"
        else:
            row["detail"] = "skipped after an earlier failure"
        earlier_ok = earlier_ok and row["ok"]
        report.append(row)
    failed = failed or not all(row["ok"] for row in report)
    print(json.dumps(report, indent=2))
    if args.report:
        with open(args.report, "w", encoding="utf-8") as handle:
            json.dump(report, handle, indent=2)
    return 1 if failed else 0


# The inventory runs only argv forms covered by a local, disposable fixture.
# It records shell, host, or account operations without interpreting them.
LOCAL_COMMANDS = frozenset({
    "--help", "help", "guide", "--version", "version", "doctor", "doctor --no-canary",
    "setup", "setup --json", "setup --machine", "setup --no-project",
    "setup fetch --check", "setup --operation skills", "status", "status --json",
    "status --human", "project list", "project open --actor human:docwalk",
    "settings show", "models list", "runner status", "task create --example",
    "usage status", "uninstall", "backup verify", "project limits show",
})


def bounded_text(path):
    with path.open("rb") as source:
        return bounded_output(source, str(path))


def bounded_output(source, name):
    limit = 1024 * 1024
    body = source.read(limit + 1)
    if len(body) > limit:
        raise ValueError(f"{name} exceeds the 1 MiB input limit")
    return body.decode("utf-8")


def fresh_run(program, args, lang, home, repo):
    command = ["/usr/bin/unshare", "--user", "--map-current-user", "--net", "--",
               str(program), *args]
    env = {"HOME": str(home), "PATH": f"{home / 'bin'}:/usr/bin:/bin", "WEFTON_LANG": lang,
           "WEFTON_DATA_DIR": str(home / "data"), "WEFTON_RUNNER_AUTO_START": "0",
           "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
    try:
        with tempfile.TemporaryFile() as output:
            done = subprocess.run(command, cwd=repo, env=env, stdin=subprocess.DEVNULL,
                                  stdout=output, stderr=subprocess.STDOUT, timeout=75)
            output.seek(0)
            return done.returncode, bounded_output(output, "CLI output")
    except subprocess.TimeoutExpired:
        return 124, "stopped after 75 seconds"


def clean_detail(text):
    for line in text.splitlines():
        try:
            report = json.loads(line)
        except ValueError:
            continue
        if not isinstance(report, dict):
            continue
        fields = {key: report[key] for key in ("ok", "ready", "next", "code", "reason") if key in report}
        faults = [item.get("code") for item in report.get("platform_faults", []) if isinstance(item, dict)]
        if faults:
            fields["platform_faults"] = faults
        if fields:
            return json.dumps(fields, ensure_ascii=False)
    return " ".join(line.strip() for line in text.splitlines() if line.strip())[:500]


def add_generated_rows(writer, surface, body, lookup):
    for number, line in enumerate(body.splitlines(), 1):
        if not line.strip():
            continue
        writer.writerow((f"{surface}:{number}", line, "printed by installed CLI", "emitted",
                         "Output emission verified. Prose and command behavior need their own checks."))
        if surface.endswith(" guide"):
            add_inline_rows(writer, f"{surface}:{number}", line, lookup)


def add_inline_rows(writer, place, text, lookup):
    for example in re.findall(r"`(wefton(?: [^`]+)?|backup verify)`", text):
        command = example if example.startswith("wefton") else f"wefton {example}"
        writer.writerow((place, example, *lookup(command)))


def add_page_rows(writer, path, root, lookup):
    name = path.relative_to(root).as_posix()
    fence = None
    for number, line in enumerate(bounded_text(path).splitlines(), 1):
        text = line.strip()
        if text.startswith("```"):
            fence = text[3:].strip() if fence is None else None
            continue
        if not text or text.startswith(("<!--", "#", "| ---")):
            continue
        place = f"{name}:{number}"
        if fence is not None and text.startswith("wefton "):
            writer.writerow((place, text, *lookup(text)))
        else:
            writer.writerow((place, text, "inventory", "unverified",
                             "Needs a separate fixture or prose check."))
        if fence is None:
            add_inline_rows(writer, place, text, lookup)


def help_topics(menu):
    topics = set()
    for line in menu.splitlines():
        route = re.match(r"^([a-z][a-z0-9-]*(?: [a-z][a-z0-9-]*)*)(?= \[| <| --| /|$)", line)
        if route:
            words = route.group(1).split()
            topics.update(" ".join(words[:index]) for index in range(1, len(words) + 1))
    return topics


def run_help_inventory(writer, run, lookup, catalog):
    for lang in ("en", "zh-TW"):
        code, menu = run(["--help"], lang)
        if code != 0 or not menu.startswith(("Usage: wefton", "用法：wefton")):
            raise ValueError(f"could not read root help in {lang}: {menu[:500]}")
        topics = help_topics(menu) | catalog | {"help", "backup verify", "mcp", "host-service"}
        code, service_help = run(["host-service", "--help"], lang)
        if code == 0:
            add_generated_rows(writer, f"wefton ({lang}) host-service --help", service_help, lookup)
            match = re.search(r"host-service <([a-z|]+)>", service_help)
            if match:
                topics.update(f"host-service {verb}" for verb in match.group(1).split("|"))
        add_generated_rows(writer, f"wefton ({lang}) --help", menu, lookup)
        code, guide = run(["guide"], lang)
        writer.writerow((f"wefton ({lang}) guide", "wefton guide", "installed CLI", f"exit {code}",
                         clean_detail(guide)))
        add_generated_rows(writer, f"wefton ({lang}) guide", guide, lookup)
        for topic in sorted(topics):
            code, body = run(["help", *topic.split()], lang)
            surface = f"wefton ({lang}) help {topic}"
            writer.writerow((surface, f"wefton help {topic}", "installed CLI", f"exit {code}",
                             clean_detail(body)))
            if code == 0:
                add_generated_rows(writer, surface, body, lookup)


def cmd_audit(args):
    root = Path(__file__).resolve().parents[2]
    program = Path(args.program).resolve(strict=True)
    paths = [root / name for name in ("README.md", "README.zh-TW.md", "INSTALL_FOR_AGENTS.md", "SECURITY.md")]
    pages = (path for directory in ("docs", "assets/skills")
             for path in (root / directory).rglob("*.md") if not path.is_symlink())
    paths.extend(sorted(itertools.islice(pages, 1025)))
    if len(paths) > 1024:
        raise ValueError("document inventory exceeds 1024 files")
    catalog_path = root / "crates/wefton/tests/it/data/command_catalog_linux.txt"
    catalog = set(re.findall(r"^route (.*?) \|", bounded_text(catalog_path), re.MULTILINE))
    with tempfile.TemporaryDirectory(prefix="docrun-") as temp:
        fixture = Path(temp)
        home, repo = (fixture / name for name in ("home", "repo"))
        for directory in (home, repo, home / "bin"):
            directory.mkdir(mode=0o700)
        for tool in ("codex", "muse"):
            stub = home / "bin" / tool
            stub.write_text("#!/bin/sh\nprintf '%s\\n' 0.171.0\n", encoding="utf-8")
            stub.chmod(0o700)
        git_env = {"HOME": str(home), "PATH": "/usr/bin:/bin", "GIT_CONFIG_NOSYSTEM": "1",
                   "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_AUTHOR_NAME": "Docs walk",
                   "GIT_COMMITTER_NAME": "Docs walk", "GIT_AUTHOR_EMAIL": "docs@example.invalid",
                   "GIT_COMMITTER_EMAIL": "docs@example.invalid"}
        for argv in (["init", "-q", "-b", "main"], ["commit", "--allow-empty", "-qm", "Fixture"]):
            subprocess.run(["/usr/bin/git", *argv], cwd=repo, env=git_env, check=True, timeout=10)

        def run(argv, lang="en"):
            return fresh_run(program, argv, lang, home, repo)

        results = {}
        project = None
        for attempt in ("setup --json", "project open --actor human:docwalk", "status --json"):
            code, body = run(shlex.split(attempt))
            results[attempt] = code, body
            if attempt.startswith("project open") and code == 0:
                for line in body.splitlines():
                    if line.startswith("{"):
                        record = json.loads(line)
                        project_record = record.get("project")
                        candidate = record.get("projectId")
                        if not candidate and isinstance(project_record, dict):
                            candidate = project_record.get("id")
                        if isinstance(candidate, str):
                            project = candidate
                            break

        def lookup(example):
            argv = example.removeprefix("wefton ").strip()
            if argv.startswith("project open") and re.fullmatch(r"project open --actor human:[a-z]+", argv):
                argv = "project open --actor human:docwalk"
            project_route = project is not None and argv in (
                "runner status --project <id>", "settings show --project <id>",
                "project limits show --project <id>",
            )
            if project_route:
                argv = argv.replace("<id>", project)
            if argv not in LOCAL_COMMANDS and not argv.startswith("help ") and not project_route:
                return "inventory", "unverified", "Needs a matching fixture or a previous command's output."
            if "<" in argv or any(char in argv for char in "|;$\n"):
                return "inventory", "unverified", "Requires substitution or shell setup."
            if argv not in results:
                results[argv] = run(shlex.split(argv))
            code, body = results[argv]
            return f"isolated CLI: wefton {argv}", f"exit {code}", clean_detail(body)

        destination = Path(args.output).absolute()
        with tempfile.TemporaryDirectory(prefix="docrun-list-", dir=destination.parent) as staging:
            pending = Path(staging) / "list.tsv"
            with pending.open("w", encoding="utf-8", newline="") as output:
                writer = csv.writer(output, delimiter="\t", lineterminator="\n")
                writer.writerow(("place", "text", "tried how", "result", "what is true"))
                for path in paths:
                    add_page_rows(writer, path, root, lookup)
                for attempt in results.keys() & {"project open --actor human:docwalk", "status --json"}:
                    writer.writerow(("fresh setup walk", f"wefton {attempt}", *lookup(f"wefton {attempt}")))
                run_help_inventory(writer, run, lookup, catalog)
                output.flush()
                os.fsync(output.fileno())
            pending.replace(destination)
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--page", default=None,
                        help="walked page (default: README.md beside the tool)")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("list", help="print the ordered page steps as JSON")
    sub.add_parser("exits", help="print the page-promised exit codes per step")
    audit = sub.add_parser("audit", help="inventory the documentation and sample the installed CLI")
    audit.add_argument("--program", required=True, help="local wefton executable")
    audit.add_argument("--output", required=True, help="output TSV path")
    run = sub.add_parser("run", help="walk the page in one fresh shell")
    run.add_argument("--work", required=True, help="fresh working folder")
    run.add_argument("--bin-dir", help="folder containing locally built programs and stand-ins")
    run.add_argument("--timeout", type=int, default=600,
                     help="whole-walk seconds")
    run.add_argument("--report", default=None,
                     help="write the JSON report here")
    args = parser.parse_args(argv)
    if args.page is None:
        args.page = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                 "..", "..", "README.md")
    args.page = os.path.abspath(args.page)
    if args.command == "audit":
        return cmd_audit(args)
    if args.command == "list":
        return cmd_list(args)
    if args.command == "exits":
        return cmd_exits(args)
    return cmd_run(args)


if __name__ == "__main__":
    sys.exit(main())
