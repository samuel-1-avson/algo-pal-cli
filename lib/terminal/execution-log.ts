import type { PaperOrder, PaperPosition, TradingBot } from '../types';
import type { BotCausalMetrics } from './strategy-manager';

export type ExecutionEventKind = 'ENTRY' | 'EXIT' | 'PNL';
export type ExecutionEventFilter = 'ALL' | ExecutionEventKind;
export type ExecutionEventSource = 'LIVE' | 'CAUSAL';

export interface ExecutionLogEvent {
  id: string;
  timestamp: number;
  botId: string;
  botName: string;
  botActive: boolean;
  symbol: string;
  kind: ExecutionEventKind;
  side: 'LONG' | 'SHORT' | 'FLAT';
  qty: number;
  price: number;
  pnlUsd: number | null;
  returnPct: number | null;
  feeUsd: number;
  source: ExecutionEventSource;
  detail: string;
}

export interface ExecutionLogSummary {
  totalEvents: number;
  entryCount: number;
  exitCount: number;
  pnlCount: number;
  liveEvents: number;
  causalEvents: number;
  netPnlUsd: number;
  winEvents: number;
  lossEvents: number;
  activeBotsTracked: number;
}

export interface ExecutionLogColumn {
  key: 'time' | 'bot' | 'market' | 'event' | 'qty' | 'price' | 'pnl' | 'src' | 'detail';
  header: string;
  width: number;
  align: 'left' | 'right';
}

export const EXECUTION_LOG_COLUMNS: ExecutionLogColumn[] = [
  { key: 'time', header: 'TIME UTC', width: 8, align: 'left' },
  { key: 'bot', header: 'ACTIVE BOT', width: 20, align: 'left' },
  { key: 'market', header: 'MARKET', width: 8, align: 'left' },
  { key: 'event', header: 'EVENT', width: 6, align: 'left' },
  { key: 'qty', header: 'QTY', width: 8, align: 'right' },
  { key: 'price', header: 'PRICE', width: 10, align: 'right' },
  { key: 'pnl', header: 'PNL / DELTA', width: 18, align: 'right' },
  { key: 'src', header: 'SRC', width: 3, align: 'left' },
  { key: 'detail', header: 'EXECUTION DETAIL', width: 20, align: 'left' },
];

export interface BuildExecutionLogInput {
  bots: TradingBot[];
  orders: PaperOrder[];
  positions: PaperPosition[];
  metricsByBotId: Record<string, BotCausalMetrics | undefined>;
  activeBotsOnly?: boolean;
  maxEvents?: number;
}

export interface ExecutionLogAsciiOptions {
  strictAscii?: boolean;
  activeBotsOnly?: boolean;
}

function fitText(text: string, width: number, align: 'left' | 'right' = 'left'): string {
  const clean = text.replace(/\s+/g, ' ').trim();
  const clipped =
    clean.length > width
      ? width >= 4
        ? `${clean.slice(0, width - 1)}~`
        : clean.slice(0, width)
      : clean;
  return align === 'right' ? clipped.padStart(width, ' ') : clipped.padEnd(width, ' ');
}

export function formatUtcTime(ts: number): string {
  if (!Number.isFinite(ts) || ts <= 0) return '--:--:--';
  const iso = new Date(ts).toISOString();
  return iso.slice(11, 19);
}

export function formatExecutionQty(qty: number): string {
  if (!Number.isFinite(qty)) return '0';
  const abs = Math.abs(qty);
  if (abs === 0) return '0';
  if (abs >= 1000) return abs.toFixed(1);
  if (abs >= 10) return abs.toFixed(2);
  if (abs >= 1) return abs.toFixed(3);
  return abs.toFixed(4);
}

export function formatExecutionPrice(price: number): string {
  if (!Number.isFinite(price) || price <= 0) return '--';
  if (price >= 1000) return price.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  if (price >= 1) return price.toFixed(2);
  return price.toFixed(4);
}

export function formatExecutionPnl(pnlUsd: number | null, returnPct: number | null): string {
  if (pnlUsd === null || !Number.isFinite(pnlUsd)) return '---';
  const sign = pnlUsd >= 0 ? '+' : '-';
  const usdStr = `${sign}$${Math.abs(pnlUsd).toFixed(2)}`;
  if (returnPct !== null && Number.isFinite(returnPct)) {
    const pctSign = returnPct >= 0 ? '+' : '-';
    return `${usdStr} (${pctSign}${Math.abs(returnPct).toFixed(1)}%)`;
  }
  return usdStr;
}

export function formatEventKindTag(kind: ExecutionEventKind): string {
  if (kind === 'ENTRY') return '+ENTRY';
  if (kind === 'EXIT') return '<EXIT';
  return '$PNL';
}

/**
 * Builds a chronologically sorted (newest first) real-time Execution Log stream
 * tracking individual trade ENTRY, EXIT, and PNL events for each bot.
 *
 * Provenance:
 *  - [L] Live Paper OMS orders (BUY=ENTRY, SELL=EXIT+PNL) and live open positions (MTM PNL)
 *  - [C] Verified causal trailing-bar trades evaluated on live market candles
 */
export function buildExecutionLogEvents({
  bots,
  orders,
  positions,
  metricsByBotId,
  activeBotsOnly = true,
  maxEvents = 80,
}: BuildExecutionLogInput): ExecutionLogEvent[] {
  const botMap = new Map<string, TradingBot>(bots.map((b) => [b.id, b]));
  const eligibleBots = activeBotsOnly
    ? bots.filter((b) => b.status === 'PAPER_TRADING')
    : bots;
  const eligibleBotIds = new Set(eligibleBots.map((b) => b.id));

  const events: ExecutionLogEvent[] = [];

  // 1. Live Paper OMS filled orders attributed to bots
  for (const order of orders) {
    if (order.status !== 'FILLED') continue;
    if (!order.botId || !eligibleBotIds.has(order.botId)) continue;
    const bot = botMap.get(order.botId);
    if (!bot) continue;

    const fillPx = order.fillPrice ?? order.requestedPrice;
    const fillQty = order.filledQty > 0 ? order.filledQty : order.qty;
    const ts = order.updatedAt || order.createdAt;
    const isActive = bot.status === 'PAPER_TRADING';

    if (order.side === 'BUY') {
      const bracketNote =
        order.stopLossPrice && order.takeProfitPrice
          ? `BRACKET SL/TP`
          : `${order.orderType} LONG FILL`;
      events.push({
        id: `LIVE-ENT-${order.id}`,
        timestamp: ts,
        botId: bot.id,
        botName: bot.name,
        botActive: isActive,
        symbol: order.symbol,
        kind: 'ENTRY',
        side: 'LONG',
        qty: fillQty,
        price: fillPx,
        pnlUsd: null,
        returnPct: null,
        feeUsd: order.feeUsd,
        source: 'LIVE',
        detail: `${bracketNote} (${order.id.slice(-4)})`,
      });
    } else {
      const realized =
        typeof order.realizedPnlUsd === 'number' && Number.isFinite(order.realizedPnlUsd)
          ? order.realizedPnlUsd
          : null;
      const exitReason = order.exitReason ? order.exitReason.replace(/_/g, ' ') : 'BOT EXIT';

      events.push({
        id: `LIVE-EXT-${order.id}`,
        timestamp: ts,
        botId: bot.id,
        botName: bot.name,
        botActive: isActive,
        symbol: order.symbol,
        kind: 'EXIT',
        side: 'LONG',
        qty: fillQty,
        price: fillPx,
        pnlUsd: realized,
        returnPct: null,
        feeUsd: order.feeUsd,
        source: 'LIVE',
        detail: `${exitReason} (${order.id.slice(-4)})`,
      });

      if (realized !== null) {
        events.push({
          id: `LIVE-PNL-${order.id}`,
          timestamp: ts + 1,
          botId: bot.id,
          botName: bot.name,
          botActive: isActive,
          symbol: order.symbol,
          kind: 'PNL',
          side: 'FLAT',
          qty: fillQty,
          price: fillPx,
          pnlUsd: realized,
          returnPct: null,
          feeUsd: order.feeUsd,
          source: 'LIVE',
          detail: realized >= 0 ? 'REALIZED WIN BOOKED' : 'REALIZED LOSS BOOKED',
        });
      }
    }
  }

  // 2. Live Mark-to-Market PnL updates for open positions held by eligible bots
  for (const pos of positions) {
    if (pos.qty <= 0) continue;
    let ownerBot: TradingBot | undefined = pos.botId ? botMap.get(pos.botId) : undefined;
    if (!ownerBot) {
      ownerBot = eligibleBots.find((b) => b.symbol === pos.symbol && b.tradesExecuted > 0);
    }
    if (!ownerBot || !eligibleBotIds.has(ownerBot.id)) continue;

    events.push({
      id: `LIVE-MTM-${ownerBot.id}-${pos.symbol}`,
      timestamp: pos.updatedAt || Date.now(),
      botId: ownerBot.id,
      botName: ownerBot.name,
      botActive: ownerBot.status === 'PAPER_TRADING',
      symbol: pos.symbol,
      kind: 'PNL',
      side: 'LONG',
      qty: pos.qty,
      price: pos.markPrice,
      pnlUsd: pos.unrealizedPnlUsd,
      returnPct: pos.unrealizedPnlPct,
      feeUsd: pos.feesPaidUsd,
      source: 'LIVE',
      detail: `MTM OPEN @ ${formatExecutionPrice(pos.avgEntryPrice)}`,
    });
  }

  // 3. Verified Causal Trailing-Bar Trades from live market candles for each eligible bot
  for (const bot of eligibleBots) {
    const metrics = metricsByBotId[bot.id];
    const trades = metrics?.recentTrades ?? [];
    const isActive = bot.status === 'PAPER_TRADING';

    for (const tr of trades) {
      events.push({
        id: `CAUSAL-ENT-${bot.id}-${tr.id}`,
        timestamp: tr.entryTime,
        botId: bot.id,
        botName: bot.name,
        botActive: isActive,
        symbol: bot.symbol,
        kind: 'ENTRY',
        side: 'LONG',
        qty: tr.qty,
        price: tr.entryPrice,
        pnlUsd: null,
        returnPct: null,
        feeUsd: tr.fees / 2,
        source: 'CAUSAL',
        detail: `${bot.timeframe} SIGNAL ENTRY`,
      });

      const exitTag =
        tr.exitReason === 'STOP_LOSS'
          ? 'ATR STOP-LOSS EXIT'
          : tr.exitReason === 'END_OF_DATA'
          ? 'WINDOW CLOSE MARK'
          : 'SIGNAL EXIT FILL';

      events.push({
        id: `CAUSAL-EXT-${bot.id}-${tr.id}`,
        timestamp: tr.exitTime,
        botId: bot.id,
        botName: bot.name,
        botActive: isActive,
        symbol: bot.symbol,
        kind: 'EXIT',
        side: 'LONG',
        qty: tr.qty,
        price: tr.exitPrice,
        pnlUsd: tr.netPnl,
        returnPct: tr.returnPct,
        feeUsd: tr.fees / 2,
        source: 'CAUSAL',
        detail: exitTag,
      });

      events.push({
        id: `CAUSAL-PNL-${bot.id}-${tr.id}`,
        timestamp: tr.exitTime + 1,
        botId: bot.id,
        botName: bot.name,
        botActive: isActive,
        symbol: bot.symbol,
        kind: 'PNL',
        side: 'FLAT',
        qty: tr.qty,
        price: tr.exitPrice,
        pnlUsd: tr.netPnl,
        returnPct: tr.returnPct,
        feeUsd: tr.fees,
        source: 'CAUSAL',
        detail: tr.netPnl >= 0 ? 'TRADE GAIN BOOKED' : 'TRADE LOSS BOOKED',
      });
    }
  }

  // Sort strictly: LIVE events prioritize over older causal history when timestamps tie,
  // and overall descending by timestamp (newest at top)
  const kindOrder: Record<ExecutionEventKind, number> = { PNL: 0, EXIT: 1, ENTRY: 2 };
  events.sort((a, b) => {
    if (b.timestamp !== a.timestamp) return b.timestamp - a.timestamp;
    if (a.source !== b.source) return a.source === 'LIVE' ? -1 : 1;
    return kindOrder[a.kind] - kindOrder[b.kind];
  });

  return events.slice(0, Math.max(1, maxEvents));
}

export function filterExecutionLogEvents(
  events: ExecutionLogEvent[],
  kindFilter: ExecutionEventFilter,
  botIdFilter: string
): ExecutionLogEvent[] {
  return events.filter((ev) => {
    if (kindFilter !== 'ALL' && ev.kind !== kindFilter) return false;
    if (botIdFilter !== 'ALL' && ev.botId !== botIdFilter) return false;
    return true;
  });
}

export function computeExecutionLogSummary(
  events: ExecutionLogEvent[],
  activeBotsCount: number
): ExecutionLogSummary {
  let entryCount = 0;
  let exitCount = 0;
  let pnlCount = 0;
  let liveEvents = 0;
  let causalEvents = 0;
  let netPnlUsd = 0;
  let winEvents = 0;
  let lossEvents = 0;

  for (const ev of events) {
    if (ev.kind === 'ENTRY') entryCount++;
    else if (ev.kind === 'EXIT') exitCount++;
    else if (ev.kind === 'PNL') {
      pnlCount++;
      if (ev.pnlUsd !== null && Number.isFinite(ev.pnlUsd)) {
        netPnlUsd += ev.pnlUsd;
        if (ev.pnlUsd > 0) winEvents++;
        else if (ev.pnlUsd < 0) lossEvents++;
      }
    }
    if (ev.source === 'LIVE') liveEvents++;
    else causalEvents++;
  }

  return {
    totalEvents: events.length,
    entryCount,
    exitCount,
    pnlCount,
    liveEvents,
    causalEvents,
    netPnlUsd: Number(netPnlUsd.toFixed(2)),
    winEvents,
    lossEvents,
    activeBotsTracked: activeBotsCount,
  };
}

/**
 * Formats cells for one ExecutionLogEvent matching EXECUTION_LOG_COLUMNS order.
 */
export function formatExecutionEventCells(ev: ExecutionLogEvent): string[] {
  return [
    formatUtcTime(ev.timestamp),
    ev.botName,
    ev.symbol,
    formatEventKindTag(ev.kind),
    formatExecutionQty(ev.qty),
    formatExecutionPrice(ev.price),
    formatExecutionPnl(ev.pnlUsd, ev.returnPct),
    ev.source === 'LIVE' ? '[L]' : '[C]',
    ev.detail,
  ];
}

/**
 * Renders the Execution Log as a strictly uniform-width monospace ASCII table
 * (0px column drift across all fonts and terminals).
 */
export function renderExecutionLogAsciiTable(
  events: ExecutionLogEvent[],
  summary: ExecutionLogSummary,
  options: ExecutionLogAsciiOptions = {}
): string {
  const strict = Boolean(options.strictAscii);
  const ch = strict
    ? { tl: '+', tr: '+', bl: '+', br: '+', h: '-', v: '|', tm: '+', bm: '+', ml: '+', mr: '+', cx: '+' }
    : { tl: '┌', tr: '┐', bl: '└', br: '┘', h: '─', v: '│', tm: '┬', bm: '┴', ml: '├', mr: '┤', cx: '┼' };

  const cols = EXECUTION_LOG_COLUMNS;
  const makeRule = (left: string, mid: string, right: string) =>
    left + cols.map((c) => ch.h.repeat(c.width + 2)).join(mid) + right;

  const makeRow = (cells: string[]) =>
    ch.v +
    cols
      .map((c, idx) => ` ${fitText(cells[idx] ?? '', c.width, c.align)} `)
      .join(ch.v) +
    ch.v;

  const lines: string[] = [];
  lines.push(makeRule(ch.tl, ch.tm, ch.tr));
  lines.push(makeRow(cols.map((c) => c.header)));
  lines.push(makeRule(ch.ml, ch.cx, ch.mr));

  if (events.length === 0) {
    const innerWidth = cols.reduce((acc, c) => acc + c.width + 2, 0) + (cols.length - 1);
    const msg =
      options.activeBotsOnly === false
        ? 'No execution events match the active filter. Evaluate bots or switch event filter.'
        : 'No active AI bots streaming yet. Start a bot or deploy the 4-Bot AI Fleet to stream executions.';
    lines.push(`${ch.v}${fitText(` ${msg}`, innerWidth, 'left')}${ch.v}`);
  } else {
    for (const ev of events) {
      lines.push(makeRow(formatExecutionEventCells(ev)));
    }
  }

  lines.push(makeRule(ch.ml, ch.cx, ch.mr));
  const netPnlStr = `${summary.netPnlUsd >= 0 ? '+' : '-'}$${Math.abs(summary.netPnlUsd).toFixed(2)}`;
  lines.push(
    makeRow([
      'STREAM',
      `${summary.activeBotsTracked} ACTIVE BOT(S)`,
      `${summary.totalEvents} EVTS`,
      'TOTAL',
      `${summary.entryCount}E/${summary.exitCount}X`,
      `${summary.pnlCount} PNL`,
      netPnlStr,
      summary.liveEvents > 0 ? '[L]' : '[C]',
      `${summary.winEvents}W / ${summary.lossEvents}L BOOKED`,
    ])
  );
  lines.push(makeRule(ch.bl, ch.bm, ch.br));

  return lines.join('\n');
}
