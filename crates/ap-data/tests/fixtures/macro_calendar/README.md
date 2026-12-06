# Macro-calendar fixtures

Test evidence for `crates/ap-data/src/macro_calendar.rs`. Nothing in this
directory is used at runtime, and no test opens a network connection.

## `bea_2026_2027.ics` — real, official BEA release calendar

- **Publisher:** U.S. Bureau of Economic Analysis.
- **URL:** <https://www.bea.gov/news/schedule/ics/online-calendar-subscription.ics>
  (source [C5] in `docs/rust-tui/research/P2-calendars.md`).
- **Request:** one `GET`, no cookies, no account, no API key, no conditional
  headers. A stock desktop Chrome `User-Agent` was set; otherwise only curl's
  own default headers (`Host`, `Accept`) were sent. The endpoint is public and
  unauthenticated; nothing here can place an order or read private data.
- **Captured:** 2026-12-06T03:02:15Z (the response's own `Date` header).
- **HTTP status:** `200 OK`, `Content-Type: text/plain; charset=utf-8`,
  `Content-Length: 43437`, `Last-Modified: Fri, 04 Dec 2026 15:19:34 GMT`,
  `Cache-Control: public, s-maxage=60`.
- **Stored verbatim:** the response body, byte for byte, including its CRLF
  line endings.
- **SHA-256 (as received, CRLF):**
  `4cb4da6910a1801cc418f4efe8a53f4a847b550f19b8ad0aeebd748d9ab69f5a`
  (43,437 bytes).
- **SHA-256 after CRLF→LF normalization:**
  `e060f781cf188cf4f8481419501804dbeb4e0cbd0169c7b1933d78375b66701a`
  (41,860 bytes).

The repository's `.gitattributes` sets `* text=auto eol=lf`, so the blob git
stores can differ from the captured bytes by line endings only. The parser
normalizes CRLF and lone CR before parsing and the tests assert values, not
bytes, so either form parses identically. Verify a re-capture by comparing
after the same normalization.

**Contents.** 169 `VEVENT`s: 56 in 2025, 66 in 2026 and 47 in 2027, from
`2025-01-07T13:30:00Z` through `2027-12-22T13:30:00Z`. The publisher's file
starts in 2025; the 2026–2027 window is the part this task's tests exercise.
The file has no `VTIMEZONE` block, events carry UTC `DTSTART`s (120 plain
`DTSTART:` and 49 `DTSTART;VALUE=DATE-TIME:`), `SUMMARY` values are folded with
RFC 5545 line continuations, and commas/semicolons inside `SUMMARY` are escaped
(`\,`, `\;`). Two payload facts worth keeping:

- `DTSTART:20260707T123000Z` and `DTSTART:20261208T133000Z` are both 08:30
  publisher-local time; the first is EDT, the second EST. The publisher applies
  US DST before writing UTC, which is why storing the UTC instant is safe.
- `SUMMARY:GDP (Advance Estimate)\, 3rd Quarter 2027` and the matching
  `Personal Income and Outlays` row share `2027-10-28T12:30:00Z`. Same-instant
  rows are legal; the calendar orders ties by id.

## `bls_shape_sample.ics` — SYNTHETIC shape fixture, not official data

**This file is not BLS data.** It is hand-written to mimic the documented shape
of the BLS ICS: `PRODID` naming the Bureau of Labor Statistics, an
`X-WR-TIMEZONE:US-Eastern` header, a `VTIMEZONE` with post-2007 US rules, and
`VEVENT`s carrying `DTSTART;TZID=US-Eastern`, `DURATION:PT0M`, `LOCATION`,
`CATEGORIES:IMPORTANT,BLS` and a folded `SUMMARY`. Every UID is prefixed
`bls-shape-`, the `PRODID` says `SYNTHETIC`, and the calendar carries
`X-ALGOPAL-FIXTURE:synthetic-shape-only-not-official`. Do not present its rows
as the BLS schedule or copy them into `calendar_overrides.toml`.

It exists because `bls.gov` returns **HTTP 403** to non-browser HTTP clients on
this host (verified again on 2026-12-06 with a Chrome User-Agent: `403`,
`text/html`, `Access Denied`). The ToS-compliant path is a local file the
operator obtains through the BLS subscription link (see H-04 in
`docs/rust-tui/PROGRESS.md`); this module never calls BLS over the network.
The fixture therefore tests parsing and DST conversion only.

Its four `America/New_York` wall times and expected UTC instants:

| UID | `SUMMARY` | Local | UTC |
| --- | --- | --- | --- |
| `bls-shape-0001` | Consumer Price Index, December 2026 | 2027-01-13 08:30 EST | `2027-01-13T13:30:00Z` |
| `bls-shape-0002` | Employment Situation, June 2027 | 2027-07-02 08:30 EDT | `2027-07-02T12:30:00Z` |
| `bls-shape-0003` | Producer Price Index, June 2027 | 2027-07-15 08:30 EDT | `2027-07-15T12:30:00Z` |
| `bls-shape-0004` | Consumer Price Index, October 2027 | 2027-11-10 08:30 EST | `2027-11-10T13:30:00Z` |

The first and last rows sit on either side of the 2027 US DST transitions
(2027-03-14 and 2027-11-07), so a fixed `-05:00` offset fails two of the four.

## Impact mapping used by the parser

Classification uses an **exact** token: the `SUMMARY` text after ICS unescaping
and trimming, cut at the first `", "` and compared with `==`. A free-text title
is never searched or fuzzy-matched. Everything not listed is `LOW`.

| Source | Exact token | Impact |
| --- | --- | --- |
| BLS | `Consumer Price Index` | `HIGH` |
| BLS | `Employment Situation` | `HIGH` |
| BEA | `Gross Domestic Product` | `MEDIUM` |
| BEA | `GDP (Advance Estimate)` | `MEDIUM` |
| BEA | `GDP (Second Estimate)` | `MEDIUM` |
| BEA | `GDP (Second Estimate) and Corporate Profits` | `MEDIUM` |
| BEA | `GDP (Third Estimate)` | `MEDIUM` |
| BEA | `Personal Income and Outlays` | `MEDIUM` |

FOMC, ECB and BoE decisions are `HIGH` by source. They never arrive through an
ICS — none of the three publishes one — so they enter through
`crates/ap-data/calendar_overrides.toml` with an explicit impact.

Against the captured BEA file the mapping yields 0 `HIGH`, 70 `MEDIUM`
(11 `Gross Domestic Product`, 8 `GDP (Advance Estimate)`, 2
`GDP (Second Estimate)`, 6 `GDP (Second Estimate) and Corporate Profits`,
8 `GDP (Third Estimate)`, 35 `Personal Income and Outlays`) and 99 `LOW`.
