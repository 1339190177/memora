import json
import os
import unittest
from unittest.mock import patch

import stages


class EnvironmentTest(unittest.TestCase):
    def test_default_does_not_override_retrieval(self):
        with patch.dict(os.environ, {"PATH": "local"}, clear=True):
            env, settings = stages.run_environment(True)
            self.assertEqual(env, {"PATH": "local", "MEMORA_TASK_TRACE": "1"})
            self.assertEqual(json.loads(settings), {})

    def test_explicit_experiments_are_preserved_and_labelled(self):
        overrides = dict(MEMORA_CODE_DICTIONARY="0", MEMORA_EVIDENCE_STRUCTURAL="1",
                         MEMORA_EVIDENCE_ROUTES="1")
        with patch.dict(os.environ, dict(overrides, PRIVATE_VALUE="unrelated"), clear=True):
            env, settings = stages.run_environment(False)
            self.assertEqual(json.loads(settings), overrides)
            self.assertEqual(env, dict(os.environ, MEMORA_TASK_TRACE="0"))

    def test_unrecorded_flags_and_secrets_never_reach_capture(self):
        with patch.dict(os.environ, dict(MEMORA_CODE_EXPANSION="0", MEMORA_PARTIAL_FUSION="1",
                                        MEMORA_API_KEY="secret", MEMORA_TASK_TRACE="1"), clear=True):
            env, settings = stages.run_environment(False)
            self.assertEqual(env, {"MEMORA_TASK_TRACE": "0"})
            self.assertEqual(settings, "{}")

    def test_floor_requires_an_explicit_valid_experiment(self):
        with patch.dict(os.environ, {"MEMORA_TASK_MIN_SIMILARITY": "0.7"}, clear=True):
            self.assertNotIn("MEMORA_TASK_MIN_SIMILARITY", stages.run_environment(False)[0])
            env, settings = stages.run_environment(False, 0.5)
            self.assertEqual(json.loads(settings), {"MEMORA_TASK_MIN_SIMILARITY": "0.5"})
            self.assertEqual(env["MEMORA_TASK_MIN_SIMILARITY"], "0.5")
            for invalid in [0., -1., 1.1, float('nan'), float('inf'), 1e-100]:
                with self.assertRaises(ValueError):
                    stages.run_environment(False, invalid)

    def test_matching_only_passes_lengths_from_the_requested_suite(self):
        from types import SimpleNamespace
        recorded = [
            dict(source="live", key="a", auggie_tokens="330", auggie_full="111"),
            dict(source="historical", key="b", auggie_tokens="210", auggie_full="000"),
        ]
        for suite, key, cap in [("holdout", "a", 330), ("rust", "b", 210)]:
            args = SimpleNamespace(semantic=True, trace=False, match_auggie=True, suite=suite)
            with patch.object(stages.check, "read", return_value=recorded), \
                    patch.object(stages, "capture_suite", return_value=[dict(key=key)]) as run:
                rows = stages.evaluate(args, {})
            self.assertEqual(run.call_args.args[1]["token_caps"], {key: cap})
            self.assertEqual(rows, [dict(key=key, cap=cap, variant="matched")])


class TransferTest(unittest.TestCase):
    def test_frozen_inputs_are_checked_before_capture(self):
        import hashlib
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from types import SimpleNamespace

        with TemporaryDirectory() as folder:
            root = Path(folder)
            args = SimpleNamespace(suite="transfer", project=root, binary=root / "cli")
            inputs = {"questions": b'["query"]', "refs": b'["source.py:1"]'}
            spec = ("tree", *(hashlib.sha256(data).hexdigest() for data in inputs.values()))
            for name, data in inputs.items():
                (root / ("py." + name)).write_bytes(data)
            with patch.dict(stages.TRANSFER, transfer=spec), \
                    patch.object(stages.check, "capture", return_value=[]) as capture:
                stages.capture_suite(args, {})
                capture.assert_called_once_with(root.resolve() / "py", args.binary.resolve(),
                    [dict(id="0", kind="py", en="query", refs="source.py:1")],
                    prefix="transfer", languages=("en",), tree="tree")
                capture.reset_mock()
                for name, data in inputs.items():
                    file = root / ("py." + name)
                    file.write_bytes(b"[]")
                    with self.assertRaisesRegex(ValueError, name):
                        stages.capture_suite(args, {})
                    file.write_bytes(data)
                capture.assert_not_called()


class PairTest(unittest.TestCase):
    def test_only_reference_suites_receive_auggie_scores(self):
        from pair_runs import pair
        ref = [dict(key="py0en", source="live", auggie_2048="11", auggie_4096="11", auggie_8192="11")]
        for suite, bits in [("holdout", "11"), ("probes", "")]:
            rows = self.rows(suite, ref)
            results = list(pair(suite, rows, rows, ref))
            self.assertEqual(len(results), len(rows))
            self.assertTrue(all(r["auggie"] == bits for r in results))

    @staticmethod
    def rows(suite, ref):
        from pair_runs import expected_keys
        return [dict(variant=v, key=k, hits="1-", stages="+C", retrieval_overrides="{}", tokens="2000")
                for k in expected_keys(suite, ref) for v in stages.LIMITS]

    def test_both_runs_must_cover_the_frozen_inputs_and_all_budgets(self):
        from pair_runs import pair
        for suite in ("tiny", "probes", "toolz", "pydash"):
            rows = self.rows(suite, [])
            self.assertEqual(len(list(pair(suite, rows, rows, []))), len(rows))
            for field in ("variant", "key"):
                missing = [r for r in rows if r[field] != rows[-1][field]]
                with self.subTest(suite=suite, field=field), self.assertRaisesRegex(ValueError, "coverage"):
                    list(pair(suite, missing, missing, []))

    def test_reject_mismatched_runs(self):
        from pair_runs import pair
        ref = [dict(key="a", source="historical", auggie_full="11", auggie_tokens="300")]
        row = dict(variant="matched", key="a", hits="10", stages="+B",
                   retrieval_overrides="{}", tokens="280", cap="300")
        self.assertEqual(len(list(pair("rust", [row], [row], ref, matched=True))), 1)
        for bad in ([row, row], [], [dict(row, key="b")], [dict(row, cap="301")],
                    [dict(row, stages="++")], [dict(row, tokens="301")],
                    [dict(row, retrieval_overrides='{"MEMORA_CODE_DICTIONARY":"1"}')]):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                list(pair("rust", [row], bad, ref, matched=True))
