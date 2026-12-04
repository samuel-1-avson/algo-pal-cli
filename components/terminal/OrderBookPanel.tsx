'use client';

import React from 'react';
import type { Instrument, MarketQuote, OrderBookSnapshot } from '@/lib/types';
import { formatChartPrice } from '@/lib/terminal/ascii-chart';

interface OrderBookPanelProps {
  instrument: Instrument | null;
  quote: MarketQuote | null;
  orderBook: OrderBookSnapshot | null;
  strictAscii: boolean;
  loading: boolean;
}

function depthBar(ratio: number, strictAscii: boolean): string {
  const len = Math.max(1, Math.min(10, Math.round(ratio * 10)));
  const ch = strictAscii ? '=' : '▓';
  return ch.repeat(len);
}

export default function OrderBookPanel({
  instrument,
  quote,
  orderBook,
  strictAscii,
  loading,
}: OrderBookPanelProps) {
  const precision = instrument?.pricePrecision ?? 2;
  const maxAskTotal = orderBook?.asks.length ? orderBook.asks[orderBook.asks.length - 1].total : 1;
  const maxBidTotal = orderBook?.bids.length ? orderBook.bids[orderBook.bids.length - 1].total : 1;
  const maxDepth = Math.max(maxAskTotal, maxBidTotal, 1e-9);

  const asksDisplay = [...(orderBook?.asks.slice(0, 8) ?? [])].reverse();
  const bidsDisplay = orderBook?.bids.slice(0, 8) ?? [];

  const imb = orderBook?.imbalanceRatio ?? null;
  const imbPct = imb !== null ? Math.round(((imb + 1) / 2) * 100) : 50;

  return (
    <section
      aria-label="Order Book and Market Depth"
      className="flex flex-col rounded-xl overflow-hidden border border-[var(--term-border)] bg-[var(--term-surface)] lg:h-[620px]"
    >
      {/* Header */}
      <div className="flex items-center justify-between border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3 py-2">
        <h2 className="text-xs font-semibold text-[var(--term-fg-bright)]">
          Order Book <span className="font-mono text-[var(--term-fg-muted)]">· {instrument?.symbol ?? 'BTC/USD'}</span>
        </h2>
        <span
          className={`text-[10px] font-semibold ${
            orderBook?.status === 'LIVE'
              ? 'text-[var(--term-up)]'
              : orderBook?.status === 'UNAVAILABLE'
              ? 'text-[var(--term-warn)]'
              : 'text-[var(--term-down)]'
          }`}
        >
          {orderBook?.status ?? (loading ? 'SYNC' : 'OFFLINE')}
        </span>
      </div>

      {/* Order Book Content */}
      {orderBook && orderBook.status === 'LIVE' && bidsDisplay.length > 0 ? (
        <div className="flex-1 flex flex-col justify-between p-2 text-[11px]">
          <div>
            {/* Column Headers */}
            <div className="grid grid-cols-[1fr_64px_62px] text-[10px] text-[var(--term-fg-muted)] border-b border-[var(--term-border)] pb-1 mb-1">
              <span>PRICE</span>
              <span className="text-right">SIZE</span>
              <span className="text-right">DEPTH</span>
            </div>

            {/* ASKS (red, lowest ask at bottom near spread) */}
            <div className="space-y-0.5">
              {asksDisplay.map((lvl, idx) => (
                <div key={`a-${idx}`} className="grid grid-cols-[1fr_64px_62px] items-center">
                  <span className="text-[var(--term-down)]">{formatChartPrice(lvl.price, precision)}</span>
                  <span className="text-right text-[var(--term-fg)]">{lvl.size.toFixed(3)}</span>
                  <span className="text-right text-[var(--term-down)]/75 text-[10px]">
                    {depthBar(lvl.total / maxDepth, strictAscii)}
                  </span>
                </div>
              ))}
            </div>

            {/* Spread Divider */}
            <div className="my-1.5 border-y border-[var(--term-border-strong)] bg-[var(--term-bg)] px-1.5 py-1 flex items-center justify-between text-[10px]">
              <span className="text-[var(--term-fg-bright)] font-semibold">
                SPREAD:{' '}
                {orderBook.spreadAbs !== null ? formatChartPrice(orderBook.spreadAbs, precision) : '--'}
              </span>
              <span className="text-[var(--term-warn)]">
                {orderBook.spreadBps !== null ? `${orderBook.spreadBps.toFixed(2)} bps` : '--'}
              </span>
            </div>

            {/* BIDS (green, highest bid at top near spread) */}
            <div className="space-y-0.5">
              {bidsDisplay.map((lvl, idx) => (
                <div key={`b-${idx}`} className="grid grid-cols-[1fr_64px_62px] items-center">
                  <span className="text-[var(--term-up)]">{formatChartPrice(lvl.price, precision)}</span>
                  <span className="text-right text-[var(--term-fg)]">{lvl.size.toFixed(3)}</span>
                  <span className="text-right text-[var(--term-up)]/75 text-[10px]">
                    {depthBar(lvl.total / maxDepth, strictAscii)}
                  </span>
                </div>
              ))}
            </div>
          </div>

          {/* Imbalance & Venue Derivatives Metadata */}
          <div className="mt-2 pt-1.5 border-t border-[var(--term-border)] space-y-1 text-[10px]">
            <div className="flex items-center justify-between">
              <span className="text-[var(--term-fg-muted)]">TOP-5 IMBALANCE</span>
              <span className={imbPct >= 50 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}>
                BID {imbPct}% / ASK {100 - imbPct}%
              </span>
            </div>
            <div className="flex h-1.5 w-full bg-[var(--term-down)]/40">
              <div
                className="bg-[var(--term-up)] h-full"
                style={{ width: `${imbPct}%` }}
              />
            </div>

            {quote?.fundingRate !== undefined && quote?.fundingRate !== null && (
              <div className="flex items-center justify-between pt-0.5">
                <span className="text-[var(--term-fg-muted)]">FUNDING (1H)</span>
                <span className={quote.fundingRate >= 0 ? 'text-[var(--term-warn)]' : 'text-[var(--term-up)]'}>
                  {(quote.fundingRate * 100).toFixed(4)}%
                </span>
              </div>
            )}
            {quote?.openInterest !== undefined && quote?.openInterest !== null && (
              <div className="flex items-center justify-between">
                <span className="text-[var(--term-fg-muted)]">OPEN INTEREST</span>
                <span className="text-[var(--term-fg)]">
                  {quote.openInterest.toLocaleString('en-US', { maximumFractionDigits: 1 })}{' '}
                  {instrument?.baseCurrency}
                </span>
              </div>
            )}
            <div className="flex items-center justify-between text-[var(--term-fg-muted)]">
              <span>SRC: {orderBook.provider}</span>
              <span>{orderBook.latencyMs}ms</span>
            </div>
          </div>
        </div>
      ) : (
        <div className="flex-1 flex flex-col justify-between p-2.5 text-[11px]">
          <div className="space-y-2">
            <div className="border border-[var(--term-warn)]/60 bg-[var(--term-bg)] p-2 text-[10px] text-[var(--term-warn)]">
              L2 ORDER BOOK UNAVAILABLE FOR THIS PROVIDER.
              <div className="mt-1 text-[var(--term-fg-muted)]">
                {orderBook?.note ??
                  orderBook?.error ??
                  'No order book feed available. Displaying genuine session quote telemetry instead.'}
              </div>
            </div>

            {quote && (
              <div className="space-y-1.5 border border-[var(--term-border)] bg-[var(--term-bg)] p-2 text-[11px]">
                <div className="flex justify-between">
                  <span className="text-[var(--term-fg-muted)]">EXCHANGE</span>
                  <span className="text-[var(--term-fg-bright)]">{quote.exchange}</span>
                </div>
                <div className="flex justify-between">
                  <span className="text-[var(--term-fg-muted)]">SESSION</span>
                  <span className="text-[var(--term-fg)]">{quote.sessionState}</span>
                </div>
                <div className="flex justify-between">
                  <span className="text-[var(--term-fg-muted)]">PREV CLOSE</span>
                  <span className="text-[var(--term-fg)]">
                    {quote.prevClose !== null ? formatChartPrice(quote.prevClose, precision) : '--'}
                  </span>
                </div>
                <div className="flex justify-between">
                  <span className="text-[var(--term-fg-muted)]">DAY HIGH</span>
                  <span className="text-[var(--term-up)]">
                    {quote.high24h !== null ? formatChartPrice(quote.high24h, precision) : '--'}
                  </span>
                </div>
                <div className="flex justify-between">
                  <span className="text-[var(--term-fg-muted)]">DAY LOW</span>
                  <span className="text-[var(--term-down)]">
                    {quote.low24h !== null ? formatChartPrice(quote.low24h, precision) : '--'}
                  </span>
                </div>
                <div className="flex justify-between">
                  <span className="text-[var(--term-fg-muted)]">24H VOLUME</span>
                  <span className="text-[var(--term-fg)]">
                    {quote.volume24h !== null
                      ? quote.volume24h.toLocaleString('en-US', { maximumFractionDigits: 0 })
                      : '--'}
                  </span>
                </div>
                {quote.tradableNote && (
                  <div className="pt-1 border-t border-[var(--term-border)] text-[10px] text-[var(--term-fg-muted)]">
                    {quote.tradableNote}
                  </div>
                )}
              </div>
            )}
          </div>

          <div className="border-t border-[var(--term-border)] pt-1.5 text-[10px] text-[var(--term-fg-muted)] flex justify-between">
            <span>PROVIDER: {quote?.provider ?? '--'}</span>
            <span>ZERO FABRICATED DEPTH</span>
          </div>
        </div>
      )}
    </section>
  );
}
