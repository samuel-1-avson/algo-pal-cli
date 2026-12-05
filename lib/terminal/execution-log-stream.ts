import type {
  AlertTriggerEvent,
  AuditRecord,
  BlackoutStatus,
  OrderIntent,
  PaperOrder,
  PortfolioState,
  RiskPolicy,
  ScannerAlert,
  TradingBot,
} from '../types';

export type LogSeverity = 'INFO' | 'SUCCESS' | 'WARN' | 'ERROR' | 'CRITICAL';
export type LogCategory = 'TRADE' | 'ALERT' | 'ENGINE';

export interface ExecutionLogRecord {
  id: string;
  timestamp: number;
  severity: LogSeverity;
  category: LogCategory;
  source: string;
  symbol?: string;
  summary: string;
  detail?: string;
}

export interface ProviderHealthEntry {
  provider: string;
  totalInstruments: number;
  connectedInstruments: number;
  status: string;
  avgLatencyMs: number;
}

export interface CliLogSourceEntry {
  id: string;
  time: number;
  command?: string;
  output: string;
  tone?: 'normal' | 'ok' | 'warn' | 'error';
}

export interface ExecutionLogStreamInput {
  orders: PaperOrder[];
  intents: OrderIntent[];
  bots: TradingBot[];
  auditLog: AuditRecord[];
  alertEvents: AlertTriggerEvent[];
  scannerAlerts: ScannerAlert[];
  blackoutStatus: BlackoutStatus | null;
  riskPolicy: RiskPolicy | null;
  portfolio: PortfolioState | null;
  providers: ProviderHealthEntry[];
  wsConnectedCount: number;
  wsTicks: number;
  marketError: string | null;
  cliLogs: CliLogSourceEntry[];
  nowMs?: number;
}

export interface ExecutionLogFilter {
  category: LogCategory | 'ALL';
  severities: LogSeverity[];
  query: string;
  sinceTimestamp?: number;
}

export const ALL_LOG_SEVERITIES: LogSeverity[] = [
  'INFO',
  'SUCCESS',
  'WARN',
  'ERROR',
  'CRITICAL',
];

function formatUsdSigned(v: number): string {
  const sign = v >= 0 ? '+' : '-';
  return `${sign}$${Math.abs(v).toLocaleString(undefined, {
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  })}`;
}

function mapBotLevelToSeverity(
  level: 'INFO' | 'SIGNAL' | 'ORDER' | 'RISK' | 'ERROR'
): { severity: LogSeverity; category: LogCategory } {
  switch (level) {
    case 'ORDER':
      return { severity: 'SUCCESS', category: 'TRADE' };
    case 'SIGNAL':
      return { severity: 'INFO', category: 'TRADE' };
    case 'RISK':
      return { severity: 'WARN', category: 'ALERT' };
    case 'ERROR':
      return { severity: 'ERROR', category: 'ENGINE' };
    default:
      return { severity: 'INFO', category: 'ENGINE' };
  }
}

function mapAuditToRecord(rec: AuditRecord): ExecutionLogRecord {
  const category: LogCategory =
    rec.category === 'ORDER'
      ? 'TRADE'
      : rec.category === 'RISK' || rec.category === 'KILL_SWITCH'
      ? 'ALERT'
      : 'ENGINE';

  let severity: LogSeverity = 'INFO';
  if (rec.category === 'KILL_SWITCH' && rec.status !== 'OK') {
    severity = 'CRITICAL';
  } else if (rec.status === 'ERROR') {
    severity = 'ERROR';
  } else if (rec.status === 'BLOCKED' || rec.status === 'WARN') {
    severity = 'WARN';
  } else if (rec.category === 'ORDER' || rec.category === 'BACKTEST') {
    severity = 'SUCCESS';
  }

  return {
    id: `audit-${rec.id}`,
    timestamp: rec.timestamp,
    severity,
    category,
    source: `${rec.actor}/${rec.category}`,
    summary: `${rec.action} [${rec.status}]`,
    detail: rec.details,
  };
}

/**
 * Aggregates live trade activity, system alerts, and engine status updates into
 * a unified, deduplicated, chronologically ordered stream of color-coded log records.
 */
export function buildExecutionLogStream(
  input: ExecutionLogStreamInput
): ExecutionLogRecord[] {
  const now = input.nowMs ?? Date.now();
  const records: ExecutionLogRecord[] = [];
  const seen = new Set<string>();

  const pushUnique = (item: ExecutionLogRecord) => {
    if (seen.has(item.id)) return;
    seen.add(item.id);
    records.push(item);
  };

  // 1. Live Orders (Trade Activity)
  for (const order of input.orders.slice(0, 80)) {
    const px = order.fillPrice ?? order.requestedPrice;
    const isRejected = order.status === 'REJECTED';
    const isCanceled = order.status === 'CANCELED' || order.status === 'EXPIRED';
    const isFilled = order.status === 'FILLED';

    let severity: LogSeverity = 'INFO';
    if (isRejected) severity = 'ERROR';
    else if (isCanceled) severity = 'WARN';
    else if (isFilled) severity = 'SUCCESS';

    const pnlSuffix =
      typeof order.realizedPnlUsd === 'number' && Math.abs(order.realizedPnlUsd) > 0.001
        ? ` | PnL ${formatUsdSigned(order.realizedPnlUsd)}`
        : '';

    pushUnique({
      id: `ord-${order.id}-${order.status}-${order.updatedAt}`,
      timestamp: order.updatedAt || order.createdAt || now,
      severity,
      category: 'TRADE',
      source: order.botId ? `OMS/BOT:${order.botId.slice(0, 8)}` : 'OMS/MANUAL',
      symbol: order.symbol,
      summary: `${order.status} ${order.side} ${order.qty.toFixed(4)} ${order.symbol} @ $${px.toFixed(2)} (${order.orderType})${pnlSuffix}`,
      detail: [
        `Order ID: ${order.id}`,
        `Provider: ${order.provider}`,
        `Fees: $${order.feeUsd.toFixed(2)}`,
        `Slippage: $${order.slippageUsd.toFixed(2)}`,
        order.exitReason ? `Exit: ${order.exitReason}` : null,
        order.rejectionReason ? `Reason: ${order.rejectionReason}` : null,
      ]
        .filter(Boolean)
        .join(' · '),
    });
  }

  // 2. Pending / Rejected Order Intents
  for (const intent of input.intents.slice(0, 30)) {
    if (intent.status === 'CONFIRMED') continue; // already represented by order fill
    const severity: LogSeverity =
      intent.status === 'REJECTED' || intent.status === 'EXPIRED' ? 'WARN' : 'INFO';
    pushUnique({
      id: `intent-${intent.id}-${intent.status}`,
      timestamp: intent.createdAt || now,
      severity,
      category: 'TRADE',
      source: 'OMS/INTENT',
      symbol: intent.symbol,
      summary: `INTENT ${intent.status} ${intent.side} ${intent.qty.toFixed(4)} ${intent.symbol} (${intent.orderType})`,
      detail: intent.riskEvaluation.checks
        .map((c) => `${c.rule}:${c.passed ? 'PASS' : 'FAIL'}`)
        .join(' · '),
    });
  }

  // 3. AI Trading Bot Execution & Telemetry Logs
  for (const bot of input.bots) {
    for (let i = 0; i < bot.logs.length; i++) {
      const entry = bot.logs[i];
      const mapped = mapBotLevelToSeverity(entry.level);
      pushUnique({
        id: `bot-${bot.id}-${entry.time}-${i}`,
        timestamp: entry.time || bot.heartbeatAt || now,
        severity: mapped.severity,
        category: mapped.category,
        source: `BOT/${bot.name}`,
        symbol: bot.symbol,
        summary: entry.message,
        detail: `Status: ${bot.status} · Signal: ${bot.lastSignal} · Trades: ${bot.tradesExecuted} · Realized: ${formatUsdSigned(bot.realizedPnlUsd)}`,
      });
    }
  }

  // 4. Authoritative Audit Log (Orders, Risk Checks, Backtests, System Events)
  for (const rec of input.auditLog.slice(0, 80)) {
    pushUnique(mapAuditToRecord(rec));
  }

  // 5. Triggered Price/Risk/Indicator Alert Rules
  for (const ev of input.alertEvents.slice(0, 40)) {
    const severity: LogSeverity =
      ev.severity === 'CRITICAL'
        ? 'CRITICAL'
        : ev.severity === 'WARN'
        ? 'WARN'
        : 'INFO';
    pushUnique({
      id: `alert-${ev.id}`,
      timestamp: ev.triggeredAt || now,
      severity,
      category: 'ALERT',
      source: 'ALERT/RULE',
      symbol: ev.symbol,
      summary: ev.message,
      detail: `Observed: ${ev.observedValue.toFixed(2)} vs Threshold: ${ev.threshold.toFixed(2)}${
        ev.webhookStatus ? ` · Webhook: ${ev.webhookStatus}` : ''
      }`,
    });
  }

  // 6. Live Market Scanner Alerts (Volatility, RSI, Crossovers, Funding)
  for (const sc of input.scannerAlerts.slice(0, 20)) {
    const severity: LogSeverity =
      sc.signalType === 'HIGH_VOLATILITY' || sc.signalType === 'FUNDING_EXTREME'
        ? 'WARN'
        : 'INFO';
    pushUnique({
      id: `scan-${sc.id}`,
      timestamp: sc.timestamp || now,
      severity,
      category: 'ALERT',
      source: `SCANNER/${sc.provider}`,
      symbol: sc.symbol,
      summary: `${sc.signalType.replace(/_/g, ' ')} (${sc.direction}) · ${sc.metricLabel}`,
      detail: `${sc.rationale} · Composite Score: ${sc.score}/100 @ $${sc.price.toFixed(2)}`,
    });
  }

  // 7. Critical Risk & Macro Blackout Guards
  if (input.riskPolicy?.killSwitchActive) {
    pushUnique({
      id: 'risk-kill-switch-active',
      timestamp: now,
      severity: 'CRITICAL',
      category: 'ALERT',
      source: 'RISK/KILL_SWITCH',
      summary: 'GLOBAL KILL SWITCH ENGAGED — All automated & manual order routing halted',
      detail: 'All new risk-increasing paper orders are blocked and automated trading bots are paused.',
    });
  }

  if (input.portfolio && input.riskPolicy) {
    const maxDd = input.riskPolicy.maxAccountDrawdownPct;
    if (input.portfolio.drawdownPct >= maxDd * 0.75 && input.portfolio.drawdownPct > 0.1) {
      const isBreach = input.portfolio.drawdownPct >= maxDd;
      pushUnique({
        id: `risk-dd-${isBreach ? 'breach' : 'warn'}`,
        timestamp: input.portfolio.updatedAt || now,
        severity: isBreach ? 'CRITICAL' : 'WARN',
        category: 'ALERT',
        source: 'RISK/DRAWDOWN',
        summary: `Portfolio drawdown at -${input.portfolio.drawdownPct.toFixed(2)}% (limit -${maxDd.toFixed(2)}%)`,
        detail: `Equity: $${input.portfolio.equityUsd.toFixed(2)} · Peak: $${input.portfolio.peakEquityUsd.toFixed(2)}`,
      });
    }
  }

  if (input.blackoutStatus?.active && input.blackoutStatus.activeEvent) {
    pushUnique({
      id: `macro-blackout-${input.blackoutStatus.activeEvent.id}`,
      timestamp: input.blackoutStatus.activeEvent.scheduledAt || now,
      severity: 'WARN',
      category: 'ALERT',
      source: 'MACRO/BLACKOUT',
      summary: `Macro Blackout Active: ${input.blackoutStatus.activeEvent.title}`,
      detail: `${input.blackoutStatus.activeEvent.institution} (${input.blackoutStatus.activeEvent.country}) · ±${input.blackoutStatus.windowMinutes}m trading guard`,
    });
  }

  // 8. Engine & Exchange Provider Health Status Updates
  if (input.marketError) {
    pushUnique({
      id: `mkt-err-${input.marketError.slice(0, 32)}`,
      timestamp: now,
      severity: 'ERROR',
      category: 'ENGINE',
      source: 'FEED/MARKET',
      summary: `Market feed error: ${input.marketError}`,
    });
  }

  for (const prov of input.providers) {
    const isUp = prov.status === 'LIVE' || prov.connectedInstruments > 0;
    const isDegraded = prov.status === 'DELAYED' || prov.status === 'STALE' || prov.avgLatencyMs > 1500;
    const severity: LogSeverity = !isUp ? 'ERROR' : isDegraded ? 'WARN' : 'SUCCESS';
    pushUnique({
      id: `prov-${prov.provider}-${prov.status}`,
      timestamp: now - 1000,
      severity,
      category: 'ENGINE',
      source: `ENGINE/${prov.provider}`,
      summary: `Provider ${prov.provider}: ${prov.status} (${prov.connectedInstruments}/${prov.totalInstruments} instruments · ${prov.avgLatencyMs}ms)`,
      detail: `Exchange feed health heartbeat · Status: ${prov.status}`,
    });
  }

  if (input.wsConnectedCount > 0 || input.wsTicks > 0) {
    pushUnique({
      id: `ws-stream-status-${input.wsConnectedCount}`,
      timestamp: now - 500,
      severity: input.wsConnectedCount > 0 ? 'SUCCESS' : 'WARN',
      category: 'ENGINE',
      source: 'ENGINE/WS_BUS',
      summary: `Live WebSocket bus: ${input.wsConnectedCount} active stream(s) · ${input.wsTicks.toLocaleString()} ticks ingested`,
      detail: `Active bots: ${input.bots.filter((b) => b.status === 'PAPER_TRADING').length}/${input.bots.length} · Paper Equity: $${(
        input.portfolio?.equityUsd ?? 100_000
      ).toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`,
    });
  }

  // 9. CLI / Operator Terminal Logs
  for (const cl of input.cliLogs.slice(-25)) {
    const severity: LogSeverity =
      cl.tone === 'error'
        ? 'ERROR'
        : cl.tone === 'warn'
        ? 'WARN'
        : cl.tone === 'ok'
        ? 'SUCCESS'
        : 'INFO';
    const firstLine = cl.output.split('\n')[0]?.trim() || 'Command executed';
    pushUnique({
      id: `cli-${cl.id}`,
      timestamp: cl.time > 0 ? cl.time : now - 5000,
      severity,
      category: 'ENGINE',
      source: cl.command ? `CLI/${cl.command.split(' ')[0]}` : 'ENGINE/BOOT',
      summary: cl.command ? `$ ${cl.command} -> ${firstLine.slice(0, 120)}` : firstLine.slice(0, 140),
      detail: cl.output.length > 140 ? cl.output.slice(0, 420) : undefined,
    });
  }

  // Sort chronologically (oldest -> newest) so tail-mode streams naturally downward
  records.sort((a, b) => a.timestamp - b.timestamp || a.id.localeCompare(b.id));
  return records;
}

export function filterExecutionLogs(
  records: ExecutionLogRecord[],
  filter: ExecutionLogFilter
): ExecutionLogRecord[] {
  const sevSet = new Set(filter.severities);
  const q = filter.query.trim().toLowerCase();
  const since = filter.sinceTimestamp ?? 0;

  return records.filter((rec) => {
    if (since > 0 && rec.timestamp < since) return false;
    if (filter.category !== 'ALL' && rec.category !== filter.category) return false;
    if (sevSet.size > 0 && !sevSet.has(rec.severity)) return false;
    if (q) {
      const hay = `${rec.source} ${rec.symbol ?? ''} ${rec.summary} ${rec.detail ?? ''} ${rec.severity} ${rec.category}`.toLowerCase();
      if (!hay.includes(q)) return false;
    }
    return true;
  });
}

export function computeExecutionLogCounts(records: ExecutionLogRecord[]): {
  total: number;
  bySeverity: Record<LogSeverity, number>;
  byCategory: Record<LogCategory, number>;
} {
  const bySeverity: Record<LogSeverity, number> = {
    INFO: 0,
    SUCCESS: 0,
    WARN: 0,
    ERROR: 0,
    CRITICAL: 0,
  };
  const byCategory: Record<LogCategory, number> = {
    TRADE: 0,
    ALERT: 0,
    ENGINE: 0,
  };

  for (const r of records) {
    bySeverity[r.severity]++;
    byCategory[r.category]++;
  }

  return {
    total: records.length,
    bySeverity,
    byCategory,
  };
}

export function formatUtcLogTime(ms: number): string {
  const d = new Date(ms);
  const hh = String(d.getUTCHours()).padStart(2, '0');
  const mm = String(d.getUTCMinutes()).padStart(2, '0');
  const ss = String(d.getUTCSeconds()).padStart(2, '0');
  const mmm = String(d.getUTCMilliseconds()).padStart(3, '0');
  return `${hh}:${mm}:${ss}.${mmm}`;
}

export function formatExecutionLogLine(rec: ExecutionLogRecord): string {
  const ts = formatUtcLogTime(rec.timestamp);
  const sev = rec.severity.padEnd(8, ' ');
  const cat = rec.category.padEnd(6, ' ');
  const sym = rec.symbol ? ` [${rec.symbol}]` : '';
  return `[${ts} UTC] [${sev}] [${cat}] ${rec.source}${sym} :: ${rec.summary}`;
}

export function exportExecutionLogsText(records: ExecutionLogRecord[]): string {
  const header = [
    '# QUANT//OS Real-Time Execution Log Export',
    `# Generated: ${new Date().toISOString()}`,
    `# Entries: ${records.length}`,
    '',
  ];
  return [...header, ...records.map(formatExecutionLogLine)].join('\n');
}
