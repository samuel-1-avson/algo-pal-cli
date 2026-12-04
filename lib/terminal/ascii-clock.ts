export type MarketVenueId = 'NYSE' | 'LSE' | 'TSE';

export interface MarketVenueConfig {
  id: MarketVenueId;
  shortCode: string;
  label: string;
  timeZone: string;
  openMin: number;
  closeMin: number;
  preOpenMin?: number;
  afterCloseMin?: number;
}

export const MARKET_VENUES: Record<MarketVenueId, MarketVenueConfig> = {
  NYSE: {
    id: 'NYSE',
    shortCode: 'NY',
    label: 'NYSE · New York',
    timeZone: 'America/New_York',
    preOpenMin: 4 * 60,
    openMin: 9 * 60 + 30,
    closeMin: 16 * 60,
    afterCloseMin: 20 * 60,
  },
  LSE: {
    id: 'LSE',
    shortCode: 'LDN',
    label: 'LSE · London',
    timeZone: 'Europe/London',
    openMin: 8 * 60,
    closeMin: 16 * 60 + 30,
  },
  TSE: {
    id: 'TSE',
    shortCode: 'TYO',
    label: 'TSE · Tokyo',
    timeZone: 'Asia/Tokyo',
    openMin: 9 * 60,
    closeMin: 15 * 60,
  },
};

export type MarketSessionStatus = 'OPEN' | 'PRE_MARKET' | 'AFTER_HOURS' | 'CLOSED';

export interface ClockTimeParts {
  hh: string;
  mm: string;
  ss: string;
  hhmm: string;
  hhmmss: string;
  dateLabel: string;
  weekday: string;
  totalMinutes: number;
  isWeekend: boolean;
}

export interface MarketSessionInfo {
  status: MarketSessionStatus;
  shortLabel: string;
  detail: string;
}

/**
 * 3-row high-legibility compact block-digit font for top status bar readouts.
 * Every digit is strictly 3 characters wide; colon is 1 character wide.
 */
const COMPACT_UNICODE_FONT: Record<string, readonly [string, string, string]> = {
  '0': ['█▀█', '█ █', '█▄█'],
  '1': ['▄█ ', ' █ ', '▄█▄'],
  '2': ['▀▀█', '█▀▀', '█▄▄'],
  '3': ['▀▀█', ' ▀█', '▄▄█'],
  '4': ['█ █', '▀▀█', '  █'],
  '5': ['█▀▀', '▀▀█', '▄▄█'],
  '6': ['█▀▀', '█▀█', '█▄█'],
  '7': ['▀▀█', '  █', '  █'],
  '8': ['█▀█', '█▀█', '█▄█'],
  '9': ['█▀█', '▀▀█', '▄▄█'],
  ':': ['▄', ' ', '▀'],
  '-': ['   ', '▀▀▀', '   '],
  ' ': [' ', ' ', ' '],
};

const COMPACT_ASCII_FONT: Record<string, readonly [string, string, string]> = {
  '0': ['###', '# #', '###'],
  '1': [' # ', ' # ', '###'],
  '2': ['###', ' ##', '###'],
  '3': ['###', ' ##', '###'],
  '4': ['# #', '###', '  #'],
  '5': ['###', '## ', '###'],
  '6': ['#  ', '###', '###'],
  '7': ['###', '  #', '  #'],
  '8': ['###', '###', '###'],
  '9': ['###', '###', '  #'],
  ':': ['.', ' ', '.'],
  '-': ['   ', '---', '   '],
  ' ': [' ', ' ', ' '],
};

/**
 * 5-row large ASCII-art solid block-digit font (5 cols per digit, 1 col for ':').
 * Uses exclusively full block '█' (or '#' in strict ASCII) and space ' ' for
 * guaranteed pixel-perfect alignment in JetBrains Mono across all platforms.
 */
const LARGE_BLOCK_FONT: Record<string, readonly [string, string, string, string, string]> = {
  '0': ['█████', '█   █', '█   █', '█   █', '█████'],
  '1': ['  ██ ', ' ███ ', '  ██ ', '  ██ ', '█████'],
  '2': ['█████', '    █', '█████', '█    ', '█████'],
  '3': ['█████', '    █', '█████', '    █', '█████'],
  '4': ['█   █', '█   █', '█████', '    █', '    █'],
  '5': ['█████', '█    ', '█████', '    █', '█████'],
  '6': ['█████', '█    ', '█████', '█   █', '█████'],
  '7': ['█████', '    █', '   █ ', '  █  ', '  █  '],
  '8': ['█████', '█   █', '█████', '█   █', '█████'],
  '9': ['█████', '█   █', '█████', '    █', '█████'],
  ':': [' ', '█', ' ', '█', ' '],
  '-': ['     ', '     ', '█████', '     ', '     '],
  ' ': ['  ', '  ', '  ', '  ', '  '],
};

/**
 * Renders a 3-row compact ASCII-art block string (e.g., "14:28") with exact uniform row widths.
 */
export function renderCompactBlockTime(text: string, strictAscii = false): string {
  const font = strictAscii ? COMPACT_ASCII_FONT : COMPACT_UNICODE_FONT;
  const rows: [string[], string[], string[]] = [[], [], []];
  for (const ch of text) {
    const glyph = font[ch] ?? font['-'];
    rows[0].push(glyph[0]);
    rows[1].push(glyph[1]);
    rows[2].push(glyph[2]);
  }
  return rows.map((r) => r.join(' ')).join('\n');
}

/**
 * Renders a large 5-row ASCII-art block-digit string (e.g., "14:28:09")
 * using full-block characters ('█' or '#' in strict ASCII) with exact uniform row widths.
 */
export function renderLargeBlockTime(
  text: string,
  strictAscii = false,
  showColon = true
): string {
  const rows: string[][] = [[], [], [], [], []];
  for (const ch of text) {
    let glyph = LARGE_BLOCK_FONT[ch] ?? LARGE_BLOCK_FONT['-'];
    if (ch === ':' && !showColon) {
      glyph = [' ', ' ', ' ', ' ', ' '];
    }
    for (let i = 0; i < 5; i++) {
      const cell = strictAscii ? glyph[i].replace(/█/g, '#') : glyph[i];
      rows[i].push(cell);
    }
  }
  return rows.map((r) => r.join(' ')).join('\n');
}

/**
 * Extracts DST-accurate 24h clock parts for any IANA timezone (e.g. 'UTC', 'America/New_York').
 */
export function getClockTimeParts(date: Date, timeZone: string): ClockTimeParts {
  const dtf = new Intl.DateTimeFormat('en-US', {
    timeZone,
    weekday: 'short',
    year: 'numeric',
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hourCycle: 'h23',
  });
  const parts = dtf.formatToParts(date);
  const pick = (type: Intl.DateTimeFormatPartTypes) =>
    parts.find((p) => p.type === type)?.value ?? '00';

  const rawHour = pick('hour');
  const hh = rawHour === '24' ? '00' : rawHour.padStart(2, '0');
  const mm = pick('minute').padStart(2, '0');
  const ss = pick('second').padStart(2, '0');
  const weekday = pick('weekday');
  const month = pick('month');
  const day = pick('day');
  const year = pick('year');

  const totalMinutes = Number(hh) * 60 + Number(mm);
  const isWeekend = weekday === 'Sat' || weekday === 'Sun';

  return {
    hh,
    mm,
    ss,
    hhmm: `${hh}:${mm}`,
    hhmmss: `${hh}:${mm}:${ss}`,
    dateLabel: `${weekday}, ${month} ${day} ${year}`,
    weekday,
    totalMinutes,
    isWeekend,
  };
}

function formatMinutesRange(openMin: number, closeMin: number): string {
  const fmt = (m: number) =>
    `${String(Math.floor(m / 60)).padStart(2, '0')}:${String(m % 60).padStart(2, '0')}`;
  return `${fmt(openMin)}–${fmt(closeMin)}`;
}

/**
 * Evaluates live market session status (OPEN / PRE_MARKET / AFTER_HOURS / CLOSED)
 * for a major exchange venue in its local timezone.
 */
export function evaluateMarketSession(
  venueId: MarketVenueId,
  date: Date
): MarketSessionInfo {
  const venue = MARKET_VENUES[venueId];
  const local = getClockTimeParts(date, venue.timeZone);
  const hoursStr = formatMinutesRange(venue.openMin, venue.closeMin);

  if (local.isWeekend) {
    return {
      status: 'CLOSED',
      shortLabel: 'CLOSED',
      detail: `Weekend · Regular ${hoursStr} local`,
    };
  }

  if (local.totalMinutes >= venue.openMin && local.totalMinutes < venue.closeMin) {
    const minsLeft = venue.closeMin - local.totalMinutes;
    const h = Math.floor(minsLeft / 60);
    const m = minsLeft % 60;
    return {
      status: 'OPEN',
      shortLabel: 'OPEN',
      detail: `Closes in ${h}h ${String(m).padStart(2, '0')}m`,
    };
  }

  if (
    venue.preOpenMin !== undefined &&
    local.totalMinutes >= venue.preOpenMin &&
    local.totalMinutes < venue.openMin
  ) {
    const minsToOpen = venue.openMin - local.totalMinutes;
    const h = Math.floor(minsToOpen / 60);
    const m = minsToOpen % 60;
    return {
      status: 'PRE_MARKET',
      shortLabel: 'PRE',
      detail: `Opens in ${h}h ${String(m).padStart(2, '0')}m`,
    };
  }

  if (
    venue.afterCloseMin !== undefined &&
    local.totalMinutes >= venue.closeMin &&
    local.totalMinutes < venue.afterCloseMin
  ) {
    return {
      status: 'AFTER_HOURS',
      shortLabel: 'AFTER',
      detail: `Extended session · Regular ${hoursStr}`,
    };
  }

  return {
    status: 'CLOSED',
    shortLabel: 'CLOSED',
    detail: `Regular session ${hoursStr} local`,
  };
}

function padRight(str: string, len: number): string {
  if (str.length >= len) return str.slice(0, len);
  return str + ' '.repeat(len - str.length);
}

/**
 * Generates a pixel-aligned plain-text ASCII dual-clock snapshot for clipboard copy.
 */
export function formatAsciiClockSnapshot(
  date: Date,
  venueId: MarketVenueId,
  strictAscii = false
): string {
  const venue = MARKET_VENUES[venueId];
  const utc = getClockTimeParts(date, 'UTC');
  const mkt = getClockTimeParts(date, venue.timeZone);
  const session = evaluateMarketSession(venueId, date);

  const utcBlock = renderLargeBlockTime(utc.hhmmss, strictAscii, true).split('\n');
  const mktBlock = renderLargeBlockTime(mkt.hhmmss, strictAscii, true).split('\n');

  const innerWidth = Math.max(46, utcBlock[0].length + 2);
  const border = `+${'-'.repeat(innerWidth + 2)}+`;
  const row = (s: string) => `| ${padRight(s, innerWidth)} |`;

  const venueHeader = strictAscii ? venue.label.replace(/·/g, '-') : venue.label;

  return [
    border,
    row(`UTC SYSTEM CLOCK // ${utc.dateLabel}`),
    border,
    ...utcBlock.map((line) => row(line)),
    border,
    row(`${venueHeader} [${session.shortLabel}] // ${mkt.dateLabel}`),
    border,
    ...mktBlock.map((line) => row(line)),
    border,
  ].join('\n');
}
