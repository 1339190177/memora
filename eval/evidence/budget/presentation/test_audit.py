import unittest

from audit import score


class CitationTests(unittest.TestCase):
    case = dict(refs='api.rs:9 impl.rs:9', values='send sent')
    coords = ['api.rs:9','impl.rs:9','impl.rs:10']

    def test_two_files_with_same_line_number(self):
        facts = [['E1','send'],['E2','sent']]
        r = score(self.case, self.coords, True, dict(facts=facts))
        self.assertTrue(r['ordered'])
        self.assertEqual(r['exact'], 2)

    def test_crossed_citations_pass_legacy_but_not_ordered(self):
        facts = [['E2','send'],['E1','sent']]
        r = score(self.case, self.coords, True, dict(facts=facts))
        self.assertTrue(r['strict'])
        self.assertFalse(r['ordered'])

    def test_wrong_role_and_out_of_range_are_never_rescued(self):
        for ref in ('E2W','E0','E4','impl.rs:9'):
            facts = [['E1','send'],[ref,'sent']]
            r = score(self.case, self.coords, True, dict(facts=facts))
            self.assertFalse(r['strict'])
            self.assertEqual((r['valid'],r['total']),(1,2))

    def test_guessed_coordinates_must_be_visible(self):
        facts = [['api.rs:9','send'],['impl.rs:9','sent']]
        r = score(self.case, self.coords[:1], False, dict(facts=facts))
        self.assertTrue(r['correct'])
        self.assertFalse(r['complete'])
        self.assertFalse(r['strict'])

    def test_answer_does_not_also_count_as_abstaining(self):
        r = score(dict(refs='',values=''),self.coords,True,
                  dict(unknown=True,facts=[['E1','send']]))
        self.assertFalse(r['unknown'])


if __name__=='__main__':
    unittest.main()
