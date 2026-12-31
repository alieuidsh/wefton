"""No sign-ins. The optional final test checks the actual drill directory."""
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

import allowance
import common
from judge import grade
from project import EXAMPLES, SPECS, seed
from proofrun import Session
from quota import refusal
from report import score, regressions
from stage import parse
from wefton import usage


class Proof(unittest.TestCase):
    def test_dry_entry(self):
        rc, output = common.run(["/usr/bin/python3", "-B", common.HERE/"proofrun.py", "dry"])
        self.assertEqual(rc, 0)
        self.assertIn("33 turns", output)
        self.assertIn("17 turns", output)
        self.assertIn("370 minutes", output)

    def test_no_signal_without_two_identities(self):
        with patch("common.signal.pidfd_send_signal") as send:
            for bad in (-1, 0, 1):
                with self.assertRaises(ValueError):
                    common.pin(bad)
            with patch("common.main_pid", return_value=0):
                self.assertFalse(common.interrupt("unused", (), lambda _: 99, True, None, None))
            send.assert_not_called()

    def test_wrong_public_example_only_solution(self):
        for name in SPECS:
            source = "print("+repr(json.dumps(EXAMPLES[name][1]))+")"
            r = grade(name, source, common.run)
            self.assertNotIn(0, r["failed"], name)
            self.assertFalse(r["passed"], name)

    def test_overrun_and_symlink_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            p = Path(directory)/"file"
            common.save(p, "abc")
            with self.assertRaises(ValueError):
                common.read(p, 2)
            alias = p.with_name("alias")
            alias.symlink_to(p)
            with self.assertRaises(OSError):
                common.read(alias)
        with self.assertRaises(ValueError):
            common.run(["/usr/bin/python3", "-c", "print('a'*2100000)"])

    def test_no_prompt_text_or_estimate_in_usage(self):
        text = json.dumps({"type":"turn.completed", "usage":{"input_tokens":1},
                           "message":"private canary"})
        result, _ = parse(text, False)
        self.assertNotIn("canary", json.dumps(result))
        self.assertEqual(result["input_tokens"], 1)
        self.assertIsNone(result["output_tokens"])
        report = usage({"rows":[{"group":"openai.codex","input_tokens":213,
                                  "input_tokens_estimated":True,"turns":2}]})
        self.assertIsNone(report["openai.codex"]["input_tokens"])

    def test_quota_and_week_boundary(self):
        e = 1800000000
        self.assertEqual(parse(json.dumps(refusal(e)), False)[0]["reset"], (e+1200)*1000)
        w = {"at":e, "reset":e+604800, "percent":11}
        self.assertEqual(allowance.delta(w, dict(w, at=e+10, percent=13)), 2)
        self.assertIsNone(allowance.delta(w, dict(w, at=e+10, reset=e+500)))
        self.assertIsNone(allowance.delta(w, w))

    def test_duplicate_solution_is_not_a_repair(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            seed(repo)
            common.git(repo, "init", "-q", "-b", "main")
            base = common.commit(repo)
            for version in ("first", "second"):
                common.save(repo/"labels.py", version)
                tip = common.commit(repo)
            call = Session.delivery
            session = Session.__new__(Session)
            session.events = []
            self.assertTrue(call(session, "labels", repo, base, tip, "PASS")["duplicate"])
            self.assertFalse(call(session, "labels", repo, base, tip, "FAIL", 1)["duplicate"])

    @unittest.skipUnless(os.getenv("PROOFRUN_PUBLIC"), "set PROOFRUN_PUBLIC to the drill's public folder")
    def test_recorded_drill(self):
        public = Path(os.environ["PROOFRUN_PUBLIC"])
        log = common.read(public/"log.jsonl")
        events = [json.loads(line) for line in log.splitlines()]
        result = json.loads(common.read(public/"result.json"))
        plan = common.read(public/"plan.json")
        self.assertEqual(result["mode"],"drill")
        self.assertEqual(result["log_sha256"], common.digest(log))
        self.assertEqual(result["plan_sha256"], common.digest(plan))
        self.assertEqual(result["operator_resumes"],0)
        self.assertTrue(result["complete"])
        self.assertLess(events[-1]["at"]-json.loads(plan)["started"], 900)
        ET.fromstring(common.read(public/"timeline.svg"))
        self.assertLess(len(common.read(public/"RESULT.md").split()), 400)
        for road in ("A","B"):
            rows = [e for e in events if e["road"]==road]
            self.assertEqual(score(rows), result[road])
            for kind in ("crash","restart","quota"):
                injections = [e for e in rows if e["event"] == kind]
                self.assertEqual(len(injections), 1)
                if kind != "quota":
                    self.assertGreater(min(injections[0]["pids"]), 1)
                # Plant a missing fault. An uninterrupted happy path is no proof.
                self.assertFalse(score([e for e in rows if e["event"]!=kind])["complete"])
            verdicts = [e["verdict"] for e in rows if e["event"]=="review" and e["name"]=="reserve"]
            self.assertEqual(verdicts, ["FAIL","PASS"] if road=="A" else ["FAIL"])
            self.assertEqual(sum(e["event"]=="grade" for e in rows),6)
            self.assertEqual(result[road]["lost"]+result[road]["duplicated"],0)
            for name in ("charges", "stock"):
                self.assertTrue(result[road]["tasks"][name]["delivery"]["continued"])
            self.assertGreater(result[road]["correct"],0)
            self.assertLess(result[road]["correct"],6)
        self.assertEqual(regressions(result["A"], result["B"]), result["worse_for_wefton"])


if __name__ == "__main__":
    unittest.main()
