import unittest

from sql_lex import do_block, split_top_level_statements


class SqlLexTests(unittest.TestCase):
    def test_dollar_tags_follow_postgres_utf8_identifier_rules(self):
        for tag in ("é", "_é9", "９", "á", "🐘"):
            with self.subTest(tag=tag):
                select = f"SELECT ${tag}$; DROP TABLE public.retired; ${tag}$"
                self.assertEqual(split_top_level_statements(f"{select}; SELECT 1;"), [select, "SELECT 1"])

    def test_dollar_tag_inside_an_identifier_does_not_open_a_literal(self):
        for name in ("tag$é$", "🐘$é$"):
            with self.subTest(name=name):
                self.assertEqual(split_top_level_statements(f"SELECT {name}; SELECT 1;"), [f"SELECT {name}", "SELECT 1"])

    def test_do_body_decodes_escape_strings(self):
        statement = r"""DO E'BEGIN PERFORM \'hi\', ''hello'', ''\303\xA9\uD83D\uDC18'';\nEND'"""
        self.assertEqual(do_block(statement), ("BEGIN PERFORM 'hi', 'hello', 'é🐘';\nEND", 3))
