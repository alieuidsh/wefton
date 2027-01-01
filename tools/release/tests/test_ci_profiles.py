"""The ci-real-iso nextest profile stays the default with longer limits."""
import pathlib
import tomllib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]


def profiles():
    with open(ROOT / ".config/nextest.toml", "rb") as stream:
        config = tomllib.load(stream)
    return config["profile"], config.get("test-groups", {})


class CiRealIsoProfile(unittest.TestCase):
    def test_long_profile_is_the_gate_rewrite_of_default(self):
        by_name, _ = profiles()
        long = by_name["ci-real-iso"]
        # The gate gives a real_iso test 20 slow periods of 20 s: 400 s.
        self.assertEqual(long["slow-timeout"]["period"], "20s")
        self.assertEqual(long["slow-timeout"]["terminate-after"], 20)
        self.assertFalse(long["fail-fast"])
        self.assertNotIn("test-threads", long)

    def test_long_profile_carries_every_default_override(self):
        by_name, groups = profiles()
        default = by_name["default"]["overrides"]
        long = by_name["ci-real-iso"]["overrides"]
        self.assertEqual([item["filter"] for item in long],
                         [item["filter"] for item in default])
        for want, got in zip(default, long):
            with self.subTest(filter=want["filter"]):
                for key in ("priority", "threads-required", "test-group",
                            "success-output"):
                    self.assertEqual(got.get(key), want.get(key), key)
                if "slow-timeout" in want:
                    self.assertEqual(got["slow-timeout"]["period"],
                                     want["slow-timeout"]["period"])
                else:
                    self.assertNotIn("slow-timeout", got)
                if "test-group" in got:
                    self.assertIn(got["test-group"], groups)

    def test_every_long_slow_timeout_ends_after_20_periods(self):
        by_name, _ = profiles()
        long = by_name["ci-real-iso"]
        timeouts = [long["slow-timeout"]] + [
            item["slow-timeout"] for item in long["overrides"]
            if "slow-timeout" in item]
        self.assertGreater(len(timeouts), 1)
        for timeout in timeouts:
            self.assertEqual(timeout["terminate-after"], 20)

    def test_realiso_sets_use_the_long_profile(self):
        owned = (ROOT / "xtask/src/ci_tests.rs").read_text(encoding="utf-8")
        self.assertIn('"ci-real-iso"', owned)
        self.assertIn('"test(real_iso_)"', owned)
        self.assertIn('"not test(rtpinid_ff_binary_) and not test(real_iso_)'
                      ' and not test(stall_zero_real_)'
                      ' and not test(review_no_engine_)"', owned)


if __name__ == "__main__":
    unittest.main()
