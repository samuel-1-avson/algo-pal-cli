# P2 Calendars: macro releases, symbol maps, sessions, provenance

**Task:** P2-T00 (calendar subset). Consumed by P2-T04 (Kraken symbol map), P2-T08 (session calendars),
P2-T12 (macro calendar + overrides), and P2-T01 (provenance types).
**Status:** research complete. No code changed.
**Access date:** 2026-12-05 (UTC). Every official page below was accessed on that date; [§7](#7-sources) marks the
entries that were read as search-result abstracts rather than fetched in full.
**Companion:** [`P2-venues.md`](P2-venues.md) pins the venue transports; this note does not repeat them.
P2-venues §9 records macro calendars as out of its scope; this document is that missing piece.

**Rules this note follows**

- Official publishers and public, unauthenticated endpoints only. No keys, accounts, or logins.
- Facts carry a source tag from [§7](#7-sources). Anything not verified is called out in [§6](#6-open-issues-and-unverified-items).
- No invented dates, no "representative" times, no rule-derived substitute for an official schedule.
- Read-only research: `lib/`, `crates/`, and `docs/audit/` were read, not modified.

---

## 0. Summary

| Area | Pinned decision | Authority | § |
| --- | --- | --- | --- |
| Macro formats | ICS where the publisher offers one (BLS, BEA). Narrow HTML-table parsers for FOMC, ECB, BoE. None of the five publishes a JSON schedule endpoint or a schedule RSS feed (their RSS feeds are release announcements). | [C1]–[C15], [C38] | [1](#1-macro-calendar-sources) |
| Time model | Persist UTC instants. Derive them from venue-local wall clock plus the IANA zone **for that date**. Fixed UTC offsets are the M12 bug. | [C29]–[C31] | [4.3](#43-dst-rules-and-mismatch-windows) |
| Ingest | Conditional GET, raw snapshot + SHA-256, shape assertions, fail closed to the last good snapshot, freshness indicator. | this note | [1.8](#18-ingesting-without-scraping-unstable-pages) |
| Overrides | One small `calendar_overrides.toml`; actions `ADD`/`REPLACE`/`SUPPRESS`; `reason` and `verified_at` mandatory. | this note | [2](#2-calendar_overridestoml) |
| Symbols | One explicit table per venue, exact match, unknown symbol is an error. No fuzzy matching, ever. | audit L3 | [3](#3-symbol-maps) |
| Sessions | The ten ids already in `instruments.toml`; `CME_FUTURES` and `US_EQUITIES_EXTENDED` reserved. Boundaries in venue local time. | `crates/ap-core/instruments.toml` | [4](#4-session-calendars) |
| Holidays | NYSE table for US equities, Fed K.8 for Fed operations. They are **not** interchangeable. | [C16] [C9] | [4.4](#44-us-holidays-2026-2027) |
| Provenance | Seven required fields on every record; quality computed from measurable inputs, never a constant. | audit L2/L3/M11/M12 | [5](#5-provenance) |

The single most important finding: **the reference calendar is not "approximate", it is wrong on most dates**
(§[1.9](#19-why-the-reference-calendar-is-wrong-m12)). FOMC months and days differ in half the year, CPI is not the
second Wednesday, and every fixed-UTC time is one hour late for about eight months.

---

## 1. Macro-calendar sources

### 1.1 Source matrix

| Publisher | Series | Official schedule | Machine formats | Cadence and horizon on 2026-12-05 | Time semantics | Ingest |
| --- | --- | --- | --- | --- | --- | --- |
| **BLS** | CPI | [C1] `/schedule/news_release/cpi.htm` | HTML table, ICS [C3] | ICS: 313 events, 2025-01-03 → **2026-12-30 only**. HTML: 2026 and 2027 tables. Updated "as needed … usually at least a week before" publication. | HTML `08:30 AM`, no zone printed; ICS `TZID=US-Eastern` + `VTIMEZONE` | ICS primary; HTML fallback for the forward year |
| **BLS** | Employment Situation (NFP) | [C2] `/schedule/news_release/empsit.htm` | HTML table, same ICS | same ICS; HTML has 2026–2027 | same | same |
| **BEA** | GDP, PCE / Personal Income & Outlays | [C4] `/news/schedule` | HTML table, ICS [C5] | ICS: 169 events, 2025-01-07 → 2027-12-22 (56 / 66 / 47 per year). Page modified 2026-12-05; ICS `Last-Modified` 2026-12-04 15:19:34 GMT. | HTML `8:30 AM`, no zone printed; ICS `DTSTART:…Z` UTC instants | ICS primary; HTML fallback |
| **Federal Reserve** | FOMC decision | [C6] `/monetarypolicy/fomccalendars.htm` | HTML only | 8 meetings/year. 2026 and 2027 published; 2027 revised 2026-11-12 [C38]. Page `Last Update` 2026-11-18. | Dates only. Statement `2:00 p.m. ET`, press conference `2:30 p.m. ET` [C7]. | Small HTML parser + press RSS |
| **ECB** | Governing Council monetary policy decision | [C10] `/press/calendars/mgcgc/html/index.en.html` | HTML only | 8 monetary-policy meetings/year plus non-monetary meetings; page lists 2026-12 → 2028. | Dates only. Decision `14:15 CET`, press conference `14:45 CET` [C11] [C12] [C13]. | HTML parser filtered to monetary-policy Day 2 |
| **BoE** | MPC / Bank Rate | [C14] `/monetary-policy/upcoming-mpc-dates` | HTML only | 8/year; 2026 and 2027 confirmed. Page last updated 2026-09-21. | Dates only. Decision `12 noon` London [C15]. | HTML parser |

**No JSON schedule endpoint exists.** BLS and BEA publish data APIs, but those serve observations, not release dates.
RSS feeds exist for *published releases* (e.g. Fed `press_all.xml`, ECB `rss/press.html`, BoE `rss/news`) [C37];
they are a second signal that a release happened, not a schedule.

### 1.2 BLS

- The release pages are one small three-column table: `Reference Month | Release Date | Release Time`. No JavaScript,
  no pagination, no login. This is about as stable as HTML gets, but it is still HTML.
- The ICS [C3] is the sanctioned subscription format. Observed structure:
  `PRODID -//Department of Labor//Bureau of Labor Statistics//EN`, `X-WR-TIMEZONE:US-Eastern`, a full `VTIMEZONE`
  block with the post-2007 US rules, then `VEVENT`s with `UID`, `DTSTART;TZID=US-Eastern:YYYYMMDDTHHMMSS`,
  `DURATION:PT0M`, `SUMMARY`, `LOCATION`, `CATEGORIES:IMPORTANT, BLS`.
- **Coverage trap:** the ICS is not a forward calendar. On 2026-12-05 it contained 148 events in 2025 and 165 in 2026,
  with the last `DTSTART` on **2026-12-30**. The HTML pages already publish 2027. An ICS-only ingester will look
  healthy in December and silently lose January.
- **Access trap:** `bls.gov` returns **HTTP 403** to non-browser HTTP stacks on this host. `curl` (with a Chrome
  User-Agent, HTTP/1.1, compression, and a cookie jar) and Python `urllib` both got 403 on `/`, `/robots.txt`, and
  the ICS; a real browser fetched the same ICS with HTTP 200, 80,672 bytes, 313 events. That pattern is consistent
  with TLS/bot fingerprinting, not a header problem. See [§6](#6-open-issues-and-unverified-items) for the compliant
  options.
- Times: `08:30 AM` on the release page; context is Eastern. The ICS is explicit, so the parser must apply the
  `VTIMEZONE`, not a fixed `-05:00`.

### 1.3 BEA

- The schedule page is a single table keyed by year, rows like `December 23 / 8:30 AM / News / GDP (Third Estimate)…`.
  No zone is printed. The page's own footer states the last modification date.
- The ICS [C5] is better behaved than BLS's:
  - `DTSTART:20260707T123000Z` → 08:30 EDT; `DTSTART:20261208T133000Z` → 08:30 EST. The publisher applies US DST
    before writing UTC. That is exactly the behavior we want, and it is proof that a UTC instant is safe to store.
  - `DURATION:PT30M`, `UID`, `DESCRIPTION:www.bea.gov`, header `TZID:America/New_York`.
  - **Do not trust the header** for event times: events are UTC (`Z`), the header zone is decorative.
- Horizon: 2025-01-07 through 2027-12-22, which covers the Phase 2 forward window without an HTML fallback.
- Cadence: the page is updated when releases are scheduled; `Cache-Control: public, s-maxage=60` and
  `Last-Modified` make conditional GETs cheap.

### 1.4 Federal Reserve FOMC

- The calendar page lists eight meetings per year, each as a month plus a day range (`January 27-28`). Only the
  **second day** carries the statement. An asterisk marks Summary of Economic Projections meetings.
- Verified 2026 decision days: Jan 28, Mar 18, Apr 29, Jun 17, Jul 29, Sep 16, Oct 28, Dec 9.
  Verified 2027 meeting second days: Jan 27, Mar 17, Apr 28, Jun 9, Jul 28, Sep 15, **Oct 27 (strategy meeting,
  no policy decision)**, Nov 17. The Fed's revised 2027 announcement says the October 26-27 meeting is "dedicated to
  the discussion of broad monetary policy strategy issues" and that a policy decision is announced on the second day
  of each meeting **except** that one [C38]. Do not synthesize an October 2027 decision event.
- Times come from the press releases, not the calendar: "For release at 2:00 p.m. EDT" [C8]; the 2027 schedule
  release states the statement is at `2 p.m. Eastern Time` and the Chair's news conference at `2:30 p.m.` [C7].
  Minutes are released three weeks after the decision [C6].
- No `.ics` endpoint was found on the official page on the access date. The page is HTML; the release itself is
  detectable through `https://www.federalreserve.gov/feeds/press_all.xml` [C37].

### 1.5 ECB

- The Governing Council page mixes three event kinds: monetary-policy meetings (Day 1 / Day 2), non-monetary
  meetings (virtual or Frankfurt), and General Council meetings. Only the **Day 2 of a monetary policy meeting**
  produces a decision. A naive "every date on this page" parser will create blackout windows on non-events.
- 2027 monetary-policy decisions: Feb 4, Mar 18, Apr 29, Jun 10, Jul 22, Sep 9, Oct 28, Dec 16.
  2027 non-monetary meetings that must be filtered out: Feb 24, Apr 7, May 19, Jun 23, Sep 29, Nov 24; plus the
  General Council on Jun 24 and Nov 25.
- Times: decisions at `14:15 CET`, press conference at `14:45 CET`, related documents at `15:00 CET` [C11] [C12] [C13].
  The ECB writes "CET" year-round; in summer the civil time is CEST. Treat the label as `Europe/Berlin` local time,
  never as UTC+1.
- No `.ics` endpoint was found. HTML only.

### 1.6 Bank of England

- The MPC dates page has two tables, "2026 confirmed dates" and "2027 confirmed dates", one row per Thursday.
- 2027: Feb 4, Mar 18, Apr 29, Jun 17, Jul 29, Sep 16, Nov 4, Dec 16.
- The Bank publishes "the MPC's decision with the minutes of the meetings at 12 noon on the day of the announcement" [C15].
  That is London local time: 12:00Z in winter, 11:00Z during BST.
- No `.ics` endpoint was found. HTML only; the news RSS is the release signal [C37].

### 1.7 Verified 2026-2027 dates

CPI and NFP, exactly as printed by BLS [C1] [C2]. The weekdays are shown to make the point that no weekday rule holds.

| Reference month | CPI release | NFP release |
| --- | --- | --- |
| 2026-10 | Tue 2026-11-10 | Fri 2026-11-06 |
| 2026-11 | Thu 2026-12-10 | Fri 2026-12-04 |
| 2026-12 | Wed 2027-01-13 | Fri 2027-01-08 |
| 2027-01 | Thu 2027-02-11 | Fri 2027-02-05 |
| 2027-02 | Wed 2027-03-10 | Fri 2027-03-05 |
| 2027-03 | Tue 2027-04-13 | Fri 2027-04-02 |
| 2027-04 | Wed 2027-05-12 | Fri 2027-05-07 |
| 2027-05 | Thu 2027-06-10 | Fri 2027-06-04 |
| 2027-06 | Wed 2027-07-14 | Fri 2027-07-02 |
| 2027-07 | Wed 2027-08-11 | Fri 2027-08-06 |
| 2027-08 | Tue 2027-09-14 | Fri 2027-09-03 |
| 2027-09 | Thu 2027-10-14 | Fri 2027-10-08 |
| 2027-10 | Wed 2027-11-10 | Fri 2027-11-05 |
| 2027-11 | Fri 2027-12-10 | Fri 2027-12-03 |

FOMC 2026 (decision day): `2026-01-28, 03-18, 04-29, 06-17, 07-29, 09-16, 10-28, 12-09` [C6].
FOMC 2027: `2027-01-27, 03-17, 04-28, 06-09, 07-28, 09-15, 10-27 (no decision), 11-17` [C6] [C38].
ECB 2027: `2027-02-04, 03-18, 04-29, 06-10, 07-22, 09-09, 10-28, 12-16` [C10].
BoE 2027: `2027-02-04, 03-18, 04-29, 06-17, 07-29, 09-16, 11-04, 12-16` [C14].

UTC instants for the four recurring decision times, winter vs summer (computed with the IANA database, not hand-added):

| Event | Local | Winter UTC | Summer UTC |
| --- | --- | --- | --- |
| BLS CPI / NFP | 08:30 America/New_York | 13:30Z | 12:30Z |
| FOMC statement | 14:00 America/New_York | 19:00Z | 18:00Z |
| ECB decision | 14:15 Europe/Berlin | 13:15Z | 12:15Z |
| BoE decision | 12:00 Europe/London | 12:00Z | 11:00Z |

### 1.8 Ingesting without scraping unstable pages

The rule is not "never parse HTML"; it is "parse the smallest stable region and fail closed". Procedure for P2-T12:

1. **Conditional GET.** Send `If-None-Match` / `If-Modified-Since`. Respect `Cache-Control`. One request per source
   per refresh, ≤1 req/s, identifying User-Agent. No parallel hammering.
2. **Snapshot the raw bytes** to `var/calendar/raw/<source>/<utc-timestamp>.<ext>` with the response headers and a
   SHA-256. The snapshot is the audit record; the parsed rows are derived.
3. **Parse into a source-neutral row**: `(publisher, series, local_date, local_time, zone, title, raw_text)`.
   Parsers do not know about blackout windows, impacts, or instruments.
4. **Assert the shape** before accepting anything: expected row-count band, dates strictly increasing, no duplicates,
   title matches an allowlist (`Consumer Price Index`, `Employment Situation`, `Gross Domestic Product`,
   `Personal Income and Outlays`, `monetary policy meeting … Day 2`, `MPC Summary and minutes`). A parser that
   returns 2 rows where 14 are expected must fail, not publish 2.
5. **Convert to UTC** with `jiff` using the IANA zone for that date. Store the local time and zone alongside the UTC
   instant so the conversion can be re-checked.
6. **Diff** against the previous snapshot. Normal additions/date moves are accepted and logged as `CalendarChanged`;
   a date that moves **earlier** or a row that disappears is flagged for review (that is how a postponement looks).
7. **Apply overrides** (§2), then publish with `source_hash`, `fetched_at`, `last_verified_at`, `status`.
8. **Fail closed.** On fetch, parse, or validation failure: keep the last good snapshot, set `status = STALE`, and
   surface it in `algopal calendar` and the TUI. Never emit a partial calendar.
9. **Fixture tests.** Check raw snapshots into `crates/ap-data/tests/fixtures/calendar/` and assert the parser output
   in UTC. CI does no network.

HTML parser contract (only where an ICS is unavailable or incomplete):

| Source | Region to parse | Fields | Assertions | On failure |
| --- | --- | --- | --- | --- |
| FOMC | The `#### YYYY FOMC Meetings` block only; month heading + `d-d` range | second day of the range | exactly 8 meetings; every second day is Tue–Wed; no duplicate months | STALE |
| ECB | The date list; keep titles containing `monetary policy meeting` and `Day 2` | `dd/mm/yyyy` | 8 monetary decisions/year; non-monetary and General Council rows excluded | STALE |
| BoE | Each `## YYYY confirmed dates` table | `Thursday d Month` | 8 rows; every date is a Thursday | STALE |
| BLS fallback | The three-column release table | reference month, date, `HH:MM AM` | ≥ 12 rows; dates strictly increasing; no row after the table footer | STALE |
| BEA fallback | The year table | date + `H:MM AM` + release title | only configured titles; dates increasing | STALE |

**Refresh policy.** Daily for the next 90 days, weekly beyond that; force a full refresh in the first week of November
so the next year is loaded before December; refresh immediately on startup if `last_verified_at` is older than 7 days.
`status = FRESH` requires a successful fetch within the policy window. Calendar freshness is its own enum
(`FRESH`/`STALE`/`UNKNOWN`); do not reuse the market-data `FeedStatus`.

**Two-signal design.** The schedule says when something is *planned*; the release RSS says it *happened*
(Fed `press_all.xml`, ECB `rss/press.html`, BoE `rss/news`, BLS per-release RSS) [C37]. A blackout window is driven
by the schedule, but the calendar record should carry `released_at` when the RSS confirms publication. This is how we
avoid both "the event moved and we missed it" and "the event never happened but we blocked anyway".

**BLS access constraint.** Because BLS blocks non-browser clients from this host, the ToS-compliant options are:
(a) `algopal calendar import --from <file.ics>` with a file the operator obtains through the BLS subscription link,
(b) a browser-assisted refresh run by a human, or (c) ship a checked-in snapshot with a visible freshness date.
Do **not** add TLS impersonation, cookie replay, or a headless browser farm to defeat the block. The calendar must
show `UNKNOWN` freshness rather than pretend.

### 1.9 Why the reference calendar is wrong (M12)

`lib/market/calendar.ts` derives dates from rules and pins times to UTC. Both halves fail:

| Reference rule | Official schedule | Consequence |
| --- | --- | --- |
| NFP = first Friday, 13:30Z | 2027-01-08 is the **second** Friday; 2027-04-02 is the first | event 7 days early in January |
| CPI = second Wednesday, 13:30Z | 2026-11-10 is a **Tuesday**, 2027-02-11 a **Thursday**, 2027-12-10 a **Friday** | wrong day, not just wrong hour |
| FOMC = third Wednesday of Jan/Mar/May/Jun/Jul/Sep/Nov/Dec, 19:00Z | 2026 meets Jan/Mar/**Apr**/Jun/Jul/Sep/**Oct**/Dec; decision days include the 2nd, 4th and 5th Wednesday | two months invented, two missed, five wrong days |
| ECB = third Thursday of Jan/Mar/Apr/Jun/Jul/Sep/Oct/Dec, 13:15Z | 2027 starts **Feb 4** (first Thursday); 6 of 8 dates are not the third Thursday | wrong month and most wrong days |
| BEA GDP = fourth Thursday, every month | GDP is quarterly, with advance / second / third estimates at irregular dates | the monthly rule produces a plausible-looking date that is usually wrong |
| All times fixed UTC | 08:30 ET is 13:30Z in winter and 12:30Z in summer | one hour late for ~8 months/year |

The audit already calls this a risk bug (M12, feature #17). The fix is not a better rule set; it is ingestion plus
overrides, with freshness shown.

---

## 2. `calendar_overrides.toml`

### 2.1 Purpose and precedence

The overrides file is the **only** manual correction path. It exists for four cases: a release the publisher moved,
a release the publisher cancelled or postponed, an exchange closure announced outside the annual table, and a source
that is temporarily unreachable but whose dates are known. It is committed, reviewed, and diffable; git history is
the audit log.

Precedence: `official ingest → normalize → apply overrides in file order → validate → publish`.
An override that cannot be applied (unknown id for `REPLACE`/`SUPPRESS`, duplicate id for `ADD`) is a hard error.
The calendar does not publish with an unapplied override.

### 2.2 Schema

```toml
# crates/ap-data/calendar_overrides.toml
schema_version = 1

[[override]]
id = "US-CPI-2027-01"
action = "REPLACE"
title = "US Consumer Price Index"
country = "US"
impact = "HIGH"
scheduled_at = "2027-01-13T13:30:00Z"
source = "BLS"
reason = "Official BLS table lists 13 Jan 2027; the rule-based import predicted 14 Jan."
notes = "Reference month December 2026."
verified_at = "2026-12-05"
verified_by = "operator"

[[override]]
id = "US-FOMC-2027-10"
action = "SUPPRESS"
title = "FOMC policy decision"
country = "US"
impact = "HIGH"
scheduled_at = "2027-10-27T18:00:00Z"
source = "FOMC"
reason = "Fed 2027 schedule: 26-27 Oct is a strategy meeting with no policy statement."
verified_at = "2026-12-05"
verified_by = "operator"
```

### 2.3 Field rules

| Field | Required | Type / values | Rule |
| --- | --- | --- | --- |
| `id` | yes | string | `^[A-Z]{2}-[A-Z0-9]+-\d{4}-\d{2}$`, e.g. `US-CPI-2027-01`. The suffix is the **release month**, not the reference month. The id must not change when a date moves inside the month. |
| `action` | yes | `ADD` \| `REPLACE` \| `SUPPRESS` | `REPLACE` is the default for a moved date; `ADD` for a missing event; `SUPPRESS` for a cancelled/non-event. |
| `title` | `ADD` (required); optional for others | string ≤ 120 chars | Must match the publisher's wording closely enough to be searchable. |
| `country` | yes | `US` \| `EU` \| `GB` | Project code, not a strict ISO claim (`EU` is a reserved code). |
| `impact` | yes | `HIGH` \| `MEDIUM` \| `LOW` | Only `HIGH` feeds `ECONOMIC_BLACKOUT_WINDOW` by default. |
| `scheduled_at` | yes | RFC 3339 UTC, `Z` suffix | No offsets other than `Z`. Must differ from the ingested value for `REPLACE`. |
| `source` | yes | `BLS` \| `BEA` \| `FOMC` \| `ECB` \| `BOE` \| `EXCHANGE` \| `MANUAL` | The publisher or the authority for an exchange closure. |
| `notes` | no | string ≤ 200 chars | Reference month, contract month, or the exact quote. No URLs, no secrets. |
| `reason` | yes | string ≤ 200 chars | Why this override exists. "Because it was wrong" is not a reason; name the source and the observed value. |
| `verified_at` | yes | `YYYY-MM-DD` | The date a human last checked the source. |
| `verified_by` | yes | string | Operator id or role. Never a secret. |

### 2.4 Validation

- `schema_version == 1`.
- Ids unique across the file.
- `ADD`: id must not exist in the ingested set.
- `REPLACE`: id must exist; `scheduled_at` must differ; `title`/`country`/`impact` are inherited unless supplied.
- `SUPPRESS`: id must exist; the record is kept with calendar status `CANCELLED` and excluded from blackout windows.
- `impact = "HIGH"` requires `reason` and `verified_at`.
- File target ≤ 100 entries. A larger file means the parser or the source mapping is wrong; fix that instead.
- Applying an override sets `overridden = true`, `override_reason`, `override_verified_at` on the published record.

### 2.5 Audit surface

`algopal calendar --explain <id>` prints: ingested row (publisher, URL, raw text, UTC instant), the applied override
(action, reason, verifier, date), and the final record. The TUI calendar shows a marker on overridden events.
Removing an override is a normal commit; the event reverts to the official value on the next refresh.

---

## 3. Symbol maps

### 3.1 Rules

1. The map is **explicit and total** for every instrument the adapter subscribes to. Missing = configuration error.
2. Lookup is exact string equality at the venue boundary. The internal registry may normalise case and whitespace
   once, at lookup; the venue call uses the mapped string verbatim (`^GSPC`, `GC=F`, `XBTUSD`).
3. No prefix stripping, no `includes()`, no "closest match", no cross-venue fallback. If the configured venue symbol
   fails, the instrument is `UNAVAILABLE` and the error names the symbol.
4. The venue symbol is recorded in provenance (§5), so a bar can always be traced to the exact request that produced it.
5. Pair metadata is validated once at startup against the venue's own list (Kraken `AssetPairs`, Hyperliquid `meta`),
   or against a recorded snapshot in CI. A pair that changes base/quote is a hard failure, not a remap.

This is audit finding L3: `matchKrakenPairKey` in `lib/market/providers.ts` strips a leading `X`/`Z`, rewrites
`ZUSD`, and then does `includes(providerSymbol.slice(0,4))`. That can bind the wrong pair and cannot explain itself.
It is deleted, not improved.

### 3.2 Primary map (33 instruments, one provider each)

| # | Internal | Class | Provider | Venue symbol | Note |
| --- | --- | --- | --- | --- | --- |
| 1 | `BTC/USD` | CRYPTO | HYPERLIQUID | `BTC` | `meta.universe[].name`, not `BTC/USD` |
| 2 | `ETH/USD` | CRYPTO | HYPERLIQUID | `ETH` | same |
| 3 | `SOL/USD` | CRYPTO | HYPERLIQUID | `SOL` | same |
| 4 | `BNB/USD` | CRYPTO | HYPERLIQUID | `BNB` | same |
| 5 | `XRP/USD` | CRYPTO | HYPERLIQUID | `XRP` | same |
| 6 | `DOGE/USD` | CRYPTO | HYPERLIQUID | `DOGE` | same |
| 7 | `EUR/USD` | FOREX | KRAKEN | `EURUSD` | `altname` of `ZEURZUSD`; `wsname` `EUR/USD` |
| 8 | `GBP/USD` | FOREX | KRAKEN | `GBPUSD` | `altname` of `ZGBPZUSD` |
| 9 | `USD/JPY` | FOREX | YAHOO_FINANCE | `JPY=X` | response `meta.symbol` is `USDJPY=X` |
| 10 | `AUD/USD` | FOREX | YAHOO_FINANCE | `AUDUSD=X` | explicit cross |
| 11 | `XAU/USD` | COMMODITIES | YAHOO_FINANCE | `GC=F` | COMEX front-month **future**, not spot gold |
| 12 | `PAXG/USD` | COMMODITIES | KRAKEN | `PAXGUSD` | `wsname` `PAXG/USD`; tokenized gold, not `GC=F` |
| 13 | `WTI/USD` | COMMODITIES | YAHOO_FINANCE | `CL=F` | NYMEX front-month future |
| 14 | `XAG/USD` | COMMODITIES | YAHOO_FINANCE | `SI=F` | COMEX front-month future |
| 15 | `SPY` | STOCKS | YAHOO_FINANCE | `SPY` | NYSE Arca ETF |
| 16 | `QQQ` | STOCKS | YAHOO_FINANCE | `QQQ` | NASDAQ ETF |
| 17 | `NVDA` | STOCKS | YAHOO_FINANCE | `NVDA` | NASDAQ equity |
| 18 | `AAPL` | STOCKS | YAHOO_FINANCE | `AAPL` | NASDAQ equity |
| 19 | `SPX` | INDICES | YAHOO_FINANCE | `^GSPC` | index, non-tradable |
| 20 | `NDX` | INDICES | YAHOO_FINANCE | `^NDX` | index, non-tradable |
| 21 | `VIX` | INDICES | YAHOO_FINANCE | `^VIX` | index, non-tradable |
| 22 | `USD/CAD` | FOREX | YAHOO_FINANCE | `CAD=X` | USD-base alias |
| 23 | `USD/CHF` | FOREX | YAHOO_FINANCE | `CHF=X` | USD-base alias |
| 24 | `EUR/GBP` | FOREX | YAHOO_FINANCE | `EURGBP=X` | explicit cross |
| 25 | `GBP/JPY` | FOREX | YAHOO_FINANCE | `GBPJPY=X` | explicit cross |
| 26 | `BRENT/USD` | COMMODITIES | YAHOO_FINANCE | `BZ=F` | ICE Brent front-month future |
| 27 | `NATGAS/USD` | COMMODITIES | YAHOO_FINANCE | `NG=F` | NYMEX Henry Hub future |
| 28 | `COPPER/USD` | COMMODITIES | YAHOO_FINANCE | `HG=F` | COMEX future |
| 29 | `XPT/USD` | COMMODITIES | YAHOO_FINANCE | `PL=F` | NYMEX platinum future |
| 30 | `DJI` | INDICES | YAHOO_FINANCE | `^DJI` | index, non-tradable |
| 31 | `FTSE` | INDICES | YAHOO_FINANCE | `^FTSE` | index, non-tradable |
| 32 | `DAX` | INDICES | YAHOO_FINANCE | `^GDAXI` | index, non-tradable |
| 33 | `N225` | INDICES | YAHOO_FINANCE | `^N225` | index, non-tradable |

### 3.3 Cross-venue map (where a second venue exists)

`—` means "no Phase 2 mapping"; it does not assert the venue lacks the instrument.

| Asset | Internal | Hyperliquid | Kraken | Yahoo |
| --- | --- | --- | --- | --- |
| Bitcoin | `BTC/USD` | `BTC` | `XBTUSD` (`XXBTZUSD`, `wsname` `XBT/USD`) | `BTC-USD` |
| Ether | `ETH/USD` | `ETH` | `ETHUSD` (`XETHZUSD`) | `ETH-USD` |
| Solana | `SOL/USD` | `SOL` | `SOLUSD` | `SOL-USD` |
| BNB | `BNB/USD` | `BNB` | `BNBUSD` | `BNB-USD` |
| XRP | `XRP/USD` | `XRP` | `XRPUSD` (`XXRPZUSD`) | `XRP-USD` |
| Dogecoin | `DOGE/USD` | `DOGE` | `XDGUSD` (Kraken code `XDG`) | `DOGE-USD` |
| Euro | `EUR/USD` | — | `EURUSD` (`ZEURZUSD`) | `EURUSD=X` |
| Sterling | `GBP/USD` | — | `GBPUSD` (`ZGBPZUSD`) | `GBPUSD=X` |
| Yen | `USD/JPY` | — | not mapped | `JPY=X` → `USDJPY=X` |
| Gold | `XAU/USD` / `PAXG/USD` | — | `PAXGUSD` (tokenized) | `GC=F` (future) |
| S&P 500 | `SPX` | — | — | `^GSPC` |
| VIX | `VIX` | — | — | `^VIX` |

Live verification on 2026-12-05: Kraken `AssetPairs` returned 1,437 pairs, including
`XXBTZUSD` (`altname=XBTUSD`), `XETHZUSD` (`altname=ETHUSD`), `ZEURZUSD` (`altname=EURUSD`),
`ZGBPZUSD` (`altname=GBPUSD`), `PAXGUSD`, `XDGUSD`, `XXRPZUSD` (`altname=XRPUSD`) [C34].
Hyperliquid `meta` returned 235 coins with `BTC`, `ETH`, `SOL`, `BNB`, `XRP`, `DOGE` present [C36].
Yahoo probes: `JPY=X` returned `meta.symbol=USDJPY=X`, price 160.706; `^GSPC` returned 7297.07; `GC=F` returned
3783.3 with `instrumentType=FUTURE`, exchange `CMX` [C37].

### 3.4 Edge cases (the ones that cause real bugs)

1. **BTC vs XBT.** Kraken's canonical symbols are `XXBTZUSD` / `XBTUSD`; Hyperliquid uses `BTC`; Yahoo uses `BTC-USD`.
   Never derive one from another by string replacement. The map is the only translation.
2. **Kraken `X`/`Z` prefixes.** `Z` marks fiat, `X` marks crypto (`ZEUR`, `ZUSD`, `XXBT`). Use the `altname` field
   from `AssetPairs`, not a constructed name. `EURUSD` is the altname of `ZEURZUSD`; requesting `EURUSD` works, but
   the response key is the canonical `ZEURZUSD`.
3. **Kraken `XDG`, not `DOGE`.** Dogecoin's pair is `XDGUSD`; there is no `DOGEUSD` on Kraken. A map written from
   the ticker instead of the venue list would silently miss it.
4. **Yahoo aliases are asymmetric.** `JPY=X`, `CAD=X`, `CHF=X` are **USD-base** pairs (USD/JPY, USD/CAD, USD/CHF),
   while `EURUSD=X`, `AUDUSD=X`, `EURGBP=X`, `GBPJPY=X` are explicit crosses. `JPY=X` even canonicalises to
   `USDJPY=X` in the response. The adapter must assert `meta.symbol` and `meta.currency`, not just trust the request.
5. **Continuous futures are not spot.** `GC=F`, `SI=F`, `CL=F`, `NG=F`, `HG=F`, `PL=F`, `BZ=F` are front-month
   continuous series with roll gaps. `XAU/USD` in the registry means "COMEX GC=F", and `PAXG/USD` is a different
   instrument (a tokenized claim). Do not use one to fill the other, and do not treat a roll gap as a market event.
6. **Index symbols start with `^`.** `^GSPC`, `^NDX`, `^VIX`, `^DJI`, `^FTSE`, `^GDAXI`, `^N225` are monitor-only.
   Preserve the caret in the venue symbol; the internal symbol drops it. Every index instrument has
   `tradable_in_paper = false`, and the OMS must reject it before the venue symbol is ever used.
7. **Hyperliquid coin names are not pair names.** `coin` is exactly the `name` from `meta.universe` (e.g. `BTC`).
   Spot uses `@{index}` and the docs warn that UI names can be remapped (`BTC/USDC` on the app is `UBTC/USDC` on
   mainnet) [C36]. Phase 2 only uses perps, so this is a documented trap, not a feature.
8. **Case and whitespace.** Internal keys are uppercase; FX and crypto pairs use `/` (`BTC/USD`), single-name
   instruments do not (`SPY`). Venue keys keep their case (`^GSPC`). Normalise once when looking up the internal
   registry; never uppercase the venue symbol.
9. **No fallback venue.** The registry assigns one provider per instrument. If Hyperliquid is down, `BTC/USD` is
   `DISCONNECTED`; it does not silently become Kraken `XBTUSD` with a different quote convention. A second venue is a
   separate instrument with its own provenance.

### 3.5 Tests

- `symbol_map_is_total`: every registry instrument resolves for its configured provider.
- `symbol_map_has_no_duplicates`: within a provider, no two internals map to the same venue symbol.
- `kraken_pairs_exist`: recorded `AssetPairs` fixture; assert `altname`, `base`, `quote`, `wsname` for each mapped pair.
- `hyperliquid_coins_exist`: recorded `meta` fixture; assert every mapped coin is in `universe`.
- `yahoo_meta_symbol_matches`: recorded chart fixtures; assert `meta.symbol` equals the expected canonical symbol
  (this is what catches `JPY=X`).
- `unknown_symbol_is_an_error`: property test that any string outside the map returns `Err(UnknownSymbol)`.

---

## 4. Session calendars

### 4.1 Canonical ids and boundaries

The brief names the calendars descriptively; the registry uses stable `SCREAMING_SNAKE_CASE` ids. The mapping is:
`Crypto24x7` → `CRYPTO_24_7`; `UsEquityRegular` → `US_EQUITIES` (pre/post → `US_EQUITIES_EXTENDED`);
`FxWeek` → `FX_24_5`; `LondonEquity` → `LSE_EQUITIES`; `XetraEquity` → `XETRA_EQUITIES`;
`TokyoEquity` → `TSE_EQUITIES`; CME/COMEX/NYMEX/ICE futures → `CME_FUTURES`/`COMEX_FUTURES`/`NYMEX_FUTURES`/
`ICE_FUTURES`; CBOE indices → `CBOE_INDICES`.

The ten ids below already exist in `crates/ap-core/src/instruments.rs` and `instruments.toml`; the table is the
definition they must implement. `CME_FUTURES` and `US_EQUITIES_EXTENDED` are reserved for P2 and need an enum variant
before use.

| Id | Instruments | Boundary (venue local) | IANA zone | DST | Holiday source |
| --- | --- | --- | --- | --- | --- |
| `CRYPTO_24_7` | BTC, ETH, SOL, BNB, XRP, DOGE, PAXG | 00:00–24:00, all days | `UTC` | none | none |
| `FX_24_5` | EUR/USD, GBP/USD, USD/JPY, AUD/USD, USD/CAD, USD/CHF, EUR/GBP, GBP/JPY | Sun 17:00 → Fri 17:00; daily 17:00–17:05 maintenance | `America/New_York` | US | none (venue holidays only) |
| `US_EQUITIES` | SPY, QQQ, NVDA, AAPL, SPX, NDX, DJI | Mon–Fri 09:30–16:00 | `America/New_York` | US | NYSE [C16] |
| `US_EQUITIES_EXTENDED` *(reserved)* | same | 04:00–09:30 and 16:00–20:00 | `America/New_York` | US | NYSE; early close applies to regular only |
| `LSE_EQUITIES` | FTSE | 07:50 auction call, 08:00–16:30 continuous, 16:30–16:35 closing auction | `Europe/London` | UK | LSE [C23] |
| `XETRA_EQUITIES` | DAX | 09:00–17:30 continuous (auctions at the boundaries, per the Xetra auction schedule); retail 08:00–08:55 and 17:30–22:00 | `Europe/Berlin` | EU | Xetra [C25] |
| `TSE_EQUITIES` | N225 | 09:00–11:30 and 12:30–15:30; closing auction 15:25–15:30 | `Asia/Tokyo` | none | JPX [C26] [C27] |
| `CME_FUTURES` *(reserved)* | none in P2 | Sun 17:00 → Fri 16:00 CT; daily break 16:00–17:00 CT | `America/Chicago` | US | CME [C19] |
| `COMEX_FUTURES` | XAU/USD, XAG/USD, COPPER/USD | Sun 17:00 → Fri 16:00 CT; daily break 16:00–17:00 CT | `America/Chicago` | US | CME [C19] [C20] |
| `NYMEX_FUTURES` | WTI/USD, NATGAS/USD, XPT/USD | Sun 17:00 → Fri 16:00 CT; daily break 16:00–17:00 CT | `America/Chicago` | US | CME [C19] [C21] |
| `ICE_FUTURES` | BRENT/USD | 01:00–23:00 London; Sunday pre-open 22:00, Sunday open 23:00 | `Europe/London` | UK | ICE [C22] |
| `CBOE_INDICES` | VIX | GTH 02:15–08:15 CT; RTH 08:30–15:15 CT | `America/Chicago` | US | Cboe [C17] [C18] |

Notes:

- **CME complex.** COMEX gold and NYMEX WTI both publish `Sunday - Friday 5:00 p.m. - 4:00 p.m. CT with a 60-minute
  break each day beginning at 4:00 p.m. CT` [C20] [C21]. The `17:00–16:00 CT` boundary is one rule for
  `CME_FUTURES`, `COMEX_FUTURES`, and `NYMEX_FUTURES`; verify the per-product window before enabling a CME equity
  index or rates instrument.
- **ICE is London-anchored.** The product page prints New York `20:00–18:00`, London `01:00–23:00`, and a Sunday
  pre-open/open at `22:00/23:00` **London** time [C22]. Anchoring to New York would be wrong for the three weeks in
  March and the one week in October when the US and UK DST dates differ (§4.3). The calendar stores London local time
  and derives the NY display.
- **Cboe.** The VIX methodology calculates spot values `02:15–08:15 CT` (GTH) and `08:30–15:15 CT` (RTH) [C18].
  The registry's `trading_hours` string mentions only the RTH window; the calendar encodes both.
- **TSE.** The 15:00 close was extended to 15:30 on 2024-11-05 [C26]. The registry string still says `09:00-15:00`
  (see §4.8).

### 4.2 Boundary semantics

- Every session is a half-open interval `[open, close)` in venue local time, resolved per date and then converted to
  UTC. A trade at exactly 16:00:00 ET is outside the continuous session; the closing-auction print at that boundary is
  handled by the venue adapter, not by extending the session by one tick.
- A session that crosses midnight is **one** session with a `trade_date` label. The CME trade date starts at 17:00 CT
  on the previous calendar day; the FX trade date starts at 17:00 New York; the crypto trade date is the UTC date.
- A bar may not span a closed period. If `open_time + timeframe > session_end`, the bar is truncated at `session_end`
  and the next bar starts at the next session open. This is the L2 fix: no 4h bar may contain the overnight gap.
- `MarketSessionState` maps as: inside the regular interval → `REGULAR`; inside a configured extended interval →
  `PRE_MARKET` / `AFTER_HOURS`; `CRYPTO_24_7` → `OPEN_24_7`; otherwise `CLOSED`.
- Expected closures are not outages. The quality monitor (§5) must distinguish "market closed by calendar" from
  "market open but no data"; only the second is `STALE`/`DISCONNECTED`.

### 4.3 DST rules and mismatch windows

| Zone | Rule | 2026 | 2027 | Source |
| --- | --- | --- | --- | --- |
| US | Starts 02:00 local on the 2nd Sunday of March; ends 02:00 local on the 1st Sunday of November | Mar 8 → Nov 1 | Mar 14 → Nov 7 | [C29] |
| EU | Starts 01:00 UTC on the last Sunday of March; ends 01:00 UTC on the last Sunday of October | Mar 29 → Oct 25 | Mar 28 → Oct 31 | [C30] |
| UK | Same instants as the EU; clocks go forward 01:00→02:00 and back 02:00→01:00 local | Mar 29 → Oct 25 | Mar 28 → Oct 31 | [C31] |
| Japan | No DST | — | — | [C26] |

Because the US and EU/UK change on different Sundays, there are four mismatch windows in the Phase 2 horizon
(derived from the rules above):

| Window | Who is different | Effect |
| --- | --- | --- |
| 2026-03-08 → 2026-03-29 | US on EDT, EU/UK on standard time | ECB/BoE events are 1h later in UTC than the US-relative schedule suggests; FX London hours shift against New York |
| 2026-10-25 → 2026-11-01 | EU/UK back on standard time, US still on EDT | same, in the other direction; ICE's London anchor and the NY display disagree |
| 2027-03-14 → 2027-03-28 | US on EDT, EU/UK on standard time | same |
| 2027-10-31 → 2027-11-07 | EU/UK back, US still on EDT | same |

Rules for the implementation:

- Compute the offset per date from the IANA database (`jiff::tz::TimeZone`), never from a stored `-05:00`/`+01:00`.
- Store the local wall time and the zone on the calendar row so a future tzdb change is visible.
- Test both transition days and both mismatch windows. The audit's M12 is exactly a missed mismatch.
- Do not assume "London = New York + 5". It is +5 when both are on standard time and +5 when both are on summer time;
  during the mismatch windows it is +4. A fixed offset will pass 50 weeks a year and fail the two that matter.

### 4.4 US holidays 2026-2027

**NYSE (and Cboe equities) — use this for `US_EQUITIES`** [C16] [C17]:

| Holiday | 2026 | 2027 |
| --- | --- | --- |
| New Year's Day | Thu Jan 1 | Fri Jan 1 |
| Martin Luther King, Jr. Day | Mon Jan 19 | Mon Jan 18 |
| Washington's Birthday | Mon Feb 16 | Mon Feb 15 |
| Good Friday | Fri Apr 3 | Fri Mar 26 |
| Memorial Day | Mon May 25 | Mon May 31 |
| Juneteenth | Fri Jun 19 | Fri Jun 18 (observed) |
| Independence Day | Fri Jul 3 (observed) | Mon Jul 5 (observed) |
| Labor Day | Mon Sep 7 | Mon Sep 6 |
| Thanksgiving | Thu Nov 26 | Thu Nov 25 |
| Christmas | Fri Dec 25 | Fri Dec 24 (observed) |

Early closes at **13:00 ET** (options 13:15): Fri 2026-11-27, Thu 2026-12-24, Fri 2027-11-26 [C16].
Note that 2027-12-24 is a full holiday (Christmas observed), so there is no early close that day.
NYSE does **not** observe Columbus Day or Veterans Day, and it **does** close on Good Friday.

**Federal Reserve System (K.8) — use this for Fed operations, not for equities** [C9]:

| Holiday | 2026 | 2027 |
| --- | --- | --- |
| New Year's Day | Thu Jan 1 | Fri Jan 1 |
| Martin Luther King, Jr. Day | Mon Jan 19 | Mon Jan 18 |
| Washington's Birthday | Mon Feb 16 | Mon Feb 15 |
| Memorial Day | Mon May 25 | Mon May 31 |
| Juneteenth | Fri Jun 19 | Fri Jun 18* |
| Independence Day | Sat Jul 4* | Sun Jul 4** |
| Labor Day | Mon Sep 7 | Mon Sep 6 |
| Columbus Day | Mon Oct 12 | Mon Oct 11 |
| Veterans Day | Wed Nov 11 | Thu Nov 11 |
| Thanksgiving | Thu Nov 26 | Thu Nov 25 |
| Christmas | Fri Dec 25 | Sat Dec 25* |

`*` Saturday: the Reserve Banks are open the preceding Friday, the Board of Governors is closed.
`**` Sunday: Banks and Board are closed the following Monday.
The Fed table and the NYSE table disagree on Columbus Day, Veterans Day, and Good Friday. Do not use one as a proxy
for the other; that is a risk bug waiting to happen.

### 4.5 Non-US holidays

- **LSE** [C23]: closed 2026-12-25, 2026-12-28, 2027-01-01, 2027-03-26, 2027-03-29, 2027-05-03, 2027-05-31,
  2027-08-30, 2027-12-27, 2027-12-28. Half days (closing process from 12:30 London): 2026-12-24, 2026-12-31,
  2027-12-24, 2027-12-31. `2028-01-03` is also listed, outside the Phase 2 horizon.
- **Xetra** [C25]: 2027 non-trading days are 2027-01-01, 2027-03-26 (Good Friday), 2027-03-29 (Easter Monday),
  2027-05-01 (Saturday), 2027-12-24 (no trading, settlement open), 2027-12-25 (Saturday), 2027-12-26 (Sunday),
  2027-12-31 (no trading, settlement open). Ascension Day (2027-05-06), Whit Monday (2027-05-17), and Corpus Christi
  (2027-05-27) are **trading days** with an early end to late trading at 20:00 CEST. The page's table starts at 2027;
  use its archive link for 2026.
- **TSE** [C27]: JPX publishes full 2026 and 2027 lists. 2026 includes Jan 1–3, Jan 12, Feb 11, Feb 23, Mar 20,
  Apr 29, May 4–6, Jul 20, Aug 11, Sep 21–23, Oct 12, Nov 3, Nov 23, Dec 31. 2027 includes Jan 1–3, Jan 11, Feb 11,
  Feb 23, Mar 22, Apr 29, May 3–5, Jul 19, Aug 11, Sep 20, Sep 23, Oct 11, Nov 3, Nov 23, Dec 31. JPX also states
  the general rule: closed Saturdays, Sundays, national holidays, Jan 1–3, and Dec 31 [C28].
- **FX** has no exchange holiday table. Liquidity thins on US holidays and the week still opens/closes on the New York
  clock. The Friday 17:00 ET close is stated by OANDA and FOREX.com [C32] [C33]; do not apply NYSE holidays to FX.

### 4.6 Half-days, exceptional closures, and what is not a holiday

- **Half-days are first-class.** They change the session end, so they change the last bar boundary and the daily bar.
  Encode `early_close` per date; do not derive it from "the day before a holiday".
- **CME holiday hours are product-specific and finalized late.** CME states that trading hours "are usually finalized
  approximately two weeks prior to the holiday" and that the schedule is subject to change [C19]. Do not freeze CME
  half-days a year ahead; refresh the holiday page monthly and store the per-date table.
- **Unscheduled closures** (weather, mourning, technical halt) are not predictable. They arrive as venue notices and
  must be added as `EXCHANGE` overrides with a reason. The calendar must not infer them from news.
- **DST transition days are not shortened sessions.** The local clock jumps; a 09:30–16:00 session is still 6.5 hours.
  Do not "correct" the bar count on those days.

### 4.7 Bar-builder consequences

- `BarClosed` is emitted only when `open_time + timeframe <= session_end`. A 4h bar for US equities therefore closes
  at 13:30 ET and 16:00 ET (two bars), not at 04:00/08:00/12:00/16:00. This is the concrete L2 fix.
- A 1d bar is defined by the session: crypto 00:00–00:00 UTC; US equities 09:30–16:00 ET; FX 17:00–17:00 New York;
  CME/COMEX/NYMEX 17:00–16:00 CT; ICE 01:00–23:00 London. It is never "UTC midnight" for a non-crypto instrument.
- `P` (bars per year) in the Sharpe/Sortino annualization comes from the calendar, not from a constant. The reference's
  8,760 for every asset class is M10; a 1h US equity series is roughly 1,600–1,800 bars depending on the session
  definition, not 8,760.
- Session-anchored VWAP (L2) uses the same `session_id` and the same boundary. One definition, two consumers.
- The quality monitor must know the calendar: a weekend gap in `US_EQUITIES` is expected; a 10-minute gap at 11:00 ET
  on a Tuesday is not.

### 4.8 Discrepancies in the current code and registry

These are findings for P2-T08, not edits made here:

| Location | Current text | Official | Action |
| --- | --- | --- | --- |
| `SessionCalendar::IceFutures` doc comment | "Sunday-Friday 18:00-17:00 New York time" | 01:00–23:00 London; NY 20:00–18:00; Sunday open 23:00 London [C22] | Correct the comment and implement the London anchor |
| `SessionCalendar::TseEquities` doc comment | "09:00-15:00 Tokyo time" | 09:00–11:30 and 12:30–15:30 JST since 2024-11-05 [C26] | Correct the comment and the boundary |
| `instruments.toml` N225 `trading_hours` | "Mon-Fri 09:00-15:00 JST" | same as above | Display string copied verbatim from the reference; changing it is a parity decision (D-NNN), not a silent edit |
| `SessionCalendar` enum | 10 variants, no `CME_FUTURES` / `US_EQUITIES_EXTENDED` | this note §4.1 | Add variants in P2-T08 with tests |
| `SessionCalendar::CboeIndices` doc comment | "08:30-15:15 Chicago time" | correct for RTH; GTH is 02:15–08:15 CT [C18] | Keep RTH, add GTH if the instrument needs it |

The registry's `trading_hours` strings are a verbatim port of `lib/market/instruments.ts`; Phase 1 tests assert the
values for several instruments (BTC, EUR/USD, SPY). Changing any of them is a parity decision (D-NNN). The session
**boundaries** are not parity data; they may be corrected in `ap-data` without touching the registry. If the display
string is corrected, record it as a decision.

---

## 5. Provenance

### 5.1 Required fields

Every tick, trade, book snapshot/delta, bar, and quote carries these seven fields. They are not optional metadata;
a record without them is invalid and must not be stored.

| Field | Type | Semantics | Reference today |
| --- | --- | --- | --- |
| `source` | `SourceId` enum | The exact adapter and transport that produced the record: `HyperliquidRest`, `HyperliquidWs`, `KrakenRest`, `KrakenWsV2`, `YahooChart`, `Frankfurter`, `OpenErApi` … Not the brand name. | `provider` is brand-only |
| `venue_symbol` | `SmolStr` | The exact string sent to the venue (`BTC`, `XBTUSD`, `GC=F`, `^GSPC`). | `symbol` is internal; no venue symbol |
| `status` | `FeedStatus` | `LIVE`, `DELAYED`, `HISTORICAL`, `TESTNET`, `STALE`, `DISCONNECTED`, `UNAVAILABLE`. | Present, but derived ad hoc per adapter |
| `received_at` | `jiff::Timestamp` (UTC, µs) | Local clock at ingress. Set once; never overwritten downstream. | `receivedAt` |
| `venue_timestamp` | `Option<Timestamp>` | Exchange event time when the venue provides one. `None` is explicit and flagged; never silently replaced by `received_at`. | `timestamp` is sometimes `receivedAt` |
| `latency` | `Latency { ms: u32, basis: VenueTs \| RequestRtt }` | `received_at − venue_timestamp` when available; otherwise request RTT. Negative values are a clock-skew flag, not a latency. | `latencyMs`, local-clock only |
| `quality` | `QualityScore { value: u8, flags: QualityFlags }` | 0–100 plus named flags, computed from measurable inputs (§5.4). | `dataQualityScore`, hardcoded 99/97/88/82 |

Additional fields that are useful but do not replace the seven: `sequence` (venue sequence or local ingest counter),
`session_id` (the calendar id that was in force), `is_backfill` (Parquet replay vs live), `raw_hash` (the wire bytes
for disputed records).

### 5.2 Rust shape (P2-T01)

```rust
pub struct Provenance {
    pub source: SourceId,
    pub venue_symbol: SmolStr,
    pub status: FeedStatus,
    pub received_at: Timestamp,
    pub venue_timestamp: Option<Timestamp>,
    pub latency: Latency,
    pub quality: QualityScore,
    pub sequence: Option<u64>,
    pub session: SessionCalendar,
    pub is_backfill: bool,
}
```

`SourceId` is `#[non_exhaustive]` and serialises as `SCREAMING_SNAKE_CASE`, like the other wire enums. `Latency`
carries its basis so a consumer can tell "the venue stamped this 40 ms ago" from "our HTTP round trip took 40 ms".
`QualityScore` is a newtype with a constructor that clamps 0–100, so no caller can write 120 or a negative value.

### 5.3 Status derivation

| Status | Rule |
| --- | --- |
| `LIVE` | Transport connected; last message within the expected interval; venue timestamp fresh. |
| `DELAYED` | The source is contractually/officially delayed (Yahoo). Always `DELAYED`, even when the payload is seconds old. |
| `STALE` | Connected, but no message for > 3× the expected interval **and** the calendar says the market is open. |
| `DISCONNECTED` | Transport down, reconnect pending. |
| `UNAVAILABLE` | The request succeeded but the symbol has no data (empty book, unknown pair). Not a transport failure. |
| `HISTORICAL` | Served from Parquet/backfill, not a live feed. |
| `TESTNET` | Configured testnet endpoint. Must be set from config and asserted by a unit test (safety skill §1.2), never inferred. |

The status is per record, not per provider. A provider can be `LIVE` for BTC and `UNAVAILABLE` for a delisted coin.

### 5.4 Quality score

Start at 100 and subtract. The weights below are a starting point for P2-T10; the final table is recorded as a decision
and each penalty has a test. The rule that is not negotiable: **the score is computed, never a constant.**

| Condition | Penalty | Flag |
| --- | --- | --- |
| No venue timestamp | −5 | `NO_VENUE_TS` |
| Staleness > 2× expected interval | −30 | `STALE` |
| Sequence gap (per gap, capped) | −10, cap −30 | `SEQ_GAP` |
| Spread > 3× rolling 1h median | −20 | `WIDE_SPREAD` |
| Cross-venue divergence > 50 bps | −20 | `DIVERGENCE` |
| Clock skew: `abs(received_at − venue_timestamp)` > 2 s | −10 | `CLOCK_SKEW` |
| Bar built from < 90% of expected ticks | −15 | `THIN_BAR` |
| Backfill record | 0 (but `HISTORICAL`) | `BACKFILL` |

A score below 50 hides the instrument from default watchlists; a score below 20 blocks new paper entries through
`DATA_FRESHNESS`. The exact thresholds are risk policy, not data-layer policy; P2-T10 proposes, the lead records.

### 5.5 Audit mapping

| Audit finding | Requirement | Where it lands |
| --- | --- | --- |
| **L2** — 4h aggregation ignores sessions; VWAP has no anchor | session-aware bars; no bar spans a gap | `session_id` + boundary in the bar builder |
| **L3** — Kraken fuzzy pair match; Yahoo unofficial | explicit symbol map; no fuzzy match | `venue_symbol` |
| **M10** — annualization ignores calendars | `P` derived per calendar | `session_id` |
| **M11** — correlation series not time-aligned | align on venue time, not receive time | `venue_timestamp` |
| **M12** — calendar wrong in DST, dates approximate | official ingestion + freshness | calendar `source_hash`, `last_verified_at`, `status` |
| Feature #17 — "official calendar" claim | show freshness, never claim more than the source | calendar record + CLI/TUI |
| Strength #2 — honest degradation | `DISCONNECTED`/`UNAVAILABLE`, never invented values | `status`, `quality` |

### 5.6 Storage

- Parquet columns: `source`, `venue_symbol`, `status`, `received_at`, `venue_timestamp`, `latency_ms`,
  `latency_basis`, `quality`, `quality_flags`, `session_id`, `is_backfill`, then the payload.
- Partition by `source/venue_symbol/timeframe/yyyy-mm`; keep both timestamps. A backfill that revises a bar writes a
  new row with `is_backfill = true`; it never overwrites the live row.
- `received_at` is never rewritten by a migration or a resync. If the clock was wrong, the record is wrong and the
  quality flag says so; rewriting history is the audit M5 failure mode in a different costume.

---

## 6. Open issues and unverified items

1. **BLS blocks non-browser clients.** Verified: `curl` (Chrome UA, HTTP/1.1, compression, cookie jar) and Python
   `urllib` both get HTTP 403 on `bls.gov/` and on the ICS; a real browser gets HTTP 200 on the same ICS.
   No ToS-compliant automated path was verified. Options are in §[1.8](#18-ingesting-without-scraping-unstable-pages);
   the calendar must show `UNKNOWN` freshness rather than invent dates. **Needs a human decision before P2-T12.**
2. **No official ICS from the Fed, ECB, or BoE.** All three are HTML-only on the access date; the parsers are
   unavoidable. The Fed/ECB/BoE release RSS feeds are proxies for "published", not for "scheduled".
3. **BLS ICS does not cover 2027.** 313 events, last `DTSTART` 2026-12-30, while the HTML pages already list 2027.
   The forward-year path must use the HTML table (or an operator-supplied ICS).
4. **Xetra 2026 holidays are not on the current page.** The page's table starts at 2027 and links an archive. The
   2027 list in §4.5 is verified; 2026 needs the archive or a snapshot.
5. **CME bulk holiday download requires an account.** The public page supports per-date queries; downloading the
   full calendar prompts for login. Use the page per holiday, or record the values as overrides.
6. **ICE Sunday open is specified in London time.** The New York row (`20:00–18:00`) does not describe Sunday; the
   page says Sunday open `23:00` London. Confirm the first trade timestamp from the venue before treating the Sunday
   open as fixed.
7. **Yahoo is unofficial and has no symbol directory.** `JPY=X` canonicalises to `USDJPY=X`; a request can succeed
   while meaning something other than the caller assumed. Every Yahoo symbol needs a recorded response fixture and a
   `meta.symbol` assertion. Kept behind `unofficial-sources` (off by default) per the safety skill.
8. **Kraken pair metadata changes.** `AssetPairs` returned 1,437 pairs on 2026-12-05. Pin a snapshot, re-verify
   monthly, and fail loudly if a mapped pair's base/quote changes.
9. **ECB "CET" is a label, not an offset.** In summer the decision is 12:15Z, not 13:15Z. The parser must use
   `Europe/Berlin`.
10. **2028 is out of scope.** The Fed has already published a tentative 2028-01-25/26 meeting; the calendar rollover
    must load the next year in early November so January is never empty.
11. **P2-venues.md §9 already lists macro calendars as its open issue.** This note closes it for the calendar sources,
    but the BLS access question (item 1) remains open.

---

## 7. Sources

All accessed **2026-12-05**. Entries marked † were read as search-result abstracts rather than fetched in full:
[C7], [C8], [C11]–[C13], [C15], [C18], [C22]–[C24], [C26]–[C28], [C32], [C33], [C38]. Everything else was fetched in
full or probed live.

### Official macro calendars

- **[C1]** BLS, *Schedule of Releases for the Consumer Price Index* — <https://www.bls.gov/schedule/news_release/cpi.htm>
- **[C2]** BLS, *Schedule of Releases for the Employment Situation* — <https://www.bls.gov/schedule/news_release/empsit.htm>
- **[C3]** BLS, *Online calendar subscription* (ICS) — <https://www.bls.gov/schedule/news_release/bls.ics>
  (80,672 bytes, 313 events, 2025-01-03 → 2026-12-30, fetched through a browser)
- **[C4]** BEA, *Release Schedule* — <https://www.bea.gov/news/schedule>
- **[C5]** BEA, *Release Calendar Subscription* (ICS) —
  <https://www.bea.gov/news/schedule/ics/online-calendar-subscription.ics>
  (43,437 bytes, 169 events, 2025-01-07 → 2027-12-22, `Last-Modified` 2026-12-04 15:19:34 GMT)
- **[C6]** Federal Reserve, *FOMC meeting calendars, statements and minutes (2021-2027)* —
  <https://www.federalreserve.gov/monetarypolicy/fomccalendars.htm> (`Last Update` 2026-11-18)
- **[C7]** Federal Reserve, *FOMC announces its tentative meeting schedule for 2027*, 2025-09-05 —
  <https://www.federalreserve.gov/newsevents/pressreleases/monetary20250905a.htm>
  (statement 2 p.m. ET, news conference 2:30 p.m. ET)
- **[C8]** Federal Reserve, *FOMC statement*, 2026-10-28 — <https://www.federalreserve.gov/newsevents/pressreleases/monetary20261028a.htm>
  ("For release at 2:00 p.m. EDT")
- **[C9]** Federal Reserve, *Holidays Observed — K.8, 2026-2030* — <https://www.federalreserve.gov/aboutthefed/k8.htm>
- **[C10]** ECB, *Schedules for the meetings of the Governing Council and General Council* —
  <https://www.ecb.europa.eu/press/calendars/mgcgc/html/index.en.html>
- **[C11]** ECB, *Monetary policy decisions* — <https://www.ecb.europa.eu/press/govcdec/mopo/html/index.en.html>
  ("published … at 14:15 CET")
- **[C12]** ECB, *New times for ECB's monetary policy decisions and press conference*, 2022-06-27 —
  <https://www.ecb.europa.eu/press/pr/date/2022/html/ecb.pr220627~73acedf868.en.html>
- **[C13]** ECB, *Monetary policy statements* — <https://www.ecb.europa.eu/press/press_conference/monetary-policy-statement/html/index.en.html>
  ("press conference … at 14:45 CET")
- **[C14]** Bank of England, *Monetary Policy Committee dates for 2026 and 2027* —
  <https://www.bankofengland.co.uk/monetary-policy/upcoming-mpc-dates> (last updated 2026-09-21)
- **[C15]** Bank of England, *Monetary policy* — <https://www.bankofengland.co.uk/monetary-policy>
  ("publish the MPC's decision … at 12 noon")
- **[C38]** Federal Reserve, *Federal Reserve announces revised tentative schedule of FOMC meetings in 2027*,
  2026-11-12 — <https://www.federalreserve.gov/newsevents/pressreleases/monetary20261112a.htm>
  (October 26-27 is a strategy meeting with no policy decision)

### Official session and holiday sources

- **[C16]** NYSE, *Holidays & Trading Hours* — <https://www.nyse.com/trade/hours-calendars>
- **[C17]** Cboe, *Hours & Holidays* — <https://www.cboe.com/about/hours/>
- **[C18]** Cboe, *VIX Index Methodology* (PDF) — <https://cdn.cboe.com/resources/vix/VIX_Methodology.pdf>
  (02:15–08:15 CT GTH; 08:30–15:15 CT RTH)
- **[C19]** CME Group, *Holiday and Trading Hours* — <https://www.cmegroup.com/trading-hours>
- **[C20]** CME Group, *Gold Futures (GC) contract specs* — <https://www.cmegroup.com/markets/metals/precious/gold/specs>
- **[C21]** CME Group, *Crude Oil (CL) contract specs* — <https://www.cmegroup.com/markets/energy/crude-oil/light-sweet-crude.contractSpecs.html>
- **[C22]** ICE, *Brent Crude Futures* — <https://www.ice.com/products/219/Brent-Crude-Oil-Futures>
  (New York 20:00–18:00; London 01:00–23:00; Sunday open 23:00 London)
- **[C23]** LSE, *Business days* — <https://www.londonstockexchange.com/equities-trading/business-days>
- **[C24]** LSE, *Service & Technical Description* (PDF) —
  <https://docs.londonstockexchange.com/sites/default/files/documents/s-t-description-ofis.pdf>
  (opening auction 07:50–08:00; regular 08:00–16:30; closing auction 16:30–16:35; early close 12:30)
- **[C25]** Deutsche Börse, *Trading Calendar and Trading Hours* —
  <https://www.cashmarket.deutsche-boerse.com/cash-en/trading/trading-calendar-and-trading-hours>
- **[C26]** JPX, *Trading Rules of Domestic Stocks — Trading Hours* —
  <https://www.jpx.co.jp/english/equities/trading/domestic/01.html> (09:00–11:30, 12:30–15:30)
- **[C27]** JPX, *Market Holidays* — <https://www.jpx.co.jp/english/corporate/about-jpx/calendar/>
- **[C28]** JPX, *FAQ — Trading Hours / Exchange Holidays* — <https://www.jpx.co.jp/english/faq/others_general.html>

### Time-zone rules

- **[C29]** NIST, *Daylight Saving Time Rules* —
  <https://www.nist.gov/pml/time-and-frequency-division/popular-links/daylight-saving-time-dst>
- **[C30]** EUR-Lex, *Directive 2000/84/EC on summer-time arrangements* —
  <https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=CELEX:32000L0084> (Art. 2–3: last Sunday March/October, 01:00 GMT)
- **[C31]** GOV.UK, *When do the clocks change?* — <https://www.gov.uk/when-do-the-clocks-change>
- **[C32]** OANDA, *Hours of operation* — <https://www.oanda.com/bvi-en/cfds/hours-of-operation/>
  ("Sunday 5pm to Friday 5pm (New York)"; 17:05 open, 16:59 close)
- **[C33]** FOREX.com, *Market trading hours and holidays* — <https://www.forex.com/en-us/help-and-support/market-trading-hours/>

### Venue symbol sources

- **[C34]** Kraken, *AssetPairs* (live public endpoint) — <https://api.kraken.com/0/public/AssetPairs>
  (1,437 pairs; `XXBTZUSD` altname `XBTUSD`, `ZEURZUSD` altname `EURUSD`, `PAXGUSD`, `XDGUSD`)
- **[C35]** Kraken, *Get Ticker Information* — <https://docs.kraken.com/api-reference/market-data/get-ticker-information>
- **[C36]** Hyperliquid, *Info endpoint* — <https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint>
  (`coin` is the `meta` name; spot uses `@index`; UI remapping note)
- **[C37]** Live probes on 2026-12-05: Yahoo chart v8 (`JPY=X` → `USDJPY=X` 160.706; `^GSPC` 7297.07; `GC=F` 3783.3);
  Fed `press_all.xml` 200; ECB `rss/press.html` 200; BoE `rss/news` 200. Yahoo is unofficial.

### In-repo references

- [`lib/market/calendar.ts`](../../../lib/market/calendar.ts) — the rule-based calendar being replaced (M12)
- [`lib/market/instruments.ts`](../../../lib/market/instruments.ts) — the 33-instrument registry and provider symbols
- [`lib/market/providers.ts`](../../../lib/market/providers.ts) — `matchKrakenPairKey` (L3) and the hardcoded quality scores
- [`crates/ap-core/instruments.toml`](../../../crates/ap-core/instruments.toml) — session calendar ids
- [`crates/ap-core/src/instruments.rs`](../../../crates/ap-core/src/instruments.rs) — `SessionCalendar` enum and its doc comments
- [`docs/audit/AUDIT_REPORT.md`](../../audit/AUDIT_REPORT.md) — findings L2, L3, M10, M11, M12; feature #17
- [`docs/rust-tui/TARGET_ARCHITECTURE.md`](../TARGET_ARCHITECTURE.md) §6.1, §6.3 — session calendars and symbol mapping
- [`docs/rust-tui/research/P2-venues.md`](P2-venues.md) §9 — the open issue this note closes (except BLS access)
