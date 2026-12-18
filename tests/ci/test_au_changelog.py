# SPDX-FileCopyrightText: 2026 Kevin Monaghan
# SPDX-License-Identifier: MIT-0

"""Offline contracts for the AU changelog freshness monitor."""

from contextlib import redirect_stderr, redirect_stdout
from datetime import date
from io import StringIO
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import urllib.request

from scripts.ci import check_au_changelog as monitor


def document(*entries):
    return "# Change Logs\n\n" + "".join(
        f"## {entry}\n\nBody text.\n\n" for entry in entries
    )


class FakeResponse:
    def __init__(self, status, url, body):
        self.status = status
        self._url = url
        self._body = body

    def __enter__(self):
        return self

    def __exit__(self, *_args):
        return False

    def geturl(self):
        return self._url

    def read(self):
        return self._body


class FakeOpener:
    def __init__(self, response):
        self.response = response
        self.calls = []

    def open(self, request, timeout=None):
        self.calls.append((request, timeout))
        return self.response


class AuChangelogCheckTests(unittest.TestCase):
    def test_older_and_equal_entries_have_already_been_reviewed(self):
        reviewed = date(2026, 12, 18)
        self.assertFalse(monitor.needs_review(date(2026, 12, 5), reviewed))
        self.assertFalse(monitor.needs_review(reviewed, reviewed))

    def test_newer_entry_needs_a_review(self):
        self.assertTrue(monitor.needs_review(date(2026, 12, 19), date(2026, 12, 18)))

    def test_parser_takes_the_latest_of_multiple_dated_entries(self):
        text = (
            "# Change Logs\n\n"
            "## 2026-11-28\n\n> summary\n\n### Add\n\n- item\n\n"
            "## 2026-12-05\n\n### Changed\n\n- change\n\n"
            "## 2026-09-20\n\nBody text.\n"
        )
        self.assertEqual(monitor.latest_entry(text), date(2026, 12, 5))

    def test_future_dated_entry_is_taken_as_latest_and_needs_review(self):
        text = document("2026-12-05", "2027-01-15")
        updated = monitor.latest_entry(text)
        self.assertEqual(updated, date(2027, 1, 15))
        self.assertTrue(monitor.needs_review(updated, date(2026, 12, 18)))

    def test_invalid_documents_are_rejected(self):
        cases = {
            "empty": "",
            "html": "<html>upstream error</html>",
            "missing title": "## 2026-12-05\n",
            "title not first": "## 2026-12-05\n# Change Logs\n",
            "body before title": "Intro\n\n# Change Logs\n\n## 2026-12-05\n",
            "wrong title": "# Changes\n## 2026-12-05\n",
            "no dated entries": "# Change Logs\n",
            "dated subheading only": "# Change Logs\n### 2026-12-05\n",
            "malformed date": "# Change Logs\n## 2026-12-5\n",
            "invalid calendar date": "# Change Logs\n## 2026-02-30\n",
            "non-date section heading": "# Change Logs\n## 2026-12-05\n## Notes\n",
            "mixed section heading": (
                "# Change Logs\n## 2026-12-05\n## Changes\n## 2026-11-28\n"
            ),
            "date with suffix": "# Change Logs\n## 2026-12-05 (draft)\n",
            "empty heading": "# Change Logs\n##\n",
        }
        for name, text in cases.items():
            with self.subTest(name=name), self.assertRaises(ValueError):
                monitor.latest_entry(text)

    def test_fetch_uses_fixed_source_without_credentials_or_ambient_proxy(self):
        body = document("2026-12-05")
        opener = FakeOpener(FakeResponse(200, monitor.SOURCE, body.encode("utf-8")))
        with patch.object(
            monitor.urllib.request, "build_opener", return_value=opener
        ) as build_opener:
            self.assertEqual(monitor.fetch_changelog(), body)
        proxy_handler = build_opener.call_args[0][0]
        self.assertIsInstance(proxy_handler, urllib.request.ProxyHandler)
        self.assertEqual(proxy_handler.proxies, {})
        request, timeout = opener.calls[0]
        self.assertEqual(request.full_url, monitor.SOURCE)
        self.assertEqual(timeout, 30)
        self.assertFalse(
            any(key.lower() == "authorization" for key in request.headers)
        )

    def test_fetch_rejects_non_200_status_and_redirects(self):
        responses = [
            FakeResponse(304, monitor.SOURCE, b""),
            FakeResponse(200, monitor.PAGE, document("2026-12-05").encode("utf-8")),
            FakeResponse(200, monitor.SOURCE + "?redirected=1", b"# Change Logs\n"),
        ]
        for response in responses:
            opener = FakeOpener(response)
            with self.subTest(status=response.status, url=response.geturl()):
                with patch.object(
                    monitor.urllib.request, "build_opener", return_value=opener
                ):
                    with self.assertRaises(ValueError):
                        monitor.fetch_changelog()

    def test_cli_exit_statuses_and_summary_report_both_dates_and_links(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            review = root / "review.json"
            source = root / "source.md"
            summary = root / "summary.md"
            review.write_text(
                json.dumps({"last_reviewed": "2026-12-18"}), encoding="utf-8"
            )
            summary.write_text("existing summary\n", encoding="utf-8")
            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                with patch.object(
                    monitor,
                    "fetch_changelog",
                    side_effect=AssertionError("fixture must not fetch"),
                ):
                    for updated, expected_status, expected_code in [
                        ("2026-12-05", "Already reviewed", 0),
                        ("2026-12-18", "Already reviewed", 0),
                        ("2026-12-19", "Review required", 1),
                    ]:
                        source.write_text(document(updated), encoding="utf-8")
                        output = StringIO()
                        with redirect_stdout(output):
                            code = monitor.main(
                                ["--review", str(review), "--input", str(source)]
                            )
                        self.assertEqual(code, expected_code, updated)
                        text = output.getvalue()
                        self.assertIn(expected_status, text)
                        self.assertIn(updated, text)
                        self.assertIn("2026-12-18", text)
                        self.assertIn(monitor.PAGE, text)
                        self.assertIn(monitor.SOURCE, text)

            summary_text = summary.read_text(encoding="utf-8")
            self.assertTrue(summary_text.startswith("existing summary\n"))
            self.assertEqual(
                summary_text.count(f"[AU changelog]({monitor.PAGE})"), 3
            )
            self.assertEqual(
                summary_text.count(f"[Official Markdown source]({monitor.SOURCE})"),
                3,
            )
            for date_text in ("2026-12-05", "2026-12-18", "2026-12-19"):
                self.assertIn(date_text, summary_text)
            self.assertIn("Review required", summary_text)
            self.assertIn("Already reviewed", summary_text)

    def test_missing_review_configuration_fails_without_a_freshness_claim(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "source.md"
            source.write_text(document("2026-12-05"), encoding="utf-8")
            output = StringIO()
            error = StringIO()
            with patch.dict(os.environ, {}, clear=True):
                with patch.object(
                    monitor,
                    "fetch_changelog",
                    side_effect=AssertionError("review config must be read first"),
                ):
                    with redirect_stdout(output), redirect_stderr(error):
                        code = monitor.main(
                            [
                                "--review",
                                str(root / "missing.json"),
                                "--input",
                                str(source),
                            ]
                        )
            self.assertEqual(code, 2)
            self.assertEqual(output.getvalue(), "")
            self.assertIn("no freshness conclusion", error.getvalue())

    def test_invalid_review_date_fails_without_a_freshness_claim(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            review = root / "review.json"
            source = root / "source.md"
            review.write_text(
                json.dumps({"last_reviewed": "2026-02-30"}), encoding="utf-8"
            )
            source.write_text(document("2026-12-05"), encoding="utf-8")
            output = StringIO()
            error = StringIO()
            with patch.dict(os.environ, {}, clear=True):
                with redirect_stdout(output), redirect_stderr(error):
                    code = monitor.main(
                        ["--review", str(review), "--input", str(source)]
                    )
            self.assertEqual(code, 2)
            self.assertEqual(output.getvalue(), "")
            self.assertIn("no freshness conclusion", error.getvalue())

    def test_fetch_error_cannot_be_reported_as_already_reviewed(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            review = root / "review.json"
            summary = root / "summary.md"
            review.write_text(
                json.dumps({"last_reviewed": "2026-12-18"}), encoding="utf-8"
            )
            output = StringIO()
            error = StringIO()
            with patch.object(
                monitor, "fetch_changelog", side_effect=OSError("unavailable")
            ):
                with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                    with redirect_stdout(output), redirect_stderr(error):
                        code = monitor.main(["--review", str(review)])
            self.assertEqual(code, 2)
            self.assertFalse(summary.exists())
            self.assertEqual(output.getvalue(), "")
            self.assertNotIn("Already reviewed", error.getvalue())
            self.assertIn("no freshness conclusion", error.getvalue())

    def test_format_failure_exits_two_without_a_summary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            review = root / "review.json"
            source = root / "source.md"
            summary = root / "summary.md"
            review.write_text(
                json.dumps({"last_reviewed": "2026-12-18"}), encoding="utf-8"
            )
            source.write_text("# Change Logs\n\n## Notes\n", encoding="utf-8")
            output = StringIO()
            error = StringIO()
            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                with redirect_stdout(output), redirect_stderr(error):
                    code = monitor.main(
                        ["--review", str(review), "--input", str(source)]
                    )
            self.assertEqual(code, 2)
            self.assertFalse(summary.exists())
            self.assertEqual(output.getvalue(), "")
            self.assertIn("no freshness conclusion", error.getvalue())

    def test_summary_write_failure_exits_two_without_a_freshness_claim(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            review = root / "review.json"
            source = root / "source.md"
            summary = root / "missing-directory" / "summary.md"
            review.write_text(
                json.dumps({"last_reviewed": "2026-12-18"}), encoding="utf-8"
            )
            source.write_text(document("2026-12-05"), encoding="utf-8")
            output = StringIO()
            error = StringIO()
            with patch.dict(os.environ, {"GITHUB_STEP_SUMMARY": str(summary)}):
                with redirect_stdout(output), redirect_stderr(error):
                    code = monitor.main(
                        ["--review", str(review), "--input", str(source)]
                    )
            self.assertEqual(code, 2)
            self.assertFalse(summary.exists())
            self.assertEqual(output.getvalue(), "")
            self.assertIn("no freshness conclusion", error.getvalue())


if __name__ == "__main__":
    unittest.main()
