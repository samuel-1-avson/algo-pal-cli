'use client';

import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import {
  ArrowUpRight,
  Check,
  Code2,
  Copy,
  Download,
  GripHorizontal,
  GripVertical,
  Maximize2,
  Minimize2,
  PanelRightClose,
  Send,
  SlidersHorizontal,
  Sparkles,
  Terminal,
  Trash2,
} from 'lucide-react';
import type {
  IndicatorSnapshot,
  MarketQuote,
  OrderBookSnapshot,
  PortfolioState,
  Timeframe,
} from '@/lib/types';
import {
  renderAsciiMarketSummaryTable,
  renderAsciiTelemetryCard,
  renderQuantOsBanner,
} from '@/lib/terminal/ascii-art';

export type ChatDepth = 'CONCISE' | 'IN_DEPTH' | 'DEEP_BRIEF';

export interface AiChatContextScopes {
  market: boolean;
  indicators: boolean;
  portfolio: boolean;
  news: boolean;
}

export interface AiTranscriptEntry {
  id: string;
  agent: string;
  prompt: string;
  response: string;
  followUps?: string[];
  yamlSnippet?: string | null;
  depth?: ChatDepth;
  model: string;
  symbol: string;
  timeframe?: Timeframe;
  provider: string;
  timestamp: number;
  contextSummary?: {
    price: number | null;
    changePct24h: number | null;
    rsi14: number | null;
    regime: string | null;
    spreadBps: number | null;
    equityUsd: number | null;
    headlineCount: number;
  };
  localOnly?: boolean;
  error?: boolean;
}

interface QuantAiChatWorkspaceProps {
  mode: 'workspace' | 'drawer';
  selectedSymbol: string;
  selectedTimeframe: Timeframe;
  quote: MarketQuote | null;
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
  onAppendLocalMessage: (entry: AiTranscriptEntry) => void;
  onClearTranscript: () => void;
  onLoadYamlToLab?: (yaml: string) => void;
  onJumpToChart?: (symbol: string) => void;
  onCloseDrawer?: () => void;
}

const AGENT_ROLES = [
  { id: 'MARKET_RESEARCH', label: 'Market Research', short: 'Market' },
  { id: 'STRATEGY_DEV', label: 'Strategy Dev', short: 'Strategy' },
  { id: 'RISK_ANALYSIS', label: 'Risk Analysis', short: 'Risk' },
  { id: 'NEWS_SENTIMENT', label: 'News & Macro', short: 'Macro' },
  { id: 'PORTFOLIO_INTEL', label: 'Portfolio Intel', short: 'Portfolio' },
] as const;

const DEPTH_OPTIONS: { id: ChatDepth; label: string; desc: string }[] = [
  { id: 'CONCISE', label: 'Concise', desc: 'Fast ~200w terminal readout' },
  { id: 'IN_DEPTH', label: 'In-Depth', desc: 'Structured ~500w quant breakdown' },
  { id: 'DEEP_BRIEF', label: 'Deep Brief', desc: 'Full desk memo + scenario matrix' },
];

type SizePreset = 'COMPACT' | 'EXPANDED' | 'FULLSCREEN';

const SLASH_HINTS = [
  { cmd: '/analyze', desc: 'Deep technical & regime audit for active symbol' },
  { cmd: '/strategy', desc: 'Draft a testable YAML strategy for active symbol' },
  { cmd: '/risk', desc: 'Audit portfolio drawdown, leverage & kill-switch' },
  { cmd: '/macro', desc: 'Synthesize verified RSS headlines & volatility impact' },
  { cmd: '/ascii', desc: 'Print instant live ASCII telemetry & market pulse' },
  { cmd: '/clear', desc: 'Clear current conversation thread' },
];

export default function QuantAiChatWorkspace({
  mode,
  selectedSymbol,
  selectedTimeframe,
  quote,
  quotes,
  indicators,
  orderBook,
  portfolio,
  strictAscii,
  aiTranscript,
  aiLoading,
  onAskAi,
  onAppendLocalMessage,
  onClearTranscript,
  onLoadYamlToLab,
  onJumpToChart,
  onCloseDrawer,
}: QuantAiChatWorkspaceProps) {
  const [selectedAgent, setSelectedAgent] = useState<string>('MARKET_RESEARCH');
  const [depth, setDepth] = useState<ChatDepth>('IN_DEPTH');
  const [prompt, setPrompt] = useState('');
  const [showContextHud, setShowContextHud] = useState(false);
  const [scopes, setScopes] = useState<AiChatContextScopes>({
    market: true,
    indicators: true,
    portfolio: true,
    news: true,
  });

  // Resizable dimensions (drag-to-resize + presets)
  const [sizePreset, setSizePreset] = useState<SizePreset>('EXPANDED');
  const [workspaceHeight, setWorkspaceHeight] = useState<number>(620);
  const [drawerWidth, setDrawerWidth] = useState<number>(620);
  const [isDragging, setIsDragging] = useState(false);

  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [loadedYamlId, setLoadedYamlId] = useState<string | null>(null);

  const threadEndRef = useRef<HTMLDivElement | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  // Chronological order (oldest -> newest) for natural reading
  const orderedMessages = useMemo(
    () => [...aiTranscript].sort((a, b) => a.timestamp - b.timestamp),
    [aiTranscript]
  );

  // Auto-scroll smoothly when new message arrives or loading starts
  useEffect(() => {
    threadEndRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' });
  }, [orderedMessages.length, aiLoading]);

  // Escape exits fullscreen mode cleanly
  useEffect(() => {
    if (sizePreset !== 'FULLSCREEN') return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setSizePreset('EXPANDED');
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [sizePreset]);

  const asciiBanner = useMemo(() => renderQuantOsBanner(strictAscii), [strictAscii]);
  const liveTelemetryAscii = useMemo(
    () =>
      renderAsciiTelemetryCard({
        symbol: selectedSymbol,
        timeframe: selectedTimeframe,
        quote,
        indicators,
        orderBook,
        portfolio,
        strictAscii,
      }),
    [selectedSymbol, selectedTimeframe, quote, indicators, orderBook, portfolio, strictAscii]
  );

  // Vertical bottom-edge drag handler (workspace mode)
  const handleVerticalDragStart = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      const startY = e.clientY;
      const startH = workspaceHeight;
      setIsDragging(true);
      if (sizePreset === 'FULLSCREEN') setSizePreset('EXPANDED');

      const onMove = (ev: PointerEvent) => {
        const next = Math.max(360, Math.min(920, startH + (ev.clientY - startY)));
        setWorkspaceHeight(Math.round(next));
      };
      const onUp = () => {
        setIsDragging(false);
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
    },
    [sizePreset, workspaceHeight]
  );

  // Horizontal left-edge drag handler (drawer mode)
  const handleHorizontalDragStart = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      const startX = e.clientX;
      const startW = drawerWidth;
      setIsDragging(true);
      if (sizePreset === 'FULLSCREEN') setSizePreset('EXPANDED');

      const onMove = (ev: PointerEvent) => {
        const maxW = Math.min(1120, window.innerWidth - 64);
        const next = Math.max(400, Math.min(maxW, startW + (startX - ev.clientX)));
        setDrawerWidth(Math.round(next));
      };
      const onUp = () => {
        setIsDragging(false);
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
      };
      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
    },
    [drawerWidth, sizePreset]
  );

  const handleApplyPreset = (preset: SizePreset) => {
    setSizePreset(preset);
    if (preset === 'COMPACT') {
      setWorkspaceHeight(430);
      setDrawerWidth(460);
    } else if (preset === 'EXPANDED') {
      setWorkspaceHeight(660);
      setDrawerWidth(680);
    }
  };

  const handleSend = useCallback(
    async (rawInput?: string, overrideAgent?: string) => {
      const text = (rawInput ?? prompt).trim();
      if (!text || aiLoading) return;
      if (!rawInput) setPrompt('');

      const lower = text.toLowerCase();

      // Local instant slash commands
      if (lower === '/clear') {
        onClearTranscript();
        return;
      }

      if (lower === '/ascii' || lower.startsWith('/ascii ')) {
        const table = renderAsciiMarketSummaryTable(quotes, strictAscii, 10);
        const asciiReport = [
          '```text',
          liveTelemetryAscii,
          '',
          'MULTI-ASSET LIVE PULSE (TOP 10):',
          table,
          '```',
          '',
          `Generated locally at \`${new Date().toISOString()}\` directly from active live quotes, calculated indicators, and paper OMS ledger.`,
        ].join('\n');

        onAppendLocalMessage({
          id: `ascii-${Date.now()}`,
          agent: 'ASCII_TELEMETRY',
          prompt: text,
          response: asciiReport,
          followUps: [
            `Interpret this ${selectedSymbol} (${selectedTimeframe}) regime and key invalidation levels`,
            `Draft a causal YAML strategy tailored to ${selectedSymbol}'s current volatility regime`,
            `Audit paper portfolio exposure against current ${selectedSymbol} order-book liquidity`,
          ],
          model: 'LOCAL_TUI',
          symbol: selectedSymbol,
          timeframe: selectedTimeframe,
          provider: quote?.provider ?? 'LOCAL',
          timestamp: Date.now(),
          localOnly: true,
        });
        return;
      }

      // Smart slash-command expansion to specialist roles
      let effectiveAgent = overrideAgent ?? selectedAgent;
      let effectivePrompt = text;
      if (lower.startsWith('/analyze')) {
        effectiveAgent = 'MARKET_RESEARCH';
        setSelectedAgent('MARKET_RESEARCH');
        const extra = text.slice(8).trim();
        effectivePrompt =
          extra ||
          `Perform an in-depth technical regime, indicator, volatility, and order-book microstructure analysis of ${selectedSymbol} (${selectedTimeframe}) with key support/resistance and invalidation levels.`;
      } else if (lower.startsWith('/strategy')) {
        effectiveAgent = 'STRATEGY_DEV';
        setSelectedAgent('STRATEGY_DEV');
        const extra = text.slice(9).trim();
        effectivePrompt =
          extra ||
          `Design a causal, zero-lookahead paper-mode trading strategy hypothesis for ${selectedSymbol} (${selectedTimeframe}) grounded in current regime and indicators. Include a valid QUANT//OS YAML strategy block I can load into the Strategy Lab.`;
      } else if (lower.startsWith('/risk')) {
        effectiveAgent = 'RISK_ANALYSIS';
        setSelectedAgent('RISK_ANALYSIS');
        const extra = text.slice(5).trim();
        effectivePrompt =
          extra ||
          `Audit current paper portfolio risk: equity, cash buffer, concentration, drawdown, ATR-based sizing for ${selectedSymbol}, macro blackout guard, and kill-switch readiness.`;
      } else if (lower.startsWith('/macro')) {
        effectiveAgent = 'NEWS_SENTIMENT';
        setSelectedAgent('NEWS_SENTIMENT');
        const extra = text.slice(6).trim();
        effectivePrompt =
          extra ||
          `Synthesize the latest verified Federal Reserve and financial news headlines and evaluate potential volatility and catalyst risks for ${selectedSymbol}.`;
      } else if (lower.startsWith('/portfolio')) {
        effectiveAgent = 'PORTFOLIO_INTEL';
        setSelectedAgent('PORTFOLIO_INTEL');
        const extra = text.slice(10).trim();
        effectivePrompt =
          extra ||
          `Evaluate my current paper portfolio positions, realized/unrealized PnL, active bots, and capital efficiency.`;
      }

      await onAskAi(effectiveAgent, effectivePrompt, { depth, contextScopes: scopes });
    },
    [
      aiLoading,
      depth,
      liveTelemetryAscii,
      onAppendLocalMessage,
      onAskAi,
      onClearTranscript,
      prompt,
      quote?.provider,
      quotes,
      scopes,
      selectedAgent,
      selectedSymbol,
      selectedTimeframe,
      strictAscii,
    ]
  );

  const handleCopy = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId((prev) => (prev === id ? null : prev)), 1600);
    } catch {
      // Clipboard blocked in sandbox — ignore cleanly
    }
  };

  const handleExportMarkdown = () => {
    const md = [
      `# QUANT//OS AI Research Transcript`,
      `Exported: ${new Date().toISOString()}`,
      `Active Instrument: ${selectedSymbol} (${selectedTimeframe})`,
      '',
      ...orderedMessages.flatMap((m) => [
        `---`,
        `## [${m.agent}] ${m.symbol} (${m.provider}) · ${new Date(m.timestamp).toISOString()}`,
        `**Prompt:** ${m.prompt}`,
        '',
        m.response,
        '',
      ]),
    ].join('\n');

    const blob = new Blob([md], { type: 'text/markdown;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `quantos-ai-research-${selectedSymbol.replace('/', '-')}.md`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const activeScopeCount = Object.values(scopes).filter(Boolean).length;
  const showSlashAutocomplete = prompt.startsWith('/') && !prompt.includes(' ');
  const filteredSlash = showSlashAutocomplete
    ? SLASH_HINTS.filter((s) => s.cmd.startsWith(prompt.toLowerCase()))
    : [];

  const starterCards = [
    {
      title: `Full ${selectedSymbol} Regime & Microstructure Audit`,
      subtitle: 'RSI, MACD, Supertrend, L2 spread, key S/R & failure risks',
      agent: 'MARKET_RESEARCH',
      prompt: `Provide a thorough multi-factor technical and order-book microstructure breakdown of ${selectedSymbol} (${selectedTimeframe}) with exact levels, regime classification, and invalidation criteria.`,
    },
    {
      title: `Draft Testable YAML Strategy for ${selectedSymbol}`,
      subtitle: 'Generates ready-to-backtest QUANT//OS allowlisted YAML',
      agent: 'STRATEGY_DEV',
      prompt: `Design a causal rule-based paper strategy for ${selectedSymbol} (${selectedTimeframe}) suited to its current volatility regime, and include a valid QUANT//OS YAML strategy block I can load into the Strategy Lab.`,
    },
    {
      title: 'Paper Portfolio & Risk Governance Audit',
      subtitle: 'Drawdown, exposure limits, ATR sizing & kill-switch checks',
      agent: 'RISK_ANALYSIS',
      prompt: `Audit my current paper portfolio, open positions, drawdown, risk policy limits, and ATR-normalized position sizing for ${selectedSymbol}.`,
    },
    {
      title: 'Print Live ASCII Telemetry Matrix (/ascii)',
      subtitle: 'Instant local box-drawn ASCII gauges + top 10 market pulse',
      agent: 'MARKET_RESEARCH',
      prompt: '/ascii',
    },
  ];

  const isFullscreen = sizePreset === 'FULLSCREEN';

  const containerStyle: React.CSSProperties = isFullscreen
    ? {}
    : mode === 'drawer'
    ? { width: `min(${drawerWidth}px, 100vw)` }
    : { height: `${workspaceHeight}px` };

  const layoutIdPrefix = mode === 'drawer' ? 'drawer-ai' : 'workspace-ai';

  const chatInner = (
    <div
      style={containerStyle}
      className={`relative flex flex-col bg-[var(--term-surface)] border border-[var(--term-border)] overflow-hidden ${
        isFullscreen
          ? 'fixed inset-3 sm:inset-5 z-50 rounded-xl shadow-2xl border-[var(--term-border-strong)]'
          : mode === 'drawer'
          ? 'h-full border-r-0 border-y-0 rounded-none shadow-2xl'
          : 'rounded-xl w-full'
      } ${isDragging ? 'select-none' : ''}`}
    >
      {/* Left-Edge Horizontal Resize Handle (Drawer Mode, Desktop) */}
      {mode === 'drawer' && !isFullscreen && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Drag to resize AI Terminal width"
          onPointerDown={handleHorizontalDragStart}
          className="hidden sm:flex absolute left-0 top-0 bottom-0 w-2.5 -ml-1 z-20 cursor-ew-resize items-center justify-center group"
        >
          <div className="h-12 w-1 rounded-full bg-[var(--term-border-strong)] group-hover:bg-[var(--term-accent)] transition-colors" />
        </div>
      )}

      {/* Top Terminal Header Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-bg)] px-4 py-2.5 shrink-0">
        <div className="flex items-center gap-2.5 min-w-0">
          <Terminal className="h-4 w-4 text-[var(--term-accent)] shrink-0" aria-hidden="true" />
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h2 className="text-xs font-semibold text-[var(--term-fg-bright)] whitespace-nowrap">
                QUANT//OS AI Research Terminal
              </h2>
              <span className="font-mono text-[10px] text-[var(--term-fg-muted)] hidden sm:inline">
                · {selectedSymbol} ({selectedTimeframe}) · Gemini 4 · Advisory Only
              </span>
            </div>
          </div>
        </div>

        {/* Size & Session Controls */}
        <div className="flex items-center gap-1.5 shrink-0">
          {/* Size Presets */}
          <div
            className="hidden sm:inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] p-0.5"
            role="group"
            aria-label="Chat window size presets"
          >
            {(
              [
                ['COMPACT', 'Compact'],
                ['EXPANDED', 'Expanded'],
              ] as [SizePreset, string][]
            ).map(([preset, label]) => {
              const active = sizePreset === preset;
              return (
                <button
                  key={preset}
                  type="button"
                  onClick={() => handleApplyPreset(preset)}
                  className={`relative rounded-md px-2 py-0.5 text-[11px] font-medium cursor-pointer transition-colors ${
                    active ? 'text-[var(--term-fg-bright)]' : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`${layoutIdPrefix}-size-pill`}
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

          <span className="hidden lg:inline font-mono text-[10px] text-[var(--term-fg-muted)] px-1">
            {isFullscreen ? 'FULL' : mode === 'drawer' ? `${drawerWidth}px` : `${workspaceHeight}px`}
          </span>

          <button
            type="button"
            onClick={() => setSizePreset(isFullscreen ? 'EXPANDED' : 'FULLSCREEN')}
            aria-label={isFullscreen ? 'Exit full screen chat' : 'Expand chat to full screen'}
            title={isFullscreen ? 'Exit Full Screen (Esc)' : 'Full Screen'}
            className="inline-flex items-center justify-center rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] p-1.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
          >
            {isFullscreen ? (
              <Minimize2 className="h-3.5 w-3.5" aria-hidden="true" />
            ) : (
              <Maximize2 className="h-3.5 w-3.5" aria-hidden="true" />
            )}
          </button>

          <button
            type="button"
            onClick={() => setShowContextHud((v) => !v)}
            aria-expanded={showContextHud}
            className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] font-medium transition-colors cursor-pointer whitespace-nowrap ${
              showContextHud
                ? 'border-[var(--term-accent)] bg-[var(--term-surface-alt)] text-[var(--term-fg-bright)]'
                : 'border-[var(--term-border)] bg-[var(--term-surface)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)]'
            }`}
          >
            <SlidersHorizontal className="h-3 w-3" aria-hidden="true" />
            <span className="hidden md:inline">Context ({activeScopeCount}/4)</span>
          </button>

          {orderedMessages.length > 0 && (
            <>
              <button
                type="button"
                onClick={handleExportMarkdown}
                aria-label="Export AI research transcript as Markdown"
                title="Export Markdown (.md)"
                className="inline-flex items-center justify-center rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] p-1.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
              >
                <Download className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
              <button
                type="button"
                onClick={onClearTranscript}
                aria-label="Clear AI chat transcript"
                title="Clear thread"
                className="inline-flex items-center justify-center rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] p-1.5 text-[var(--term-fg-muted)] hover:text-[var(--term-down)] hover:border-[var(--term-down)]/60 transition-colors cursor-pointer"
              >
                <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </>
          )}

          {mode === 'drawer' && onCloseDrawer && (
            <button
              type="button"
              onClick={onCloseDrawer}
              aria-label="Close AI Terminal drawer"
              className="inline-flex items-center justify-center rounded-md border border-[var(--term-border)] bg-[var(--term-surface)] p-1.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
            >
              <PanelRightClose className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          )}
        </div>
      </div>

      {/* Specialist Role & Depth Control Ribbon */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-2 shrink-0">
        <div
          className="inline-flex flex-wrap items-center gap-0.5 rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
          role="group"
          aria-label="AI Specialist Agent"
        >
          {AGENT_ROLES.map((r) => {
            const active = selectedAgent === r.id;
            return (
              <button
                key={r.id}
                type="button"
                onClick={() => setSelectedAgent(r.id)}
                className={`relative rounded-md px-2.5 py-1 text-[11px] font-medium cursor-pointer whitespace-nowrap transition-colors ${
                  active ? 'text-[var(--term-fg-bright)]' : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                }`}
              >
                {active && (
                  <motion.span
                    layoutId={`${layoutIdPrefix}-agent-pill`}
                    transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                    className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                    aria-hidden="true"
                  />
                )}
                <span className="relative z-10">{mode === 'drawer' && drawerWidth < 540 ? r.short : r.label}</span>
              </button>
            );
          })}
        </div>

        {/* Depth Control */}
        <div className="flex items-center gap-1.5">
          <span className="text-[11px] text-[var(--term-fg-muted)] hidden sm:inline">Depth</span>
          <div
            className="inline-flex items-center rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-0.5"
            role="group"
            aria-label="Analysis Depth"
          >
            {DEPTH_OPTIONS.map((opt) => {
              const active = depth === opt.id;
              return (
                <button
                  key={opt.id}
                  type="button"
                  title={opt.desc}
                  onClick={() => setDepth(opt.id)}
                  className={`relative rounded-md px-2 py-0.5 text-[11px] font-medium cursor-pointer whitespace-nowrap transition-colors ${
                    active ? 'text-[var(--term-fg-bright)]' : 'text-[var(--term-fg-muted)] hover:text-[var(--term-fg)]'
                  }`}
                >
                  {active && (
                    <motion.span
                      layoutId={`${layoutIdPrefix}-depth-pill`}
                      transition={{ type: 'spring', stiffness: 460, damping: 34 }}
                      className="absolute inset-0 rounded-md bg-[var(--term-surface-alt)] border border-[var(--term-border-strong)]"
                      aria-hidden="true"
                    />
                  )}
                  <span className="relative z-10">{opt.label}</span>
                </button>
              );
            })}
          </div>
        </div>
      </div>

      {/* Collapsible Live Grounded Telemetry & Context Scope HUD */}
      <AnimatePresence initial={false}>
        {showContextHud && (
          <motion.div
            initial={{ opacity: 0, y: -6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -6 }}
            transition={{ duration: 0.16, ease: [0.16, 1, 0.3, 1] }}
            className="border-b border-[var(--term-border)] bg-[var(--term-bg)] px-4 py-3 space-y-2.5 shrink-0"
          >
            <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
              <span className="font-mono text-[var(--term-fg-muted)]">
                GROUNDED CONTEXT ATTACHED TO EVERY MESSAGE:
              </span>
              <div className="flex flex-wrap items-center gap-3">
                {(
                  [
                    ['market', 'Quote & L2 Book'],
                    ['indicators', 'Indicators & Regime'],
                    ['portfolio', 'Portfolio & Risk'],
                    ['news', 'Verified RSS News'],
                  ] as [keyof AiChatContextScopes, string][]
                ).map(([k, lbl]) => (
                  <label key={k} className="inline-flex items-center gap-1.5 cursor-pointer text-[var(--term-fg)]">
                    <input
                      type="checkbox"
                      checked={scopes[k]}
                      onChange={(e) => setScopes((prev) => ({ ...prev, [k]: e.target.checked }))}
                      className="accent-[var(--term-accent)]"
                    />
                    <span>{lbl}</span>
                  </label>
                ))}
              </div>
            </div>
            <pre className="font-mono text-[10px] leading-[1.35] text-[var(--term-fg)] overflow-x-auto">
              {liveTelemetryAscii}
            </pre>
          </motion.div>
        )}
      </AnimatePresence>

      {/* Main Scrollable Conversation Viewport */}
      <div className="flex-1 min-h-0 overflow-y-auto px-4 py-4 space-y-5 bg-[var(--term-bg)]/45">
        {orderedMessages.length === 0 ? (
          <div className="max-w-3xl mx-auto space-y-5 py-2">
            {/* ASCII QUANT//OS Terminal Banner */}
            <div className="space-y-2">
              <pre className="font-mono text-[9px] sm:text-[10px] leading-[1.2] text-[var(--term-accent)] overflow-x-auto select-none">
                {asciiBanner}
              </pre>
              <p className="text-xs text-[var(--term-fg-muted)] leading-relaxed">
                Multi-turn quantitative research session grounded live in{' '}
                <span className="font-mono text-[var(--term-fg-bright)]">{selectedSymbol}</span> ({selectedTimeframe})
                quotes, causal indicators, L2 order-book liquidity, SQLite paper positions, and verified financial feeds.
                Type a question below or use slash commands (<code className="font-mono text-[var(--term-fg)]">/analyze</code>,{' '}
                <code className="font-mono text-[var(--term-fg)]">/strategy</code>,{' '}
                <code className="font-mono text-[var(--term-fg)]">/ascii</code>).
              </p>
            </div>

            {/* Live Box-Drawn ASCII Telemetry Snapshot */}
            <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 overflow-x-auto">
              <pre className="font-mono text-[10.5px] leading-[1.38] text-[var(--term-fg)]">
                {liveTelemetryAscii}
              </pre>
            </div>

            {/* 4 Interactive Deep-Dive Launchpads */}
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
              {starterCards.map((card) => (
                <button
                  key={card.title}
                  type="button"
                  disabled={aiLoading}
                  onClick={() => handleSend(card.prompt, card.agent)}
                  className="group text-left rounded-lg border border-[var(--term-border)] bg-[var(--term-surface)] hover:border-[var(--term-accent)] hover:bg-[var(--term-surface-alt)]/70 p-3 transition-colors cursor-pointer disabled:opacity-50"
                >
                  <div className="flex items-start justify-between gap-2">
                    <span className="text-xs font-semibold text-[var(--term-fg-bright)] group-hover:text-[var(--term-accent)] transition-colors">
                      {card.title}
                    </span>
                    <ArrowUpRight
                      className="h-3.5 w-3.5 text-[var(--term-fg-muted)] group-hover:text-[var(--term-accent)] shrink-0 mt-0.5 transition-colors"
                      aria-hidden="true"
                    />
                  </div>
                  <p className="text-[11px] text-[var(--term-fg-muted)] mt-1 leading-snug">{card.subtitle}</p>
                </button>
              ))}
            </div>
          </div>
        ) : (
          <div className="max-w-4xl mx-auto space-y-5">
            {orderedMessages.map((entry) => (
              <motion.article
                key={entry.id}
                initial={{ opacity: 0, y: 8 }}
                animate={{ opacity: 1, y: 0 }}
                transition={{ duration: 0.18, ease: [0.16, 1, 0.3, 1] }}
                className="space-y-2.5"
              >
                {/* User Terminal Prompt Line */}
                <div className="rounded-lg border border-[var(--term-border)] bg-[var(--term-surface-alt)]/65 px-3.5 py-2.5">
                  <div className="flex items-center justify-between gap-2 text-[10px] font-mono text-[var(--term-fg-muted)] mb-1">
                    <span className="text-[var(--term-accent)]">
                      quant@os:~/{entry.symbol.toLowerCase().replace('/', '-')}$
                    </span>
                    <span>{new Date(entry.timestamp).toISOString().slice(11, 19)} UTC</span>
                  </div>
                  <p className="text-xs sm:text-[13px] text-[var(--term-fg-bright)] leading-relaxed whitespace-pre-wrap">
                    {entry.prompt}
                  </p>
                </div>

                {/* AI Specialist Response Block */}
                <div
                  className={`rounded-lg border px-4 py-3.5 space-y-3 ${
                    entry.error
                      ? 'border-[var(--term-down)]/60 bg-[var(--term-down)]/5'
                      : 'border-[var(--term-border)] bg-[var(--term-surface)]'
                  }`}
                >
                  {/* Transparent Grounding Metadata Header */}
                  <div className="flex flex-wrap items-center justify-between gap-2 pb-2 border-b border-[var(--term-border)]/70 font-mono text-[10px]">
                    <div className="flex flex-wrap items-center gap-1.5 text-[var(--term-fg-muted)]">
                      <span className="text-[var(--term-info)] font-semibold">[{entry.agent}]</span>
                      <span aria-hidden="true">·</span>
                      <span className="text-[var(--term-fg-bright)]">
                        {entry.symbol}
                        {entry.timeframe ? ` ${entry.timeframe}` : ''}
                      </span>
                      <span aria-hidden="true">·</span>
                      <span>{entry.provider}</span>
                      {entry.contextSummary?.price !== null && entry.contextSummary?.price !== undefined && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span>Px {entry.contextSummary.price.toLocaleString('en-US')}</span>
                        </>
                      )}
                      {entry.contextSummary?.rsi14 !== null && entry.contextSummary?.rsi14 !== undefined && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span>RSI {entry.contextSummary.rsi14.toFixed(1)}</span>
                        </>
                      )}
                      {entry.depth && (
                        <>
                          <span aria-hidden="true">·</span>
                          <span>{entry.depth}</span>
                        </>
                      )}
                    </div>

                    <div className="flex items-center gap-1.5">
                      {entry.yamlSnippet && onLoadYamlToLab && (
                        <button
                          type="button"
                          onClick={() => {
                            onLoadYamlToLab(entry.yamlSnippet!);
                            setLoadedYamlId(entry.id);
                            setTimeout(() => setLoadedYamlId((p) => (p === entry.id ? null : p)), 2000);
                          }}
                          className="inline-flex items-center gap-1 rounded border border-[var(--term-accent)] bg-[var(--term-accent)]/12 px-2 py-0.5 text-[10px] font-sans font-medium text-[var(--term-accent)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer"
                        >
                          {loadedYamlId === entry.id ? (
                            <Check className="h-3 w-3" aria-hidden="true" />
                          ) : (
                            <Code2 className="h-3 w-3" aria-hidden="true" />
                          )}
                          <span>{loadedYamlId === entry.id ? 'Loaded in Lab' : 'Load YAML into Lab'}</span>
                        </button>
                      )}

                      {onJumpToChart && (
                        <button
                          type="button"
                          onClick={() => onJumpToChart(entry.symbol)}
                          className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] px-2 py-0.5 text-[10px] font-sans text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
                        >
                          <span>Chart</span>
                          <ArrowUpRight className="h-2.5 w-2.5" aria-hidden="true" />
                        </button>
                      )}

                      <button
                        type="button"
                        onClick={() => handleCopy(entry.id, entry.response)}
                        className="inline-flex items-center gap-1 rounded border border-[var(--term-border)] px-2 py-0.5 text-[10px] font-sans text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer"
                      >
                        {copiedId === entry.id ? (
                          <Check className="h-2.5 w-2.5 text-[var(--term-up)]" aria-hidden="true" />
                        ) : (
                          <Copy className="h-2.5 w-2.5" aria-hidden="true" />
                        )}
                        <span>{copiedId === entry.id ? 'Copied' : 'Copy'}</span>
                      </button>
                    </div>
                  </div>

                  {/* Rich Formatted Markdown Output */}
                  <div
                    className={`quant-markdown text-xs sm:text-[13px] leading-relaxed space-y-2.5 ${
                      entry.error ? 'text-[var(--term-down)]' : 'text-[var(--term-fg)]'
                    }`}
                  >
                    <ReactMarkdown
                      remarkPlugins={[remarkGfm]}
                      components={{
                        h1: ({ children }) => (
                          <h3 className="text-sm font-semibold text-[var(--term-fg-bright)] pt-1">{children}</h3>
                        ),
                        h2: ({ children }) => (
                          <h3 className="text-[13px] font-semibold text-[var(--term-fg-bright)] pt-1">{children}</h3>
                        ),
                        h3: ({ children }) => (
                          <h4 className="text-xs font-semibold text-[var(--term-fg-bright)] pt-1.5 border-b border-[var(--term-border)]/50 pb-1">
                            {children}
                          </h4>
                        ),
                        p: ({ children }) => <p className="leading-relaxed">{children}</p>,
                        ul: ({ children }) => <ul className="list-disc pl-5 space-y-1">{children}</ul>,
                        ol: ({ children }) => <ol className="list-decimal pl-5 space-y-1">{children}</ol>,
                        li: ({ children }) => <li className="leading-relaxed">{children}</li>,
                        strong: ({ children }) => (
                          <strong className="font-semibold text-[var(--term-fg-bright)]">{children}</strong>
                        ),
                        code: ({ className, children, ...props }) => {
                          const isBlock = Boolean(className) || String(children).includes('\n');
                          if (!isBlock) {
                            return (
                              <code
                                className="font-mono text-[11px] rounded bg-[var(--term-bg)] border border-[var(--term-border)] px-1 py-0.5 text-[var(--term-fg-bright)]"
                                {...props}
                              >
                                {children}
                              </code>
                            );
                          }
                          return (
                            <code
                              className="block font-mono text-[11px] leading-[1.4] text-[var(--term-fg-bright)] whitespace-pre overflow-x-auto"
                              {...props}
                            >
                              {children}
                            </code>
                          );
                        },
                        pre: ({ children }) => (
                          <pre className="rounded-lg border border-[var(--term-border)] bg-[var(--term-bg)] p-3 overflow-x-auto my-2">
                            {children}
                          </pre>
                        ),
                        table: ({ children }) => (
                          <div className="overflow-x-auto my-2 rounded-lg border border-[var(--term-border)]">
                            <table className="w-full text-left border-collapse font-mono text-[11px]">
                              {children}
                            </table>
                          </div>
                        ),
                        thead: ({ children }) => (
                          <thead className="bg-[var(--term-bg)] border-b border-[var(--term-border)] text-[var(--term-fg-muted)]">
                            {children}
                          </thead>
                        ),
                        th: ({ children }) => <th className="px-2.5 py-1.5 font-semibold">{children}</th>,
                        td: ({ children }) => (
                          <td className="px-2.5 py-1.5 border-t border-[var(--term-border)]/50">{children}</td>
                        ),
                        blockquote: ({ children }) => (
                          <blockquote className="rounded-md bg-[var(--term-bg)] border border-[var(--term-border)] px-3 py-2 text-[var(--term-fg-muted)]">
                            {children}
                          </blockquote>
                        ),
                      }}
                    >
                      {entry.response}
                    </ReactMarkdown>
                  </div>

                  {/* Interactive Clickable Follow-Up Suggestions */}
                  {entry.followUps && entry.followUps.length > 0 && (
                    <div className="pt-2 border-t border-[var(--term-border)]/60 space-y-1.5">
                      <div className="text-[10px] font-mono text-[var(--term-fg-muted)]">
                        SUGGESTED DEEP-DIVE FOLLOW-UPS:
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {entry.followUps.map((q) => (
                          <button
                            key={q}
                            type="button"
                            disabled={aiLoading}
                            onClick={() => handleSend(q, entry.agent === 'ASCII_TELEMETRY' ? selectedAgent : entry.agent)}
                            className="inline-flex items-center gap-1 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] text-[var(--term-fg)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] transition-colors cursor-pointer text-left disabled:opacity-50"
                          >
                            <Sparkles className="h-3 w-3 text-[var(--term-accent)] shrink-0" aria-hidden="true" />
                            <span>{q}</span>
                          </button>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              </motion.article>
            ))}

            {/* Active Thinking / Processing Indicator */}
            {aiLoading && (
              <div className="rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-4 py-3 font-mono text-xs text-[var(--term-fg-muted)] flex items-center gap-2.5">
                <span className="inline-block h-2 w-2 rounded-full bg-[var(--term-accent)] animate-pulse" aria-hidden="true" />
                <span>
                  Grounding live {selectedSymbol} ({selectedTimeframe}) telemetry & querying {selectedAgent} ({depth})...
                </span>
              </div>
            )}

            <div ref={threadEndRef} />
          </div>
        )}
      </div>

      {/* Interactive Slash-Command Autocomplete Popover */}
      <AnimatePresence>
        {filteredSlash.length > 0 && (
          <motion.div
            initial={{ opacity: 0, y: 6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 4 }}
            transition={{ duration: 0.14 }}
            className="border-t border-[var(--term-border)] bg-[var(--term-surface)] px-4 py-2 space-y-1 shrink-0"
          >
            <div className="text-[10px] font-mono text-[var(--term-fg-muted)]">SLASH COMMANDS</div>
            <div className="flex flex-wrap gap-1.5">
              {filteredSlash.map((item) => (
                <button
                  key={item.cmd}
                  type="button"
                  onClick={() => {
                    setPrompt(item.cmd + ' ');
                    textareaRef.current?.focus();
                  }}
                  className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2 py-1 text-[11px] hover:border-[var(--term-accent)] cursor-pointer"
                >
                  <span className="font-mono font-semibold text-[var(--term-accent)]">{item.cmd}</span>
                  <span className="text-[var(--term-fg-muted)]">{item.desc}</span>
                </button>
              ))}
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* Bottom Terminal Composer */}
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void handleSend();
        }}
        className="border-t border-[var(--term-border)] bg-[var(--term-bg)] px-4 py-3 space-y-2 shrink-0"
      >
        <div className="flex items-end gap-2.5 rounded-lg border border-[var(--term-border-strong)] bg-[var(--term-surface)] px-3 py-2 focus-within:border-[var(--term-accent)] transition-colors">
          <span className="font-mono text-xs text-[var(--term-accent)] self-start pt-0.5 shrink-0 select-none">
            &gt;_
          </span>
          <textarea
            ref={textareaRef}
            rows={2}
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault();
                void handleSend();
              }
            }}
            placeholder={`Ask ${selectedAgent.toLowerCase().replace('_', ' ')} about ${selectedSymbol} (${selectedTimeframe}), or type /analyze, /strategy, /risk, /ascii...`}
            aria-label="AI Research Copilot Prompt"
            className="flex-1 resize-none bg-transparent text-xs sm:text-[13px] text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)] focus:outline-none leading-relaxed max-h-36"
          />
          <button
            type="submit"
            disabled={aiLoading || !prompt.trim()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--term-accent)] px-3.5 py-2 text-xs font-semibold text-[var(--term-accent-fg)] hover:opacity-90 transition-opacity cursor-pointer disabled:opacity-45 shrink-0"
          >
            <Send className="h-3.5 w-3.5" aria-hidden="true" />
            <span>{aiLoading ? 'Analyzing' : 'Send'}</span>
          </button>
        </div>

        {/* Quick Command Ribbon */}
        <div className="flex flex-wrap items-center justify-between gap-2 text-[10px] font-mono text-[var(--term-fg-muted)]">
          <div className="flex flex-wrap items-center gap-1.5">
            {(['/analyze', '/strategy', '/risk', '/macro', '/ascii'] as const).map((cmd) => (
              <button
                key={cmd}
                type="button"
                disabled={aiLoading}
                onClick={() => void handleSend(cmd)}
                className="rounded border border-[var(--term-border)] bg-[var(--term-surface)] px-1.5 py-0.5 text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-accent)] transition-colors cursor-pointer disabled:opacity-40"
              >
                {cmd}
              </button>
            ))}
          </div>
          <span className="hidden sm:inline">Enter to send · Shift+Enter newline · Drag edge to resize</span>
        </div>
      </form>

      {/* Bottom Vertical Drag-to-Resize Handle (Workspace Mode) */}
      {mode === 'workspace' && !isFullscreen && (
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="Drag to resize AI Terminal height"
          onPointerDown={handleVerticalDragStart}
          className="flex items-center justify-center h-3.5 border-t border-[var(--term-border)] bg-[var(--term-surface)] hover:bg-[var(--term-surface-alt)] cursor-ns-resize transition-colors group shrink-0"
        >
          <GripHorizontal
            className="h-3.5 w-3.5 text-[var(--term-fg-muted)] group-hover:text-[var(--term-accent)] transition-colors"
            aria-hidden="true"
          />
        </div>
      )}

      {/* Drawer Resize Visual Grip Hint */}
      {mode === 'drawer' && !isFullscreen && (
        <div
          aria-hidden="true"
          className="hidden sm:flex pointer-events-none absolute left-0.5 top-1/2 -translate-y-1/2 text-[var(--term-fg-muted)]/50"
        >
          <GripVertical className="h-4 w-4" />
        </div>
      )}
    </div>
  );

  // Fullscreen backdrop wrapper
  if (isFullscreen) {
    return (
      <>
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          onClick={() => setSizePreset('EXPANDED')}
          className="fixed inset-0 z-40 bg-black/65 backdrop-blur-sm"
          aria-hidden="true"
        />
        {chatInner}
      </>
    );
  }

  return chatInner;
}
