"""perf_check budgets: strict time parsing and full scenario coverage.

Every scenario is either measured against a budget row or listed in the
budget file's measured_not_judged map with a reason; the release check
fails when a scenario is in neither. Missing GNU time keys fail instead
of parsing as zero.
"""
import contextlib
import io
import json
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import perf_check


TIME_OUT = """\tElapsed (wall clock) time (h:mm:ss or m:ss): 0:00.12
\tUser time (seconds): 0.07
\tSystem time (seconds): 0.02
\tMaximum resident set size (kbytes): 12345
"""


class Spread(unittest.TestCase):
    def test_tight_is_stable(self):
        self.assertLess(perf_check.spread([96.0, 100.0, 104.0]), 0.10)

    def test_ten_percent_is_not_under(self):
        self.assertGreaterEqual(perf_check.spread([95.0, 100.0, 105.0]), 0.10)

    def test_zero_median(self):
        self.assertEqual(perf_check.spread([0.0, 0.0]), 0.0)
        self.assertEqual(perf_check.spread([0.0, 0.0, 1.0]), float('inf'))


class ParseTimeFile(unittest.TestCase):
    def parse(self, text):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / 'time.txt'
            path.write_text(text)
            return perf_check.parse_time_file(path)

    def test_valid_output_parses(self):
        wall, cpu, rss = self.parse(TIME_OUT)
        self.assertAlmostEqual(wall, 120.0)
        self.assertAlmostEqual(cpu, 90.0)
        self.assertAlmostEqual(rss, 12345 / 1024.0)

    def test_missing_keys_fail_instead_of_zero(self):
        with self.assertRaises(perf_check.Fail):
            self.parse('')
        with self.assertRaises(perf_check.Fail):
            self.parse('\tUser time (seconds): 0.01\n')
        with self.assertRaises(perf_check.Fail):
            self.parse(TIME_OUT.replace('Maximum resident set size', 'Missing key'))


@unittest.skipUnless(pathlib.Path('/usr/bin/time').is_file(), 'perf subset needs GNU time')
class Coverage(unittest.TestCase):
    def budget(self, drop_listed=(), add_listed=(), drop_field=None):
        big = {'wall_ms': 10 ** 9, 'cpu_ms': 10 ** 9, 'rss_mb': 10 ** 9}
        scenarios = {name: {'cold': dict(big)} for name in perf_check.SCENARIOS}
        if drop_field:
            del scenarios[drop_field[0]]['cold'][drop_field[1]]
        listed = {name: 'judged by perf check --full' for name in perf_check.SCENARIOS_ALL
                  if name not in perf_check.SCENARIOS}
        for name in drop_listed:
            del listed[name]
        for name in add_listed:
            listed[name] = 'listed by mistake'
        return {'scenarios': scenarios, 'measured_not_judged': listed}

    def run_main(self, budget, walls=None):
        samples = iter(walls or ())

        def sample(binary, args, *rest, **kwargs):
            wall = next(samples) if walls and args[0] == 'status' else 1.0
            return mock.Mock(returncode=0, stdout='one\ntwo\n'), wall, 1.0, 1.0

        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / 'budget.json'
            path.write_text(json.dumps(budget))
            argv = ['perf_check.py', '--binary', '/bin/true', '--budget', str(path)]
            with mock.patch.object(sys, 'argv', argv), mock.patch.object(
                    perf_check, 'fixture',
                    return_value=(pathlib.Path(tmp), 'project-x')), mock.patch.object(
                    perf_check, 'run', side_effect=sample) as measured:
                return perf_check.main(), measured

    def test_scenario_in_neither_fails_release(self):
        code, measured = self.run_main(self.budget(drop_listed=('inbox',)))
        self.assertEqual(code, 1)
        measured.assert_not_called()

    def test_measured_scenario_must_not_be_listed(self):
        code, _ = self.run_main(self.budget(add_listed=('status',)))
        self.assertEqual(code, 1)

    def test_missing_budget_field_fails(self):
        code, _ = self.run_main(self.budget(drop_field=('status', 'rss_mb')))
        self.assertEqual(code, 1)

    def test_covered_budget_passes(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code, measured = self.run_main(self.budget())
        self.assertEqual(code, 0)
        self.assertEqual(measured.call_count, 2 * len(perf_check.SCENARIOS))
        self.assertIn('5 judged', out.getvalue())

    def test_unstable_wall_budget(self):
        budget = self.budget()
        budget['scenarios']['status']['cold']['wall_ms'] = 100
        for lowest, expected, summary in [
            (101, 1, '1 over budget; 5 judged'),
            (100, 0, '4 judged, all within budget'),
        ]:
            with self.subTest(lowest=lowest):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    code, _ = self.run_main(budget, [lowest] + [200] * 9)
                self.assertEqual(code, expected, out.getvalue())
                self.assertIn(summary, out.getvalue())
                self.assertIn('FAIL perf status' if expected else 'UNSTABLE perf status',
                              out.getvalue())

    def test_no_stable_measurements_fails(self):
        out = io.StringIO()
        with mock.patch.object(perf_check, 'SCENARIOS', ('status',)), contextlib.redirect_stdout(out):
            code, _ = self.run_main(self.budget(), [100] + [200] * 9)
        self.assertEqual(code, 1)
        self.assertIn('0 judged', out.getvalue())
        self.assertNotIn('all within budget', out.getvalue())


if __name__ == '__main__':
    unittest.main()
