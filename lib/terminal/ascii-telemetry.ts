import type { OrderIntent, PaperOrder } from '@/lib/types';

export const UNICODE_DENSITY_RAMP = ['░', '▒', '▓', '█'] as const;
export const STRICT_ASCII_DENSITY_RAMP = ['.', ':', '#', '@'] as const;

export type TelemetryBand = 'NOMINAL' | 'ELEVATED' | 'CRITICAL';

export interface TelemetrySample {
  timestamp: number;
  cpuPct: number;
  eventLoopLagMs: number;
  apiRttMs: number;
  providerLatencyMs: number;
  ordersPerMin: number;
  ticksPerSec: number;
}

export interface OrderThroughputMetrics {
  ordersLast60s: number;
  ordersPerMin: number;
  filledCount: number;
  workingCount: number;
  pendingIntents: number;
  ticksPerSec: number;
  /** Combined normalized utilization score [0..1] for density visualization */
  loadRatio: number;
}

export interface TelemetrySnapshotSummary {
  cpuPct: number;
  eventLoopLagMs: number;
  heapUsedMb: number;
  heapTotalMb: number;
  apiRttMs: number;
  providerLatencyMs: number;
  ordersPerMin: number;
  ticksPerSec: number;
  filledCount: number;
  workingCount: number;
  wsConnectedCount: number;
}

/**
 * Maps a normalized ratio in [0, 1] to a single ASCII density character:
 * ░ (0..25%), ▒ (25..50%), ▓ (50..75%), █ (75..100%) — or . : # @ in strict ASCII.
 */
export function valueToDensityChar(ratio: number, strictAscii = false): string {
  const ramp = strictAscii ? STRICT_ASCII_DENSITY_RAMP : UNICODE_DENSITY_RAMP;
  const clamped = Number.isFinite(ratio) ? Math.max(0, Math.min(1, ratio)) : 0;
  if (clamped <= 0) return ramp[0];
  const idx = Math.min(ramp.length - 1, Math.floor(clamped * ramp.length));
  return ramp[idx];
}

/**
 * Renders a fixed-width horizontal ASCII density gauge (e.g. "████▓░░░░░")
 * where filled cells use █ (or @), the frontier cell transitions smoothly through ▒/▓,
 * and unfilled cells use ░ (or .).
 */
export function renderDensityGauge(
  value: number,
  max: number,
  width = 10,
  strictAscii = false
): string {
  const safeWidth = Math.max(4, Math.min(32, Math.round(width)));
  const ramp = strictAscii ? STRICT_ASCII_DENSITY_RAMP : UNICODE_DENSITY_RAMP;
  const emptyChar = ramp[0];
  const fullChar = ramp[ramp.length - 1];

  const ratio =
    !Number.isFinite(value) || !Number.isFinite(max) || max <= 0
      ? 0
      : Math.max(0, Math.min(1, value / max));

  const scaled = ratio * safeWidth;
  const fullCells = Math.floor(scaled);
  const remainder = scaled - fullCells;

  let out = '';
  for (let i = 0; i < safeWidth; i++) {
    if (i < fullCells) {
      out += fullChar;
    } else if (i === fullCells && remainder > 0.05) {
      // Map fractional cell across intermediate density levels (▒ / ▓ / █)
      const subIdx = Math.min(
        ramp.length - 1,
        Math.max(1, Math.ceil(remainder * (ramp.length - 1)))
      );
      out += ramp[subIdx];
    } else {
      out += emptyChar;
    }
  }
  return out;
}

/**
 * Renders a rolling historical time-series density tape (length === width)
 * left-padded with lightest shade (░ / .) when fewer than `width` samples exist.
 */
export function renderDensitySparkTape(
  values: number[],
  max: number,
  width = 16,
  strictAscii = false
): string {
  const safeWidth = Math.max(4, Math.min(48, Math.round(width)));
  const ramp = strictAscii ? STRICT_ASCII_DENSITY_RAMP : UNICODE_DENSITY_RAMP;
  const safeMax = Number.isFinite(max) && max > 0 ? max : 1;
  const recent = values.slice(-safeWidth);
  const padCount = safeWidth - recent.length;
  const pad = ramp[0].repeat(Math.max(0, padCount));
  const body = recent
    .map((v) => valueToDensityChar(v / safeMax, strictAscii))
    .join('');
  return pad + body;
}

/**
 * Explicit semantic status classification so telemetry never relies on hue alone.
 */
export function classifyTelemetryBand(ratio: number): TelemetryBand {
  const clamped = Number.isFinite(ratio) ? Math.max(0, ratio) : 0;
  if (clamped >= 0.8) return 'CRITICAL';
  if (clamped >= 0.5) return 'ELEVATED';
  return 'NOMINAL';
}

/**
 * Computes genuine OMS order throughput and WebSocket stream rate from live engine records.
 */
export function computeOrderThroughput(
  orders: PaperOrder[],
  intents: OrderIntent[],
  wsTicksDelta: number,
  elapsedSec: number,
  nowMs = Date.now()
): OrderThroughputMetrics {
  const windowStart = nowMs - 60_000;
  let ordersLast60s = 0;
  let filledCount = 0;
  let workingCount = 0;

  for (const ord of orders) {
    if (ord.createdAt >= windowStart || ord.updatedAt >= windowStart) {
      ordersLast60s += 1;
    }
    if (ord.status === 'FILLED' || ord.status === 'PARTIALLY_FILLED') {
      filledCount += 1;
    } else if (
      ord.status === 'SUBMITTED' ||
      ord.status === 'ACKNOWLEDGED' ||
      ord.status === 'RISK_APPROVED'
    ) {
      workingCount += 1;
    }
  }

  let pendingIntents = 0;
  for (const intent of intents) {
    if (intent.status === 'PENDING_CONFIRMATION') {
      pendingIntents += 1;
    }
  }

  const safeElapsed = Math.max(0.25, elapsedSec);
  const ticksPerSec = Math.max(0, wsTicksDelta) / safeElapsed;
  const ordersPerMin = ordersLast60s;

  // Normalize throughput against practical interactive paper-desk scale:
  // 20 orders/min OR 25 live ticks/sec saturates the density meter cleanly.
  const orderRatio = Math.min(1, ordersPerMin / 20);
  const tickRatio = Math.min(1, ticksPerSec / 25);
  const loadRatio = Math.min(1, Math.max(orderRatio, tickRatio * 0.85 + orderRatio * 0.35));

  return {
    ordersLast60s,
    ordersPerMin,
    filledCount,
    workingCount,
    pendingIntents,
    ticksPerSec,
    loadRatio,
  };
}

function padRight(str: string, len: number): string {
  if (str.length >= len) return str.slice(0, len);
  return str + ' '.repeat(len - str.length);
}

/**
 * Formats a pixel-aligned plain-text ASCII telemetry card for copy/export.
 */
export function formatTelemetrySnapshotAscii(
  snap: TelemetrySnapshotSummary,
  strictAscii = false
): string {
  const innerWidth = 60;
  const border = `+${'-'.repeat(innerWidth)}+`;
  const row = (text: string) => `| ${padRight(text, innerWidth - 2)} |`;

  const cpuGauge = renderDensityGauge(snap.cpuPct, 100, 12, strictAscii);
  const netGauge = renderDensityGauge(snap.apiRttMs, 500, 12, strictAscii);
  const omsGauge = renderDensityGauge(
    Math.max(snap.ordersPerMin / 20, snap.ticksPerSec / 25),
    1,
    12,
    strictAscii
  );

  const cpuLine = `CPU  ${cpuGauge} ${snap.cpuPct.toFixed(1).padStart(5)}%  EL:${snap.eventLoopLagMs.toFixed(1)}ms  HEAP:${Math.round(snap.heapUsedMb)}/${Math.round(snap.heapTotalMb)}MB`;
  const netLine = `NET  ${netGauge} ${String(Math.round(snap.apiRttMs)).padStart(4)}ms RTT  FEED:${Math.round(snap.providerLatencyMs)}ms  WS:${snap.wsConnectedCount}`;
  const omsLine = `OMS  ${omsGauge} ${String(snap.ordersPerMin).padStart(3)} ord/m  ${snap.ticksPerSec.toFixed(1).padStart(4)} t/s  FIL:${snap.filledCount} WRK:${snap.workingCount}`;

  return [
    border,
    row('QUANT//OS RUNTIME TELEMETRY SNAPSHOT'),
    border,
    row(cpuLine),
    row(netLine),
    row(omsLine),
    border,
  ].join('\n');
}
