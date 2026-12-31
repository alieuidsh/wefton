"""The public workflows stay safe for forks and cannot publish by themselves."""
import pathlib
import re
import unittest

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
