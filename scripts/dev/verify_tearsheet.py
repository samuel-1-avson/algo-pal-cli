#!/usr/bin/env python3
"""Verify an offline Algo Pal HTML tearsheet.

Usage:
    python scripts/dev/verify_tearsheet.py PATH [--max-kb 500]

Exit status is 0 only when every check passes. The script is stdlib-only so it
works on Windows, Linux and macOS without installing anything. It checks:

* the file is UTF-8 HTML under the size budget (`500 KB` by default);
* the six required sections are present exactly once: equity curve, drawdown,
  monthly returns, MAE/MFE, trade table, Reality Check;
* charts are inline SVG with drawn geometry (no external images);
* the document is strictly offline: no scripts, stylesheets, fonts, frames,
  remote URLs, CSS `url()`/`@import`, or event-handler/`javascript:` attributes;
* every element closes cleanly, except HTML void elements;
* the drawdown chart shows the loss the report names: a nonzero maximum is
  drawn, at that depth on the chart's own axis, and dated inside the sample;
* the MAE/MFE section marks trades or says why it cannot;
* the Reality Check block reports a status and is never silently empty.

`test_verify_tearsheet.py` covers the drawdown and MAE/MFE checks.
"""

from __future__ import annotations

import argparse
import re
import sys
from datetime import datetime
from html import unescape
from html.parser import HTMLParser
from pathlib import Path

REQUIRED_SECTIONS = (
    "equity-curve",
    "drawdown",
    "monthly-returns",
    "mae-mfe",
    "trades",
    "reality-check",
)

REQUIRED_TITLES = (
    "Equity curve",
    "Drawdown",
    "Monthly returns",
    "MAE / MFE",
    "Trades",
    "Reality Check",
)

FORBIDDEN_TAGS = {
    "script",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "applet",
    "link",
    "base",
    "form",
    "audio",
    "video",
    "source",
    "track",
    "portal",
}

VOID_TAGS = {
    "area",
    "base",
    "br",
    "col",
    "embed",
    "hr",
    "img",
    "input",
    "link",
    "meta",
    "param",
    "source",
    "track",
    "wbr",
}

URL_PATTERN = re.compile(r"(?i)\b(?:https?|ftp|ws|wss)://[^\s\"'<>)]+")
PROTOCOL_RELATIVE = re.compile(r"(?i)(?:src|href)\s*=\s*[\"']\s*//")
CSS_URL = re.compile(r"(?i)url\s*\(")
CSS_IMPORT = re.compile(r"(?i)@import\b")
EVENT_HANDLER = re.compile(r"(?i)\son[a-z]+\s*=")
JAVASCRIPT_URI = re.compile(r"(?i)javascript\s*:")
SVG_GEOMETRY_TAGS = {"path", "polyline", "polygon", "line", "rect", "circle", "ellipse"}

DRAWDOWN_SECTION = re.compile(r'<section id="drawdown".*?</section>', re.DOTALL)
DRAWDOWN_LINE = re.compile(r'<path class="dd-line" d="([^"]+)"')
DRAWDOWN_TICK = re.compile(r'<line [^>]*y1="([\d.]+)"[^>]*/><text[^>]*>(-?[\d.]+)%</text>')
DRAWDOWN_CAPTION = re.compile(r"Max drawdown ([\d.]+)% .*?worst point ([^<·]+)")
DRAWDOWN_HEADLINE = re.compile(r"Max drawdown</span>\s*<strong[^>]*>-?([\d.]+)%")
EXCURSION_SECTION = re.compile(r'<section id="mae-mfe".*?</section>', re.DOTALL)
EXCURSION_MARK = re.compile(r"<circle [^>]*><title>[^<]*: MAE -?[\d.]+% / MFE \+?[\d.]+% / ")
EXCURSION_REASON = re.compile(r"UNAVAILABLE</strong>\s*<span>([^<]+)</span>")
UTC_TIME = re.compile(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2} UTC")
UTC_FORMAT = "%Y-%m-%d %H:%M UTC"


class TearsheetError(Exception):
    """One or more tearsheet checks failed."""


class _DocumentCheck(HTMLParser):
    """Collects ids, tags, attributes and structural errors from the document."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.stack: list[str] = []
        self.ids: dict[str, int] = {}
        self.tags: dict[str, int] = {}
        self.svg_geometry = 0
        self.problems: list[str] = []
        self.in_style = False
        self.in_svg = False
        self.style_text: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag = tag.lower()
        self.tags[tag] = self.tags.get(tag, 0) + 1
        attr_map: dict[str, str] = {}
        for name, value in attrs:
            lname = name.lower()
            if lname.startswith("on"):
                self.problems.append(f"event handler attribute <{tag} {lname}=...>")
            if value is not None:
                attr_map[lname] = value
                if JAVASCRIPT_URI.search(value):
                    self.problems.append(f"javascript: URI in <{tag} {lname}>")
                if URL_PATTERN.search(value):
                    self.problems.append(f"external URL in <{tag} {lname}>: {value[:80]}")
        if "id" in attr_map:
            ident = attr_map["id"]
            self.ids[ident] = self.ids.get(ident, 0) + 1
        if tag in FORBIDDEN_TAGS:
            self.problems.append(f"forbidden tag <{tag}>")
        if tag == "style":
            self.in_style = True
        if tag == "svg":
            self.in_svg = True
        if self.in_svg and tag in SVG_GEOMETRY_TAGS:
            self.svg_geometry += 1
        if tag not in VOID_TAGS:
            self.stack.append(tag)

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        tag = tag.lower()
        self.tags[tag] = self.tags.get(tag, 0) + 1
        if self.in_svg and tag in SVG_GEOMETRY_TAGS:
            self.svg_geometry += 1
        for name, value in attrs:
            lname = name.lower()
            if lname.startswith("on"):
                self.problems.append(f"event handler attribute <{tag} {lname}=...>")
            if value is not None and URL_PATTERN.search(value):
                self.problems.append(f"external URL in <{tag} {lname}>: {value[:80]}")
        if tag in FORBIDDEN_TAGS:
            self.problems.append(f"forbidden tag <{tag}>")

    def handle_endtag(self, tag: str) -> None:
        tag = tag.lower()
        if tag == "style":
            self.in_style = False
        if tag == "svg":
            self.in_svg = False
        if tag in VOID_TAGS:
            return
        if not self.stack:
            self.problems.append(f"stray closing tag </{tag}>")
            return
        if self.stack[-1] == tag:
            self.stack.pop()
            return
        self.problems.append(f"mismatched closing tag </{tag}> (open: <{self.stack[-1]}>)")
        if tag in self.stack:
            while self.stack and self.stack[-1] != tag:
                self.stack.pop()
            if self.stack:
                self.stack.pop()

    def handle_data(self, data: str) -> None:
        if self.in_style:
            self.style_text.append(data)


def _check_offline_markup(raw: str, problems: list[str]) -> None:
    """Checks that should hold regardless of HTML parsing choices."""
    if URL_PATTERN.search(raw):
        sample = URL_PATTERN.search(raw)
        assert sample is not None
        problems.append(f"external URL in document: {sample.group(0)[:80]}")
    if PROTOCOL_RELATIVE.search(raw):
        problems.append("protocol-relative URL found")
    if CSS_IMPORT.search(raw):
        problems.append("CSS @import found")
    if CSS_URL.search(raw):
        problems.append("CSS url(...) reference found")
    if EVENT_HANDLER.search(raw):
        problems.append("inline event-handler attribute found")
    if JAVASCRIPT_URI.search(raw):
        problems.append("javascript: URI found")
    if "<script" in raw.lower():
        problems.append("<script> element found")


def _check_drawdown(raw: str, problems: list[str]) -> str | None:
    """Reads the drawdown chart back and compares it with the reported loss.

    A height is turned into a percentage with the chart's own axis labels, so
    the check shares no scale or sign convention with the renderer. Returns a
    one-line description of what the chart shows.
    """
    section = DRAWDOWN_SECTION.search(raw)
    if section is None:
        return None  # The missing section is already reported.
    text = section.group(0)
    line = DRAWDOWN_LINE.search(text)
    ticks = [(float(y), float(label)) for y, label in DRAWDOWN_TICK.findall(text)]
    if line is None or len(ticks) < 2 or ticks[0][0] == ticks[-1][0]:
        problems.append("no readable drawdown line and axis in the drawdown section")
        return None
    caption = DRAWDOWN_CAPTION.search(text)
    if caption is None:
        problems.append("the drawdown caption names no maximum and worst point")
        return None
    try:
        points = [
            (float(x), float(y))
            for x, y in (step.lstrip("ML").split(",") for step in line.group(1).split())
        ]
    except ValueError:
        problems.append("the drawdown line has coordinates that are not numbers")
        return None

    (top, top_label), (bottom, bottom_label) = ticks[0], ticks[-1]
    per_pixel = (bottom_label - top_label) / (bottom - top)
    lowest_x, lowest_y = max(points, key=lambda point: point[1])
    drawn_range = lowest_y - min(y for _, y in points)
    drawn = abs(top_label + (lowest_y - top) * per_pixel)
    reported = float(caption.group(1))
    worst = caption.group(2).strip()

    # Labels are rounded to 0.1%, the caption to 0.01%, coordinates to 0.1 px.
    tolerance = 0.06 + 0.1 * abs(per_pixel)
    if reported > 0 and drawn_range <= 0:
        problems.append(f"the report names a {reported:.2f}% drawdown but the chart is flat")
    elif abs(drawn - reported) > tolerance:
        problems.append(
            f"the chart reaches {drawn:.1f}% but the report names a {reported:.2f}% drawdown"
        )

    headline = DRAWDOWN_HEADLINE.search(raw)
    if headline is not None and float(headline.group(1)) != reported:
        problems.append(
            f"the headline drawdown {headline.group(1)}% is not the caption's {reported:.2f}%"
        )

    if reported > 0:
        times = [datetime.strptime(found, UTC_FORMAT) for found in UTC_TIME.findall(text)]
        if UTC_TIME.fullmatch(worst) is None or len(times) < 3:
            problems.append(f"the worst point {worst!r} of a {reported:.2f}% drawdown has no date")
        else:
            start, end, named = times[0], times[1], times[-1]
            # Bars are evenly spaced on the chart, not always in time, so only
            # the start can be compared: a trough drawn past it is not the
            # first bar. A minute is the resolution of the labels.
            left, right = points[0][0], points[-1][0]
            share = (lowest_x - left) / (right - left) if right > left else 0.0
            after_start = (end - start).total_seconds() * share > 60
            if not start <= named <= end or (named == start and after_start):
                problems.append(f"the worst point {worst} is not where the chart is deepest")

    return (
        f"drawdown chart: {len(points)} points over {drawn_range:.1f} px, "
        f"reaching {drawn:.1f}% for a reported {reported:.2f}%, worst point {worst}"
    )


def _check_excursions(raw: str, problems: list[str]) -> str | None:
    """Checks that MAE/MFE marks trades or says why it does not.

    Returns a one-line description of what the section shows.
    """
    section = EXCURSION_SECTION.search(raw)
    if section is None:
        return None  # The missing section is already reported.
    text = section.group(0)
    marks = len(EXCURSION_MARK.findall(text)) if "<svg" in text else 0
    if marks:
        return f"MAE/MFE: {marks} trade{'' if marks == 1 else 's'} marked"
    reason = EXCURSION_REASON.search(text)
    if reason is not None:
        return f"MAE/MFE: unavailable, {unescape(reason.group(1))}"
    if "No closed trades" in text:
        return "MAE/MFE: no closed trades"
    problems.append("the MAE/MFE section marks no trade and does not say why")
    return None


def verify(path: Path, max_kb: int = 500) -> list[str]:
    """Return a human-readable list of successful checks, or raise TearsheetError."""
    if not path.is_file():
        raise TearsheetError(f"file does not exist: {path}")
    payload = path.read_bytes()
    max_bytes = max_kb * 1024
    if len(payload) == 0:
        raise TearsheetError("tearsheet is empty")
    if len(payload) > max_bytes:
        raise TearsheetError(
            f"tearsheet is {len(payload)} bytes, over the {max_bytes}-byte ({max_kb} KB) budget"
        )
    try:
        raw = payload.decode("utf-8")
    except UnicodeDecodeError as error:
        raise TearsheetError(f"tearsheet is not valid UTF-8: {error}") from error

    problems: list[str] = []
    if not raw.lstrip().lower().startswith("<!doctype html>"):
        problems.append("document does not start with <!doctype html>")
    if "</html>" not in raw.lower():
        problems.append("document does not close </html>")

    doc = _DocumentCheck()
    try:
        doc.feed(raw)
        doc.close()
    except Exception as error:  # pragma: no cover - HTMLParser is forgiving
        problems.append(f"HTML parse error: {error}")
    if doc.stack:
        problems.append("unclosed tags: " + ", ".join(f"<{tag}>" for tag in doc.stack[-8:]))
    problems.extend(doc.problems)
    _check_offline_markup(raw, problems)

    for section in REQUIRED_SECTIONS:
        count = doc.ids.get(section, 0)
        if count != 1:
            problems.append(f"section id={section!r} appears {count} times (expected 1)")
    for title in REQUIRED_TITLES:
        if title not in raw:
            problems.append(f"required title {title!r} is missing")
    svg_count = doc.tags.get("svg", 0)
    # Equity and drawdown are always drawn. The third chart, MAE/MFE, may say
    # why it is not, which `_check_excursions` verifies.
    if svg_count < 2:
        problems.append(f"expected at least 2 inline SVG charts, found {svg_count}")
    if doc.svg_geometry < 3:
        problems.append("inline SVG charts contain no drawn geometry")
    if 'id="reality-check"' in raw:
        reality = raw.split('id="reality-check"', 1)[1][:4000]
        if not any(mark in reality for mark in ("PASS", "WARN", "FAIL", "NOT RUN")):
            problems.append("Reality Check section has no status (PASS/WARN/FAIL/NOT RUN)")
    drawdown = _check_drawdown(raw, problems)
    excursions = _check_excursions(raw, problems)

    if problems:
        detail = "\n".join(f"  - {problem}" for problem in problems)
        raise TearsheetError(f"{path}: {len(problems)} check(s) failed:\n{detail}")

    checks = [
        f"size {len(payload):,} bytes (< {max_bytes:,})",
        f"{len(REQUIRED_SECTIONS)} required sections present once each",
        f"{svg_count} inline SVG charts with {doc.svg_geometry} drawn elements",
        "strictly offline: no scripts, remote URLs, CSS url()/@import, frames or handlers",
        "all HTML tags balance and all ids are unique",
    ]
    if drawdown is not None:
        checks.append(drawdown)
    if excursions is not None:
        checks.append(excursions)
    return checks


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("path", type=Path, help="path to the generated tearsheet HTML")
    parser.add_argument(
        "--max-kb",
        type=int,
        default=500,
        help="size budget in KB (default: 500)",
    )
    args = parser.parse_args(argv)
    try:
        checks = verify(args.path, args.max_kb)
    except TearsheetError as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    print(f"OK: {args.path} is a valid offline tearsheet")
    for check in checks:
        print(f"  - {check}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
