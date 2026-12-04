import type { AssetClass, StrategyId, TerminalTheme, Timeframe } from '../types';

export type ParsedCliCommand =
  | { type: 'HELP' }
  | { type: 'CLEAR' }
  | { type: 'MARKETS'; assetClass?: AssetClass | 'ALL' }
  | { type: 'QUOTE'; symbol: string }
  | { type: 'CHART'; symbol: string; timeframe?: Timeframe }
  | { type: 'ORDERBOOK'; symbol: string }
  | { type: 'INDICATORS' }
  | { type: 'SCANNER' }
  | { type: 'NEWS' }
  | { type: 'BACKTEST'; strategyId: StrategyId; symbol: string; timeframe?: Timeframe }
  | { type: 'BOT'; action: 'list' | 'start' | 'pause' | 'stop'; target?: string }
  | { type: 'PORTFOLIO' }
  | { type: 'POSITIONS' }
  | { type: 'ORDERS' }
  | { type: 'RISK' }
  | { type: 'TRADE_PREVIEW'; symbol: string; side: 'BUY' | 'SELL'; qty: number; reduceOnly: boolean }
  | { type: 'TRADE_CONFIRM'; intentId: string }
  | { type: 'KILL_SWITCH'; action: 'activate' | 'reset' }
  | { type: 'THEME'; theme: TerminalTheme }
  | { type: 'ASCII'; enabled: boolean }
  | { type: 'CRT'; enabled: boolean }
  | { type: 'AI_ASK'; prompt: string }
  | { type: 'DOCTOR' }
  | { type: 'UNKNOWN'; raw: string; suggestion?: string };

export const CLI_AUTOCOMPLETE_COMMANDS: string[] = [
  'help',
  'markets',
  'markets crypto',
  'markets forex',
  'markets commodities',
  'markets stocks',
  'markets indices',
  'quote BTC/USD',
  'quote ETH/USD',
  'quote EUR/USD',
  'quote XAU/USD',
  'chart BTC/USD --timeframe 15m',
  'chart ETH/USD --timeframe 1h',
  'chart XAU/USD --timeframe 1h',
  'orderbook BTC/USD',
  'indicators',
  'scanner',
  'news',
  'backtest ema_crossover --symbol BTC/USD',
  'backtest rsi_mean_reversion --symbol ETH/USD',
  'backtest macd_momentum --symbol SOL/USD',
  'bot list',
  'bot start btc-ema-crossover',
  'bot pause btc-ema-crossover',
  'bot stop btc-ema-crossover',
  'portfolio',
  'positions',
  'orders',
  'risk',
  'trade preview BTC/USD --side buy --qty 0.05',
  'trade confirm ',
  'kill-switch activate',
  'kill-switch reset',
  'theme amber',
  'theme green',
  'theme mono',
  'theme dos',
  'theme cyber',
  'theme contrast',
  'ascii on',
  'ascii off',
  'crt on',
  'crt off',
  'ai ask "Analyze current Bitcoin market structure and risk"',
  'doctor',
  'clear',
];

const VALID_TIMEFRAMES: Timeframe[] = ['1m', '5m', '15m', '1h', '4h', '1d'];
const VALID_THEMES: TerminalTheme[] = ['amber', 'green', 'mono', 'dos', 'cyber', 'contrast'];
const VALID_STRATEGIES: StrategyId[] = [
  'ema_crossover',
  'rsi_mean_reversion',
  'macd_momentum',
  'bollinger_reversion',
  'donchian_breakout',
  'vwap_reversion',
  'volatility_breakout',
  'regime_adaptive',
];

function tokenize(input: string): string[] {
  const matches = input.match(/"[^"]*"|'[^']*'|\S+/g) ?? [];
  return matches.map((m) => m.replace(/^["']|["']$/g, ''));
}

function getFlag(tokens: string[], flag: string): string | undefined {
  const idx = tokens.indexOf(flag);
  if (idx >= 0 && idx + 1 < tokens.length) return tokens[idx + 1];
  return undefined;
}

export function parseQuantCommand(rawInput: string): ParsedCliCommand {
  const cleaned = rawInput.trim().replace(/^quant\s+/i, '');
  if (!cleaned) return { type: 'HELP' };

  const tokens = tokenize(cleaned);
  const cmd = tokens[0]?.toLowerCase() ?? '';

  if (cmd === 'help' || cmd === '?') return { type: 'HELP' };
  if (cmd === 'clear' || cmd === 'cls') return { type: 'CLEAR' };
  if (cmd === 'indicators') return { type: 'INDICATORS' };
  if (cmd === 'scanner') return { type: 'SCANNER' };
  if (cmd === 'news') return { type: 'NEWS' };
  if (cmd === 'portfolio') return { type: 'PORTFOLIO' };
  if (cmd === 'positions') return { type: 'POSITIONS' };
  if (cmd === 'orders') return { type: 'ORDERS' };
  if (cmd === 'risk') return { type: 'RISK' };
  if (cmd === 'doctor' || (cmd === 'system' && tokens[1]?.toLowerCase() === 'status')) {
    return { type: 'DOCTOR' };
  }

  if (cmd === 'markets') {
    const arg = tokens[1]?.toUpperCase();
    const map: Record<string, AssetClass | 'ALL'> = {
      ALL: 'ALL',
      CRYPTO: 'CRYPTO',
      FOREX: 'FOREX',
      FX: 'FOREX',
      COMMODITIES: 'COMMODITIES',
      STOCKS: 'STOCKS',
      INDICES: 'INDICES',
    };
    return { type: 'MARKETS', assetClass: arg ? map[arg] ?? 'ALL' : 'ALL' };
  }

  if (cmd === 'quote' && tokens[1]) {
    return { type: 'QUOTE', symbol: tokens[1].toUpperCase() };
  }

  if (cmd === 'chart' && tokens[1]) {
    const tfArg = getFlag(tokens, '--timeframe') ?? getFlag(tokens, '-t');
    const timeframe = VALID_TIMEFRAMES.includes(tfArg as Timeframe) ? (tfArg as Timeframe) : undefined;
    return { type: 'CHART', symbol: tokens[1].toUpperCase(), timeframe };
  }

  if (cmd === 'orderbook' && tokens[1]) {
    return { type: 'ORDERBOOK', symbol: tokens[1].toUpperCase() };
  }

  if (cmd === 'backtest') {
    const stratRaw = (tokens[1] ?? 'ema_crossover').toLowerCase().replace(/-/g, '_');
    const strategyId = VALID_STRATEGIES.includes(stratRaw as StrategyId)
      ? (stratRaw as StrategyId)
      : 'ema_crossover';
    const symbol = (getFlag(tokens, '--symbol') ?? getFlag(tokens, '-s') ?? 'BTC/USD').toUpperCase();
    const tfArg = getFlag(tokens, '--timeframe') ?? getFlag(tokens, '-t');
    const timeframe = VALID_TIMEFRAMES.includes(tfArg as Timeframe) ? (tfArg as Timeframe) : undefined;
    return { type: 'BACKTEST', strategyId, symbol, timeframe };
  }

  if (cmd === 'bot') {
    const sub = (tokens[1] ?? 'list').toLowerCase();
    if (sub === 'list' || sub === 'start' || sub === 'pause' || sub === 'stop') {
      return { type: 'BOT', action: sub, target: tokens[2] };
    }
  }

  if (cmd === 'trade') {
    const sub = tokens[1]?.toLowerCase();
    if (sub === 'preview' && tokens[2]) {
      const symbol = tokens[2].toUpperCase();
      const side = (getFlag(tokens, '--side') ?? 'buy').toUpperCase() === 'SELL' ? 'SELL' : 'BUY';
      const qty = Number(getFlag(tokens, '--qty') ?? '0.01');
      const reduceOnly = tokens.includes('--reduce-only');
      return { type: 'TRADE_PREVIEW', symbol, side, qty, reduceOnly };
    }
    if (sub === 'confirm' && tokens[2]) {
      return { type: 'TRADE_CONFIRM', intentId: tokens[2].toUpperCase() };
    }
  }

  if (cmd === 'kill-switch' || cmd === 'killswitch') {
    const action = tokens[1]?.toLowerCase() === 'reset' ? 'reset' : 'activate';
    return { type: 'KILL_SWITCH', action };
  }

  if (cmd === 'theme' && tokens[1]) {
    const t = tokens[1].toLowerCase() as TerminalTheme;
    if (VALID_THEMES.includes(t)) return { type: 'THEME', theme: t };
  }

  if (cmd === 'ascii') {
    return { type: 'ASCII', enabled: tokens[1]?.toLowerCase() !== 'off' };
  }

  if (cmd === 'crt') {
    return { type: 'CRT', enabled: tokens[1]?.toLowerCase() !== 'off' };
  }

  if (cmd === 'ai') {
    const sub = tokens[1]?.toLowerCase();
    const prompt = sub === 'ask' || sub === 'explain' ? tokens.slice(2).join(' ') : tokens.slice(1).join(' ');
    if (prompt.trim()) return { type: 'AI_ASK', prompt: prompt.trim() };
  }

  const suggestion = CLI_AUTOCOMPLETE_COMMANDS.find((c) => c.startsWith(cmd));
  return { type: 'UNKNOWN', raw: rawInput, suggestion };
}
