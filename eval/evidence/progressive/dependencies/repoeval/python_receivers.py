"""Resolve a Python completion receiver from its visible syntax and local bindings."""

import ast
from collections import defaultdict
from dataclasses import dataclass
from io import StringIO
import textwrap
import tokenize

from freeze import FUNCTION, SCOPES, binds_name, call_path, import_name, module_suffixes, relative_module, walk_scope


def receiver_expression(prefix):
    """Finish a trailing attribute access using a placeholder and matching delimiters."""
    source = textwrap.dedent(prefix)
    if not source.endswith("."):
        return None
    sentinel = "__memora_completion_member__"
    source += sentinel
    pairs = {"(": ")", "[": "]", "{": "}"}
    closing = []
    try:
        for token in tokenize.generate_tokens(StringIO(source).readline):
            if token.type != tokenize.OP:
                continue
            if token.string in pairs:
                closing.append(pairs[token.string])
            elif token.string in pairs.values():
                if not closing or token.string != closing.pop():
                    return None
    except tokenize.TokenError:
        if not closing:
            return None
        # The AST parser checks that closing the collected delimiters repairs the prefix.
    try:
        tree = ast.parse(source + "".join(reversed(closing)))
    except SyntaxError:
        return None
    attributes = [node for node in ast.walk(tree) if isinstance(node, ast.Attribute) and node.attr == sentinel]
    return attributes[0].value if len(attributes) == 1 else None


@dataclass(frozen=True)
class Owner:
    path: str
    node: ast.AST

    def members(self):
        return [node for node in self.node.body if isinstance(node, (*FUNCTION, ast.ClassDef))]


def frame(tree, line):
    """Locate the function containing the hole and its immediate enclosing class."""
    enclosing = [node for node in ast.walk(tree) if isinstance(node, SCOPES)
                 and node.lineno <= line <= node.end_lineno]
    enclosing.sort(key=lambda node: (node.lineno, -node.end_lineno))
    if not enclosing:
        return None, None
    if enclosing[-1] not in tree.body:
        if len(enclosing) != 2 or enclosing[0] not in tree.body or not isinstance(enclosing[0], ast.ClassDef):
            return False, None
        if enclosing[-1] not in enclosing[0].body or not isinstance(enclosing[-1], FUNCTION):
            return False, None
        return enclosing[-1], enclosing[0]
    if isinstance(enclosing[-1], FUNCTION):
        return enclosing[-1], None
    return False, None


def assignment(node):
    if isinstance(node, ast.Assign) and len(node.targets) == 1:
        return node.targets[0], node.value
    if isinstance(node, ast.AnnAssign):
        return node.target, node.value or node.annotation
    return None, None


class Receivers:
    def __init__(self, bank):
        self.bank = bank
        _ = bank.usages
        self.modules = defaultdict(dict)
        for path, tree in bank.trees.items():
            for suffix in module_suffixes(path):
                self.modules[suffix][path] = tree

    def module(self, parts, relative):
        candidates = self.modules.get(tuple(parts), {})
        if relative:
            base = "/".join(parts)
            candidates = {path: tree for path, tree in candidates.items()
                          if path in (base + ".py", base + "/__init__.py")}
        if len(candidates) == 1:
            return Owner(*next(iter(candidates.items())))
        return None

    @staticmethod
    def class_in(owner, name):
        hits = [node for node in owner.node.body if isinstance(node, ast.ClassDef) and node.name == name]
        stores = any(binds_name(node, name) for node in walk_scope(owner.node)
                     if node not in hits)
        imports = any(import_name(node, alias) in {name, "*"}
                      for node in walk_scope(owner.node) if isinstance(node, (ast.Import, ast.ImportFrom))
                      for alias in node.names)
        if len(hits) == 1 and not stores and not imports:
            return Owner(owner.path, hits[0])
        return None

    def imported(self, path, node, alias, rest):
        if isinstance(node, ast.Import):
            absolute = tuple(alias.name.split("."))
            bound = (*absolute, *rest) if alias.asname else (absolute[0], *rest)
            if bound[:len(absolute)] != absolute:
                return None
            names, relative = bound, False
        else:
            if node.level and node.level > path.count("/"):
                return None
            module, relative = relative_module(path, node.level, node.module)
            names = (*module, alias.name, *rest)
        # A qualified name can denote a module or a class defined by its parent module.
        module_owner = self.module(names, relative)
        enclosing = self.module(names[:-1], relative) if len(names) > 1 else None
        class_owner = self.class_in(enclosing, names[-1]) if enclosing else None
        if module_owner and class_owner:
            return None
        return module_owner or class_owner

    def scope_binding(self, scope, name):
        parents = {child: node for node in (scope, *walk_scope(scope))
                   if node is scope or not isinstance(node, SCOPES)
                   for child in ast.iter_child_nodes(node)}
        hits = []
        for node in walk_scope(scope):
            if isinstance(node, (ast.Import, ast.ImportFrom)):
                for alias in node.names:
                    if import_name(node, alias) in {name, "*"}:
                        hits.append((node, alias))
            elif binds_name(node, name):
                parent = parents.get(node, node) if isinstance(node, ast.Name) else node
                hits.append((parent, None))
            elif isinstance(node, (ast.Global, ast.Nonlocal)) and name in node.names:
                hits.append((node, None))
        return hits

    def named(self, path, tree, function, parts, line, resolving=frozenset()):
        name, *rest = parts
        if name in resolving:
            return None
        for scope in (function, tree) if function else (tree,):
            hits = self.scope_binding(scope, name)
            if not hits:
                continue
            if len(hits) != 1:
                return None
            node, alias = hits[0]
            if isinstance(node, ast.arg):
                expr = node.annotation
                if expr is None or rest:
                    return None
                # An annotation on a parameter evaluates in the defining scope.
                return self.type_of(path, tree, None, expr, function.lineno, resolving | {name})
            if node not in scope.body or node.lineno >= line:
                return None
            if alias and alias.name != "*":
                return self.imported(path, node, alias, rest)
            if isinstance(node, ast.ClassDef):
                return Owner(path, node) if not rest else None
            target, value = assignment(node)
            if not isinstance(target, ast.Name) or target.id != name or rest:
                return None
            if isinstance(node, ast.AnnAssign) and node.value is None:
                return self.type_of(path, tree, function, value, node.lineno, resolving | {name})
            if isinstance(value, ast.Call):
                return self.type_of(path, tree, function, value.func, node.lineno, resolving | {name})
            return None
        return None

    def type_of(self, path, tree, function, expr, line, resolving=frozenset()):
        parts = call_path(expr)
        if parts:
            owner = self.named(path, tree, function, parts, line, resolving)
            if owner is not None and isinstance(owner.node, ast.ClassDef):
                return owner
        return None

    def instance_field(self, path, tree, cls, name):
        writes = []
        for method in cls.body:
            if not isinstance(method, FUNCTION):
                continue
            args = [*method.args.posonlyargs, *method.args.args]
            if not args:
                continue
            first = args[0].arg
            for node in walk_scope(method):
                if isinstance(node, ast.Attribute) and isinstance(node.ctx, (ast.Store, ast.Del)):
                    if call_path(node) == [first, name]:
                        writes.append((method, node))
        if len(writes) != 1:
            return None
        method, target = writes[0]
        if method.name != "__init__" or method.decorator_list:
            return None
        for node in method.body:
            lhs, value = assignment(node)
            if lhs is not target:
                continue
            if isinstance(node, ast.AnnAssign) and node.value is None:
                # An annotation alone does not initialize an instance field.
                return None
            if isinstance(value, ast.Call):
                return self.type_of(path, tree, method, value.func, node.lineno)
            if isinstance(value, ast.Name):
                owner = self.named(path, tree, method, [value.id], node.lineno)
                return owner if owner and isinstance(owner.node, ast.ClassDef) else None
        return None

    def resolve(self, path, line, prefix):
        expr = receiver_expression(prefix)
        tree = self.bank.trees.get(path)
        if expr is None or tree is None:
            return None
        function, cls = frame(tree, line)
        if function is False:
            return None
        if isinstance(expr, ast.Call):
            return self.type_of(path, tree, function, expr.func, line)
        parts = call_path(expr)
        if not parts:
            return None
        if cls and function and not function.decorator_list:
            args = [*function.args.posonlyargs, *function.args.args]
            if args and parts[0] == args[0].arg:
                if self.scope_binding(function, parts[0]) != [(args[0], None)]:
                    return None
                if len(parts) == 1:
                    return Owner(path, cls)
                if len(parts) == 2:
                    return self.instance_field(path, tree, cls, parts[1])
                return None
        return self.named(path, tree, function, parts, line)
