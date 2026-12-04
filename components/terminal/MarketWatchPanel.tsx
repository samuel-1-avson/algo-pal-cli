'use client';

import React, { useMemo, useState } from 'react';
import { RefreshCw, Search, Star } from 'lucide-react';
import type { AssetClass, MarketQuote } from '@/lib/types';

interface MarketWatchPanelProps {
  quotes: MarketQuote[];
  selectedSymbol: string;
  onSelectSymbol: (symbol: string) => void;
  assetFilter: AssetClass | 'ALL';
  onAssetFilterChange: (f: AssetClass | 'ALL') => void;
  watchlist: string[];
  onToggleWatchlist: (symbol: string) => void;
  loading: boolean;
  onRefresh: () => void;
}

const ASSET_TABS: { id: AssetClass | 'ALL'; label: string }[] = [
  { id: 'ALL', label: 'ALL' },
  { id: 'CRYPTO', label: 'CRYPTO' },
  { id: 'FOREX', label: 'FX' },
  { id: 'COMMODITIES', label: 'CMDTY' },
  { id: 'STOCKS', label: 'EQ' },
  { id: 'INDICES', label: 'IDX' },
];

function shortProvider(p: MarketQuote['provider']): string {
  if (p === 'HYPERLIQUID') return 'HL';
  if (p === 'KRAKEN') return 'KRK';
  if (p === 'YAHOO_FINANCE') return 'YHF';
  return 'ECB';
}

function formatQuotePrice(price: number | null, symbol: string): string {
  if (price === null || !Number.isFinite(price)) return 'UNAVAIL';
  if (symbol.includes('JPY')) return price.toFixed(3);
  if (price < 2) return price.toFixed(5);
  if (price < 50) return price.toFixed(3);
  if (price < 1000) return price.toFixed(2);
  return price.toLocaleString('en-US', { minimumFractionDigits: 1, maximumFractionDigits: 1 });
}

export default function MarketWatchPanel({
  quotes,
  selectedSymbol,
  onSelectSymbol,
  assetFilter,
  onAssetFilterChange,
  watchlist,
  onToggleWatchlist,
  loading,
  onRefresh,
}: MarketWatchPanelProps) {
  const [search, setSearch] = useState('');
  const [onlyWatchlist, setOnlyWatchlist] = useState(false);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return quotes.filter((item) => {
      if (onlyWatchlist && !watchlist.includes(item.symbol)) return false;
      if (assetFilter !== 'ALL' && item.assetClass !== assetFilter) return false;
      if (q && !item.symbol.toLowerCase().includes(q) && !item.name.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
  }, [quotes, assetFilter, search, onlyWatchlist, watchlist]);

  return (
    <section
      aria-label="Market Watch"
      className="flex flex-col rounded-xl overflow-hidden border border-[var(--term-border)] bg-[var(--term-surface)] h-[460px] lg:h-[620px]"
    >
      {/* Panel Header */}
      <div className="flex items-center justify-between border-b border-[var(--term-border)] bg-[var(--term-surface)] px-3 py-2">
        <h2 className="text-xs font-semibold text-[var(--term-fg-bright)]">
          Market Watch <span className="font-mono text-[var(--term-fg-muted)]">({filtered.length})</span>
        </h2>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => setOnlyWatchlist((v) => !v)}
            aria-pressed={onlyWatchlist}
            title="Toggle starred watchlist"
            className={`px-1 py-0.5 text-[10px] border cursor-pointer ${
              onlyWatchlist
                ? 'border-[var(--term-accent)] text-[var(--term-fg-bright)]'
                : 'border-[var(--term-border)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
            }`}
          >
            WATCH:{watchlist.length}
          </button>
          <button
            type="button"
            onClick={onRefresh}
            aria-label="Refresh Market Quotes"
            className="p-0.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
          >
            <RefreshCw className={`h-3 w-3 ${loading ? 'animate-spin' : ''}`} aria-hidden="true" />
          </button>
        </div>
      </div>

      {/* Asset Filter Tabs */}
      <div className="flex flex-wrap border-b border-[var(--term-border)] bg-[var(--term-bg)]">
        {ASSET_TABS.map((tab) => {
          const active = assetFilter === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              onClick={() => onAssetFilterChange(tab.id)}
              className={`px-2 py-1 text-[10px] font-semibold transition-colors cursor-pointer whitespace-nowrap ${
                active
                  ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] border-b-2 border-[var(--term-accent)]'
                  : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
              }`}
            >
              {tab.label}
            </button>
          );
        })}
      </div>

      {/* Search Filter */}
      <div className="flex items-center gap-1.5 border-b border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1">
        <Search className="h-3 w-3 text-[var(--term-fg-muted)] shrink-0" aria-hidden="true" />
        <input
          type="text"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder="Filter symbol (BTC, EUR, XAU, SPY)..."
          aria-label="Filter instruments"
          className="w-full bg-transparent text-[11px] text-[var(--term-fg)] placeholder:text-[var(--term-fg-muted)] focus:outline-none"
        />
      </div>

      {/* Table Header */}
      <div className="grid grid-cols-[16px_minmax(0,1fr)_64px_48px_24px] gap-1 border-b border-[var(--term-border)] px-2 py-1 text-[10px] text-[var(--term-fg-muted)]">
        <span aria-hidden="true" />
        <span>SYMBOL</span>
        <span className="text-right">LAST</span>
        <span className="text-right">24H%</span>
        <span className="text-right">SRC</span>
      </div>

      {/* Instrument List */}
      <div className="flex-1 overflow-y-auto divide-y divide-[var(--term-border)]/40">
        {loading && quotes.length === 0 ? (
          <div className="p-3 text-[11px] text-[var(--term-fg-muted)]">
            Connecting to Hyperliquid, Kraken & Yahoo feeds...
          </div>
        ) : filtered.length === 0 ? (
          <div className="p-3 text-[11px] text-[var(--term-fg-muted)]">
            No matching instruments. Clear filter or switch asset class.
          </div>
        ) : (
          filtered.map((q) => {
            const isSelected = q.symbol === selectedSymbol;
            const isStarred = watchlist.includes(q.symbol);
            const chg = q.changePct24h;
            const chgClass =
              chg === null
                ? 'text-[var(--term-fg-muted)]'
                : chg >= 0
                ? 'text-[var(--term-up)]'
                : 'text-[var(--term-down)]';
            const srcClass =
              q.status === 'LIVE'
                ? 'text-[var(--term-up)]'
                : q.status === 'DELAYED'
                ? 'text-[var(--term-warn)]'
                : 'text-[var(--term-down)]';

            return (
              <div
                key={q.symbol}
                className={`grid grid-cols-[16px_minmax(0,1fr)_64px_48px_24px] items-center gap-1 px-2 py-1 text-[11px] transition-colors ${
                  isSelected
                    ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)]'
                    : 'hover:bg-[var(--term-surface-alt)]/60'
                }`}
              >
                <button
                  type="button"
                  onClick={() => onToggleWatchlist(q.symbol)}
                  aria-label={isStarred ? `Remove ${q.symbol} from watchlist` : `Add ${q.symbol} to watchlist`}
                  className="text-[var(--term-fg-muted)] hover:text-[var(--term-accent)] cursor-pointer"
                >
                  <Star
                    className={`h-3 w-3 ${isStarred ? 'fill-[var(--term-accent)] text-[var(--term-accent)]' : ''}`}
                    aria-hidden="true"
                  />
                </button>

                <button
                  type="button"
                  onClick={() => onSelectSymbol(q.symbol)}
                  className="flex items-center gap-1 min-w-0 text-left cursor-pointer focus:outline-none focus-visible:underline"
                >
                  <span className="font-semibold font-mono truncate">{q.symbol}</span>
                  <span className="hidden 2xl:inline text-[9px] text-[var(--term-fg-muted)] shrink-0">
                    {q.instrumentType === 'INDEX'
                      ? 'IDX'
                      : q.instrumentType === 'PERPETUAL'
                      ? 'PERP'
                      : q.instrumentType === 'FUTURES'
                      ? 'FUT'
                      : q.instrumentType === 'FX_PAIR'
                      ? 'FX'
                      : q.instrumentType === 'EQUITY'
                      ? 'EQ'
                      : q.instrumentType}
                  </span>
                </button>

                <button
                  type="button"
                  onClick={() => onSelectSymbol(q.symbol)}
                  className="text-right font-medium cursor-pointer"
                  tabIndex={-1}
                >
                  {formatQuotePrice(q.price, q.symbol)}
                </button>

                <span className={`text-right ${chgClass}`}>
                  {chg === null ? '--' : `${chg >= 0 ? '+' : ''}${chg.toFixed(2)}%`}
                </span>

                <span
                  className={`text-right text-[10px] ${srcClass}`}
                  title={`${q.provider} · ${q.status} · ${q.sessionState} · ${q.latencyMs}ms`}
                >
                  {shortProvider(q.provider)}
                </span>
              </div>
            );
          })
        )}
      </div>

      {/* Footer Legend */}
      <div className="border-t border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 text-[10px] text-[var(--term-fg-muted)] flex items-center justify-between">
        <span>HL:LIVE · KRK:LIVE · YHF:DLY</span>
        <span>IDX=MONITOR ONLY</span>
      </div>
    </section>
  );
}
