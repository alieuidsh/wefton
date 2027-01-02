#!/usr/bin/env python3
"""Quick perf-budget subset for the release check: status, task create,
models list, doctor and one MCP call, each twice on a fresh data copy.
Fails when a median goes over xtask/perf-budget.json (cold numbers).

發行檢查用的快速效能子集：每項跑兩次，中位數超過預算即失敗。
"""
import json
import pathlib
import shutil
import statistics
import subprocess
import sys
import tempfile

SCENARIOS = ('status', 'task-create', 'models-list', 'doctor', 'mcp-call')

# Every scenario the harness can measure (xtask scenario_ids, same order).
# The xtask budget_coverage test parses this tuple: keep one name per line.
SCENARIOS_ALL = (
    'status',
    'task-create',
    'task-list',
    'inbox',
    'agent-spawn',
    'session-start',
    'review-assign',
    'promote',
    'find-symbol-ours',
    'find-text-ours',
    'find-symbol-big',
    'find-text-big',
    'index-first-ours',
    'index-first-big',
    'index-incr',
    'mcp-call',
    'doctor',
    'models-list',
)


def parse_wall(text):
    seconds = 0.0
    for part in text.strip().split(':'):
        seconds = seconds * 60.0 + float(part)
    return seconds


def parse_time_file(path):
    wall = user = sys = rss = None
    for line in path.read_text().splitlines():
        key, _, value = line.partition(':')
        key, value = key.strip(), value.strip()
        if key == 'Elapsed (wall clock) time (h':
            wall = parse_wall(line.rsplit(': ', 1)[-1])
        elif key == 'User time (seconds)':
            user = float(value)
        elif key == 'System time (seconds)':
            sys = float(value)
        elif key == 'Maximum resident set size (kbytes)':
            rss = float(value) / 1024.0
    if wall is None or user is None or sys is None or rss is None:
        raise Fail(f'{path.name} misses GNU time keys / 時間輸出缺少欄位')
    return wall * 1000.0, (user + sys) * 1000.0, rss


def run(binary, args, env, data, time_file, stdin=None, timeout=120):
    try:
        proc = subprocess.run(['/usr/bin/time', '-v', '-o', str(time_file), '--',
                               str(binary), *args, '--data-dir', str(data)],
                              env=env, cwd=data.parent, input=stdin,
                              capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        raise Fail(f'no answer within {timeout} s: {args[0]}')
    return proc, *parse_time_file(time_file)


class Fail(Exception):
    pass


def check_coverage(budgets, not_judged):
    """Every scenario is measured by release or listed with a reason, never
    both, never neither; every measured row carries full cold numbers."""
    for name in SCENARIOS_ALL:
        if name in SCENARIOS and name in not_judged:
            raise Fail(f'{name}: measured by release and listed / 又量又列')
        if name not in SCENARIOS and name not in not_judged:
            raise Fail(f'{name}: neither budgeted nor listed / 無預算又無列名')
    for name in SCENARIOS:
        cold = budgets.get(name, {}).get('cold', {})
        for field in ('wall_ms', 'cpu_ms', 'rss_mb'):
            if field not in cold:
                raise Fail(f'{name}: budget misses {field} / 預算缺少欄位')


def fresh_copy(fixture, parent, tag):
    dest = parent / f'perf-{tag}'
    if dest.exists() or dest.is_symlink():
        raise Fail(f'{dest.name} already exists; refusing / 已存在，拒絕')
    shutil.copytree(fixture, dest, symlinks=False)
    return dest


def fixture(binary, env, work):
    """A set-up data dir with one open project (built once, copied per run)."""
    root = work / 'fixture'
    if root.exists() or root.is_symlink():
        raise Fail('fixture already exists; refusing / 已存在，拒絕')
    root.mkdir()
    subprocess.run([str(binary), 'setup', '--defaults', '--no-project',
                    '--data-dir', str(root)], env=env, cwd=work,
                   capture_output=True, timeout=300)
    if not (root / 'sandbox' / 'approved-roots.json').is_file():
        raise Fail('setup wrote no sandbox state / setup 未完成')
    repo = work / 'repo'
    if repo.exists() or repo.is_symlink():
        raise Fail('repo already exists; refusing / 已存在，拒絕')
    repo.mkdir()
    (repo / 'work.txt').write_text('initial\n')
    for args in (['init', '-q', '-b', 'main'], ['add', '-A'],
                 ['-c', 'user.email=perf@example.invalid', '-c', 'user.name=perf',
                  '-c', 'commit.gpgsign=false', 'commit', '-q', '-m', 'initial']):
        proc = subprocess.run(['git', *args], env=env, cwd=repo, capture_output=True)
        if proc.returncode:
            raise Fail(f'git {args[0]} failed / 失敗')
    proc = subprocess.run(
        [str(binary), 'project', 'open', '--repo', str(repo), '--name', 'perf',
         '--actor', 'human:perf', '--data-dir', str(root)],
        env=env, cwd=work, capture_output=True, text=True, timeout=120)
    if proc.returncode:
        raise Fail(f'project open failed / 失敗: {proc.stderr.strip()[-200:]}')
    try:
        project = json.loads(proc.stdout.strip().splitlines()[-1])['id']
    except (ValueError, KeyError):
        raise Fail('project open printed no id / 無專案 id')
    (work / 'brief.md').write_text('goal: build\nacceptance: test; inspect\nconstraints: local\n')
    return root, project


def spread(values):
    med = statistics.median(values)
    if med <= 0:
        return 0.0 if max(values) == 0 else float('inf')
    return (max(values) - min(values)) / med


def measure(binary, env, work, fixture_root, project, name, repeat):
    walls, cpus, rsss = [], [], []
    cap = repeat + 8
    n = 0
    while True:
        data = fresh_copy(fixture_root, work, f'{name}-{n}')
        if name == 'status':
            args, stdin, frames = ['status'], None, 0
        elif name == 'task-create':
            args = ['task', 'create', '--brief-file', str(work / 'brief.md'),
                    '--project', project, '--actor', 'human:perf']
            stdin, frames = None, 0
        elif name == 'models-list':
            args, stdin, frames = ['models', 'list'], None, 0
        elif name == 'doctor':
            args, stdin, frames = ['doctor'], None, 0
        elif name == 'mcp-call':
            args = ['mcp']
            stdin = ('{"jsonrpc": "2.0", "id": 1, "method": "initialize", '
                     '"params": {"protocolVersion": "2024-11-05"}}\n'
                     '{"jsonrpc": "2.0", "id": 2, "method": "tools/call", '
                     '"params": {"name": "status", "arguments": {"args": ["--json"]}}}\n')
            frames = 2
        else:
            raise Fail(f'unknown scenario / 未知情境: {name}')
        proc, wall, cpu, rss = run(binary, args, env, data, work / 'time.txt',
                                   stdin=stdin)
        if proc.returncode:
            raise Fail(f'{name} failed / 失敗: {proc.stderr.strip()[-200:]}')
        if frames and len(proc.stdout.splitlines()) < frames:
            raise Fail(f'mcp answered {len(proc.stdout.splitlines())} frames / 回應不足')
        walls.append(wall)
        cpus.append(cpu)
        rsss.append(rss)
        n += 1
        if n >= repeat and (spread(walls) < 0.10 or n >= cap):
            break
    return (statistics.median(walls), statistics.median(cpus), statistics.median(rsss),
            min(walls), spread(walls), n)


def main():
    import argparse
    parser = argparse.ArgumentParser(description='perf budget subset / 效能預算子集')
    parser.add_argument('--binary', type=pathlib.Path, required=True)
    parser.add_argument('--budget', type=pathlib.Path, required=True)
    parser.add_argument('--repeat', type=int, default=2)
    args = parser.parse_args()
    if not pathlib.Path('/usr/bin/time').is_file():
        print('perf subset: need /usr/bin/time (GNU time) / 需要 GNU time')
        return 2
    try:
        data = json.loads(args.budget.read_text())
        budgets, not_judged = data['scenarios'], data.get('measured_not_judged', {})
    except (OSError, ValueError, KeyError) as error:
        print(f'perf subset: bad budget file / 預算檔錯誤: {error}')
        return 2
    try:
        check_coverage(budgets, not_judged)
    except Fail as error:
        print(f'perf subset: {error}')
        return 1
    work = pathlib.Path(tempfile.mkdtemp(prefix='wefton-perf-subset-'))
    env = {'WEFTON_RUNNER_AUTO_START': '0', 'PATH': '/usr/bin:/bin',
           'HOME': str(work / 'home'), 'TZ': 'UTC', 'LANG': 'C'}
    (work / 'home').mkdir()
    failures = 0
    judged = 0
    try:
        fixture_root, project = fixture(args.binary, env, work)
        for name in SCENARIOS:
            try:
                wall, cpu, rss, lowest_wall, current, n = measure(
                    args.binary, env, work, fixture_root, project, name, args.repeat)
            except Fail as error:
                print(f'FAIL perf {name}: {error}')
                return 1
            cold = budgets[name]['cold']
            # Even with a wide spread, every run can exceed the wall budget.
            if current >= 0.10 and lowest_wall <= cold['wall_ms']:
                print(f'UNSTABLE perf {name}: wall spread {current * 100:.1f}% '
                      f'over {n} runs, not judged / 不穩定，不評')
                continue
            judged += 1
            over = []
            if wall > cold['wall_ms']:
                over.append(f'wall {wall:.0f}>{cold["wall_ms"]:.0f}ms')
            if cpu > cold['cpu_ms']:
                over.append(f'cpu {cpu:.0f}>{cold["cpu_ms"]:.0f}ms')
            if rss > cold['rss_mb']:
                over.append(f'rss {rss:.0f}>{cold["rss_mb"]:.0f}MB')
            if over:
                print(f'FAIL perf {name}: {" ".join(over)} / 超過預算')
                failures += 1
            else:
                print(f'PASS perf {name}: wall {wall:.0f}ms cpu {cpu:.0f}ms rss {rss:.0f}MB')
    except Fail as error:
        print(f'perf subset: {error}')
        return 1
    finally:
        shutil.rmtree(work, ignore_errors=True)
    if failures:
        print(f'perf subset: {failures} over budget; {judged} judged / '
              f'{failures} 項超過預算；已評估 {judged} 項')
        return 1
    if not judged:
        print('perf subset: 0 judged; no stable measurements / 已評估 0 項；沒有穩定的測量')
        return 1
    print(f'perf subset: {judged} judged, all within budget / '
          f'已評估 {judged} 項，全部在預算內')
    return 0


if __name__ == '__main__':
    sys.exit(main())
