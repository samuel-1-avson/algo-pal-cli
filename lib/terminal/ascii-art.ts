import type {
  IndicatorSnapshot,
  MarketQuote,
  OrderBookSnapshot,
  PortfolioState,
  Timeframe,
} from '@/lib/types';

/**
 * Pure deterministic ASCII / TUI rendering helpers for QUANT//OS.
 * Uses pure Latin-grid monospace characters for framed boxes & tables so every
 * vertical border aligns to the exact pixel in JetBrains Mono across all OSes.
 * Every visual reflects genuine live market, indicator, order-book, and portfolio data.
 */

export function renderQuantOsBanner(strictAscii = false): string {
  const lines = strictAscii
    ? [
        '+--------------------------------------------------------------+',
        '|   ___  _   _   _   _  _ _____  //  ___  ___                  |',
        '|  / _ \\| | | | /_\\ | \\| |_   _|//  / _ \\/ __|  QUANT TERMINAL |',
        '| | (_) | |_| |/ _ \\| .` | | | //  | (_) \\__ \\  CAUSAL ENGINE  |',
        '|  \\__\\_\\\\___//_/ \\_\\_|\\_| |_|//    \\___/|___/  PAPER OMS WAL  |',
        '+--------------------------------------------------------------+',
      ]
    : [
        '+==============================================================+',
        '|   ___  _   _   _   _  _ _____  //  ___  ___                  |',
        '|  / _ \\| | | | /_\\ | \\| |_   _|//  / _ \\/ __|  QUANT TERMINAL |',
        '| | (_) | |_| |/ _ \\| .` | | | //  | (_) \\__ \\  CAUSAL ENGINE  |',
        '|  \\__\\_\\\\___//_/ \\_\\_|\\_| |_|//    \\___/|___/  PAPER OMS WAL  |',
        '+==============================================================+',
      ];
  return lines.join('\n');
}

export function renderCompactAsciiLogo(strictAscii = false): string {
  if (strictAscii) {
    return [
      '  ___  _   _   _   _  _ _____ //  ___  ___ ',
      ' / _ \\| | | | /_\\ | \\| |_   _/// / _ \\/ __|',
      ' \\__\\_\\\\___//_/ \\_\\_|\\_| |_| //  \\___/|___/',
    ].join('\n');
  }
  return [
    ' ▄▀▀▄ █  █ ▄▀▀▄ █▄ █ ▀█▀ ╱╱ ▄▀▀▄ ▄▀▀▀',
    ' █  █ █  █ █▀▀█ █ ▀█  █ ╱╱  █  █ ▀▀▀▄',
    '  ▀▄█  ▀▀  █  █ █  █  █╱╱    ▀▀  ▀▀▀ ',
  ].join('\n');
}

export function renderAsciiProgressBar(
  value: number,
  min: number,
  max: number,
  width = 16,
  strictAscii = false
): string {
  const safeWidth = Math.max(4, Math.min(40, Math.round(width)));
  const span = max - min;
  const ratio = span === 0 ? 0.5 : Math.max(0, Math.min(1, (value - min) / span));
  const filled = Math.round(ratio * safeWidth);
  const empty = safeWidth - filled;
  const fillChar = strictAscii ? '#' : '=';
  const emptyChar = '.';
  return `[${fillChar.repeat(filled)}${emptyChar.repeat(empty)}]`;
}

export function renderAsciiSparkline(values: number[], strictAscii = false): string {
  if (values.length === 0) return '';
  const blocks = strictAscii
    ? ['.', '_', '-', '=', '+', '*', '#']
    : ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min;
  if (span === 0) {
    return blocks[Math.floor(blocks.length / 2)].repeat(values.length);
  }
  return values
    .map((v) => {
      const idx = Math.max(0, Math.min(blocks.length - 1, Math.round(((v - min) / span) * (blocks.length - 1))));
      return blocks[idx];
    })
    .join('');
}

/**
 * Converts OrderBook imbalanceRatio (-1..+1) into normalized bid share (0..1).
 */
export function normalizeImbalanceToBidShare(imbalanceRatio: number | null | undefined): number {
  if (imbalanceRatio === null || imbalanceRatio === undefined || !Number.isFinite(imbalanceRatio)) {
    return 0.5;
  }
  return Math.max(0, Math.min(1, (imbalanceRatio + 1) / 2));
}

export interface AsciiTelemetryInput {
  symbol: string;
  timeframe: Timeframe;
  quote: MarketQuote | null;
  indicators: IndicatorSnapshot | null;
  orderBook: OrderBookSnapshot | null;
  portfolio: PortfolioState | null;
  strictAscii?: boolean;
}

function padRight(str: string, len: number): string {
  if (str.length >= len) return str.slice(0, len);
  return str + ' '.repeat(len - str.length);
}

function fmtPrice(p: number | null | undefined): string {
  if (p === null || p === undefined || !Number.isFinite(p)) return '--';
  if (Math.abs(p) >= 1000) return p.toLocaleString('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 2 });
  if (Math.abs(p) >= 1) return p.toFixed(4);
  return p.toFixed(5);
}

/**
 * Generates a pixel-aligned ASCII Terminal Telemetry Snapshot Box
 * for the active symbol, technical oscillators, order book imbalance, and paper account.
 */
export function renderAsciiTelemetryCard(input: AsciiTelemetryInput): string {
  const ascii = Boolean(input.strictAscii);
  const innerWidth = 62;
  const line = (content: string) => `| ${padRight(content, innerWidth - 2)} |`;
  const topBot = `+${'-'.repeat(innerWidth)}+`;
  const sep = `+${'-'.repeat(innerWidth)}+`;

  const q = input.quote;
  const ind = input.indicators;
  const ob = input.orderBook;
  const pf = input.portfolio;

  const chg = q?.changePct24h;
  const chgStr =
    chg === null || chg === undefined
      ? '--'
      : `${chg >= 0 ? '+' : ''}${chg.toFixed(2)}%`;

  const headerTitle = `LIVE TELEMETRY // ${input.symbol} (${input.timeframe}) [${q?.provider ?? 'SYNCING'}]`;
  const priceLine = `PRICE: ${fmtPrice(q?.price).padEnd(11)} 24H: ${chgStr.padEnd(9)} STATUS: ${q?.status ?? 'WAIT'}`;

  const rsiVal = ind?.latest.rsi14 ?? null;
  const rsiBar = renderAsciiProgressBar(rsiVal ?? 50, 0, 100, 14, ascii);
  const rsiLine = `RSI(14)  ${rsiBar} ${rsiVal !== null ? rsiVal.toFixed(1).padStart(5) : '   --'}  REGIME: ${ind?.regime.classification ?? 'PENDING'}`;

  const stochVal = ind?.latest.stochK ?? null;
  const stochBar = renderAsciiProgressBar(stochVal ?? 50, 0, 100, 14, ascii);
  const adxStr = ind?.latest.adx14 !== null && ind?.latest.adx14 !== undefined ? ind.latest.adx14.toFixed(1) : '--';
  const stDir = ind?.latest.supertrendDir ?? '--';
  const stochLine = `STOCH %K ${stochBar} ${stochVal !== null ? stochVal.toFixed(0).padStart(5) : '   --'}  ADX: ${adxStr.padEnd(5)} ST: ${stDir}`;

  const bidShare = normalizeImbalanceToBidShare(ob?.imbalanceRatio);
  const imbBar = renderAsciiProgressBar(bidShare, 0, 1, 14, ascii);
  const bidPct = Math.round(bidShare * 100);
  const spreadStr = ob?.spreadBps !== null && ob?.spreadBps !== undefined ? `${ob.spreadBps.toFixed(2)}bps` : '--';
  const obLine = `L2 BOOK  ${imbBar} ${String(bidPct).padStart(3)}%B  SPREAD: ${spreadStr}`;

  const eqStr = pf ? `$${pf.equityUsd.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}` : '$100,000.00';
  const ddStr = pf ? `-${pf.drawdownPct.toFixed(2)}%` : '0.00%';
  const posCount = pf?.positions.length ?? 0;
  const pfLine = `EQUITY: ${eqStr}   DD: ${ddStr}   POSITIONS: ${posCount} (PAPER)`;

  return [
    topBot,
    line(headerTitle),
    sep,
    line(priceLine),
    line(rsiLine),
    line(stochLine),
    line(obLine),
    sep,
    line(pfLine),
    topBot,
  ].join('\n');
}

/**
 * Generates a pixel-aligned ASCII market pulse table across top tracked live quotes.
 */
export function renderAsciiMarketSummaryTable(quotes: MarketQuote[], strictAscii = false, limit = 8): string {
  const header = `${padRight('SYMBOL', 10)} ${padRight('LAST', 11)} ${padRight('24H%', 9)} ${padRight('PULSE', 12)} SRC`;
  const rule = '-'.repeat(header.length + 2);
  const rows = quotes.slice(0, limit).map((q) => {
    const chg = q.changePct24h;
    const chgTxt =
      chg === null
        ? '   --    '
        : `${chg >= 0 ? '+' : '-'}${Math.abs(chg).toFixed(2).padStart(5)}%`;
    const bar = renderAsciiProgressBar(chg ?? 0, -5, 5, 8, strictAscii);
    return `${padRight(q.symbol, 10)} ${padRight(fmtPrice(q.price), 11)} ${padRight(chgTxt, 9)} ${padRight(bar, 12)} ${q.provider.slice(0, 3)}`;
  });
  return [header, rule, ...rows].join('\n');
}

/**
 * Extracts the first fenced YAML block (```yaml ... ```) from an AI markdown response,
 * enabling one-click loading into the YAML Strategy Editor.
 */
export function extractYamlBlockFromMarkdown(markdown: string): string | null {
  const match = markdown.match(/```(?:yaml|yml)\s*\n([\s\S]*?)```/i);
  if (!match?.[1]) return null;
  const cleaned = match[1].trim();
  if (!cleaned || !cleaned.includes('entry:') || !cleaned.includes('conditions:')) {
    return null;
  }
  return cleaned;
}

/**
 * Parses an optional trailing `FOLLOW_UP_QUESTIONS:` section from an AI response
 * so the chat UI can render clickable interactive follow-up buttons cleanly.
 */
export function parseAiFollowUps(rawText: string): {
  body: string;
  followUps: string[];
} {
  const markerRegex = /\n+(?:###?\s*)?FOLLOW[_ -]?UP[_ -]?QUESTIONS:?\s*\n([\s\S]*)$/i;
  const match = rawText.match(markerRegex);
  if (!match) {
    return { body: rawText.trim(), followUps: [] };
  }
  const body = rawText.slice(0, match.index).trim();
  const lines = match[1]
    .split('\n')
    .map((l) => l.replace(/^\s*(?:[-*•]|\d+[.)])\s*/, '').replace(/^["']|["']$/g, '').trim())
    .filter((l) => l.length >= 8 && l.length <= 140)
    .slice(0, 3);
  return { body, followUps: lines };
}
