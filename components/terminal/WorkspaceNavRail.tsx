'use client';

import React from 'react';
import { motion } from 'motion/react';
import {
  Activity,
  CandlestickChart,
  FlaskConical,
  MessageSquareText,
  Newspaper,
  PanelLeftClose,
  PanelLeftOpen,
  Search,
  ShieldCheck,
} from 'lucide-react';

export type WorkspaceId = 'RESEARCH' | 'MARKETS' | 'EXECUTION' | 'INTELLIGENCE' | 'GOVERNANCE';

export interface WorkspaceNavItem {
  id: WorkspaceId;
  label: string;
  shortLabel: string;
  shortcut: string;
  description: string;
  icon: React.ComponentType<{ className?: string; 'aria-hidden'?: boolean }>;
  badge?: string;
  badgeTone?: 'muted' | 'up' | 'down' | 'warn';
}

interface WorkspaceNavRailProps {
  activeWorkspace: WorkspaceId;
  onSelectWorkspace: (id: WorkspaceId) => void;
  collapsed: boolean;
  onToggleCollapse: () => void;
  onOpenPalette: () => void;
  aiDrawerOpen: boolean;
  onToggleAiDrawer: () => void;
  aiMessageCount: number;
  openPositionsCount: number;
  runningBotsCount: number;
  alertsCount: number;
  killSwitchActive: boolean;
}

export const WORKSPACE_ORDER: WorkspaceId[] = [
  'RESEARCH',
  'MARKETS',
  'EXECUTION',
  'INTELLIGENCE',
  'GOVERNANCE',
];

export default function WorkspaceNavRail({
  activeWorkspace,
  onSelectWorkspace,
  collapsed,
  onToggleCollapse,
  onOpenPalette,
  aiDrawerOpen,
  onToggleAiDrawer,
  aiMessageCount,
  openPositionsCount,
  runningBotsCount,
  alertsCount,
  killSwitchActive,
}: WorkspaceNavRailProps) {
  const items: WorkspaceNavItem[] = [
    {
      id: 'RESEARCH',
      label: 'Research Lab',
      shortLabel: 'Lab',
      shortcut: '1',
      description: 'Indicators, YAML editor & backtests',
      icon: FlaskConical,
    },
    {
      id: 'MARKETS',
      label: 'Markets',
      shortLabel: 'Markets',
      shortcut: '2',
      description: '33 live feeds, chart & depth',
      icon: CandlestickChart,
    },
    {
      id: 'EXECUTION',
      label: 'Execution',
      shortLabel: 'Trade',
      shortcut: '3',
      description: 'Paper OMS, portfolio & bots',
      icon: Activity,
      badge:
        openPositionsCount > 0 || runningBotsCount > 0
          ? `${openPositionsCount}/${runningBotsCount}`
          : undefined,
      badgeTone: runningBotsCount > 0 ? 'up' : 'muted',
    },
    {
      id: 'INTELLIGENCE',
      label: 'Intelligence',
      shortLabel: 'Intel',
      shortcut: '4',
      description: 'News, AI copilot, calendar & alerts',
      icon: Newspaper,
      badge: alertsCount > 0 ? String(alertsCount) : undefined,
      badgeTone: 'warn',
    },
    {
      id: 'GOVERNANCE',
      label: 'Governance',
      shortLabel: 'Risk',
      shortcut: '5',
      description: 'Risk limits, RBAC & audit trail',
      icon: ShieldCheck,
      badge: killSwitchActive ? 'HALT' : undefined,
      badgeTone: killSwitchActive ? 'down' : 'muted',
    },
  ];

  return (
    <>
      {/* Desktop Minimalist Left Rail */}
      <aside
        aria-label="Primary Workspace Navigation"
        className={`hidden md:flex flex-col justify-between shrink-0 border-r border-[var(--term-border)] bg-[var(--term-surface)] transition-[width] duration-200 ease-[cubic-bezier(0.16,1,0.3,1)] select-none ${
          collapsed ? 'w-[60px]' : 'w-[204px]'
        }`}
      >
        <div className="p-2.5 space-y-3">
          {/* Quick Jump & Dockable AI Terminal Triggers */}
          <div className="space-y-1.5">
            <button
              type="button"
              onClick={onOpenPalette}
              title="Quick Jump & Command Palette (⌘K)"
              className={`w-full flex items-center rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-2 text-xs text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer ${
                collapsed ? 'justify-center px-0' : 'justify-between'
              }`}
            >
              <span className="flex items-center gap-2 min-w-0">
                <Search className="h-3.5 w-3.5 shrink-0" aria-hidden={true} />
                {!collapsed && <span className="truncate">Quick jump...</span>}
              </span>
              {!collapsed && (
                <kbd className="font-mono text-[10px] text-[var(--term-fg-muted)]">⌘K</kbd>
              )}
            </button>

            <button
              type="button"
              onClick={onToggleAiDrawer}
              aria-pressed={aiDrawerOpen}
              title="Toggle Resizable AI Research Terminal Drawer (⌘J)"
              className={`w-full flex items-center rounded-md border px-2.5 py-2 text-xs transition-colors cursor-pointer ${
                collapsed ? 'justify-center px-0' : 'justify-between'
              } ${
                aiDrawerOpen
                  ? 'border-[var(--term-accent)] bg-[var(--term-accent)]/12 text-[var(--term-fg-bright)] font-medium'
                  : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-accent)]/70'
              }`}
            >
              <span className="flex items-center gap-2 min-w-0">
                <MessageSquareText
                  className="h-3.5 w-3.5 shrink-0 text-[var(--term-accent)]"
                  aria-hidden={true}
                />
                {!collapsed && (
                  <span className="truncate">
                    AI Terminal{aiMessageCount > 0 ? ` (${aiMessageCount})` : ''}
                  </span>
                )}
              </span>
              {!collapsed && (
                <kbd className="font-mono text-[10px] text-[var(--term-fg-muted)]">⌘J</kbd>
              )}
            </button>
          </div>

          {/* Primary Workspace Links */}
          <nav className="space-y-1" role="tablist" aria-orientation="vertical">
            {items.map((item) => {
              const Icon = item.icon;
              const active = activeWorkspace === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => onSelectWorkspace(item.id)}
                  title={collapsed ? `${item.label} (${item.shortcut})` : item.description}
                  className={`relative w-full flex items-center rounded-md px-2.5 py-2 text-left transition-colors cursor-pointer ${
                    collapsed ? 'justify-center px-0' : 'justify-between gap-2'
                  } ${
                    active
                      ? 'text-[var(--term-fg-bright)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)] hover:bg-[var(--term-surface-alt)]/50'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId="workspace-rail-active"
                      transition={{ type: 'spring', stiffness: 440, damping: 34, mass: 0.75 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}

                  <span className="relative z-10 flex items-center gap-2.5 min-w-0">
                    <Icon
                      className={`h-4 w-4 shrink-0 transition-colors ${
                        active ? 'text-[var(--term-accent)]' : ''
                      }`}
                      aria-hidden={true}
                    />
                    {!collapsed && (
                      <span className="truncate text-[13px] font-medium tracking-[-0.01em]">
                        {item.label}
                      </span>
                    )}
                  </span>

                  {!collapsed && (
                    <span className="relative z-10 flex items-center gap-1.5 shrink-0">
                      {item.badge && (
                        <span
                          className={`font-mono text-[10px] font-semibold ${
                            item.badgeTone === 'down'
                              ? 'text-[var(--term-down)]'
                              : item.badgeTone === 'up'
                              ? 'text-[var(--term-up)]'
                              : item.badgeTone === 'warn'
                              ? 'text-[var(--term-warn)]'
                              : 'text-[var(--term-fg-muted)]'
                          }`}
                        >
                          {item.badge}
                        </span>
                      )}
                      <span className="font-mono text-[10px] text-[var(--term-fg-muted)]/70">
                        {item.shortcut}
                      </span>
                    </span>
                  )}
                </button>
              );
            })}
          </nav>
        </div>

        {/* Bottom Collapse Toggle */}
        <div className="p-2.5 border-t border-[var(--term-border)]">
          <button
            type="button"
            onClick={onToggleCollapse}
            aria-label={collapsed ? 'Expand navigation rail' : 'Collapse navigation rail'}
            title={collapsed ? 'Expand sidebar ([)' : 'Collapse sidebar ([)'}
            className={`w-full flex items-center rounded-md px-2.5 py-1.5 text-xs text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:bg-[var(--term-surface-alt)]/60 transition-colors cursor-pointer ${
              collapsed ? 'justify-center px-0' : 'justify-between'
            }`}
          >
            <span className="flex items-center gap-2">
              {collapsed ? (
                <PanelLeftOpen className="h-3.5 w-3.5" aria-hidden={true} />
              ) : (
                <PanelLeftClose className="h-3.5 w-3.5" aria-hidden={true} />
              )}
              {!collapsed && <span>Collapse</span>}
            </span>
            {!collapsed && <kbd className="font-mono text-[10px] opacity-60">[</kbd>}
          </button>
        </div>
      </aside>

      {/* Mobile Compact Workspace Navigation Strip */}
      <nav
        aria-label="Mobile Workspace Navigation"
        className="md:hidden flex items-center justify-around border-b border-[var(--term-border)] bg-[var(--term-surface)] px-1 py-1 overflow-x-auto"
      >
        {items.map((item) => {
          const Icon = item.icon;
          const active = activeWorkspace === item.id;
          return (
            <button
              key={item.id}
              type="button"
              onClick={() => onSelectWorkspace(item.id)}
              className={`relative flex flex-col items-center gap-0.5 rounded-md px-2.5 py-1.5 text-[11px] font-medium cursor-pointer whitespace-nowrap ${
                active ? 'text-[var(--term-fg-bright)]' : 'text-[var(--term-fg-muted)]'
              }`}
            >
              {active && (
                <motion.span
                  layoutId="workspace-mobile-active"
                  transition={{ type: 'spring', stiffness: 440, damping: 34 }}
                  className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                  aria-hidden="true"
                />
              )}
              <Icon className={`relative z-10 h-3.5 w-3.5 ${active ? 'text-[var(--term-accent)]' : ''}`} aria-hidden={true} />
              <span className="relative z-10">{item.shortLabel}</span>
            </button>
          );
        })}
      </nav>
    </>
  );
}
