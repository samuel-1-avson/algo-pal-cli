import YAML from 'yaml';
import type { Candle, IndicatorSnapshot } from '../types';

export interface YamlStrategyPreset {
  id: string;
  label: string;
  category: 'TREND' | 'MOMENTUM' | 'MEAN_REVERSION' | 'BREAKOUT';
  yaml: string;
}

export const YAML_STRATEGY_PRESETS: YamlStrategyPreset[] = [
  {
    id: 'supertrend_rsi_momentum',
    label: 'Supertrend + RSI',
    category: 'MOMENTUM',
    yaml: `name: supertrend_rsi_momentum
description: Declarative causal trend + momentum pullback research strategy
entry:
  conditions:
    - supertrend_up
    - rsi_14 > 50
    - cmf_20 > 0
exit:
  conditions:
    - supertrend_down
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.0
  leverage: 1
`,
  },
  {
    id: 'ema_trend_crossover',
    label: 'EMA 20/50 Trend',
    category: 'TREND',
    yaml: `name: ema_trend_crossover
description: Classic EMA 20/50 trend regime with ADX strength and VWAP filter
entry:
  conditions:
    - ema_20 > ema_50
    - close > vwap
    - adx_14 > 20
exit:
  conditions:
    - ema_20 < ema_50
    - rsi_14 > 75
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.2
  leverage: 1
`,
  },
  {
    id: 'bollinger_rsi_reversion',
    label: 'BB + RSI Reversion',
    category: 'MEAN_REVERSION',
    yaml: `name: bollinger_rsi_reversion
description: Oversold Bollinger lower band bounce confirmed by RSI & Stochastic
entry:
  conditions:
    - close < bb_lower
    - rsi_14 < 35
    - stoch_k < 25
exit:
  conditions:
    - close > ema_20
    - rsi_14 > 65
risk:
  risk_per_trade_percent: 0.75
  stop_loss_atr_multiplier: 1.5
  leverage: 1
`,
  },
  {
    id: 'ichimoku_adx_breakout',
    label: 'Ichimoku + MACD',
    category: 'BREAKOUT',
    yaml: `name: ichimoku_adx_breakout
description: Ichimoku Tenkan/Kijun bullish alignment with positive MACD histogram
entry:
  conditions:
    - ichimoku_bullish
    - macd_hist > 0
    - volume_above_avg
exit:
  conditions:
    - ichimoku_bearish
    - macd_hist < 0
risk:
  risk_per_trade_percent: 1.0
  stop_loss_atr_multiplier: 2.5
  leverage: 1
`,
  },
];

export const PREDICATE_GROUPS: { group: string; predicates: string[] }[] = [
  {
    group: 'TREND',
    predicates: [
      'ema_20 > ema_50',
      'ema_20 < ema_50',
      'supertrend_up',
      'supertrend_down',
      'ichimoku_bullish',
      'ichimoku_bearish',
      'close > vwap',
      'close > hma_20',
    ],
  },
  {
    group: 'MOMENTUM',
    predicates: [
      'rsi_14 < 35',
      'rsi_14 > 50',
      'rsi_14 > 70',
      'macd_hist > 0',
      'macd_hist < 0',
      'stoch_k < 25',
      'stoch_k > 75',
      'adx_14 > 20',
    ],
  },
  {
    group: 'VOL & FLOW',
    predicates: [
      'close < bb_lower',
      'close > bb_upper',
      'cmf_20 > 0',
      'cmf_20 < 0',
      'cci_20 < -100',
      'cci_20 > 100',
      'volume_above_avg',
    ],
  },
];

/**
 * Safely appends an allowlisted condition to either `entry.conditions` or `exit.conditions`
 * inside a YAML strategy string while avoiding duplicates.
 */
export function appendYamlCondition(
  yamlSource: string,
  section: 'entry' | 'exit',
  condition: string
): string {
  const normalized = condition.trim().toLowerCase().replace(/\s+/g, ' ');
  if (!normalized) return yamlSource;

  try {
    const parsed = YAML.parse(yamlSource);
    const doc: Record<string, unknown> =
      parsed && typeof parsed === 'object' && !Array.isArray(parsed)
        ? (parsed as Record<string, unknown>)
        : {
            name: 'custom_strategy',
            description: 'Declarative causal research strategy',
            entry: { conditions: [] },
            exit: { conditions: [] },
            risk: { risk_per_trade_percent: 1.0, stop_loss_atr_multiplier: 2.0, leverage: 1 },
          };

    const secObj =
      doc[section] && typeof doc[section] === 'object' && !Array.isArray(doc[section])
        ? { ...(doc[section] as Record<string, unknown>) }
        : {};
    const existing = Array.isArray(secObj.conditions)
      ? secObj.conditions.map((c) => String(c).trim().toLowerCase().replace(/\s+/g, ' ')).filter(Boolean)
      : [];

    if (!existing.includes(normalized)) {
      existing.push(normalized);
    }
    secObj.conditions = existing;
    doc[section] = secObj;

    return YAML.stringify(doc, { indent: 2 });
  } catch {
    // If current YAML is mid-edit with a syntax error, append gently at the end
    return `${yamlSource.trimEnd()}\n    - ${normalized}\n`;
  }
}

export interface RsiPoint {
  time: number;
  value: number | null;
}

export interface MacdPoint {
  time: number;
  macd: number | null;
  signal: number | null;
  hist: number | null;
}

export interface StochPoint {
  time: number;
  k: number | null;
  d: number | null;
}

export interface VolFlowPoint {
  time: number;
  atrPct: number | null;
  cmf: number | null;
  bbWidthPct: number | null;
}

export interface IndicatorVisualizerBundle {
  barCount: number;
  rsi: {
    points: RsiPoint[];
    latest: number | null;
    zone: 'OVERBOUGHT' | 'OVERSOLD' | 'NEUTRAL' | 'WARMUP';
  };
  macd: {
    points: MacdPoint[];
    latestMacd: number | null;
    latestSignal: number | null;
    latestHist: number | null;
    bias: 'BULLISH' | 'BEARISH' | 'NEUTRAL';
  };
  stoch: {
    points: StochPoint[];
    latestK: number | null;
    latestD: number | null;
    latestCci: number | null;
    latestWillR: number | null;
    zone: 'OVERBOUGHT' | 'OVERSOLD' | 'NEUTRAL' | 'WARMUP';
  };
  volFlow: {
    points: VolFlowPoint[];
    latestAtrPct: number | null;
    latestCmf: number | null;
    latestMfi: number | null;
    latestBbWidthPct: number | null;
    latestAdx: number | null;
    supertrendDir: 'UP' | 'DOWN' | null;
    ichimokuBias: 'BULLISH' | 'BEARISH' | 'NEUTRAL';
  };
}

export function buildIndicatorVisualizerSeries(
  candles: Candle[],
  indicators: IndicatorSnapshot | null,
  windowSize = 60
): IndicatorVisualizerBundle | null {
  if (!indicators || candles.length === 0) return null;

  const n = candles.length;
  const start = Math.max(0, n - Math.max(15, Math.min(200, windowSize)));

  const rsiPoints: RsiPoint[] = [];
  const macdPoints: MacdPoint[] = [];
  const stochPoints: StochPoint[] = [];
  const volFlowPoints: VolFlowPoint[] = [];

  for (let i = start; i < n; i++) {
    const c = candles[i];
    const atrVal = indicators.atr14[i] ?? null;
    const atrPct = atrVal !== null && c.close > 0 ? (atrVal / c.close) * 100 : null;
    const bbHi = indicators.bbUpper[i] ?? null;
    const bbLo = indicators.bbLower[i] ?? null;
    const bbMid = indicators.bbMiddle[i] ?? null;
    const bbWidthPct =
      bbHi !== null && bbLo !== null && bbMid !== null && bbMid > 0
        ? ((bbHi - bbLo) / bbMid) * 100
        : null;

    rsiPoints.push({ time: c.time, value: indicators.rsi14[i] ?? null });
    macdPoints.push({
      time: c.time,
      macd: indicators.macdLine[i] ?? null,
      signal: indicators.macdSignal[i] ?? null,
      hist: indicators.macdHist[i] ?? null,
    });
    stochPoints.push({
      time: c.time,
      k: indicators.stochK[i] ?? null,
      d: indicators.stochD[i] ?? null,
    });
    volFlowPoints.push({
      time: c.time,
      atrPct,
      cmf: indicators.cmf20[i] ?? null,
      bbWidthPct,
    });
  }

  const last = n - 1;
  const latestRsi = indicators.rsi14[last] ?? null;
  const rsiZone: IndicatorVisualizerBundle['rsi']['zone'] =
    latestRsi === null
      ? 'WARMUP'
      : latestRsi >= 70
      ? 'OVERBOUGHT'
      : latestRsi <= 30
      ? 'OVERSOLD'
      : 'NEUTRAL';

  const latestMacd = indicators.macdLine[last] ?? null;
  const latestSignal = indicators.macdSignal[last] ?? null;
  const latestHist = indicators.macdHist[last] ?? null;
  const macdBias: IndicatorVisualizerBundle['macd']['bias'] =
    latestHist === null
      ? 'NEUTRAL'
      : latestHist > 0
      ? 'BULLISH'
      : latestHist < 0
      ? 'BEARISH'
      : 'NEUTRAL';

  const latestK = indicators.stochK[last] ?? null;
  const latestD = indicators.stochD[last] ?? null;
  const stochZone: IndicatorVisualizerBundle['stoch']['zone'] =
    latestK === null
      ? 'WARMUP'
      : latestK >= 80
      ? 'OVERBOUGHT'
      : latestK <= 20
      ? 'OVERSOLD'
      : 'NEUTRAL';

  const latestTenkan = indicators.ichimokuTenkan[last] ?? null;
  const latestKijun = indicators.ichimokuKijun[last] ?? null;
  const ichimokuBias: IndicatorVisualizerBundle['volFlow']['ichimokuBias'] =
    latestTenkan !== null && latestKijun !== null
      ? latestTenkan > latestKijun
        ? 'BULLISH'
        : latestTenkan < latestKijun
        ? 'BEARISH'
        : 'NEUTRAL'
      : 'NEUTRAL';

  const lastVolPoint = volFlowPoints[volFlowPoints.length - 1];

  return {
    barCount: n - start,
    rsi: {
      points: rsiPoints,
      latest: latestRsi,
      zone: rsiZone,
    },
    macd: {
      points: macdPoints,
      latestMacd,
      latestSignal,
      latestHist,
      bias: macdBias,
    },
    stoch: {
      points: stochPoints,
      latestK,
      latestD,
      latestCci: indicators.cci20[last] ?? null,
      latestWillR: indicators.williamsR14[last] ?? null,
      zone: stochZone,
    },
    volFlow: {
      points: volFlowPoints,
      latestAtrPct: lastVolPoint?.atrPct ?? null,
      latestCmf: indicators.cmf20[last] ?? null,
      latestMfi: indicators.mfi14[last] ?? null,
      latestBbWidthPct: lastVolPoint?.bbWidthPct ?? null,
      latestAdx: indicators.adx14[last] ?? null,
      supertrendDir: indicators.supertrendDir[last] ?? null,
      ichimokuBias,
    },
  };
}

/**
 * Pure terminal sparkline renderer for strict-ASCII mode or CLI summaries.
 */
export function renderAsciiOscillatorSparkline(
  values: (number | null)[],
  width: number,
  minVal: number,
  maxVal: number,
  strictAscii: boolean
): string {
  const glyphs = strictAscii ? ['_', '.', '-', '=', '+', '*', '#', '@'] : ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
  const validWidth = Math.max(8, Math.min(80, width));
  if (values.length === 0) return ' '.repeat(validWidth);

  const range = maxVal - minVal > 1e-9 ? maxVal - minVal : 1;
  const out: string[] = [];

  for (let col = 0; col < validWidth; col++) {
    const idx = Math.min(values.length - 1, Math.floor((col / validWidth) * values.length));
    const v = values[idx];
    if (v === null || !Number.isFinite(v)) {
      out.push(' ');
      continue;
    }
    const clamped = Math.max(minVal, Math.min(maxVal, v));
    const bucket = Math.min(glyphs.length - 1, Math.floor(((clamped - minVal) / range) * glyphs.length));
    out.push(glyphs[bucket]);
  }
  return out.join('');
}
