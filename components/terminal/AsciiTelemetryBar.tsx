'use client';

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  Activity,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Cpu,
  Network,
  Pause,
  Play,
} from 'lucide-react';
import type { OrderIntent, PaperOrder } from '@/lib/types';
import {
  classifyTelemetryBand,
  computeOrderThroughput,
  formatTelemetrySnapshotAscii,
  renderDensityGauge,
  renderDensitySparkTape,
  type TelemetryBand,
  type TelemetrySample,
} from '@/lib/terminal/ascii-telemetry';

export interface ProviderLatencyRow {
  provider: string;
  totalInstruments: number;
  connectedInstruments: number;
  status: string;
  avgLatencyMs: number;
}

export interface AsciiTelemetryBarProps {
  avgProviderLatencyMs: number;
  providers: ProviderLatencyRow[];
  orders: PaperOrder[];
  intents: OrderIntent[];
  wsConnectedCount: number;
  wsTicks: number;
  strictAscii?: boolean;
}

interface ServerTelemetryPayload {
  cpuPct: number;
  processCpuPct: number;
  hostLoad1m: number;
  cpuCores: number;
  heapUsedMb: number;
  heapTotalMb: number;
  uptimeSec: number;
  serverTimeMs: number;
}

function bandToneClass(band: TelemetryBand): string {
  if (band === 'CRITICAL') return 'text-[var(--term-down)]';
  if (band === 'ELEVATED') return 'text-[var(--term-warn)]';
  return 'text-[var(--term-up)]';
}

function bandShortLabel(band: TelemetryBand): string {
  if (band === 'CRITICAL') return 'CRIT';
  if (band === 'ELEVATED') return 'HIGH';
  return 'OK';
}

export default function AsciiTelemetryBar({
  avgProviderLatencyMs,
  providers,
  orders,
  intents,
  wsConnectedCount,
  wsTicks,
  strictAscii = false,
}: AsciiTelemetryBarProps) {
  const [expanded, setExpanded] = useState(false);
  const [paused, setPaused] = useState(false);
  const [copied, setCopied] = useState(false);

  const [serverStats, setServerStats] = useState<ServerTelemetryPayload>({
    cpuPct: 0,
    processCpuPct: 0,
    hostLoad1m: 0,
    cpuCores: 1,
    heapUsedMb: 0,
    heapTotalMb: 0,
    uptimeSec: 0,
    serverTimeMs: 0,
  });
  const [apiRttMs, setApiRttMs] = useState<number>(0);
  const [eventLoopLagMs, setEventLoopLagMs] = useState<number>(0);
  const [ticksPerSec, setTicksPerSec] = useState<number>(0);
  const [history, setHistory] = useState<TelemetrySample[]>([]);

  const wsTicksRef = useRef<number>(wsTicks);
  const lastSampleTicksRef = useRef<number>(wsTicks);
  const lastSampleTimeRef = useRef<number>(0);
  const eventLoopLagRef = useRef<number>(0);
  const providerLatencyRef = useRef<number>(avgProviderLatencyMs);
  const ordersRef = useRef<PaperOrder[]>(orders);
  const intentsRef = useRef<OrderIntent[]>(intents);

  useEffect(() => {
    wsTicksRef.current = wsTicks;
  }, [wsTicks]);

  useEffect(() => {
    providerLatencyRef.current = avgProviderLatencyMs;
  }, [avgProviderLatencyMs]);

  useEffect(() => {
    ordersRef.current = orders;
    intentsRef.current = intents;
  }, [orders, intents]);

  // Measure real browser main-thread event-loop scheduling lag
  useEffect(() => {
    if (paused) return;
    let expected = performance.now() + 500;
    const id = window.setInterval(() => {
      const now = performance.now();
      const drift = Math.max(0, now - expected);
      expected = now + 500;
      const smoothed = eventLoopLagRef.current * 0.6 + drift * 0.4;
      eventLoopLagRef.current = smoothed;
      setEventLoopLagMs(Number(smoothed.toFixed(1)));
    }, 500);
    return () => window.clearInterval(id);
  }, [paused]);

  const sampleTelemetry = useCallback(async () => {
    const t0 = performance.now();
    try {
      const res = await fetch('/api/v1/telemetry', { cache: 'no-store' });
      const rtt = Math.max(1, Math.round(performance.now() - t0));
      if (!res.ok) return;
      const payload = (await res.json()) as ServerTelemetryPayload;

      const nowMs = Date.now();
      const prevTime = lastSampleTimeRef.current || nowMs - 3000;
      const elapsedSec = Math.max(0.5, (nowMs - prevTime) / 1000);
      const tickDelta = Math.max(0, wsTicksRef.current - lastSampleTicksRef.current);

      lastSampleTimeRef.current = nowMs;
      lastSampleTicksRef.current = wsTicksRef.current;

      const throughput = computeOrderThroughput(
        ordersRef.current,
        intentsRef.current,
        tickDelta,
        elapsedSec,
        nowMs
      );

      setServerStats(payload);
      setApiRttMs(rtt);
      setTicksPerSec(Number(throughput.ticksPerSec.toFixed(1)));
      setHistory((prev) => [
        ...prev.slice(-23),
        {
          timestamp: nowMs,
          cpuPct: payload.cpuPct,
          eventLoopLagMs: eventLoopLagRef.current,
          apiRttMs: rtt,
          providerLatencyMs: providerLatencyRef.current,
          ordersPerMin: throughput.ordersPerMin,
          ticksPerSec: throughput.ticksPerSec,
        },
      ]);
    } catch {
      // Preserve last valid runtime telemetry sample on transient network interruption
    }
  }, []);

  useEffect(() => {
    if (paused) return;
    const boot = window.setTimeout(() => {
      void sampleTelemetry();
    }, 80);
    const interval = window.setInterval(() => {
      void sampleTelemetry();
    }, 3000);
    return () => {
      window.clearTimeout(boot);
      window.clearInterval(interval);
    };
  }, [paused, sampleTelemetry]);

  const throughputNow = useMemo(
    () =>
      computeOrderThroughput(
        orders,
        intents,
        ticksPerSec * 3,
        3
      ),
    [orders, intents, ticksPerSec]
  );

  // Combined CPU load (server runtime CPU + client event-loop lag pressure)
  const effectiveCpuPct = Math.min(100, serverStats.cpuPct + Math.min(25, eventLoopLagMs * 0.5));
  const cpuRatio = effectiveCpuPct / 100;
  const cpuBand = classifyTelemetryBand(cpuRatio);

  // Network latency pressure scales against 450ms ceiling using real API RTT + provider latency
  const effectiveNetMs = avgProviderLatencyMs > 0 ? Math.max(apiRttMs, Math.round(avgProviderLatencyMs * 0.55)) : apiRttMs;
  const netRatio = Math.min(1, effectiveNetMs / 450);
  const netBand = classifyTelemetryBand(netRatio);

  const omsBand: TelemetryBand =
    throughputNow.loadRatio >= 0.85
      ? 'ELEVATED'
      : 'NOMINAL';

  const cpuGauge = useMemo(
    () => renderDensityGauge(effectiveCpuPct, 100, 10, strictAscii),
    [effectiveCpuPct, strictAscii]
  );
  const netGauge = useMemo(
    () => renderDensityGauge(effectiveNetMs, 450, 10, strictAscii),
    [effectiveNetMs, strictAscii]
  );
  const omsGauge = useMemo(
    () => renderDensityGauge(throughputNow.loadRatio, 1, 10, strictAscii),
    [throughputNow.loadRatio, strictAscii]
  );

  const cpuTape = useMemo(
    () =>
      renderDensitySparkTape(
        history.map((h) => h.cpuPct + Math.min(25, h.eventLoopLagMs * 0.5)),
        100,
        24,
        strictAscii
      ),
    [history, strictAscii]
  );

  const netTape = useMemo(
    () =>
      renderDensitySparkTape(
        history.map((h) => Math.max(h.apiRttMs, h.providerLatencyMs * 0.55)),
        450,
        24,
        strictAscii
      ),
    [history, strictAscii]
  );

  const omsTape = useMemo(
    () =>
      renderDensitySparkTape(
        history.map((h) => Math.max(h.ordersPerMin / 20, h.ticksPerSec / 25)),
        1,
        24,
        strictAscii
      ),
    [history, strictAscii]
  );

  const handleCopy = async () => {
    const asciiText = formatTelemetrySnapshotAscii(
      {
        cpuPct: effectiveCpuPct,
        eventLoopLagMs,
        heapUsedMb: serverStats.heapUsedMb,
        heapTotalMb: serverStats.heapTotalMb,
        apiRttMs,
        providerLatencyMs: avgProviderLatencyMs,
        ordersPerMin: throughputNow.ordersPerMin,
        ticksPerSec,
        filledCount: throughputNow.filledCount,
        workingCount: throughputNow.workingCount,
        wsConnectedCount,
      },
      strictAscii
    );
    try {
      await navigator.clipboard.writeText(asciiText);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard unavailable
    }
  };

  return (
    <section
      aria-label="Real-Time ASCII Telemetry Bar"
      data-testid="ascii-telemetry-bar"
      className="w-full border-b border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg)] select-none"
    >
      {/* Compact Single-Row Top Telemetry Strip */}
      <div className="px-4 py-1.5 flex flex-wrap items-center justify-between gap-x-5 gap-y-1.5 font-mono text-[11px] tabular-nums">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 min-w-0">
          {/* CPU & Event-Loop Density Meter */}
          <div className="flex items-center gap-2 whitespace-nowrap">
            <Cpu className="h-3.5 w-3.5 text-[var(--term-fg-muted)] shrink-0" aria-hidden="true" />
            <span className="text-[var(--term-fg-muted)]">CPU</span>
            <span
              className={`tracking-[0.04em] ${bandToneClass(cpuBand)}`}
              title={`Runtime CPU ${effectiveCpuPct.toFixed(1)}% · Event loop lag ${eventLoopLagMs.toFixed(1)}ms`}
            >
              {cpuGauge}
            </span>
            <span className="text-[var(--term-fg-bright)] font-semibold">
              {effectiveCpuPct.toFixed(1)}%
            </span>
            <span className="hidden xl:inline text-[var(--term-fg-muted)]">
              EL {eventLoopLagMs.toFixed(1)}ms
            </span>
            <span className={`hidden 2xl:inline text-[10px] ${bandToneClass(cpuBand)}`}>
              {bandShortLabel(cpuBand)}
            </span>
          </div>

          <span className="hidden sm:block h-3.5 w-px bg-[var(--term-border)]" aria-hidden="true" />

          {/* Network & Exchange Feed Latency Density Meter */}
          <div className="flex items-center gap-2 whitespace-nowrap">
            <Network className="h-3.5 w-3.5 text-[var(--term-fg-muted)] shrink-0" aria-hidden="true" />
            <span className="text-[var(--term-fg-muted)]">NET</span>
            <span
              className={`tracking-[0.04em] ${bandToneClass(netBand)}`}
              title={`API RTT ${apiRttMs}ms · Exchange feed avg ${avgProviderLatencyMs}ms`}
            >
              {netGauge}
            </span>
            <span className="text-[var(--term-fg-bright)] font-semibold">
              {apiRttMs > 0 ? `${apiRttMs}ms` : '--'}
            </span>
            <span className="hidden md:inline text-[var(--term-fg-muted)]">
              Feed {avgProviderLatencyMs > 0 ? `${avgProviderLatencyMs}ms` : '--'}
            </span>
            <span className={`hidden 2xl:inline text-[10px] ${bandToneClass(netBand)}`}>
              {bandShortLabel(netBand)}
            </span>
          </div>

          <span className="hidden sm:block h-3.5 w-px bg-[var(--term-border)]" aria-hidden="true" />

          {/* OMS Order & Live Stream Throughput Density Meter */}
          <div className="flex items-center gap-2 whitespace-nowrap">
            <Activity className="h-3.5 w-3.5 text-[var(--term-fg-muted)] shrink-0" aria-hidden="true" />
            <span className="text-[var(--term-fg-muted)]">OMS</span>
            <span
              className={`tracking-[0.04em] ${
                omsBand === 'ELEVATED' ? 'text-[var(--term-warn)]' : 'text-[var(--term-info)]'
              }`}
              title={`OMS throughput: ${throughputNow.ordersPerMin} orders/min · Stream ${ticksPerSec.toFixed(1)} ticks/s`}
            >
              {omsGauge}
            </span>
            <span className="text-[var(--term-fg-bright)] font-semibold">
              {throughputNow.ordersPerMin} ord/m
            </span>
            <span className="hidden lg:inline text-[var(--term-fg-muted)]">
              · {ticksPerSec.toFixed(1)} t/s · {throughputNow.filledCount}F/{throughputNow.workingCount}W
            </span>
          </div>
        </div>

        {/* Right Controls: Live/Pause + Expand Rolling Density Tape */}
        <div className="flex items-center gap-2 shrink-0">
          <span className="hidden 2xl:inline text-[10px] text-[var(--term-fg-muted)]">
            {strictAscii ? 'SCALE .:#@' : 'SCALE ░▒▓█'}
          </span>

          <button
            type="button"
            onClick={() => setPaused((p) => !p)}
            aria-pressed={paused}
            className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-2 py-0.5 text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap"
          >
            {paused ? (
              <>
                <Play className="h-2.5 w-2.5 text-[var(--term-warn)]" aria-hidden="true" />
                <span className="text-[var(--term-warn)]">Paused</span>
              </>
            ) : (
              <>
                <Pause className="h-2.5 w-2.5 text-[var(--term-up)]" aria-hidden="true" />
                <span>Live</span>
              </>
            )}
          </button>

          <button
            type="button"
            onClick={() => setExpanded((v) => !v)}
            aria-expanded={expanded}
            className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-2 py-0.5 text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap"
          >
            <span>{expanded ? 'Hide Tape' : 'Tape'}</span>
            {expanded ? (
              <ChevronUp className="h-3 w-3" aria-hidden="true" />
            ) : (
              <ChevronDown className="h-3 w-3" aria-hidden="true" />
            )}
          </button>
        </div>
      </div>

      {/* Expandable Rolling 24-Sample ASCII Density Tape Drawer */}
      <AnimatePresence initial={false}>
        {expanded && (
          <motion.div
            initial={{ opacity: 0, y: -4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -4 }}
            transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
            className="border-t border-[var(--term-border)] bg-[var(--term-surface)]/80 px-4 py-3 font-mono text-[11px] tabular-nums"
          >
            <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
              {/* CPU & Runtime Panel */}
              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-[var(--term-fg-muted)]">
                  <span className="text-[var(--term-fg-bright)] font-semibold">CPU &amp; Event Loop</span>
                  <span className={bandToneClass(cpuBand)}>{cpuBand}</span>
                </div>
                <div className={`text-sm tracking-[0.06em] ${bandToneClass(cpuBand)}`}>
                  {cpuTape}
                </div>
                <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[10px] text-[var(--term-fg-muted)]">
                  <span>Proc {serverStats.processCpuPct.toFixed(1)}%</span>
                  <span>·</span>
                  <span>Load {serverStats.hostLoad1m.toFixed(2)} ({serverStats.cpuCores}c)</span>
                  <span>·</span>
                  <span>
                    Heap {Math.round(serverStats.heapUsedMb)}/{Math.round(serverStats.heapTotalMb)}MB
                  </span>
                </div>
              </div>

              {/* Network & Provider Latency Panel */}
              <div className="space-y-1.5 lg:border-l lg:border-[var(--term-border)] lg:pl-4">
                <div className="flex items-center justify-between text-[var(--term-fg-muted)]">
                  <span className="text-[var(--term-fg-bright)] font-semibold">Network &amp; Feed RTT</span>
                  <span className={bandToneClass(netBand)}>{netBand}</span>
                </div>
                <div className={`text-sm tracking-[0.06em] ${bandToneClass(netBand)}`}>
                  {netTape}
                </div>
                <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[10px] text-[var(--term-fg-muted)]">
                  <span>API {apiRttMs}ms</span>
                  {providers.slice(0, 3).map((p) => (
                    <span key={p.provider}>
                      · {p.provider.slice(0, 3)} {p.avgLatencyMs}ms
                    </span>
                  ))}
                </div>
              </div>

              {/* OMS Throughput & Copy Panel */}
              <div className="space-y-1.5 lg:border-l lg:border-[var(--term-border)] lg:pl-4">
                <div className="flex items-center justify-between text-[var(--term-fg-muted)]">
                  <span className="text-[var(--term-fg-bright)] font-semibold">OMS Order &amp; Stream</span>
                  <button
                    type="button"
                    onClick={() => void handleCopy()}
                    className="inline-flex items-center gap-1 text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
                  >
                    {copied ? (
                      <>
                        <Check className="h-3 w-3 text-[var(--term-up)]" aria-hidden="true" />
                        <span className="text-[var(--term-up)]">Copied</span>
                      </>
                    ) : (
                      <>
                        <Copy className="h-3 w-3" aria-hidden="true" />
                        <span>Copy ASCII</span>
                      </>
                    )}
                  </button>
                </div>
                <div className="text-sm tracking-[0.06em] text-[var(--term-info)]">
                  {omsTape}
                </div>
                <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[10px] text-[var(--term-fg-muted)]">
                  <span>{throughputNow.ordersPerMin} ord/m</span>
                  <span>·</span>
                  <span>{ticksPerSec.toFixed(1)} ticks/s (WS {wsConnectedCount})</span>
                  <span>·</span>
                  <span>
                    {throughputNow.filledCount} filled / {throughputNow.workingCount} working
                  </span>
                </div>
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </section>
  );
}
