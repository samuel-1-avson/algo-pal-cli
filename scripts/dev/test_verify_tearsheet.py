#!/usr/bin/env python3
"""Tests of the chart checks in `verify_tearsheet.py` (audit F01 and F09).

Usage:
    python scripts/dev/test_verify_tearsheet.py

Stdlib-only, offline, and independent of the Rust renderer: each case is a
minimal document with the chart markup a tearsheet uses. A report that names a
loss must also draw it; a report without a loss may be flat. A report marks the
trades whose excursions it measured, or says why there are none.
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from verify_tearsheet import TearsheetError, verify  # noqa: E402

START = "2026-01-01 00:00 UTC"
MIDDLE = "2026-01-02 01:00 UTC"
END = "2026-01-03 02:00 UTC"

# A chart 194 px deep whose axis runs from 0% to -22.4%: 20% is 173.2 px down.
TROUGH = "M72.0,16.0 L527.0,189.2 L982.0,16.0"
FLAT = "M72.0,16.0 L527.0,16.0 L982.0,16.0"

SCATTER = (
    '<svg><line x1="0" y1="0" x2="1" y2="1"/><circle cx="1" cy="1" r="3.6">'
    "<title>BT-1 Long: MAE -10.00% / MFE +12.00% / net $10.00</title></circle></svg>"
)


def document(
    line: str = TROUGH,
    *,
    loss: str = "20.00",
    headline: str | None = None,
    worst: str = MIDDLE,
    floor: float = -22.4,
    excursions: str = SCATTER,
) -> str:
    """A minimal tearsheet whose drawdown and excursion sections are under test."""
    ticks = "".join(
        f'<line x1="72" y1="{16.0 + 48.5 * tick:.1f}" x2="982" y2="{16.0 + 48.5 * tick:.1f}"/>'
        f'<text x="64" y="{20.0 + 48.5 * tick:.1f}" text-anchor="end" class="axis">'
        f"{floor * tick / 4.0:.1f}%</text>"
        for tick in range(5)
    )
    drawdown = (
        '<div class="chart-wrap"><svg viewBox="0 0 1000 240" role="img">\n'
        f'<g class="grid">{ticks}</g>\n'
        f'<path class="dd-area" d="{line} L982.0,16.0 L72.0,16.0 Z"/>'
        f'<path class="dd-line" d="{line}"/>'
        f'<text x="72" y="231.0" class="axis" text-anchor="start">{START}</text>'
        f'<text x="982" y="231.0" class="axis" text-anchor="end">{END}</text></svg></div>\n'
        f'<p class="fine">Max drawdown {loss}% · average drawdown 1.00% · worst point {worst}</p>\n'
    )
    chart = '<svg><path d="M0,0 L1,1"/></svg>'
    return (
        '<!doctype html>\n<html lang="en"><head><title>t</title></head><body><main>\n'
        '<section id="summary"><div class="kpi">\n'
        '<span class="kpi-label">Max drawdown</span>\n'
        f'<strong class="kpi-value neg">-{headline or loss}%</strong>\n</div></section>\n'
        f'<section id="equity-curve"><h2>Equity curve</h2>{chart}</section>\n'
        f'<section id="drawdown" class="panel">\n<h2>Drawdown</h2>{drawdown}</section>\n'
        '<section id="monthly-returns"><h2>Monthly returns</h2></section>\n'
        f'<section id="mae-mfe"><h2>MAE / MFE</h2>{excursions}</section>\n'
        '<section id="trades"><h2>Trades</h2></section>\n'
        '<section id="reality-check"><h2>Reality Check</h2>NOT RUN</section>\n'
        "</main></body></html>\n"
    )


class ChartCheck(unittest.TestCase):
    def check(self, html: str) -> list[str]:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "tearsheet.html"
            path.write_text(html, encoding="utf-8")
            return verify(path)

    def assert_refused(self, html: str, reason: str) -> None:
        with self.assertRaises(TearsheetError) as refused:
            self.check(html)
        self.assertIn(reason, str(refused.exception))


class ExcursionCheck(ChartCheck):
    def test_marked_trades_pass_and_are_counted(self) -> None:
        self.assertIn("MAE/MFE: 1 trade marked", "\n".join(self.check(document())))

    def test_a_panel_that_says_why_it_is_empty_passes(self) -> None:
        unavailable = '<div class="callout warn"><strong>UNAVAILABLE</strong><span>{}</span></div>'
        checks = self.check(document(excursions=unavailable.format("No price bars.")))
        self.assertIn("MAE/MFE: unavailable, No price bars.", "\n".join(checks))
        self.check(document(excursions='<div class="empty">No closed trades to scatter.</div>'))
        self.assert_refused(document(excursions=unavailable.format("")), "MAE/MFE")

    def test_a_panel_without_marks_or_a_reason_is_refused(self) -> None:
        self.assert_refused(document(excursions=""), "MAE/MFE")
        axes = '<svg><line x1="0" y1="0" x2="1" y2="1"/></svg>'
        self.assert_refused(document(excursions=axes), "MAE/MFE")


class DrawdownCheck(ChartCheck):
    def test_a_loss_that_is_drawn_passes_and_is_reported(self) -> None:
        checks = "\n".join(self.check(document()))
        self.assertIn("3 points", checks)
        self.assertIn("20.00%", checks)
        self.assertIn(MIDDLE, checks)

    def test_a_loss_over_a_flat_line_is_refused(self) -> None:
        # What the tearsheet did before F01 was fixed: the right number in the
        # text, every point on the baseline, and the first bar named the worst.
        self.assert_refused(document(FLAT, floor=-1.0, worst=START), "the chart is flat")

    def test_a_small_loss_over_a_flat_line_is_refused(self) -> None:
        self.assert_refused(document(FLAT, floor=-1.0, loss="0.03"), "the chart is flat")

    def test_a_small_loss_that_is_drawn_passes(self) -> None:
        self.check(document(loss="0.03", floor=-0.0336))

    def test_a_curve_without_a_loss_may_be_flat(self) -> None:
        self.check(document(FLAT, floor=-1.0, loss="0.00", worst="none"))

    def test_a_drawn_loss_the_report_denies_is_refused(self) -> None:
        self.assert_refused(document(loss="0.00", worst="none"), "the chart reaches 20.0%")

    def test_a_trough_of_another_depth_is_refused(self) -> None:
        self.assert_refused(document(loss="35.00"), "the chart reaches 20.0%")

    def test_a_headline_that_disagrees_with_the_caption_is_refused(self) -> None:
        self.assert_refused(document(headline="12.00"), "headline")

    def test_a_worst_point_at_the_start_or_outside_the_sample_is_refused(self) -> None:
        self.assert_refused(document(worst=START), "worst point")
        self.assert_refused(document(worst="2027-01-01 00:00 UTC"), "worst point")
        self.assert_refused(document(worst="none"), "worst point")

    def test_a_section_that_cannot_be_read_is_refused(self) -> None:
        self.assert_refused(document().replace('class="dd-line"', 'class="other"'), "drawdown line")
        self.assert_refused(document().replace("worst point", "lowest"), "caption")


if __name__ == "__main__":
    unittest.main()
