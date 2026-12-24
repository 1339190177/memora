import ast
import unittest
from types import SimpleNamespace

from crosscodeeval_hops import declarations


class HopsTest(unittest.TestCase):
    def test_only_expands_visible_call_with_unambiguous_import(self):
        source = """from package.helpers import prepare, submit, finish

def workflow():
    prepare()
    submit()
    pass
    finish()
"""
        helpers = """def prepare():
    return True

def submit():
    return False

def finish():
    return 1
"""
        bank = SimpleNamespace(
            usages=(),
            files={"app.py": source.splitlines()},
            trees={"app.py": ast.parse(source), "package/helpers.py": ast.parse(helpers)},
        )
        case = dict(path="app.py", start=6, end=6, before="    submit()\n", after="")
        self.assertEqual(declarations(bank, case), [("package/helpers.py", "submit", 4, 5)])

    def test_ambiguous_module_stem_is_not_expanded(self):
        source = """from helpers import submit

def workflow():
    submit()
    pass
"""
        helpers = "def submit():\n    return False\n"
        bank = SimpleNamespace(
            usages=(),
            files={"app.py": source.splitlines()},
            trees={"app.py": ast.parse(source), "a/helpers.py": ast.parse(helpers),
                   "b/helpers.py": ast.parse(helpers)},
        )
        case = dict(path="app.py", start=5, end=5, before="    submit()\n", after="")
        self.assertEqual(declarations(bank, case), [])


if __name__ == "__main__":
    unittest.main()
