'use client';

import React, { useState } from 'react';
import { motion } from 'motion/react';
import {
  Bell,
  CalendarClock,
  ExternalLink,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Wallet,
} from 'lucide-react';
import type {
  AlertConditionType,
  AlertRule,
  AlertTriggerEvent,
  BlackoutStatus,
  EconomicEvent,
  IndicatorSnapshot,
  MarketQuote,
  NewsItem,
  OrderBookSnapshot,
  PortfolioState,
  ScannerAlert,
  Timeframe,
} from '@/lib/types';
import QuantAiChatWorkspace, {
  type AiChatContextScopes,
  type AiTranscriptEntry,
  type ChatDepth,
} from './QuantAiChatWorkspace';

export type IntelTab = 'NEWS' | 'AI' | 'SCANNER' | 'CALENDAR' | 'SYSTEM';

interface ProviderHealthRow {
  provider: string;
  totalInstruments: number;
  connectedInstruments: number;
  status: string;
  avgLatencyMs: number;
}

interface IntelligenceStripProps {
  activeTab: IntelTab;
  visibleTabs?: IntelTab[];
  onTabChange: (t: IntelTab) => void;
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  newsItems: NewsItem[];
  newsSources: string[];
  newsLoading: boolean;
  scannerAlerts: ScannerAlert[];
  scannerLoading: boolean;
  economicEvents: EconomicEvent[];
  blackoutStatus: BlackoutStatus | null;
  alertRules: AlertRule[];
  alertEvents: AlertTriggerEvent[];
  onCreateAlert: (input: {
    symbol: string;
    condition: AlertConditionType;
    threshold: number;
    severity: 'INFO' | 'WARN' | 'CRITICAL';
    webhookUrl?: string;
  }) => Promise<void>;
  onDeleteAlert: (id: string) => Promise<void>;
  onToggleAlert: (id: string, enabled: boolean) => Promise<void>;
  onEvaluateAlerts: () => Promise<void>;
  onRefreshIntel: () => void;
  onSelectSymbol: (symbol: string) => void;
  providers: ProviderHealthRow[];
  selectedQuote: MarketQuote | null;
  quotes: MarketQuote[];
  indicators: IndicatorSnapshot | null;
  orderBook: OrderBookSnapshot | null;
  portfolio: PortfolioState | null;
  strictAscii: boolean;
  aiTranscript: AiTranscriptEntry[];
  aiLoading: boolean;
  onAskAi: (
    agent: string,
    prompt: string,
    options?: { depth?: ChatDepth; contextScopes?: AiChatContextScopes }
  ) => Promise<void>;
  onAppendLocalAiMessage: (entry: AiTranscriptEntry) => void;
  onClearAiTranscript: () => void;
  onLoadYamlToLab: (yaml: string) => void;
  onJumpToChart: (symbol: string) => void;
}

export default function IntelligenceStrip({
  activeTab,
  visibleTabs,
  onTabChange,
  selectedSymbol,
  selectedTimeframe,
  newsItems,
  newsSources,
  newsLoading,
  scannerAlerts,
  scannerLoading,
  economicEvents,
  blackoutStatus,
  alertRules,
  alertEvents,
  onCreateAlert,
  onDeleteAlert,
  onToggleAlert,
  onEvaluateAlerts,
  onRefreshIntel,
  onSelectSymbol,
  providers,
  selectedQuote,
  quotes,
  indicators,
  orderBook,
  portfolio,
  strictAscii,
  aiTranscript,
  aiLoading,
  onAskAi,
  onAppendLocalAiMessage,
  onClearAiTranscript,
  onLoadYamlToLab,
  onJumpToChart,
}: IntelligenceStripProps) {
  const [walletStatus, setWalletStatus] = useState<string>('NOT CONNECTED (READ-ONLY)');
  const [walletAddress, setWalletAddress] = useState<string | null>(null);

  // Alert creation form state
  const [alertCond, setAlertCond] = useState<AlertConditionType>('PRICE_ABOVE');
  const [alertThreshold, setAlertThreshold] = useState<string>('');
  const [alertSeverity, setAlertSeverity] = useState<'INFO' | 'WARN' | 'CRITICAL'>('WARN');
  const [alertWebhook, setAlertWebhook] = useState<string>('');
  const [alertMsg, setAlertMsg] = useState<string | null>(null);
  const [alertBusy, setAlertBusy] = useState(false);

  const handleConnectMetaMaskReadOnly = async () => {
    const eth = (window as unknown as { ethereum?: { request: (args: { method: string }) => Promise<string[]> } })
      .ethereum;
    if (!eth) {
      setWalletStatus('NO WEB3 INJECTED PROVIDER DETECTED (Install MetaMask for read-only address verification)');
      return;
    }
    try {
      const accounts = await eth.request({ method: 'eth_requestAccounts' });
      if (accounts?.[0]) {
        setWalletAddress(accounts[0]);
        setWalletStatus('CONNECTED (READ-ONLY ADDRESS VERIFIED · NO EXECUTION GRANT)');
      }
    } catch {
      setWalletStatus('WALLET CONNECTION REJECTED BY USER');
    }
  };

  const allIntelTabs: [IntelTab, string][] = [
    ['AI', `AI Research Terminal${aiTranscript.length > 0 ? ` (${aiTranscript.length})` : ''}`],
    ['NEWS', `Market News (${newsItems.length})`],
    ['SCANNER', `Scanner (${scannerAlerts.length})`],
    ['CALENDAR', `Calendar & Alerts (${alertRules.length})`],
    ['SYSTEM', 'Providers & Python'],
  ];
  const shownIntelTabs = visibleTabs
    ? allIntelTabs.filter(([id]) => visibleTabs.includes(id))
    : allIntelTabs;

  return (
    <section
      aria-label="Market Intelligence and AI Research"
      className="rounded-xl border border-[var(--term-border)] bg-[var(--term-surface)] overflow-hidden"
    >
      {/* Minimalist Segmented Header Tabs */}
      {shownIntelTabs.length > 1 && (
        <div
          role="tablist"
          aria-label="Intelligence Modules"
          className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-2.5"
        >
          <div className="inline-flex flex-wrap items-center gap-1 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5">
            {shownIntelTabs.map(([id, label]) => {
              const active = activeTab === id;
              return (
                <button
                  key={id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  onClick={() => onTabChange(id)}
                  className={`relative rounded-md px-3 py-1.5 text-xs font-medium cursor-pointer whitespace-nowrap transition-colors ${
                    active
                      ? 'text-[var(--term-fg-bright)]'
                      : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId="intel-subtab-pill"
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{label}</span>
                </button>
              );
            })}
          </div>

          <button
            type="button"
            onClick={onRefreshIntel}
            aria-label="Refresh News and Scanner"
            className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-xs text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${newsLoading || scannerLoading ? 'animate-spin' : ''}`} aria-hidden="true" />
            <span>Sync</span>
          </button>
        </div>
      )}

      {/* TAB 1: GENUINE FINANCIAL NEWS */}
      {activeTab === 'NEWS' && (
        <div className="p-2.5 space-y-2 text-xs">
          <div className="flex flex-wrap items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
            <span>VERIFIED SOURCES: {newsSources.length > 0 ? newsSources.join(' · ') : 'CONNECTING...'}</span>
            <span>ZERO FABRICATED HEADLINES · TIMESTAMPS IN UTC</span>
          </div>

          {newsItems.length === 0 ? (
            <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-3 text-[11px] text-[var(--term-fg-muted)]">
              {newsLoading ? 'Fetching official Federal Reserve & BBC Business RSS feeds...' : 'News feeds temporarily unavailable.'}
            </div>
          ) : (
            <div className="grid grid-cols-1 md:grid-cols-2 gap-1.5 max-h-[195px] overflow-y-auto">
              {newsItems.slice(0, 10).map((item) => (
                <div
                  key={item.id}
                  className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 flex flex-col justify-between gap-1"
                >
                  <div className="flex items-start justify-between gap-2">
                    <a
                      href={item.url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="text-[11px] font-semibold text-[var(--term-fg-bright)] hover:underline leading-snug"
                    >
                      {item.title}
                    </a>
                    <ExternalLink className="h-3 w-3 shrink-0 text-[var(--term-fg-muted)] mt-0.5" aria-hidden="true" />
                  </div>
                  <div className="flex flex-wrap items-center justify-between gap-1 text-[10px] text-[var(--term-fg-muted)]">
                    <span>
                      {item.source} · {item.category} ·{' '}
                      <span
                        className={
                          item.sentiment === 'BULLISH'
                            ? 'text-[var(--term-up)]'
                            : item.sentiment === 'BEARISH'
                            ? 'text-[var(--term-down)]'
                            : ''
                        }
                      >
                        {item.sentiment}
                      </span>
                    </span>
                    <span>PUB {new Date(item.publishedAt).toISOString().slice(5, 16).replace('T', ' ')}Z</span>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* TAB 2: FULL-SCALE RESIZABLE AI RESEARCH TERMINAL */}
      {activeTab === 'AI' && (
        <div className="p-3">
          <QuantAiChatWorkspace
            mode="workspace"
            selectedSymbol={selectedSymbol}
            selectedTimeframe={selectedTimeframe}
            quote={selectedQuote}
            quotes={quotes}
            indicators={indicators}
            orderBook={orderBook}
            portfolio={portfolio}
            strictAscii={strictAscii}
            aiTranscript={aiTranscript}
            aiLoading={aiLoading}
            onAskAi={onAskAi}
            onAppendLocalMessage={onAppendLocalAiMessage}
            onClearTranscript={onClearAiTranscript}
            onLoadYamlToLab={onLoadYamlToLab}
            onJumpToChart={onJumpToChart}
          />
        </div>
      )}

      {/* TAB 3: LIVE CROSS-MARKET SCANNER */}
      {activeTab === 'SCANNER' && (
        <div className="p-2.5 space-y-2 text-xs">
          <div className="flex flex-wrap items-center justify-between text-[10px] text-[var(--term-fg-muted)]">
            <span>REAL-TIME MULTI-ASSET OPPORTUNITY SCANNER (RSI, EMA CROSS, VOLUME, FUNDING, VOLATILITY)</span>
            <span>COMPOSITE SCORE IS SIGNAL ALIGNMENT — NOT PROBABILITY OF PROFIT</span>
          </div>

          {scannerAlerts.length === 0 ? (
            <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-3 text-[11px] text-[var(--term-fg-muted)]">
              {scannerLoading
                ? 'Scanning Hyperliquid, Kraken & Yahoo Finance feeds...'
                : 'No threshold anomalies currently active. Click SYNC INTEL to re-scan.'}
            </div>
          ) : (
            <div className="overflow-x-auto border border-[var(--term-border)] max-h-[190px] overflow-y-auto">
              <table className="w-full text-[11px]">
                <thead className="bg-[var(--term-surface-alt)] text-[10px] text-[var(--term-fg-muted)]">
                  <tr>
                    <th className="text-left px-2 py-1">SYMBOL</th>
                    <th className="text-left px-2 py-1">SIGNAL</th>
                    <th className="text-left px-2 py-1">METRIC</th>
                    <th className="text-left px-2 py-1">RATIONALE</th>
                    <th className="text-right px-2 py-1">SCORE</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--term-border)]/40">
                  {scannerAlerts.map((a) => (
                    <tr key={a.id} className="hover:bg-[var(--term-surface-alt)]/50">
                      <td className="px-2 py-1 font-bold">
                        <button
                          type="button"
                          onClick={() => onSelectSymbol(a.symbol)}
                          className="hover:underline cursor-pointer"
                        >
                          {a.symbol}
                        </button>
                      </td>
                      <td
                        className={`px-2 py-1 font-semibold ${
                          a.direction === 'BULLISH'
                            ? 'text-[var(--term-up)]'
                            : a.direction === 'BEARISH'
                            ? 'text-[var(--term-down)]'
                            : 'text-[var(--term-warn)]'
                        }`}
                      >
                        {a.signalType}
                      </td>
                      <td className="px-2 py-1">{a.metricLabel}</td>
                      <td className="px-2 py-1 text-[var(--term-fg-muted)]">{a.rationale}</td>
                      <td className="px-2 py-1 text-right font-bold text-[var(--term-fg-bright)]">
                        {a.score}/100
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {/* TAB 4: MACRO ECONOMIC CALENDAR & CUSTOM ALERTS / WEBHOOKS */}
      {activeTab === 'CALENDAR' && (
        <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] p-2.5 gap-3 text-[11px]">
          {/* Macro Calendar + Blackout Window */}
          <div className="lg:col-span-6 space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="font-bold text-[var(--term-fg-bright)] flex items-center gap-1.5">
                <CalendarClock className="h-3.5 w-3.5 text-[var(--term-accent)]" aria-hidden="true" />
                MACRO ECONOMIC CALENDAR (OFFICIAL RELEASES)
              </h3>
              <span
                className={`text-[10px] font-bold ${
                  blackoutStatus?.active
                    ? 'text-[var(--term-down)]'
                    : blackoutStatus?.enabled
                    ? 'text-[var(--term-up)]'
                    : 'text-[var(--term-fg-muted)]'
                }`}
              >
                BLACKOUT GUARD:{' '}
                {blackoutStatus?.active
                  ? `ACTIVE (${blackoutStatus.activeEvent?.title})`
                  : blackoutStatus?.enabled
                  ? `ARMED (±${blackoutStatus.windowMinutes}m)`
                  : 'DISABLED'}
              </span>
            </div>

            <div className="overflow-x-auto border border-[var(--term-border)] max-h-[195px] overflow-y-auto">
              <table className="w-full text-[10px]">
                <thead className="bg-[var(--term-surface-alt)] text-[var(--term-fg-muted)]">
                  <tr>
                    <th className="text-left px-2 py-1">UTC SCHEDULE</th>
                    <th className="text-left px-2 py-1">EVENT</th>
                    <th className="text-left px-2 py-1">IMPACT</th>
                    <th className="text-left px-2 py-1">ASSETS</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--term-border)]/40">
                  {economicEvents.slice(0, 10).map((ev) => (
                    <tr key={ev.id}>
                      <td className="px-2 py-1 text-[var(--term-fg-muted)] whitespace-nowrap">
                        {new Date(ev.scheduledAt).toISOString().slice(5, 16).replace('T', ' ')}Z
                      </td>
                      <td className="px-2 py-1 font-semibold text-[var(--term-fg-bright)]">
                        <a href={ev.sourceUrl} target="_blank" rel="noopener noreferrer" className="hover:underline">
                          {ev.title}
                        </a>
                      </td>
                      <td
                        className={`px-2 py-1 font-bold ${
                          ev.impact === 'HIGH' ? 'text-[var(--term-down)]' : 'text-[var(--term-warn)]'
                        }`}
                      >
                        {ev.impact}
                      </td>
                      <td className="px-2 py-1 text-[var(--term-fg-muted)]">
                        {ev.affectedAssets.slice(0, 3).join(', ')}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>

          {/* Custom Alert Rules & Verified Webhooks */}
          <div className="lg:col-span-6 lg:pl-3 space-y-2">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="font-bold text-[var(--term-fg-bright)] flex items-center gap-1.5">
                <Bell className="h-3.5 w-3.5 text-[var(--term-warn)]" aria-hidden="true" />
                CUSTOM ALERTS &amp; WEBHOOKS ({alertRules.length} RULES · {alertEvents.length} EVENTS)
              </h3>
              <button
                type="button"
                disabled={alertBusy}
                onClick={async () => {
                  setAlertBusy(true);
                  try {
                    await onEvaluateAlerts();
                    setAlertMsg('Evaluated all active alert rules against live quotes.');
                  } catch (err) {
                    setAlertMsg(err instanceof Error ? err.message : 'Evaluation failed');
                  } finally {
                    setAlertBusy(false);
                  }
                }}
                className="rounded border border-[var(--term-accent)] px-2 py-0.5 text-[10px] font-bold hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer"
              >
                EVALUATE NOW
              </button>
            </div>

            <form
              onSubmit={async (e) => {
                e.preventDefault();
                const thr = Number(alertThreshold);
                if (!Number.isFinite(thr)) {
                  setAlertMsg('Threshold must be a valid number.');
                  return;
                }
                setAlertBusy(true);
                setAlertMsg(null);
                try {
                  await onCreateAlert({
                    symbol: selectedSymbol,
                    condition: alertCond,
                    threshold: thr,
                    severity: alertSeverity,
                    webhookUrl: alertWebhook.trim() || undefined,
                  });
                  setAlertThreshold('');
                  setAlertWebhook('');
                  setAlertMsg(`Alert rule created for ${selectedSymbol}.`);
                } catch (err) {
                  setAlertMsg(err instanceof Error ? err.message : 'Could not create alert');
                } finally {
                  setAlertBusy(false);
                }
              }}
              className="grid grid-cols-12 gap-1.5 text-[10px]"
            >
              <select
                aria-label="Alert Condition"
                value={alertCond}
                onChange={(e) => setAlertCond(e.target.value as AlertConditionType)}
                className="col-span-4 bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1"
              >
                <option value="PRICE_ABOVE">{selectedSymbol} PRICE &gt;=</option>
                <option value="PRICE_BELOW">{selectedSymbol} PRICE &lt;=</option>
                <option value="RSI_ABOVE">{selectedSymbol} RSI14 &gt;=</option>
                <option value="RSI_BELOW">{selectedSymbol} RSI14 &lt;=</option>
                <option value="DRAWDOWN_ABOVE">PORTFOLIO DD% &gt;=</option>
              </select>
              <input
                type="number"
                step="any"
                value={alertThreshold}
                onChange={(e) => setAlertThreshold(e.target.value)}
                placeholder="Threshold"
                aria-label="Alert Threshold"
                className="col-span-2 bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1"
              />
              <select
                aria-label="Alert Severity"
                value={alertSeverity}
                onChange={(e) => setAlertSeverity(e.target.value as 'INFO' | 'WARN' | 'CRITICAL')}
                className="col-span-2 bg-[var(--term-bg)] border border-[var(--term-border)] px-1 py-1"
              >
                <option value="INFO">INFO</option>
                <option value="WARN">WARN</option>
                <option value="CRITICAL">CRIT</option>
              </select>
              <input
                type="url"
                value={alertWebhook}
                onChange={(e) => setAlertWebhook(e.target.value)}
                placeholder="Optional HTTPS Discord/Slack/Telegram webhook"
                aria-label="Webhook URL"
                className="col-span-3 bg-[var(--term-bg)] border border-[var(--term-border)] px-1.5 py-1"
              />
              <button
                type="submit"
                disabled={alertBusy}
                aria-label="Add Alert Rule"
                className="col-span-1 flex items-center justify-center rounded border border-[var(--term-accent)] bg-[var(--term-surface-alt)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer"
              >
                <Plus className="h-3 w-3" />
              </button>
            </form>

            {alertMsg && (
              <div className="text-[10px] text-[var(--term-info)]">{alertMsg}</div>
            )}

            <div className="grid grid-cols-1 md:grid-cols-2 gap-1.5 max-h-[125px] overflow-y-auto text-[10px]">
              <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-1.5 space-y-1">
                <div className="font-bold text-[var(--term-fg-muted)]">ACTIVE RULES ({alertRules.length})</div>
                {alertRules.length === 0 ? (
                  <div className="text-[var(--term-fg-muted)]">No custom rules yet.</div>
                ) : (
                  alertRules.map((r) => (
                    <div key={r.id} className="flex items-center justify-between gap-1 border-t border-[var(--term-border)]/40 pt-1">
                      <span className={r.enabled ? 'text-[var(--term-fg)]' : 'text-[var(--term-fg-muted)] line-through'}>
                        {r.symbol} {r.condition.replace('_', ' ')} {r.threshold}
                      </span>
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          onClick={() => onToggleAlert(r.id, !r.enabled)}
                          className="border border-[var(--term-border)] px-1 text-[9px] cursor-pointer"
                        >
                          {r.enabled ? 'ON' : 'OFF'}
                        </button>
                        <button
                          type="button"
                          aria-label={`Delete alert ${r.id}`}
                          onClick={() => onDeleteAlert(r.id)}
                          className="text-[var(--term-down)] cursor-pointer"
                        >
                          <Trash2 className="h-3 w-3" />
                        </button>
                      </div>
                    </div>
                  ))
                )}
              </div>

              <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-1.5 space-y-1">
                <div className="font-bold text-[var(--term-fg-muted)]">TRIGGER HISTORY ({alertEvents.length})</div>
                {alertEvents.length === 0 ? (
                  <div className="text-[var(--term-fg-muted)]">No alerts triggered yet.</div>
                ) : (
                  alertEvents.slice(0, 6).map((ev) => (
                    <div key={ev.id} className="border-t border-[var(--term-border)]/40 pt-1">
                      <span
                        className={
                          ev.severity === 'CRITICAL'
                            ? 'text-[var(--term-down)] font-bold'
                            : 'text-[var(--term-warn)] font-semibold'
                        }
                      >
                        [{ev.severity}]
                      </span>{' '}
                      <span>{ev.message}</span>
                      {ev.webhookStatus && (
                        <span className="text-[var(--term-fg-muted)]"> ({ev.webhookStatus})</span>
                      )}
                    </div>
                  ))
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* TAB 5: PROVIDER CAPABILITY MATRIX, METAMASK READ-ONLY & PYTHON CLI */}
      {activeTab === 'SYSTEM' && (
        <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-[var(--term-border)] p-2.5 gap-3 text-[11px]">
          <div className="lg:col-span-6 space-y-2">
            <h3 className="font-bold text-[var(--term-fg-bright)] flex items-center gap-1.5">
              <ShieldCheck className="h-3.5 w-3.5 text-[var(--term-up)]" aria-hidden="true" />
              CONNECTED PROVIDER HEALTH &amp; CAPABILITY MATRIX
            </h3>
            <table className="w-full text-[10px] border border-[var(--term-border)]">
              <thead className="bg-[var(--term-surface-alt)] text-[var(--term-fg-muted)]">
                <tr>
                  <th className="text-left px-2 py-1">PROVIDER</th>
                  <th className="text-left px-2 py-1">STATUS</th>
                  <th className="text-right px-2 py-1">FEEDS</th>
                  <th className="text-right px-2 py-1">LATENCY</th>
                  <th className="text-left px-2 py-1">EXECUTION</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--term-border)]/40">
                {providers.map((p) => (
                  <tr key={p.provider}>
                    <td className="px-2 py-1 font-semibold">{p.provider}</td>
                    <td
                      className={`px-2 py-1 font-bold ${
                        p.status === 'LIVE'
                          ? 'text-[var(--term-up)]'
                          : p.status === 'DELAYED'
                          ? 'text-[var(--term-warn)]'
                          : 'text-[var(--term-down)]'
                      }`}
                    >
                      {p.status}
                    </td>
                    <td className="px-2 py-1 text-right">
                      {p.connectedInstruments}/{p.totalInstruments}
                    </td>
                    <td className="px-2 py-1 text-right">{p.avgLatencyMs}ms</td>
                    <td className="px-2 py-1 text-[var(--term-fg-muted)]">
                      {p.provider === 'HYPERLIQUID'
                        ? 'Paper + WS (Web) · Testnet (Python)'
                        : p.provider === 'KRAKEN'
                        ? 'Paper + WS (Web) · Broker Keys Awaiting'
                        : 'Paper Only · Broker Keys Awaiting'}
                    </td>
                  </tr>
                ))}
                <tr>
                  <td className="px-2 py-1">ALPACA / OANDA / HYPERLIQUID TESTNET</td>
                  <td className="px-2 py-1 text-[var(--term-fg-muted)]">AWAITING KEYS</td>
                  <td className="px-2 py-1 text-right">0</td>
                  <td className="px-2 py-1 text-right">--</td>
                  <td className="px-2 py-1 text-[var(--term-fg-muted)]">quant_os/integrations/adapters.py</td>
                </tr>
              </tbody>
            </table>

            <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 flex flex-wrap items-center justify-between gap-2 text-[10px]">
              <div>
                <div className="font-bold text-[var(--term-fg-bright)]">METAMASK WEB3 (READ-ONLY VERIFICATION)</div>
                <div className="text-[var(--term-fg-muted)]">
                  {walletAddress ? `${walletAddress.slice(0, 10)}...${walletAddress.slice(-6)} · ` : ''}
                  {walletStatus}
                </div>
              </div>
              <button
                type="button"
                onClick={handleConnectMetaMaskReadOnly}
                className="inline-flex items-center gap-1 border border-[var(--term-border-strong)] px-2 py-1 text-[10px] hover:border-[var(--term-accent)] cursor-pointer"
              >
                <Wallet className="h-3 w-3" aria-hidden="true" />
                VERIFY WALLET
              </button>
            </div>
          </div>

          <div className="lg:col-span-6 lg:pl-3 space-y-1.5">
            <h3 className="font-bold text-[var(--term-fg-bright)]">
              EXPORTABLE NATIVE PYTHON ENGINE (ML · SQLALCHEMY · BROKER ADAPTERS · TUI)
            </h3>
            <p className="text-[10px] text-[var(--term-fg-muted)]">
              Includes <code className="text-[var(--term-fg)]">quant_os/ai/ml_pipeline.py</code> (scikit-learn/XGBoost/IsolationForest + PSI drift),{' '}
              <code className="text-[var(--term-fg)]">quant_os/storage/models.py</code> (SQLAlchemy PostgreSQL/SQLite), and{' '}
              <code className="text-[var(--term-fg)]">quant_os/integrations/adapters.py</code> (Hyperliquid Testnet, Alpaca Paper, OANDA Practice).
            </p>
            <pre className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 text-[10px] text-[var(--term-up)] overflow-x-auto leading-snug">{`# Linux / macOS:
python -m venv .venv && source .venv/bin/activate
pip install -e ".[ml,db]"
quant doctor
quant terminal          # Launch native Textual TUI
quant train BTC/USD     # Time-aware ML pipeline + drift check
quant adapters          # Inspect broker adapter status`}</pre>
          </div>
        </div>
      )}
    </section>
  );
}
