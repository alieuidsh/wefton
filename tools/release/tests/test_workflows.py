"""The public workflows stay safe for forks and cannot publish by themselves."""
import json
import pathlib
import re
import subprocess
import textwrap
import unittest

from release_fixture import export_release

WORKFLOWS = pathlib.Path(__file__).resolve().parents[3] / '.github/workflows'


def jobs(name):
    text = (WORKFLOWS / name).read_text(encoding='utf-8')
    head, body = text.split('\njobs:\n', 1)
    parts = re.split(r'(?m)^  ([\w-]+):\n', body)
    return head, dict(zip(parts[1::2], parts[2::2]))


def run_blocks(text):
    return re.findall(r'(?m)^( +)(?:- )?run: (\|\n(?:\1 .*\n|\n)+|.*\n)', text)


class Workflows(unittest.TestCase):
    def test_new_jobs_skip_private_repositories_and_have_time_limits(self):
        for name in ('ci.yml', 'release.yml', 'runtime-list.yml'):
            for job, body in jobs(name)[1].items():
                with self.subTest(workflow=name, job=job):
                    self.assertIn('!github.event.repository.private', body)
                    self.assertRegex(body, r'timeout-minutes: \d+')

    def test_missing_runtime_branch_skips_publication_steps(self):
        observe = jobs('runtime-list.yml')[1]['observe']
        self.assertIn('git ls-remote --heads origin', observe)
        self.assertIn('The runtime-list branch has not been created yet.', observe)
        self.assertEqual(observe.count("if: steps.branch.outputs.exists == 'true'"), 3)

    def test_actions_are_pinned_and_no_expression_reaches_a_shell(self):
        for path in WORKFLOWS.glob('*.yml'):
            text = path.read_text(encoding='utf-8')
            with self.subTest(workflow=path.name):
                for action in re.findall(r'uses: (\S+)', text):
                    self.assertRegex(action, r'^actions/[\w-]+@[0-9a-f]{40}$')
                for _, block in run_blocks(text):
                    self.assertNotIn('${{', block)
                self.assertNotIn('secrets.', text)
                self.assertNotRegex(text, r'(?m)^\s*pull_request_target\b')

    # Setup commands the disposable runner needs and the rehearsal never
    # runs. Each line is named alone, so an added line fails the test.
    BUBBLEWRAP = ('sudo apt-get update',
                  'sudo apt-get install -y --no-install-recommends bubblewrap',
                  'sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0')
    SETUP_COMMANDS = (*BUBBLEWRAP, *BUBBLEWRAP,  # lint and test
                      r"""channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)""",
                      'test -n "$channel"',
                      'rustup toolchain install "$channel" --profile minimal --component rustfmt --component clippy',
                      'echo "RUSTUP_TOOLCHAIN=$channel" >> "$GITHUB_ENV"',
                      'cargo install cargo-deny --locked --version 0.20.2',
                      # Twice: the test jobs run the sets with it, and the
                      # lint job proves the set/test parity with it.
                      'cargo install cargo-nextest --locked --version 0.9.151',
                      'cargo install cargo-nextest --locked --version 0.9.151')

    def test_export_exercises_every_public_ci_command(self):
        uses = []
        commands = []
        body = jobs('ci.yml')[1]
        for job in body.values():
            uses.extend(re.findall(r'uses: (\S+)', job))
            for _, block in run_blocks(job):
                commands.extend(line.strip() for line in
                                block.removeprefix('|\n').strip().splitlines())
        # One pinned checkout per job: an added uses step fails the count or
        # the action name, even when it is pinned.
        for action in uses:
            self.assertRegex(action, r'^actions/checkout@[0-9a-f]{40}$')
        self.assertEqual(len(uses), len(body))
        setup = [cmd for cmd in commands if cmd in self.SETUP_COMMANDS]
        rest = [cmd for cmd in commands if cmd not in self.SETUP_COMMANDS]
        self.assertCountEqual(setup, list(self.SETUP_COMMANDS))
        ci = export_release.public_ci
        lanes = ci.LANES
        # A step added to ci.yml fails here unless the rehearsal runs it or
        # names it as left out through REDUCED.
        rehearsed = [ci.REDUCED.get(cmd, cmd) for cmd in rest]
        self.assertCountEqual(rehearsed, [ci.FETCH] +
                              [cmd for lane in lanes.values() for cmd in lane])
        self.assertLess(commands.index('cargo fetch --locked'),
                        commands.index('python3 -m unittest discover -s tools/release/tests'))
        self.assertIn('cargo deny check advisories', lanes['deny'])
        self.assertIn('cd engine && cargo deny --config ../deny.toml check advisories',
                      lanes['deny'])

    def test_reduced_commands_keep_the_full_ci_command_and_name_the_gap(self):
        text = (WORKFLOWS / 'ci.yml').read_text(encoding='utf-8')
        ci = export_release.public_ci
        # The lint job runs the rehearsable check form literally; the test
        # sets run reduced (the rehearsal lists instead of running them).
        self.assertIn('cargo xtask check --frozen --skip-tests', text)
        self.assertNotIn('cargo xtask check --frozen\n', text)
        for full, reduced in ci.REDUCED.items():
            with self.subTest(command=full):
                self.assertIn(full, text)
                self.assertTrue(any(reduced in lane for lane in ci.LANES.values()))
        # The matrix comes from the owning command: one job per listed set,
        # and the set reaches the shell only through the environment.
        self.assertIn('fromJSON(needs.sets.outputs.sets)', text)
        self.assertIn('cargo xtask ci-tests run "$SET"', text)
        # Every left-out step and set is named in the one NOT RUN line,
        # which stays one plain line and never reads as "all of CI passed".
        line = ci.NOT_RUN_LINE
        self.assertNotIn('\n', line)
        self.assertIn('NOT RUN', line)
        self.assertIn('merge gate', line)
        self.assertIn('release.yml', line)
        for step in ci.SKIPPED_TEST_STEPS:
            with self.subTest(step=step):
                self.assertIn(step, line)
                check_rs = (WORKFLOWS.parents[1] / 'xtask/src/check.rs').read_text(
                    encoding='utf-8')
                self.assertIn(f'"{step}"', check_rs)
        self.assertNotIn("WEFTON_REQUIRE_REAL_BWRAP", text)
        matrix = subprocess.run(
            ["cargo", "run", "--frozen", "--quiet", "-p", "xtask", "--",
             "ci-tests", "--list-json", "--github-output"],
            cwd=WORKFLOWS.parents[1], capture_output=True, text=True, timeout=600,
            check=True).stdout.strip()
        self.assertTrue(matrix.startswith("sets="))
        sets = json.loads(matrix.removeprefix("sets="))
        # A set added to the command fails here until the rehearsal names
        # it; a set named but no longer owned fails the other way.
        self.assertEqual(len(sets), len(set(sets)))
        self.assertGreater(len(sets), 0)
        self.assertCountEqual(sets, list(ci.SKIPPED_TEST_SETS))
        for name in sets:
            with self.subTest(set=name):
                self.assertIn(name, line)

    def test_draft_requires_success_for_the_tag_commit(self):
        draft = jobs('release.yml')[1]['draft']
        self.assertIn('actions: read', draft)
        self.assertIn('GH_TOKEN: ${{ github.token }}', draft)
        gate = textwrap.dedent(run_blocks(draft)[0][1][2:])
        self.assertIn('ci.yml/runs?event=push&branch=main&head_sha=$GITHUB_SHA', gate)
        for result in ('', 'other completed success', 'tag in_progress', 'tag completed failure',
                       'tag completed success'):
            with self.subTest(result=result):
                command = 'gh() { echo "$reply"; }\n' + gate
                done = subprocess.run(['bash', '-ec', command], capture_output=True,
                                      env={'reply': result, 'GITHUB_SHA': 'tag'}, timeout=5)
                self.assertEqual(done.returncode == 0, result == 'tag completed success')
                if not result:
                    self.assertIn(b'has not run', done.stdout)

    def test_release_rights_are_split_and_the_release_is_a_draft(self):
        head, body = jobs('release.yml')
        self.assertNotIn('pull_request', head)
        self.assertIn('permissions: {}', head)
        self.assertEqual([j for j, b in body.items() if 'id-token: write' in b], ['attest'])
        self.assertEqual([j for j, b in body.items() if 'contents: write' in b], ['draft'])
        for job in ('attest', 'draft'):
            self.assertNotIn('actions/checkout', body[job])
        self.assertIn('--draft', body['draft'])


if __name__ == '__main__':
    unittest.main()
