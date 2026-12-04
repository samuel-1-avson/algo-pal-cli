'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { Check, Clock, Copy } from 'lucide-react';
import {
  MARKET_VENUES,
  evaluateMarketSession,
  formatAsciiClockSnapshot,
  getClockTimeParts,
  renderCompactBlockTime,
  renderLargeBlockTime,
  type MarketSessionStatus,
  type MarketVenueId,
} from '@/lib/terminal/ascii-clock';

export interface AsciiSystemClockProps {
  strictAscii?: boolean;
}

const VENUE_ORDER: MarketVenueId[] = ['NYSE', 'LSE', 'TSE'];

function sessionToneClass(status: MarketSessionStatus): string {
  if (status === 'OPEN') return 'text-[var(--term-up)]';
  if (status === 'PRE_MARKET' || status === 'AFTER_HOURS') return 'text-[var(--term-warn)]';
  return 'text-[var(--term-fg-muted)]';
}

export default function AsciiSystemClock({ strictAscii = false }: AsciiSystemClockProps) {
  const [now, setNow] = useState<Date | null>(null);
  const [venueId, setVenueId] = useState<MarketVenueId>('NYSE');
  const [open, setOpen] = useState<boolean>(false);
  const [copied, setCopied] = useState<boolean>(false);
  const containerRef = useRef<HTMLDivElement | null>(null);

  // Hydration-safe 1s live clock tick
  useEffect(() => {
    const boot = window.setTimeout(() => setNow(new Date()), 0);
    const id = window.setInterval(() => setNow(new Date()), 1000);
    return () => {
      window.clearTimeout(boot);
      window.clearInterval(id);
    };
  }, []);

  // Close popover on outside click or Escape
  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('mousedown', onMouseDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onMouseDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  const venue = MARKET_VENUES[venueId];

  const utc = useMemo(() => (now ? getClockTimeParts(now, 'UTC') : null), [now]);
  const mkt = useMemo(
    () => (now ? getClockTimeParts(now, venue.timeZone) : null),
    [now, venue.timeZone]
  );
  const session = useMemo(
    () => (now ? evaluateMarketSession(venueId, now) : null),
    [now, venueId]
  );

  const utcCompactDigits = useMemo(
    () => renderCompactBlockTime(utc ? utc.hhmm : '--:--', strictAscii),
    [utc, strictAscii]
  );
  const mktCompactDigits = useMemo(
    () => renderCompactBlockTime(mkt ? mkt.hhmm : '--:--', strictAscii),
    [mkt, strictAscii]
  );

  const utcLargeDigits = useMemo(
    () => (open ? renderLargeBlockTime(utc ? utc.hhmmss : '--:--:--', strictAscii, true) : ''),
    [open, utc, strictAscii]
  );
  const mktLargeDigits = useMemo(
    () => (open ? renderLargeBlockTime(mkt ? mkt.hhmmss : '--:--:--', strictAscii, true) : ''),
    [open, mkt, strictAscii]
  );

  const handleCopy = async () => {
    if (!now) return;
    try {
      await navigator.clipboard.writeText(formatAsciiClockSnapshot(now, venueId, strictAscii));
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard unavailable
    }
  };

  return (
    <div className="relative shrink-0" ref={containerRef} data-testid="ascii-system-clock">
      {/* In-Bar Dual ASCII-Art Block-Digit Trigger (UTC + Market Time) */}
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-label={`ASCII System Clock: UTC ${utc?.hhmmss ?? '--:--:--'}, ${venue.shortCode} ${mkt?.hhmmss ?? '--:--:--'}`}
        title="Click to expand full 5-row ASCII block clock & switch market sessions"
        className={`inline-flex items-center gap-2.5 rounded-md border px-2.5 py-1 transition-colors cursor-pointer ${
          open
            ? 'border-[var(--term-accent)] bg-[var(--term-surface-alt)]'
            : 'border-[var(--term-border)] bg-[var(--term-bg)] hover:border-[var(--term-border-strong)]'
        }`}
      >
        {/* UTC Compact 3-Row ASCII Block Digits */}
        <div className="flex items-center gap-1.5">
          <div className="flex flex-col items-end leading-none font-mono tabular-nums">
            <span className="text-[9px] font-semibold text-[var(--term-fg-muted)] tracking-wider">
              UTC
            </span>
            <span className="text-[9px] text-[var(--term-fg-muted)] mt-0.5">
              :{utc?.ss ?? '--'}
            </span>
          </div>
          <pre
            aria-hidden="true"
            className="font-mono text-[8px] leading-[1.02] text-[var(--term-fg-bright)] tracking-normal select-none"
          >
            {utcCompactDigits}
          </pre>
        </div>

        {/* Hairline Divider + Market Compact 3-Row ASCII Block Digits */}
        <span className="hidden xl:block h-6 w-px bg-[var(--term-border)]" aria-hidden="true" />

        <div className="hidden xl:flex items-center gap-1.5">
          <div className="flex flex-col items-end leading-none font-mono tabular-nums">
            <span className="text-[9px] font-semibold text-[var(--term-accent)] tracking-wider">
              {venue.shortCode}
            </span>
            <span
              className={`text-[8px] font-semibold mt-0.5 ${
                session ? sessionToneClass(session.status) : 'text-[var(--term-fg-muted)]'
              }`}
            >
              {session?.shortLabel ?? 'SYNC'}
            </span>
          </div>
          <pre
            aria-hidden="true"
            className="font-mono text-[8px] leading-[1.02] text-[var(--term-accent)] tracking-normal select-none"
          >
            {mktCompactDigits}
          </pre>
        </div>
      </button>

      {/* Expandable Large 5-Row ASCII-Art Block-Digit Clock Popover */}
      <AnimatePresence>
        {open && (
          <motion.div
            role="dialog"
            aria-label="Large ASCII System Clock"
            initial={{ opacity: 0, scale: 0.96, y: -4 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: -4 }}
            transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
            className="absolute right-0 mt-2 w-[454px] max-w-[92vw] rounded-xl border border-[var(--term-border-strong)] bg-[var(--term-surface)] p-4 shadow-2xl space-y-3.5 z-50"
          >
            {/* Header + Market Venue Switcher + Copy */}
            <div className="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-[var(--term-border)]">
              <div className="flex items-center gap-1.5 text-xs font-semibold text-[var(--term-fg-bright)]">
                <Clock className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                <span>ASCII System Clock</span>
              </div>

              <div className="flex items-center gap-1.5">
                <div
                  className="inline-flex items-center rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
                  role="group"
                  aria-label="Market timezone venue"
                >
                  {VENUE_ORDER.map((id) => {
                    const active = venueId === id;
                    return (
                      <button
                        key={id}
                        type="button"
                        onClick={() => setVenueId(id)}
                        aria-pressed={active}
                        className={`rounded px-2 py-0.5 font-mono text-[10px] transition-colors cursor-pointer whitespace-nowrap ${
                          active
                            ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] font-semibold'
                            : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                        }`}
                      >
                        {id}
                      </button>
                    );
                  })}
                </div>

                <button
                  type="button"
                  onClick={() => void handleCopy()}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 font-mono text-[10px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap"
                >
                  {copied ? (
                    <>
                      <Check className="h-3 w-3 text-[var(--term-up)]" aria-hidden="true" />
                      <span className="text-[var(--term-up)]">Copied</span>
                    </>
                  ) : (
                    <>
                      <Copy className="h-3 w-3" aria-hidden="true" />
                      <span>Copy</span>
                    </>
                  )}
                </button>
              </div>
            </div>

            {/* UTC Large 5-Row Block-Digit Readout */}
            <div className="space-y-1.5">
              <div className="flex items-center justify-between font-mono text-[11px] tabular-nums">
                <span className="font-semibold text-[var(--term-fg-bright)]">
                  UTC · Coordinated Universal Time
                </span>
                <span className="text-[var(--term-fg-muted)]">{utc?.dateLabel ?? '--'}</span>
              </div>
              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3.5 py-2.5 overflow-x-auto">
                <pre className="font-mono text-[9.5px] sm:text-[10px] leading-[1.08] text-[var(--term-fg-bright)] tracking-normal select-all">
                  {utcLargeDigits}
                </pre>
              </div>
            </div>

            {/* Market Time Large 5-Row Block-Digit Readout */}
            <div className="space-y-1.5">
              <div className="flex flex-wrap items-center justify-between gap-2 font-mono text-[11px] tabular-nums">
                <div className="flex items-center gap-2">
                  <span className="font-semibold text-[var(--term-accent)]">{venue.label}</span>
                  <span aria-hidden="true" className="text-[var(--term-fg-muted)]">·</span>
                  <span
                    className={`font-semibold ${
                      session ? sessionToneClass(session.status) : 'text-[var(--term-fg-muted)]'
                    }`}
                  >
                    {session?.shortLabel ?? 'SYNC'}
                  </span>
                </div>
                <span className="text-[var(--term-fg-muted)]">{mkt?.dateLabel ?? '--'}</span>
              </div>
              <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] px-3.5 py-2.5 overflow-x-auto">
                <pre className="font-mono text-[9.5px] sm:text-[10px] leading-[1.08] text-[var(--term-accent)] tracking-normal select-all">
                  {mktLargeDigits}
                </pre>
              </div>
              <div className="flex items-center justify-between font-mono text-[10px] text-[var(--term-fg-muted)] pt-0.5">
                <span>{session?.detail ?? 'Synchronizing venue schedule...'}</span>
                <span>Crypto 24/7 Active</span>
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
