import unittest

from sql_lex import do_block, split_top_level_statements, strip_sql_comments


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

    def test_do_body_reads_continued_escape_string(self):
        statement = "DO E'BEGIN '\n   'DROP TABLE retired; END';"
        self.assertEqual(do_block(statement), ("BEGIN DROP TABLE retired; END", 3))

    def test_do_body_continues_plain_string_across_line_comments(self):
        statement = "DO 'BEGIN ' -- keep reading\r\n -- 'ignored'\n 'PERFORM ''\\n''; '\n 'END';"
        body = ("BEGIN PERFORM '\\n'; END", 3)
        self.assertEqual(do_block(statement), body)
        cleaned = strip_sql_comments(statement)
        self.assertNotIn("ignored", cleaned)
        self.assertEqual(do_block(cleaned), body)
        self.assertEqual(do_block("DO 'BEGIN ' 'END';"), ("BEGIN ", 3))

    def test_continued_escape_string_keeps_escapes_inside_one_statement(self):
        statement = r"DO E'BEGIN \303'" + "\n " + r"'\xA9 \'x;y\'; END'"
        self.assertEqual(do_block(statement), ("BEGIN é 'x;y'; END", 3))
        self.assertEqual(split_top_level_statements(f"{statement}; SELECT 1;"), [statement, "SELECT 1"])
