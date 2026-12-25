from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from completion_pilot import git
from completion_usage import checked_snapshot, tracked_entries


class MaskedSnapshotTest(unittest.TestCase):
    def test_preserves_symlink_and_uninitialized_submodule(self):
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            original = root / "original"
            original.mkdir()
            source = original / "app.py"
            source.write_text("def main():\n    return example()\n")
            (original / "alias.py").symlink_to("app.py")
            (original / "vendor").mkdir()
            git(original, "init", "--quiet")
            git(original, "add", "app.py", "alias.py")
            git(original, "update-index", "--add", "--cacheinfo", "160000," + "1" * 40 + ",vendor")
            git(original, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
                "-c", "user.name=RepoEval", "-c", "user.email=repoeval@example.invalid",
                "commit", "--quiet", "-m", "Original snapshot")
            tree = git(original, "rev-parse", "HEAD^{tree}").decode().strip()
            masked = root / "masked"
            cases = [dict(id="fixture", tree=tree, path="app.py", start=2, end=2)]

            checked_snapshot(original, masked, cases)
            checked_snapshot(original, masked, cases)
            self.assertEqual((masked / "app.py").read_text(), "def main():\n    pass\n")
            self.assertEqual((masked / "alias.py").readlink(), Path("app.py"))
            self.assertEqual(tracked_entries(masked)["vendor"], tracked_entries(original)["vendor"])
            self.assertEqual(list((masked / "vendor").iterdir()), [])


if __name__ == "__main__":
    unittest.main()
