"""Check the record arithmetic without a build or a network."""
import unittest

from sql_dialects import describe, is_sql, measure


def file(path, language, size=1):
    return dict(record_type="file", id="k:file:" + path, path=path, language=language, bytes=size)


def symbol(path, name, kind="function", line=1):
    return dict(record_type="symbol", id=f"k:{path}:{name}", file_path=path, kind=kind,
                qualified_name=name, start_line=line, end_line=line)


def relation(source, target, kind="CALLS"):
    return {"record_type": "relation", "from_id": source, "to_id": target, "type": kind,
            "resolution": "exact", "confidence": .92}


def summary(*failures, count=None, plsql="inventory-only"):
    count = len(failures) if count is None else count
    return dict(record_type="summary", language_tiers=dict(SQL="semantic", PLSQL=plsql, Python="semantic"),
                partial_failures=[dict(file_path=p, code=c) for p, c in failures],
                stats=dict(files=4, symbols=3, relations=3, partial_failures=count))


class SQLDialects(unittest.TestCase):
    def data(self, *failures, **kwargs):
        return [
            file("a.sql", "SQL", 7), file("b.SQL", "SQL", 2), file("c.pkb", "PLSQL", 3), file("d.py", "Python", 50),
            symbol("a.sql", "s.run", line=3), symbol("c.pkb", "c", "document"), symbol("d.py", "run"),
            relation("k:a.sql:s.run", "k:d.py:run"), relation("k:d.py:run", "k:a.sql:s.run"),
            relation("k:file:c.pkb", "k:c.pkb:c", "DEFINES"), summary(*failures, **kwargs),
        ]

    def test_extensions_ignore_case_and_language(self):
        self.assertTrue(all(map(is_sql, ("x/A.SQL", "a.pkb", "a.trg", "a.pck", "a.syn"))))
        self.assertFalse(any(map(is_sql, ("sql", "a.sql.in", "a.py"))))

    def test_counts_only_sql_files_and_rates_only_parsed_ones(self):
        got = measure(self.data(("a.sql", "E_PARSE_ERROR"), ("a.sql", "E_PARSE_ERROR"), ("d.py", "E_PARSE_ERROR")),
                      ["a.sql", "b.SQL", "c.pkb", "e.trg"])
        self.assertEqual((got["indexed_files"], got["tracked_files"], got["indexed_bytes"]), (3, 4, 12))
        self.assertEqual(got["failed_files_by_code"], {"E_PARSE_ERROR": 1})
        self.assertEqual((got["parsed_files"], got["parse_error_rate"]), (2, .5))
        self.assertEqual((got["tracked_parse_error_rate"], got["clean_files"]), (.25, 1))
        self.assertEqual(got["symbols_by_kind"], {"document": 1, "function": 1})
        self.assertEqual(got["relations_by_type"], {"CALLS": 1, "DEFINES": 1})

    def test_rates_keep_one_population_when_another_language_is_parsed(self):
        tracked = ["a.sql", "b.SQL", "c.pkb", "e.trg"]
        errors = [(path, "E_PARSE_ERROR") for path in tracked[:3]]
        got = measure(self.data(*errors, plsql="semantic"), tracked)
        self.assertEqual((got["parse_error_files"], got["parsed_files"], got["parse_error_rate"]), (3, 3, 1))
        self.assertEqual((got["tracked_parse_error_rate"], got["clean_files"]), (.75, 0))
        # A failure outside the parsed files never raises their rate.
        got = measure(self.data(*errors), tracked)
        self.assertEqual((got["parse_error_files"], got["parsed_files"], got["parse_error_rate"]), (2, 2, 1))
        self.assertEqual(got["tracked_parse_error_rate"], .75)

    def test_rates_without_files_are_absent(self):
        got = measure([summary()], [])
        self.assertEqual((got["parse_error_rate"], got["tracked_parse_error_rate"]), (None, None))

    def test_rejects_an_incomplete_failure_list(self):
        with self.assertRaises(ValueError):
            measure(self.data(("a.sql", "E_PARSE_ERROR"), count=2), [])

    def test_report_names_endpoints_and_unindexed_files(self):
        text = "\n".join(describe(self.data(), ["a.sql", "e.trg"]))
        self.assertIn("e.trg [NOT INDEXED]", text)
        self.assertIn("CALLS a.sql:3#s.run -> d.py:1#run [exact 0.92]", text)


if __name__ == "__main__":
    unittest.main()
