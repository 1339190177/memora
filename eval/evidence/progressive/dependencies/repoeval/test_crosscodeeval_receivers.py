from contextlib import redirect_stdout
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

from crosscodeeval_receivers import report


class ReceiverReportTest(unittest.TestCase):
    def test_same_length_replacement_evidence_is_rejected(self):
        original = "Path: a.py\n1\tdef f(): pass\n"
        replacement = "Path: b.py\n1\tdef f(): pass\n"
        case = dict(id="case", repo="repo", prefix="service.", suffix="f()",
                    gold="service.f()", contexts={"memora": [original, 0, 0]},
                    receiver={"owner": None, "arms": {"memora": {}}})
        generation = dict(id="case", provider="memora", generated="service.f()", exact_ast=True,
                          evidence_bytes=len(original.encode()), callee_lines=0, callee_total=0,
                          evidence_sha256=sha256(original.encode()).hexdigest())
        with TemporaryDirectory() as temporary:
            inputs = Path(temporary) / "inputs.jsonl"
            outputs = Path(temporary) / "outputs.jsonl"
            outputs.write_text(json.dumps(generation) + "\n")
            args = SimpleNamespace(inputs=inputs, outputs=outputs)
            inputs.write_text(json.dumps(case) + "\n")
            with redirect_stdout(StringIO()) as stdout:
                report(args)
            self.assertIn("case\trepo", stdout.getvalue())
            case["contexts"]["memora"][0] = replacement
            inputs.write_text(json.dumps(case) + "\n")
            with self.assertRaisesRegex(ValueError, "Generated evidence differs"):
                report(args)
