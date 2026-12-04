'use client';

import React, { useEffect, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  ChevronDown,
  Monitor,
  Radio,
  Search,
  ShieldAlert,
  SlidersHorizontal,
  Terminal,
  Wallet,
} from 'lucide-react';
import type { FeedStatus, MarketQuote, ReportingCurrency, TerminalTheme } from '@/lib/types';
import AsciiSystemClock from './AsciiSystemClock';

interface TopStatusBarProps {
  selectedSymbol: string;
  selectedQuote: MarketQuote | null;
  theme: TerminalTheme;
  onThemeChange: (t: TerminalTheme) => void;
  strictAscii: boolean;
  onToggleAscii: () => void;
  crtEnabled: boolean;
  onToggleCrt: () => void;
  fontSize: 'sm' | 'md' | 'lg';
  onFontSizeChange: (s: 'sm' | 'md' | 'lg') => void;
  killSwitchActive: boolean;
  onToggleKillSwitch: () => void;
  onOpenPalette: () => void;
  feedStatus: FeedStatus;
  avgLatencyMs: number;
  connectedProviders: number;
  totalProviders: number;
  wsConnectedCount: number;
  wsTicks: number;
  equityUsd: number;
  dailyPnlPct: number;
  reportingCurrency: ReportingCurrency;
  fxRates: Record<string, number>;
  onCurrencyChange: (c: ReportingCurrency) => void;
}

const THEME_SWATCHES: { id: TerminalTheme; label: string; bg: string; accent: string }[] = [
  { id: 'obsidian', label: 'Obsidian', bg: '#08090c', accent: '#10b981' },
  { id: 'alabaster', label: 'Alabaster Light', bg: '#f6f7f9', accent: '#0f172a' },
  { id: 'amber', label: 'Amber CRT', bg: '#070604', accent: '#ff8c00' },
  { id: 'green', label: 'Phosphor', bg: '#030905', accent: '#00e676' },
  { id: 'mono', label: 'Mono Slate', bg: '#060606', accent: '#ffffff' },
  { id: 'cyber', label: 'Nordic Cyan', bg: '#04070d', accent: '#66e0ff' },
  { id: 'dos', label: 'DOS Blue', bg: '#000042', accent: '#55ffff' },
  { id: 'contrast', label: 'High Contrast', bg: '#000000', accent: '#ffff00' },
];

export default function TopStatusBar({
  selectedSymbol,
  selectedQuote,
  theme,
  onThemeChange,
  strictAscii,
  onToggleAscii,
  crtEnabled,
  onToggleCrt,
  fontSize,
  onFontSizeChange,
  killSwitchActive,
  onToggleKillSwitch,
  onOpenPalette,
  feedStatus,
  avgLatencyMs,
  connectedProviders,
  totalProviders,
  wsConnectedCount,
  wsTicks,
  equityUsd,
  dailyPnlPct,
  reportingCurrency,
  fxRates,
  onCurrencyChange,
}: TopStatusBarProps) {
  const [appearanceOpen, setAppearanceOpen] = useState(false);
  const [walletAddr, setWalletAddr] = useState<string | null>(null);
  const [walletHint, setWalletHint] = useState<string | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!appearanceOpen) return;
    const onDocClick = (e: MouseEvent) => {
      if (popoverRef.current && !popoverRef.current.contains(e.target as Node)) {
        setAppearanceOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setAppearanceOpen(false);
    };
    document.addEventListener('mousedown', onDocClick);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocClick);
      document.removeEventListener('keydown', onKey);
    };
  }, [appearanceOpen]);

  const handleWalletConnect = async () => {
    const eth = (
      window as unknown as { ethereum?: { request: (args: { method: string }) => Promise<string[]> } }
    ).ethereum;
    if (!eth) {
      setWalletHint('No Web3 extension');
      return;
    }
    try {
      const accounts = await eth.request({ method: 'eth_requestAccounts' });
      if (accounts?.[0]) {
        setWalletAddr(accounts[0]);
        setWalletHint(null);
      }
    } catch {
      setWalletHint('Rejected');
    }
  };

  const rate = fxRates[reportingCurrency] ?? 1;
  const displayEquity = equityUsd * rate;
  const currSymbol =
    reportingCurrency === 'EUR'
      ? '€'
      : reportingCurrency === 'GBP'
      ? '£'
      : reportingCurrency === 'GHS'
      ? 'GH₵ '
      : '$';

  const statusTone =
    feedStatus === 'LIVE'
      ? 'text-[var(--term-up)]'
      : feedStatus === 'DELAYED' || feedStatus === 'STALE'
      ? 'text-[var(--term-warn)]'
      : 'text-[var(--term-down)]';

  const activePrice = selectedQuote?.price ?? null;
  const activeChg = selectedQuote?.changePct24h ?? null;

  return (
    <header className="sticky top-0 z-40 w-full border-b border-[var(--term-border)] bg-[var(--term-surface)]/95 backdrop-blur-md px-4 h-14 flex items-center justify-between gap-4 select-none">
      {/* Zone 1: Minimal Brand Wordmark + Active Instrument Quick Switcher */}
      <div className="flex items-center gap-4 min-w-0 shrink-0">
        <div className="flex items-center gap-2 font-semibold tracking-tight text-sm text-[var(--term-fg-bright)] whitespace-nowrap shrink-0">
          <Terminal className="h-4 w-4 text-[var(--term-accent)]" aria-hidden={true} />
          <span>QUANT//OS</span>
        </div>

        <span className="h-4 w-px bg-[var(--term-border)] hidden sm:block" aria-hidden="true" />

        <button
          type="button"
          onClick={onOpenPalette}
          title="Switch instrument or jump anywhere (⌘K)"
          className="hidden sm:inline-flex items-center gap-2 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-xs hover:border-[var(--term-border-strong)] transition-colors cursor-pointer whitespace-nowrap"
        >
          <span className="font-semibold text-[var(--term-fg-bright)]">{selectedSymbol}</span>
          {activePrice !== null && (
            <span className="font-mono text-[11px] text-[var(--term-fg)]">
              {activePrice.toLocaleString('en-US', { maximumFractionDigits: activePrice < 10 ? 4 : 2 })}
            </span>
          )}
          {activeChg !== null && (
            <span
              className={`font-mono text-[11px] ${
                activeChg >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'
              }`}
            >
              {activeChg >= 0 ? '+' : ''}
              {activeChg.toFixed(2)}%
            </span>
          )}
          <ChevronDown className="h-3 w-3 text-[var(--term-fg-muted)]" aria-hidden={true} />
        </button>
      </div>

      {/* Zone 2: Quiet Unboxed Live Telemetry & Paper Equity */}
      <div className="hidden lg:flex items-center gap-3 text-xs text-[var(--term-fg-muted)] whitespace-nowrap">
        <span className="font-medium text-[var(--term-warn)]">Paper Mode</span>
        <span aria-hidden="true">·</span>
        <span className="inline-flex items-center gap-1.5" title={`Providers ${connectedProviders}/${totalProviders} (${avgLatencyMs}ms)`}>
          <Radio
            className={`h-3 w-3 ${wsConnectedCount > 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-fg-muted)]'}`}
            aria-hidden={true}
          />
          <span className={`font-medium ${statusTone}`}>
            {wsConnectedCount > 0 ? `Live (${wsTicks})` : feedStatus}
          </span>
        </span>
        <span aria-hidden="true">·</span>
        <div className="inline-flex items-center gap-1.5">
          <span>Equity</span>
          <span className="font-mono font-semibold text-[var(--term-fg-bright)]">
            {currSymbol}
            {displayEquity.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
          </span>
          <span className={`font-mono text-[11px] ${dailyPnlPct >= 0 ? 'text-[var(--term-up)]' : 'text-[var(--term-down)]'}`}>
            {dailyPnlPct >= 0 ? '+' : ''}
            {dailyPnlPct.toFixed(2)}%
          </span>
          <select
            aria-label="Reporting currency"
            value={reportingCurrency}
            onChange={(e) => onCurrencyChange(e.target.value as ReportingCurrency)}
            className="bg-transparent font-mono text-[11px] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] focus:outline-none cursor-pointer"
          >
            <option value="USD" className="bg-[var(--term-surface)] text-[var(--term-fg)]">USD</option>
            <option value="EUR" className="bg-[var(--term-surface)] text-[var(--term-fg)]">EUR</option>
            <option value="GBP" className="bg-[var(--term-surface)] text-[var(--term-fg)]">GBP</option>
            <option value="GHS" className="bg-[var(--term-surface)] text-[var(--term-fg)]">GHS</option>
          </select>
        </div>
        <span className="hidden lg:inline" aria-hidden="true">·</span>
        <AsciiSystemClock strictAscii={strictAscii} />
      </div>

      {/* Zone 3: Spotlight Trigger, Clean Appearance Popover & Kill Switch */}
      <div className="flex items-center gap-2 shrink-0">
        <button
          type="button"
          onClick={onOpenPalette}
          aria-label="Open Quick Jump Command Palette"
          className="md:hidden inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 text-xs text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
        >
          <Search className="h-3.5 w-3.5" aria-hidden={true} />
        </button>

        {/* Appearance & Preferences Popover */}
        <div className="relative" ref={popoverRef}>
          <button
            type="button"
            onClick={() => setAppearanceOpen((v) => !v)}
            aria-expanded={appearanceOpen}
            aria-label="Display theme and workspace preferences"
            className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs font-medium transition-colors cursor-pointer whitespace-nowrap ${
              appearanceOpen
                ? 'border-[var(--term-border-strong)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)]'
            }`}
          >
            <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden={true} />
            <span className="hidden sm:inline">Display</span>
          </button>

          <AnimatePresence>
            {appearanceOpen && (
              <motion.div
                initial={{ opacity: 0, scale: 0.96, y: -4 }}
                animate={{ opacity: 1, scale: 1, y: 0 }}
                exit={{ opacity: 0, scale: 0.97, y: -4 }}
                transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
                className="absolute right-0 mt-2 w-72 rounded-xl border border-[var(--term-border-strong)] bg-[var(--term-surface)] p-3.5 shadow-2xl space-y-3.5 z-50"
              >
                {/* Theme Grid */}
                <div className="space-y-1.5">
                  <div className="text-[11px] font-medium text-[var(--term-fg-muted)]">
                    Color Theme
                  </div>
                  <div className="grid grid-cols-2 gap-1.5">
                    {THEME_SWATCHES.map((sw) => {
                      const active = theme === sw.id;
                      return (
                        <button
                          key={sw.id}
                          type="button"
                          onClick={() => onThemeChange(sw.id)}
                          className={`flex items-center gap-2 rounded-md border px-2 py-1.5 text-left text-xs transition-colors cursor-pointer ${
                            active
                              ? 'border-[var(--term-accent)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] font-medium'
                              : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
                          }`}
                        >
                          <span
                            className="h-3.5 w-3.5 rounded-full border border-white/20 shrink-0 flex items-center justify-center"
                            style={{ backgroundColor: sw.bg }}
                            aria-hidden="true"
                          >
                            <span
                              className="h-1.5 w-1.5 rounded-full"
                              style={{ backgroundColor: sw.accent }}
                            />
                          </span>
                          <span className="truncate">{sw.label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>

                {/* Display Toggles */}
                <div className="space-y-1.5 border-t border-[var(--term-border)] pt-3">
                  <div className="text-[11px] font-medium text-[var(--term-fg-muted)]">
                    Rendering &amp; Scale
                  </div>
                  <div className="grid grid-cols-2 gap-1.5">
                    <button
                      type="button"
                      onClick={onToggleAscii}
                      aria-pressed={strictAscii}
                      className={`rounded-md border px-2 py-1.5 text-xs transition-colors cursor-pointer ${
                        strictAscii
                          ? 'border-[var(--term-accent)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] font-medium'
                          : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                      }`}
                    >
                      ASCII: {strictAscii ? 'On' : 'Off'}
                    </button>
                    <button
                      type="button"
                      onClick={onToggleCrt}
                      aria-pressed={crtEnabled}
                      className={`inline-flex items-center justify-center gap-1.5 rounded-md border px-2 py-1.5 text-xs transition-colors cursor-pointer ${
                        crtEnabled
                          ? 'border-[var(--term-accent)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] font-medium'
                          : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                      }`}
                    >
                      <Monitor className="h-3 w-3" aria-hidden={true} />
                      <span>CRT: {crtEnabled ? 'On' : 'Off'}</span>
                    </button>
                  </div>

                  <div className="flex items-center justify-between pt-1">
                    <span className="text-xs text-[var(--term-fg-muted)]">Text Density</span>
                    <div className="inline-flex rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5">
                      {(['sm', 'md', 'lg'] as const).map((sz) => (
                        <button
                          key={sz}
                          type="button"
                          onClick={() => onFontSizeChange(sz)}
                          className={`rounded px-2 py-0.5 text-[11px] uppercase cursor-pointer transition-colors ${
                            fontSize === sz
                              ? 'bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)] font-semibold'
                              : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                          }`}
                        >
                          {sz}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>

                {/* Read-Only Web3 Wallet */}
                <div className="border-t border-[var(--term-border)] pt-3">
                  <button
                    type="button"
                    onClick={handleWalletConnect}
                    className="w-full inline-flex items-center justify-between rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1.5 text-xs text-[var(--term-fg)] hover:border-[var(--term-border-strong)] cursor-pointer"
                  >
                    <span className="inline-flex items-center gap-1.5">
                      <Wallet className="h-3.5 w-3.5 text-[var(--term-fg-muted)]" aria-hidden={true} />
                      <span>MetaMask (Read-Only)</span>
                    </span>
                    <span className="font-mono text-[10px] text-[var(--term-fg-muted)]">
                      {walletAddr
                        ? `${walletAddr.slice(0, 6)}..${walletAddr.slice(-4)}`
                        : walletHint ?? 'Connect'}
                    </span>
                  </button>
                </div>
              </motion.div>
            )}
          </AnimatePresence>
        </div>

        {/* Emergency Kill Switch */}
        <button
          type="button"
          onClick={onToggleKillSwitch}
          aria-label={killSwitchActive ? 'Reset Global Kill Switch' : 'Activate Global Kill Switch'}
          className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs font-semibold transition-colors cursor-pointer whitespace-nowrap ${
            killSwitchActive
              ? 'border-[var(--term-down)] bg-[var(--term-down)] text-white'
              : 'border-[var(--term-down)]/60 bg-[var(--term-bg)] text-[var(--term-down)] hover:bg-[var(--term-down)] hover:text-white'
          }`}
        >
          <ShieldAlert className="h-3.5 w-3.5" aria-hidden={true} />
          <span>{killSwitchActive ? 'Kill Armed' : 'Kill Switch'}</span>
        </button>
      </div>
    </header>
  );
}
