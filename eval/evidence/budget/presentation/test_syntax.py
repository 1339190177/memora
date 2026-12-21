import unittest
from unittest.mock import patch

from audit_syntax import shared_items


class SharedItemsTests(unittest.TestCase):
    def test_requires_matching_position_and_visible_coordinate_in_every_arm(self):
        t = dict(refs='a:1 b:2 a:3', values='x y z')
        first = dict(answer=dict(facts=[['a:1', 'x'], ['b:2', 'y'], ['a:3', 'z']]))
        second = dict(answer=dict(facts=[['a:1', 'bad'], ['b:4', 'y'], ['a:3', 'z']]))
        items = shared_items(t, ['a:1', 'b:2', 'b:4'], [first, second, first])
        self.assertEqual(list(items), [[True, False, True]])


class AnnotationTests(unittest.TestCase):
    def test_only_visible_values_and_same_file_bindings(self):
        import syntax
        info = dict(syntax={'5': ['call=set', 'arg1=x', 'arg2=hidden']},
                    bindings={'5': {'x': 1}})
        rows = [('a.rs', 1, 'let x = true;'), ('b.rs', 5, 'set(x);')]
        with patch.object(syntax, 'extract', return_value=info):
            tags, links = syntax.annotations(rows, 'set')
            self.assertEqual(tags[0][2], 'call=set arg1=x')
            self.assertEqual(links, [])
            rows[0] = ('b.rs', 1, 'let x = true;')
            _, links = syntax.annotations(rows, 'set')
            self.assertEqual(links[0][2], 'x from line 1')

    def test_fit_smaller_note_without_mutating_ast(self):
        import syntax
        prefix = {0: '  [bind=x]'}
        ranked = [(0, 0, 'big ' * 100), (1, 1, 'x from line 1')]
        notes = syntax.annotate(ranked, 16, prefix)
        self.assertEqual(prefix, {0: '  [bind=x]'})
        self.assertEqual(notes, {**prefix, 1: '  [x from line 1]'})


if __name__ == '__main__':
    unittest.main()
