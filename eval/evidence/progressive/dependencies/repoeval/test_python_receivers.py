import ast
import textwrap
from types import SimpleNamespace
import unittest

from python_receivers import Receivers, receiver_expression


SERVICE = """class Client:
    def execute(self):
        return 1
"""


def resolve(source, prefix, files=None, path="pkg/app.py"):
    source = textwrap.dedent(source).strip()
    hole = next(i for i, line in enumerate(source.splitlines(), 1) if line.strip() == "pass")
    trees = {name: ast.parse(text) for name, text in (files or {"pkg/service.py": SERVICE}).items()}
    trees[path] = ast.parse(source)
    return Receivers(SimpleNamespace(usages=(), trees=trees)).resolve(path, hole, prefix)


class ReceiversTest(unittest.TestCase):
    def test_nested_prefix_locates_innermost_receiver(self):
        value = receiver_expression("    return outer([client.")
        self.assertIsInstance(value, ast.Name)
        self.assertEqual(value.id, "client")
        self.assertIsNone(receiver_expression("    return 'client."))

    def test_unterminated_string_inside_open_call_abstains(self):
        self.assertIsNone(receiver_expression('return outer("""client.'))

    def test_module_alias_and_annotation_in_defining_scope(self):
        source = """
            from . import service as api
            def main(client: api.Client):
                pass
        """
        owner = resolve(source, "    result = client.")
        self.assertEqual((owner.path, owner.node.name), ("pkg/service.py", "Client"))
        owner = resolve(source, "    return api.")
        self.assertIsInstance(owner.node, ast.Module)
        self.assertEqual(owner.path, "pkg/service.py")

    def test_module_level_constructor_and_direct_constructor_receiver(self):
        source = """
            from .service import Client as Service
            client = Service()
            pass
        """
        for prefix in ("client.", "Service()."):
            with self.subTest(prefix=prefix):
                owner = resolve(source, prefix)
                self.assertEqual((owner.path, owner.node.name), ("pkg/service.py", "Client"))

    def test_instance_field_from_annotated_parameter(self):
        source = """
            from .service import Client
            class Worker:
                def __init__(self, api: Client):
                    self.client = api
                def process(self):
                    pass
        """
        owner = resolve(source, "        return self.client.")
        self.assertEqual((owner.path, owner.node.name), ("pkg/service.py", "Client"))

    def test_conditional_field_and_shadowed_binding_abstain(self):
        source = """
            from .service import Client
            class Worker:
                def __init__(self):
                    if available():
                        self.client = Client()
                def process(self, Client):
                    pass
        """
        for prefix in ("self.client.", "Client."):
            with self.subTest(prefix=prefix):
                self.assertIsNone(resolve(source, prefix))

        source = """
            from .service import Client
            def main():
                client = Client()
                pass
                client = unknown()
        """
        self.assertIsNone(resolve(source, "    client."))

    def test_absolute_import_requires_repository_root_match(self):
        source = """
            from service import Client
            def main(client: Client):
                pass
        """
        files = {"pkg/service.py": SERVICE}
        self.assertIsNone(resolve(source, "    client.", files, path="app.py"))
        owner = resolve(source, "    client.", {**files, "service.py": SERVICE}, path="app.py")
        self.assertEqual(owner.path, "service.py")

    def test_method_annotation_with_class_local_binding_abstains(self):
        source = """
            from .service import Client
            class Worker:
                from .other import Client
                def __init__(self, client: Client):
                    self.client = client
                def work(self, client: Client):
                    pass
        """
        files = {"pkg/service.py": SERVICE, "pkg/other.py": SERVICE}
        for prefix in ("    client.", "    self.client."):
            with self.subTest(prefix=prefix):
                self.assertIsNone(resolve(source, prefix, files))

    def test_ambiguous_absolute_module_abstains(self):
        source = """
            from service import Client
            def main():
                pass
        """
        files = {"left/service.py": SERVICE, "right/service.py": SERVICE}
        self.assertIsNone(resolve(source, "    Client.", files))


if __name__ == "__main__":
    unittest.main()
