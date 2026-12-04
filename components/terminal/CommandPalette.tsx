'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import {
  Activity,
  CandlestickChart,
  CornerDownLeft,
  FlaskConical,
  Newspaper,
  Palette,
  Search,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  X,
} from 'lucide-react';
import type { MarketQuote, TerminalTheme } from '@/lib/types';
import type { WorkspaceId } from './WorkspaceNavRail';

interface PaletteAction {
  id: string;
  section: 'Workspaces' | 'Instruments' | 'Themes' | 'Actions';
  label: string;
  hint?: string;
  valueText?: string;
  valueTone?: 'up' | 'down' | 'muted';
  icon: React.ComponentType<{ className?: string; 'aria-hidden'?: boolean }>;
  onSelect: () => void;
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  quotes: MarketQuote[];
  activeWorkspace: WorkspaceId;
  activeTheme: TerminalTheme;
  strictAscii: boolean;
  killSwitchActive: boolean;
  onSelectWorkspace: (ws: WorkspaceId) => void;
  onSelectSymbol: (symbol: string) => void;
  onThemeChange: (theme: TerminalTheme) => void;
  onToggleAscii: () => void;
  onToggleKillSwitch: () => void;
}

const THEME_OPTIONS: { id: TerminalTheme; label: string; hint: string }[] = [
  { id: 'obsidian', label: 'Obsidian Minimal', hint: 'Calm dark charcoal + emerald' },
  { id: 'alabaster', label: 'Alabaster Light', hint: 'Crisp institutional paper white' },
  { id: 'amber', label: 'Amber Terminal', hint: 'Classic phosphor amber CRT' },
  { id: 'green', label: 'Phosphor Green', hint: 'Retro green terminal' },
  { id: 'mono', label: 'Monochrome Slate', hint: 'Pure grayscale contrast' },
  { id: 'cyber', label: 'Nordic Cyan', hint: 'Deep marine cyan + amber' },
  { id: 'contrast', label: 'High Contrast', hint: 'WCAG AAA accessibility' },
];

export default function CommandPalette({
  open,
  onClose,
  quotes,
  activeWorkspace,
  activeTheme,
  strictAscii,
  killSwitchActive,
  onSelectWorkspace,
  onSelectSymbol,
  onThemeChange,
  onToggleAscii,
  onToggleKillSwitch,
}: CommandPaletteProps) {
  const [query, setQuery] = useState('');
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const t = setTimeout(() => {
      setQuery('');
      setActiveIndex(0);
      inputRef.current?.focus();
    }, 20);
    return () => clearTimeout(t);
  }, [open]);

  const actions = useMemo<PaletteAction[]>(() => {
    const list: PaletteAction[] = [
      {
        id: 'ws-research',
        section: 'Workspaces',
        label: 'Research Lab',
        hint: 'Indicator visualizers, YAML editor, backtests & Monte Carlo',
        valueText: activeWorkspace === 'RESEARCH' ? 'Active' : '1',
        icon: FlaskConical,
        onSelect: () => onSelectWorkspace('RESEARCH'),
      },
      {
        id: 'ws-markets',
        section: 'Workspaces',
        label: 'Markets',
        hint: '33 live instruments, ASCII candlestick chart & order book',
        valueText: activeWorkspace === 'MARKETS' ? 'Active' : '2',
        icon: CandlestickChart,
        onSelect: () => onSelectWorkspace('MARKETS'),
      },
      {
        id: 'ws-execution',
        section: 'Workspaces',
        label: 'Execution & OMS',
        hint: 'Paper order ticket, positions, equity curve & automated bots',
        valueText: activeWorkspace === 'EXECUTION' ? 'Active' : '3',
        icon: Activity,
        onSelect: () => onSelectWorkspace('EXECUTION'),
      },
      {
        id: 'ws-intel',
        section: 'Workspaces',
        label: 'Intelligence Hub',
        hint: 'Official news, Gemini AI copilot, scanner & macro calendar',
        valueText: activeWorkspace === 'INTELLIGENCE' ? 'Active' : '4',
        icon: Newspaper,
        onSelect: () => onSelectWorkspace('INTELLIGENCE'),
      },
      {
        id: 'ws-gov',
        section: 'Workspaces',
        label: 'Governance & Risk',
        hint: 'Pre-trade risk policy, operator RBAC & SQLite audit trail',
        valueText: activeWorkspace === 'GOVERNANCE' ? 'Active' : '5',
        icon: ShieldCheck,
        onSelect: () => onSelectWorkspace('GOVERNANCE'),
      },
      {
        id: 'act-ascii',
        section: 'Actions',
        label: strictAscii ? 'Disable Strict ASCII Mode' : 'Enable Strict ASCII Mode',
        hint: 'Switch charts & indicator visualizers to 7-bit ASCII glyphs',
        icon: Terminal,
        onSelect: onToggleAscii,
      },
      {
        id: 'act-kill',
        section: 'Actions',
        label: killSwitchActive ? 'Disarm Global Kill Switch' : 'Arm Global Kill Switch',
        hint: 'Halt new risk-increasing paper orders immediately',
        valueText: killSwitchActive ? 'ARMED' : 'NOMINAL',
        valueTone: killSwitchActive ? 'down' : 'up',
        icon: ShieldAlert,
        onSelect: onToggleKillSwitch,
      },
    ];

    for (const q of quotes) {
      const chg = q.changePct24h;
      list.push({
        id: `sym-${q.symbol}`,
        section: 'Instruments',
        label: q.symbol,
        hint: `${q.name} · ${q.provider}`,
        valueText:
          q.price !== null
            ? `${q.price.toLocaleString('en-US', { maximumFractionDigits: q.price < 10 ? 4 : 2 })}${
                chg !== null ? ` (${chg >= 0 ? '+' : ''}${chg.toFixed(2)}%)` : ''
              }`
            : '--',
        valueTone: chg === null ? 'muted' : chg >= 0 ? 'up' : 'down',
        icon: CandlestickChart,
        onSelect: () => {
          onSelectSymbol(q.symbol);
        },
      });
    }

    for (const t of THEME_OPTIONS) {
      list.push({
        id: `theme-${t.id}`,
        section: 'Themes',
        label: `Theme: ${t.label}`,
        hint: t.hint,
        valueText: activeTheme === t.id ? 'Active' : undefined,
        icon: Palette,
        onSelect: () => onThemeChange(t.id),
      });
    }

    return list;
  }, [
    quotes,
    activeWorkspace,
    activeTheme,
    strictAscii,
    killSwitchActive,
    onSelectWorkspace,
    onSelectSymbol,
    onThemeChange,
    onToggleAscii,
    onToggleKillSwitch,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) {
      // Show Workspaces + top 6 instruments + quick actions by default
      return [
        ...actions.filter((a) => a.section === 'Workspaces'),
        ...actions.filter((a) => a.section === 'Instruments').slice(0, 6),
        ...actions.filter((a) => a.section === 'Actions'),
      ];
    }
    return actions
      .filter(
        (a) =>
          a.label.toLowerCase().includes(q) ||
          (a.hint && a.hint.toLowerCase().includes(q)) ||
          a.section.toLowerCase().includes(q)
      )
      .slice(0, 14);
  }, [actions, query]);

  const clampedIndex = filtered.length > 0 ? Math.min(activeIndex, filtered.length - 1) : 0;

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      onClose();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActiveIndex((prev) => (filtered.length > 0 ? (prev + 1) % filtered.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActiveIndex((prev) => (filtered.length > 0 ? (prev - 1 + filtered.length) % filtered.length : 0));
    } else if (e.key === 'Enter' && filtered[clampedIndex]) {
      e.preventDefault();
      filtered[clampedIndex].onSelect();
      onClose();
    }
  };

  return (
    <AnimatePresence>
      {open && (
        <motion.div
          role="dialog"
          aria-modal="true"
          aria-label="Quick Jump and Command Palette"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
          onClick={onClose}
          className="fixed inset-0 z-50 flex items-start justify-center bg-black/55 backdrop-blur-[4px] pt-[11vh] px-4"
        >
          <motion.div
            initial={{ opacity: 0, scale: 0.96, y: -10 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: -6 }}
            transition={{ duration: 0.2, ease: [0.16, 1, 0.3, 1] }}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={handleKeyDown}
            className="w-full max-w-xl overflow-hidden rounded-xl border border-[var(--term-border-strong)] bg-[var(--term-surface)] shadow-2xl"
          >
            {/* Search Input */}
            <div className="flex items-center gap-3 border-b border-[var(--term-border)] px-4 py-3">
              <Search className="h-4 w-4 text-[var(--term-fg-muted)] shrink-0" aria-hidden={true} />
              <input
                ref={inputRef}
                type="text"
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setActiveIndex(0);
                }}
                placeholder="Jump to workspace, instrument (BTC, XAU, SPY), theme, or action..."
                aria-label="Search workspaces, instruments, themes, and actions"
                className="w-full bg-transparent text-sm text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)] focus:outline-none"
              />
              <button
                type="button"
                onClick={onClose}
                aria-label="Close quick jump"
                className="rounded p-1 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] cursor-pointer"
              >
                <X className="h-4 w-4" aria-hidden={true} />
              </button>
            </div>

            {/* Results */}
            <div className="max-h-[380px] overflow-y-auto p-2 space-y-0.5">
              {filtered.length === 0 ? (
                <div className="px-3 py-8 text-center text-xs text-[var(--term-fg-muted)]">
                  No matching workspace, instrument, or command for &ldquo;{query}&rdquo;.
                </div>
              ) : (
                filtered.map((item, idx) => {
                  const Icon = item.icon;
                  const selected = idx === clampedIndex;
                  const showSection = idx === 0 || filtered[idx - 1].section !== item.section;
                  return (
                    <React.Fragment key={item.id}>
                      {showSection && (
                        <div className="px-2.5 pt-2 pb-1 text-[11px] font-medium text-[var(--term-fg-muted)]">
                          {item.section}
                        </div>
                      )}
                      <button
                        type="button"
                        onMouseEnter={() => setActiveIndex(idx)}
                        onClick={() => {
                          item.onSelect();
                          onClose();
                        }}
                        className={`relative w-full flex items-center justify-between gap-3 rounded-lg px-2.5 py-2 text-left transition-colors cursor-pointer ${
                          selected ? 'text-[var(--term-fg-bright)]' : 'text-[var(--term-fg)]'
                        }`}
                      >
                        {selected && (
                          <motion.span
                            layoutId="palette-active-row"
                            transition={{ type: 'spring', stiffness: 520, damping: 38 }}
                            className="absolute inset-0 rounded-lg bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                            aria-hidden="true"
                          />
                        )}
                        <div className="relative z-10 flex items-center gap-2.5 min-w-0">
                          <Icon
                            className={`h-3.5 w-3.5 shrink-0 ${
                              selected ? 'text-[var(--term-accent)]' : 'text-[var(--term-fg-muted)]'
                            }`}
                            aria-hidden={true}
                          />
                          <div className="min-w-0">
                            <div className="text-[13px] font-medium truncate">{item.label}</div>
                            {item.hint && (
                              <div className="text-[11px] text-[var(--term-fg-muted)] truncate">
                                {item.hint}
                              </div>
                            )}
                          </div>
                        </div>
                        {item.valueText && (
                          <span
                            className={`relative z-10 font-mono text-[11px] shrink-0 ${
                              item.valueTone === 'up'
                                ? 'text-[var(--term-up)]'
                                : item.valueTone === 'down'
                                ? 'text-[var(--term-down)]'
                                : 'text-[var(--term-fg-muted)]'
                            }`}
                          >
                            {item.valueText}
                          </span>
                        )}
                      </button>
                    </React.Fragment>
                  );
                })
              )}
            </div>

            {/* Footer Hints */}
            <div className="flex items-center justify-between border-t border-[var(--term-border)] bg-[var(--term-bg)] px-4 py-2 text-[11px] text-[var(--term-fg-muted)]">
              <div className="flex items-center gap-3">
                <span className="inline-flex items-center gap-1">
                  <CornerDownLeft className="h-3 w-3" aria-hidden={true} /> Select
                </span>
                <span>↑↓ Navigate</span>
                <span>Esc Close</span>
              </div>
              <span className="font-mono text-[10px]">QUANT//OS Spotlight</span>
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
