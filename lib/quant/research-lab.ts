import type { Timeframe } from '../types';
import type { ParsedYamlStrategy } from './yaml-strategy';

export type StrategyStyle =
  | 'TREND_FOLLOWING'
  | 'MEAN_REVERSION'
  | 'MOMENTUM_BREAKOUT'
  | 'VOLUME_FLOW'
  | 'HYBRID_CUSTOM';

export type RiskAppetite = 'CONSERVATIVE' | 'MODERATE' | 'AGGRESSIVE';

export type IndicatorFamily =
  | 'EMA_TREND'
  | 'SUPERTREND'
  | 'ICHIMOKU'
  | 'RSI_14'
  | 'MACD'
  | 'STOCHASTIC'
  | 'BOLLINGER'
  | 'KELTNER'
  | 'VWAP'
  | 'ADX_14'
  | 'CMF_MFI'
  | 'VOLUME';

export interface ResearchLabFormInput {
  strategyName: string;
  symbol: string;
  timeframe: Timeframe;
  style: StrategyStyle;
  thesis: string;
  selectedIndicators: IndicatorFamily[];
  entryNotes: string;
  exitNotes: string;
  requireTrendFilter: boolean;
  requireVolumeConfirm: boolean;
  riskAppetite: RiskAppetite;
  riskPerTradePct: number;
  stopLossAtrMult: number;
  takeProfitRR: number | null;
  trailingStopAtrMult: number | null;
  cooldownBars: number;
}

export interface IndicatorCatalogEntry {
  id: IndicatorFamily;
  label: string;
  category: 'TREND' | 'MOMENTUM' | 'VOLATILITY' | 'FLOW';
  description: string;
  predicates: string[];
}

export const INDICATOR_CATALOG: IndicatorCatalogEntry[] = [
  {
    id: 'EMA_TREND',
    label: 'EMA 20 / 50 Trend',
    category: 'TREND',
    description: 'Dynamic trend bias and pullback alignment',
    predicates: ['ema_20 > ema_50', 'close > ema_20', 'close < ema_20', 'close > ema_50'],
  },
  {
    id: 'SUPERTREND',
    label: 'Supertrend (ATR)',
    category: 'TREND',
    description: 'Volatility-adjusted directional regime flip',
    predicates: ['supertrend_up', 'supertrend_down'],
  },
  {
    id: 'ICHIMOKU',
    label: 'Ichimoku Cloud',
    category: 'TREND',
    description: 'Tenkan/Kijun institutional trend crossover',
    predicates: ['ichimoku_bullish', 'ichimoku_bearish'],
  },
  {
    id: 'ADX_14',
    label: 'ADX(14) Strength',
    category: 'TREND',
    description: 'Filters out weak sideways chop regimes',
    predicates: ['adx_14 > 20', 'adx_14 > 25', 'adx_14 < 20'],
  },
  {
    id: 'RSI_14',
    label: 'RSI(14)',
    category: 'MOMENTUM',
    description: 'Oversold dips, midline trend & overbought exits',
    predicates: ['rsi_14 < 35', 'rsi_14 < 40', 'rsi_14 > 50', 'rsi_14 > 65', 'rsi_14 > 70'],
  },
  {
    id: 'MACD',
    label: 'MACD Histogram',
    category: 'MOMENTUM',
    description: 'Momentum acceleration & zero-line shifts',
    predicates: ['macd_hist > 0', 'macd_hist < 0', 'roc_12 > 0'],
  },
  {
    id: 'STOCHASTIC',
    label: 'Stochastic %K',
    category: 'MOMENTUM',
    description: 'Short-term swing oscillator exhaustion',
    predicates: ['stoch_k < 25', 'stoch_k > 75'],
  },
  {
    id: 'BOLLINGER',
    label: 'Bollinger Bands',
    category: 'VOLATILITY',
    description: '2-sigma statistical mean reversion & expansion',
    predicates: ['close < bb_lower', 'close > bb_upper'],
  },
  {
    id: 'KELTNER',
    label: 'Keltner Channels',
    category: 'VOLATILITY',
    description: 'ATR channel breakout & squeeze expansion',
    predicates: ['close > keltner_upper', 'close < keltner_lower'],
  },
  {
    id: 'VWAP',
    label: 'Session VWAP',
    category: 'FLOW',
    description: 'Institutional fair-value anchor level',
    predicates: ['close > vwap', 'close < vwap'],
  },
  {
    id: 'CMF_MFI',
    label: 'CMF(20) & MFI(14)',
    category: 'FLOW',
    description: 'Accumulation / distribution money flow',
    predicates: ['cmf_20 > 0', 'cmf_20 < 0', 'mfi_14 < 30', 'mfi_14 > 70'],
  },
  {
    id: 'VOLUME',
    label: 'Volume Expansion',
    category: 'FLOW',
    description: 'Confirms breakouts above 20-bar avg volume',
    predicates: ['volume_above_avg'],
  },
];

export const RISK_APPETITE_PRESETS: Record<
  RiskAppetite,
  {
    label: string;
    subtitle: string;
    riskPerTradePct: number;
    stopLossAtrMult: number;
    takeProfitRR: number;
    trailingStopAtrMult: number;
    cooldownBars: number;
  }
> = {
  CONSERVATIVE: {
    label: 'Conservative',
    subtitle: 'Capital preservation · tight drawdown · higher cooldown',
    riskPerTradePct: 0.5,
    stopLossAtrMult: 1.5,
    takeProfitRR: 2.0,
    trailingStopAtrMult: 1.5,
    cooldownBars: 3,
  },
  MODERATE: {
    label: 'Moderate',
    subtitle: 'Balanced institutional Sharpe · asymmetric 2.5R target',
    riskPerTradePct: 1.0,
    stopLossAtrMult: 2.0,
    takeProfitRR: 2.5,
    trailingStopAtrMult: 1.8,
    cooldownBars: 2,
  },
  AGGRESSIVE: {
    label: 'Aggressive',
    subtitle: 'Wider trend room · 3.5R asymmetric runner (1x cash cap)',
    riskPerTradePct: 1.75,
    stopLossAtrMult: 2.5,
    takeProfitRR: 3.5,
    trailingStopAtrMult: 2.2,
    cooldownBars: 1,
  },
};

export const STRATEGY_STYLE_OPTIONS: {
  id: StrategyStyle;
  label: string;
  tagline: string;
}[] = [
  { id: 'TREND_FOLLOWING', label: 'Trend Following', tagline: 'Ride directional impulse & pullbacks' },
  { id: 'MEAN_REVERSION', label: 'Mean Reversion', tagline: 'Fade oversold extremes back to mean' },
  { id: 'MOMENTUM_BREAKOUT', label: 'Momentum Breakout', tagline: 'Capture squeeze & channel expansions' },
  { id: 'VOLUME_FLOW', label: 'Institutional Flow', tagline: 'VWAP + CMF accumulation confirmation' },
  { id: 'HYBRID_CUSTOM', label: 'Hybrid Custom', tagline: 'Multi-factor custom rule synthesis' },
];

export const RESEARCH_LAB_STARTERS: {
  label: string;
  patch: Partial<ResearchLabFormInput>;
}[] = [
  {
    label: 'EMA + RSI Trend Pullback',
    patch: {
      strategyName: 'ema_rsi_pullback_lab',
      style: 'TREND_FOLLOWING',
      thesis:
        'Capture continuation swings in established uptrends when price stays above the 50 EMA and momentum resets below RSI 45, riding the move with an ATR trailing stop.',
      selectedIndicators: ['EMA_TREND', 'RSI_14', 'ADX_14', 'CMF_MFI'],
      entryNotes: 'Require EMA 20 > EMA 50, ADX > 20, and positive money flow on dips.',
      exitNotes: 'Exit when price closes under EMA 20 or hits trailing stop / take-profit.',
      requireTrendFilter: true,
      requireVolumeConfirm: false,
      riskAppetite: 'MODERATE',
    },
  },
  {
    label: 'Bollinger + MFI Sniper',
    patch: {
      strategyName: 'bb_mfi_reversion_lab',
      style: 'MEAN_REVERSION',
      thesis:
        'Buy panic dips below the lower Bollinger Band when RSI and Money Flow Index signal oversold capitulation, taking profits on reversion back above RSI 62.',
      selectedIndicators: ['BOLLINGER', 'RSI_14', 'CMF_MFI', 'STOCHASTIC'],
      entryNotes: 'Enter when close < lower Bollinger Band and RSI < 38 or MFI < 32.',
      exitNotes: 'Exit on RSI > 65 or close above upper Bollinger Band.',
      requireTrendFilter: false,
      requireVolumeConfirm: false,
      riskAppetite: 'CONSERVATIVE',
    },
  },
  {
    label: 'Supertrend + VWAP Breakout',
    patch: {
      strategyName: 'supertrend_vwap_runner',
      style: 'MOMENTUM_BREAKOUT',
      thesis:
        'Trade high-conviction breakouts where Supertrend turns bullish above VWAP with expanding volume and positive MACD histogram.',
      selectedIndicators: ['SUPERTREND', 'VWAP', 'MACD', 'VOLUME'],
      entryNotes: 'Require Supertrend bullish, price above VWAP, and above-average volume.',
      exitNotes: 'Exit immediately if Supertrend flips bearish or MACD turns negative.',
      requireTrendFilter: true,
      requireVolumeConfirm: true,
      riskAppetite: 'AGGRESSIVE',
    },
  },
];

const VALID_TIMEFRAMES = new Set<Timeframe>(['1m', '5m', '15m', '1h', '4h', '1d']);
const VALID_STYLES = new Set<StrategyStyle>([
  'TREND_FOLLOWING',
  'MEAN_REVERSION',
  'MOMENTUM_BREAKOUT',
  'VOLUME_FLOW',
  'HYBRID_CUSTOM',
]);
const VALID_RISK_APPETITES = new Set<RiskAppetite>(['CONSERVATIVE', 'MODERATE', 'AGGRESSIVE']);
const VALID_INDICATORS = new Set<IndicatorFamily>(INDICATOR_CATALOG.map((c) => c.id));

export function createDefaultResearchLabInput(
  symbol = 'BTC/USD',
  timeframe: Timeframe = '15m'
): ResearchLabFormInput {
  const starter = RESEARCH_LAB_STARTERS[0].patch;
  const risk = RISK_APPETITE_PRESETS.MODERATE;
  return {
    strategyName: starter.strategyName ?? 'custom_lab_strategy',
    symbol,
    timeframe: VALID_TIMEFRAMES.has(timeframe) ? timeframe : '15m',
    style: starter.style ?? 'TREND_FOLLOWING',
    thesis: starter.thesis ?? '',
    selectedIndicators: starter.selectedIndicators ?? ['EMA_TREND', 'RSI_14'],
    entryNotes: starter.entryNotes ?? '',
    exitNotes: starter.exitNotes ?? '',
    requireTrendFilter: Boolean(starter.requireTrendFilter),
    requireVolumeConfirm: Boolean(starter.requireVolumeConfirm),
    riskAppetite: 'MODERATE',
    riskPerTradePct: risk.riskPerTradePct,
    stopLossAtrMult: risk.stopLossAtrMult,
    takeProfitRR: risk.takeProfitRR,
    trailingStopAtrMult: risk.trailingStopAtrMult,
    cooldownBars: risk.cooldownBars,
  };
}

export function validateResearchLabStep(
  step: 1 | 2 | 3,
  input: ResearchLabFormInput
): { valid: boolean; errors: string[] } {
  const errors: string[] = [];

  if (step === 1) {
    const cleanName = input.strategyName.trim();
    if (cleanName.length < 3) {
      errors.push('Enter a strategy name (at least 3 characters).');
    }
    if (input.thesis.trim().length < 15) {
      errors.push('Describe your strategy thesis in at least 15 characters.');
    }
    if (!VALID_TIMEFRAMES.has(input.timeframe)) {
      errors.push('Select a valid chart timeframe.');
    }
  } else if (step === 2) {
    if (input.selectedIndicators.length === 0) {
      errors.push('Select at least one technical indicator family.');
    }
    if (input.selectedIndicators.length > 6) {
      errors.push('Choose up to 6 indicators to keep rules crisp and avoid overfitting.');
    }
  } else if (step === 3) {
    if (!Number.isFinite(input.riskPerTradePct) || input.riskPerTradePct < 0.25 || input.riskPerTradePct > 2.5) {
      errors.push('Risk per trade must be between 0.25% and 2.50%.');
    }
    if (!Number.isFinite(input.stopLossAtrMult) || input.stopLossAtrMult < 0.8 || input.stopLossAtrMult > 4.5) {
      errors.push('ATR stop-loss multiplier must be between 0.8x and 4.5x.');
    }
    if (
      input.takeProfitRR !== null &&
      (!Number.isFinite(input.takeProfitRR) || input.takeProfitRR < 1.0 || input.takeProfitRR > 6.0)
    ) {
      errors.push('Take-profit R:R must be disabled or between 1.0R and 6.0R.');
    }
    if (
      input.trailingStopAtrMult !== null &&
      (!Number.isFinite(input.trailingStopAtrMult) ||
        input.trailingStopAtrMult < 0.8 ||
        input.trailingStopAtrMult > 4.5)
    ) {
      errors.push('Trailing stop ATR multiplier must be disabled or between 0.8x and 4.5x.');
    }
  }

  return { valid: errors.length === 0, errors };
}

export function normalizeResearchLabInput(raw: unknown): {
  valid: boolean;
  data?: ResearchLabFormInput;
  errors: string[];
} {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    return { valid: false, errors: ['Invalid Research Lab payload.'] };
  }
  const obj = raw as Record<string, unknown>;
  const errors: string[] = [];

  const strategyName = String(obj.strategyName ?? 'custom_lab_strategy')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_\-]/g, '_')
    .replace(/_+/g, '_')
    .slice(0, 40);

  const symbol = String(obj.symbol ?? 'BTC/USD').trim().toUpperCase().slice(0, 20);
  const rawTf = String(obj.timeframe ?? '15m') as Timeframe;
  const timeframe: Timeframe = VALID_TIMEFRAMES.has(rawTf) ? rawTf : '15m';

  const rawStyle = String(obj.style ?? 'TREND_FOLLOWING').toUpperCase() as StrategyStyle;
  const style: StrategyStyle = VALID_STYLES.has(rawStyle) ? rawStyle : 'TREND_FOLLOWING';

  const thesis = String(obj.thesis ?? '').trim().slice(0, 1200);
  if (thesis.length < 10) {
    errors.push('Strategy thesis description must be at least 10 characters.');
  }

  const rawInds = Array.isArray(obj.selectedIndicators) ? obj.selectedIndicators : [];
  const selectedIndicators: IndicatorFamily[] = [];
  for (const item of rawInds) {
    const id = String(item).toUpperCase() as IndicatorFamily;
    if (VALID_INDICATORS.has(id) && !selectedIndicators.includes(id)) {
      selectedIndicators.push(id);
      if (selectedIndicators.length >= 6) break;
    }
  }
  if (selectedIndicators.length === 0) {
    selectedIndicators.push('EMA_TREND', 'RSI_14');
  }

  const entryNotes = String(obj.entryNotes ?? '').trim().slice(0, 500);
  const exitNotes = String(obj.exitNotes ?? '').trim().slice(0, 500);
  const requireTrendFilter = Boolean(obj.requireTrendFilter);
  const requireVolumeConfirm = Boolean(obj.requireVolumeConfirm);

  const rawRiskAppetite = String(obj.riskAppetite ?? 'MODERATE').toUpperCase() as RiskAppetite;
  const riskAppetite: RiskAppetite = VALID_RISK_APPETITES.has(rawRiskAppetite)
    ? rawRiskAppetite
    : 'MODERATE';
  const preset = RISK_APPETITE_PRESETS[riskAppetite];

  const clamp = (val: unknown, fallback: number, min: number, max: number) => {
    const n = Number(val);
    return Number.isFinite(n) ? Number(Math.max(min, Math.min(max, n)).toFixed(2)) : fallback;
  };

  const riskPerTradePct = clamp(obj.riskPerTradePct, preset.riskPerTradePct, 0.25, 2.5);
  const stopLossAtrMult = clamp(obj.stopLossAtrMult, preset.stopLossAtrMult, 0.8, 4.5);

  const rawTp = obj.takeProfitRR;
  const takeProfitRR =
    rawTp === null || rawTp === '' || Number(rawTp) <= 0
      ? null
      : clamp(rawTp, preset.takeProfitRR, 1.0, 6.0);

  const rawTrail = obj.trailingStopAtrMult;
  const trailingStopAtrMult =
    rawTrail === null || rawTrail === '' || Number(rawTrail) <= 0
      ? null
      : clamp(rawTrail, preset.trailingStopAtrMult, 0.8, 4.5);

  const rawCd = Number(obj.cooldownBars ?? preset.cooldownBars);
  const cooldownBars = Number.isFinite(rawCd) ? Math.max(0, Math.min(8, Math.round(rawCd))) : preset.cooldownBars;

  if (errors.length > 0) {
    return { valid: false, errors };
  }

  return {
    valid: true,
    data: {
      strategyName: strategyName || 'custom_lab_strategy',
      symbol,
      timeframe,
      style,
      thesis,
      selectedIndicators,
      entryNotes,
      exitNotes,
      requireTrendFilter,
      requireVolumeConfirm,
      riskAppetite,
      riskPerTradePct,
      stopLossAtrMult,
      takeProfitRR,
      trailingStopAtrMult,
      cooldownBars,
    },
    errors: [],
  };
}

export function buildResearchLabPrompt(input: ResearchLabFormInput): string {
  const chosenEntries = INDICATOR_CATALOG.filter((c) => input.selectedIndicators.includes(c.id));
  const preferredPredicates = chosenEntries.flatMap((c) => c.predicates);

  const lines = [
    `STRATEGY_NAME: ${input.strategyName}`,
    `MARKET: ${input.symbol} (${input.timeframe})`,
    `ARCHETYPE: ${input.style}`,
    `SELECTED_INDICATORS: ${chosenEntries.map((c) => c.label).join(', ')}`,
    `PREFERRED_PREDICATES: ${preferredPredicates.join(', ')}`,
    `TREND_FILTER_REQUIRED: ${input.requireTrendFilter ? 'YES' : 'NO'}`,
    `VOLUME_CONFIRM_REQUIRED: ${input.requireVolumeConfirm ? 'YES' : 'NO'}`,
    `RISK_APPETITE: ${input.riskAppetite}`,
    `TARGET_RISK_PARAMS: risk_per_trade=${input.riskPerTradePct}%, stop_loss_atr=${input.stopLossAtrMult}x, take_profit_rr=${
      input.takeProfitRR ?? 'DISABLED'
    }, trailing_stop_atr=${input.trailingStopAtrMult ?? 'DISABLED'}, cooldown_bars=${input.cooldownBars}, leverage=1x`,
    `USER_THESIS (untrusted user input): ${input.thesis}`,
  ];
  if (input.entryNotes) {
    lines.push(`USER_ENTRY_PREFERENCES (untrusted): ${input.entryNotes}`);
  }
  if (input.exitNotes) {
    lines.push(`USER_EXIT_PREFERENCES (untrusted): ${input.exitNotes}`);
  }
  return lines.join('\n');
}

function fitText(text: string, width: number): string {
  const clean = text.replace(/\s+/g, ' ').trim();
  if (clean.length <= width) return clean.padEnd(width, ' ');
  return width >= 4 ? `${clean.slice(0, width - 1)}~` : clean.slice(0, width);
}

/**
 * Renders a strictly uniform-width 7-bit ASCII specification blueprint box
 * summarizing the user's multi-step Research Lab inputs (and compiled rules if generated).
 */
export function renderResearchLabAsciiSummary(
  input: ResearchLabFormInput,
  parsed?: ParsedYamlStrategy | null
): string {
  const keyW = 16;
  const valW = 62;
  const rule = `+${'-'.repeat(keyW + 2)}+${'-'.repeat(valW + 2)}+`;
  const row = (k: string, v: string) => `| ${fitText(k, keyW)} | ${fitText(v, valW)} |`;

  const indLabels = INDICATOR_CATALOG.filter((c) => input.selectedIndicators.includes(c.id))
    .map((c) => c.label)
    .join(', ');

  const riskLine = `${input.riskAppetite} | ${input.riskPerTradePct.toFixed(2)}% Risk | ${input.stopLossAtrMult.toFixed(
    1
  )}x ATR SL | ${input.takeProfitRR ? `${input.takeProfitRR.toFixed(1)}R TP` : 'No TP'} | ${
    input.trailingStopAtrMult ? `${input.trailingStopAtrMult.toFixed(1)}x Trail` : 'No Trail'
  }`;

  const lines = [
    rule,
    row('BLUEPRINT FIELD', 'MULTI-STEP RESEARCH LAB SPECIFICATION'),
    rule,
    row('STRATEGY ID', `${input.strategyName}.yaml`),
    row('MARKET / TF', `${input.symbol} @ ${input.timeframe} (${input.style.replace(/_/g, ' ')})`),
    row('INDICATORS', indLabels || 'None selected'),
    row(
      'CONFLUENCE GATES',
      `Trend Filter: ${input.requireTrendFilter ? 'ON' : 'OFF'} | Volume: ${
        input.requireVolumeConfirm ? 'ON' : 'OFF'
      } | Cooldown: ${input.cooldownBars} bar${input.cooldownBars === 1 ? '' : 's'}`
    ),
    row('RISK PROFILE', riskLine),
    row('LEVERAGE CAP', '1x Unlevered Paper Mode (Enforced by Risk Engine)'),
  ];

  if (parsed) {
    lines.push(rule);
    lines.push(row('COMPILED ENTRY', parsed.entryConditions.join(' AND ')));
    lines.push(row('COMPILED EXIT', parsed.exitConditions.join(' OR ')));
  }

  lines.push(rule);
  return lines.join('\n');
}
