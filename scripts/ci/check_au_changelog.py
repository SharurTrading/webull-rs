# SPDX-FileCopyrightText: 2026 Kevin Monaghan
# SPDX-License-Identifier: MIT-0

"""Read-only comparison of the AU changelog's latest date with our last review."""

import argparse
from datetime import date
import json
import os
from pathlib import Path
import re
import sys
import urllib.request

PAGE = "https://developer.webull.com.au/apis/docs/changelog/"
SOURCE = "https://developer.webull.com.au/apis/docs/changelog.md"
DEFAULT_REVIEW = Path(__file__).resolve().parents[2] / ".github/au-changelog-review.json"
TITLE = "# Change Logs"

_ISO_DATE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$")
_DATE_HEADING = re.compile(r"^##(?!#)(?:[ \t]+(.*?))?[ \t]*$")


def parse_iso_date(value, description):
    """Parse one date-only ISO value, or raise ValueError with its context."""
    if not isinstance(value, str) or not _ISO_DATE.fullmatch(value):
        raise ValueError(f"{description} is not an ISO date (YYYY-MM-DD)")
    try:
        return date.fromisoformat(value)
    except ValueError as error:
        raise ValueError(f"{description} is not a valid calendar date") from error


def latest_entry(text):
    """Return the latest top-level dated entry in the official changelog."""
    lines = text.splitlines()
    first = next((line.strip() for line in lines if line.strip()), "")
    if first.lstrip("\ufeff") != TITLE:
        raise ValueError("missing official changelog heading")

    dates = []
    for line in lines:
        match = _DATE_HEADING.match(line)
        if match:
            heading = (match.group(1) or "").strip()
            dates.append(parse_iso_date(heading, "top-level changelog heading"))
    if not dates:
        raise ValueError("no dated changelog entries")
    return max(dates)


def needs_review(updated, reviewed):
    """An entry dated at/before the review date has already been reviewed."""
    return updated > reviewed


def load_reviewed(path):
    """Read the reviewed date from the checked-in review configuration."""
    payload = json.loads(path.read_text(encoding="utf-8"))
    return parse_iso_date(payload["last_reviewed"], "last_reviewed")


def fetch_changelog():
    """Fetch only the fixed, official public Markdown source, without credentials."""
    request = urllib.request.Request(
        SOURCE, headers={"User-Agent": "webull-rs-au-changelog-check"}
    )
    # Ambient proxies are unnecessary for this fixed public documentation read.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=30) as response:
        if response.status != 200 or response.geturl() != SOURCE:
            raise ValueError("unexpected changelog HTTP status or redirect")
        return response.read().decode("utf-8")


def main(argv=None):
    """Return 0 when reviewed, 1 when newer, and 2 on fetch/configuration failure."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--review", type=Path, default=DEFAULT_REVIEW, help="review-date JSON file"
    )
    parser.add_argument(
        "--input",
        type=Path,
        help="local Markdown fixture instead of a network fetch",
    )
    args = parser.parse_args(argv)
    try:
        reviewed = load_reviewed(args.review)
        text = (
            args.input.read_text(encoding="utf-8") if args.input else fetch_changelog()
        )
        updated = latest_entry(text)
        newer = needs_review(updated, reviewed)
        status = "Review required" if newer else "Already reviewed"
        report = (
            f"{status}: AU changelog latest dated entry {updated}; "
            f"our last review {reviewed}.\n\n"
            f"[AU changelog]({PAGE}) · [Official Markdown source]({SOURCE})\n"
        )
        summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if summary:
            with Path(summary).open("a", encoding="utf-8") as output:
                output.write(report)
        print(report, end="")
        return 1 if newer else 0
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(
            f"AU changelog check failed ({type(error).__name__}); "
            "no freshness conclusion.",
            file=sys.stderr,
        )
        return 2


if __name__ == "__main__":
    sys.exit(main())
