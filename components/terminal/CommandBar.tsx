'use client';

import React, { useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, motion } from 'motion/react';
import { Activity, ChevronDown, ChevronUp, TerminalSquare } from 'lucide-react';
import { CLI_AUTOCOMPLETE_COMMANDS } from '@/lib/terminal/cli-parser';

export interface TerminalLogEntry {
  id: string;
  time: number;
  command?: string;
  output: string;
  tone?: 'normal' | 'ok' | 'warn' | 'error';
}

interface CommandBarProps {
  logs: TerminalLogEntry[];
  onExecute: (command: string) => Promise<void>;
  executionLogCount?: number;
  executionLogOpen?: boolean;
  onToggleExecutionLog?: () => void;
}

export default function CommandBar({
  logs,
  onExecute,
  executionLogCount,
  executionLogOpen = false,
  onToggleExecutionLog,
}: CommandBarProps) {
  const [input, setInput] = useState('');
  const [history, setHistory] = useState<string[]>([]);
  const [histIdx, setHistIdx] = useState<number>(-1);
  const [expanded, setExpanded] = useState<boolean>(false);
  const [running, setRunning] = useState(false);
  const logEndRef = useRef<HTMLDivElement | null>(null);

  const suggestion = useMemo(() => {
    const trimmed = input.trim();
    if (!trimmed) return '';
    const match = CLI_AUTOCOMPLETE_COMMANDS.find(
      (c) => c.toLowerCase().startsWith(trimmed.toLowerCase()) && c.length > trimmed.length
    );
    return match ?? '';
  }, [input]);

  useEffect(() => {
    if (expanded) {
      logEndRef.current?.scrollIntoView({ behavior: 'smooth' });
    }
  }, [logs.length, expanded]);

  const submitCommand = async (raw: string) => {
    const cmd = raw.trim();
    if (!cmd || running) return;
    setRunning(true);
    setHistory((h) => [cmd, ...h.slice(0, 49)]);
    setHistIdx(-1);
    setInput('');
    setExpanded(true);
    try {
      await onExecute(cmd);
    } finally {
      setRunning(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Tab' && suggestion) {
      e.preventDefault();
      setInput(suggestion);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (history.length > 0) {
        const next = Math.min(history.length - 1, histIdx + 1);
        setHistIdx(next);
        setInput(history[next]);
      }
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (histIdx <= 0) {
        setHistIdx(-1);
        setInput('');
      } else {
        const next = histIdx - 1;
        setHistIdx(next);
        setInput(history[next]);
      }
    }
  };

  return (
    <footer className="sticky bottom-0 z-30 border-t border-[var(--term-border)] bg-[var(--term-surface)]/95 backdrop-blur-md">
      {/* Smooth Animated CLI Output Drawer */}
      <AnimatePresence initial={false}>
        {expanded && (
          <motion.div
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 6 }}
            transition={{ duration: 0.18, ease: [0.16, 1, 0.3, 1] }}
            aria-label="Terminal Command Output"
            className="max-h-56 overflow-y-auto border-b border-[var(--term-border)] bg-[var(--term-bg)] px-4 py-3 font-mono text-[11px] space-y-2"
          >
            {logs.length === 0 ? (
              <div className="text-[var(--term-fg-muted)]">
                Type <span className="text-[var(--term-fg-bright)]">help</span> for available QUANT//OS commands. Press Tab to autocomplete.
              </div>
            ) : (
              logs.map((entry) => (
                <div key={entry.id} className="space-y-0.5">
                  {entry.command && (
                    <div className="text-[var(--term-accent)]">
                      quant@os:~$ <span className="text-[var(--term-fg-bright)]">{entry.command}</span>
                    </div>
                  )}
                  <pre
                    className={`whitespace-pre-wrap leading-relaxed ${
                      entry.tone === 'error'
                        ? 'text-[var(--term-down)]'
                        : entry.tone === 'warn'
                        ? 'text-[var(--term-warn)]'
                        : entry.tone === 'ok'
                        ? 'text-[var(--term-up)]'
                        : 'text-[var(--term-fg)]'
                    }`}
                  >
                    {entry.output}
                  </pre>
                </div>
              ))
            )}
            <div ref={logEndRef} />
          </motion.div>
        )}
      </AnimatePresence>

      {/* Minimalist Command Bar */}
      <form
        onSubmit={(e) => {
          e.preventDefault();
          submitCommand(input);
        }}
        className="flex items-center gap-3 px-4 h-10 text-xs"
      >
        <div className="flex items-center gap-1.5 shrink-0 font-mono text-[11px] font-semibold text-[var(--term-accent)]">
          <TerminalSquare className="h-3.5 w-3.5" aria-hidden="true" />
          <span>quant@os</span>
        </div>

        <div className="relative flex-1 min-w-0">
          <input
            type="text"
            value={input}
            onChange={(e) => setInput(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder="Run command (help, quote BTC/USD, backtest ema_crossover --symbol BTC/USD, portfolio, risk)..."
            aria-label="QUANT OS Terminal Command Input"
            className="w-full bg-transparent font-mono text-xs text-[var(--term-fg-bright)] placeholder:text-[var(--term-fg-muted)] focus:outline-none"
          />
          {suggestion && (
            <span className="pointer-events-none hidden md:inline absolute right-1 top-1/2 -translate-y-1/2 font-mono text-[10px] text-[var(--term-fg-muted)]">
              Tab · {suggestion}
            </span>
          )}
        </div>

        <div className="hidden lg:flex items-center gap-1.5 shrink-0">
          {['help', 'portfolio', 'risk', 'doctor'].map((cmd) => (
            <button
              key={cmd}
              type="button"
              onClick={() => submitCommand(cmd)}
              className="rounded px-2 py-0.5 font-mono text-[11px] text-[var(--term-fg-muted)] hover:bg-[var(--term-surface-alt)] hover:text-[var(--term-fg-bright)] transition-colors cursor-pointer"
            >
              {cmd}
            </button>
          ))}
        </div>

        {onToggleExecutionLog && (
          <button
            type="button"
            onClick={onToggleExecutionLog}
            aria-label={executionLogOpen ? 'Close real-time execution log window' : 'Open real-time execution log window'}
            aria-expanded={executionLogOpen}
            className={`inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-[11px] font-medium transition-colors cursor-pointer shrink-0 ${
              executionLogOpen
                ? 'border-[var(--term-accent)]/60 bg-[var(--term-accent)]/12 text-[var(--term-accent)]'
                : 'border-[var(--term-border)] bg-[var(--term-bg)] text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)]'
            }`}
          >
            <Activity className="h-3 w-3" aria-hidden="true" />
            <span>Exec Log{typeof executionLogCount === 'number' ? ` (${executionLogCount})` : ''}</span>
          </button>
        )}

        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          aria-label={expanded ? 'Collapse command output' : 'Expand command output'}
          aria-expanded={expanded}
          className="inline-flex items-center gap-1.5 rounded-md border border-[var(--term-border)] bg-[var(--term-bg)] px-2.5 py-1 text-[11px] font-medium text-[var(--term-fg-muted)] hover:text-[var(--term-fg-bright)] hover:border-[var(--term-border-strong)] transition-colors cursor-pointer shrink-0"
        >
          {expanded ? <ChevronDown className="h-3 w-3" /> : <ChevronUp className="h-3 w-3" />}
          <span>Console ({logs.length})</span>
        </button>
      </form>
    </footer>
  );
}
