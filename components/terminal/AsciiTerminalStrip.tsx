'use client';

import React, { useMemo, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { ChevronDown, ChevronUp, MessageSquareText, Terminal } from 'lucide-react';
import type {
  Candle,
  IndicatorSnapshot,
  MarketQuote,
  OrderBookSnapshot,
  PortfolioState,
  Timeframe,
} from '@/lib/types';
import {
  normalizeImbalanceToBidShare,
  renderAsciiMarketSummaryTable,
  renderAsciiProgressBar,
  renderAsciiSparkline,
  renderAsciiTelemetryCard,
  renderCompactAsciiLogo,
} from '@/lib/terminal/ascii-art';

interface AsciiTerminalStripProps {
  symbol: string;
  timeframe: Timeframe;
  quote: MarketQuote | null;
  quotes: MarketQuote[];
  candles: Candle[];
  indicators: IndicatorSnapshot | null;
  orderBook: OrderBookSnapshot | null;
  portfolio: PortfolioState | null;
  strictAscii: boolean;
  onOpenAiDrawer: () => void;
}

export default function AsciiTerminalStrip({
  symbol,
  timeframe,
  quote,
  quotes,
  candles,
  indicators,
  orderBook,
  portfolio,
  strictAscii,
  onOpenAiDrawer,
}: AsciiTerminalStripProps) {
  const [expanded, setExpanded] = useState(false);

  const logo = useMemo(() => renderCompactAsciiLogo(strictAscii), [strictAscii]);

  const priceSpark = useMemo(() => {
    const closes = candles.slice(-28).map((c) => c.close);
    return closes.length > 0 ? renderAsciiSparkline(closes, strictAscii) : strictAscii ? '........' : '────────';
  }, [candles, strictAscii]);

  const rsiVal = indicators?.latest.rsi14 ?? null;
  const rsiBar = useMemo(
    () => renderAsciiProgressBar(rsiVal ?? 50, 0, 100, 10, strictAscii),
    [rsiVal, strictAscii]
  );

  const bidShare = normalizeImbalanceToBidShare(orderBook?.imbalanceRatio);
  const imbBar = useMemo(
    () => renderAsciiProgressBar(bidShare, 0, 1, 10, strictAscii),
    [bidShare, strictAscii]
  );

  const telemetryCard = useMemo(
    () =>
      expanded
        ? renderAsciiTelemetryCard({
            symbol,
            timeframe,
            quote,
            indicators,
            orderBook,
            portfolio,
            strictAscii,
          })
        : '',
    [expanded, symbol, timeframe, quote, indicators, orderBook, portfolio, strictAscii]
  );

  const marketTable = useMemo(
    () => (expanded ? renderAsciiMarketSummaryTable(quotes, strictAscii, 8) : ''),
    [expanded, quotes, strictAscii]
  );

  const chg = quote?.changePct24h ?? null;
  const chgClass =
    chg === null
      ? 'text-[var(--term-fg-muted)]'
      : chg >= 0
      ? 'text-[var(--term-up)]'
      : 'text-[var(--term-down)]';

  return (
    <section
      aria-label="ASCII Terminal Telemetry Strip"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] overflow-hidden"
    >
      {/* Compact Minimalist TUI Ribbon */}
      <div className="flex flex-wrap items-center justify-between gap-4 px-4 py-2.5 bg-[var(--term-bg)]/60">
        <div className="flex items-center gap-4 min-w-0">
          <pre
            aria-hidden="true"
            className="hidden sm:block font-mono text-[8px] leading-[1.08] text-[var(--term-accent)] select-none shrink-0"
          >
            {logo}
          </pre>
          <div className="h-7 w-px bg-[var(--term-border)] hidden sm:block shrink-0" aria-hidden="true" />
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-mono text-[11px] min-w-0">
            <span className="flex items-center gap-1.5">
              <span className="text-[var(--term-fg-muted)]">PULSE</span>
              <span className="text-[var(--term-fg-bright)] font-semibold">{symbol}</span>
              <span className={chgClass} title={`Trailing 28 ${timeframe} closes`}>
                {priceSpark}
              </span>
            </span>

            <span className="hidden md:flex items-center gap-1.5 text-[var(--term-fg-muted)]">
              <span>RSI</span>
              <span className="text-[var(--term-info)]">{rsiBar}</span>
              <span className="text-[var(--term-fg-bright)]">
                {rsiVal !== null ? rsiVal.toFixed(1) : '--'}
              </span>
            </span>

            <span className="hidden xl:flex items-center gap-1.5 text-[var(--term-fg-muted)]">
              <span>L2</span>
              <span className="text-[var(--term-up)]">{imbBar}</span>
              <span className="text-[var(--term-fg)]">{Math.round(bidShare * 100)}%B</span>
            </span>
          </div>
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={onOpenAiDrawer}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1 text-xs font-medium text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] transition-colors cursor-pointer whitespace-nowrap"
          >
            <MessageSquareText className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
            <span>AI Terminal</span>
            <kbd className="hidden sm:inline font-mono text-[10px] text-[var(--term-fg-muted)]">⌘J</kbd>
          </button>

          <button
            type="button"
            onClick={() => setExpanded((v) => !v)}
            aria-expanded={expanded}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] px-2.5 py-1 text-xs font-medium text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap"
          >
            <Terminal className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{expanded ? 'Hide ASCII HUD' : 'ASCII HUD'}</span>
            {expanded ? (
              <ChevronUp className="h-3.5 w-3.5" aria-hidden="true" />
            ) : (
              <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
            )}
          </button>
        </div>
      </div>

      {/* Expandable Full ASCII Telemetry & Market Pulse Deck */}
      <AnimatePresence initial={false}>
        {expanded && (
          <motion.div
            initial={{ opacity: 0, y: -6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -6 }}
            transition={{ duration: 0.18, ease: [0.16, 1, 0.3, 1] }}
            className="border-t border-[var(--term-border)] bg-[var(--term-bg)] px-4 py-3 grid grid-cols-1 xl:grid-cols-2 gap-4 overflow-x-auto"
          >
            <div className="min-w-0">
              <div className="text-[10px] font-mono text-[var(--term-fg-muted)] mb-1.5">
                ┌─ ACTIVE INSTRUMENT TELEMETRY ({symbol} · {timeframe})
              </div>
              <pre className="font-mono text-[11px] leading-[1.35] text-[var(--term-fg)] overflow-x-auto select-all">
                {telemetryCard}
              </pre>
            </div>

            <div className="min-w-0">
              <div className="text-[10px] font-mono text-[var(--term-fg-muted)] mb-1.5">
                ┌─ MULTI-ASSET LIVE MARKET PULSE (TOP 8)
              </div>
              <pre className="font-mono text-[11px] leading-[1.45] text-[var(--term-fg)] overflow-x-auto select-all">
                {marketTable}
              </pre>
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </section>
  );
}
