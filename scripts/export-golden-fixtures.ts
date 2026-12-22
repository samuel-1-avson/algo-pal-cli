/**
 * Golden fixture exporter for the frozen TypeScript reference (tag web-reference-v0).
 *
 * Determinism rules:
 * - Date.now and performance.now are frozen before any library call.
 * - No network access: inputs are fixtures/datasets/*.json plus synthetic cases below.
 * - JSON keys are recursively sorted; NaN/Infinity/undefined serialize as null.
 * - Files larger than 64 KiB are written as deterministic gzip JSON (.json.gz).
 *
 * Ownership rules:
 * - fixtures/golden/ also holds files of other producers. MANIFEST.json there says
 *   who owns what. An export replaces its own changed files and deletes nothing.
 * - Everything is built in fixtures/.golden-check/ first. An export whose files are
 *   not exactly the listed ones stops before it writes to fixtures/golden/.
 *
 * Usage:
 *   npx tsx scripts/export-golden-fixtures.ts
 *   npx tsx scripts/export-golden-fixtures.ts --check
 */

import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

import type {
  BacktestRequest,
  BacktestResult,
  Candle,
  IndicatorSnapshot,
  Instrument,
  MarketQuote,
  OrderBookSnapshot,
  PaperPosition,
  PortfolioState,
  ProviderId,
  RiskPolicy,
  StrategyId,
  Timeframe,
} from '../lib/types';

import {
  calcADX,
  calcATR,
  calcBollingerBands,
  calcCCI,
  calcCMF,
  calcDonchian,
  calcEMA,
  calcHMA,
  calcIchimoku,
  calcKeltnerChannels,
  calcLogReturns,
  calcMACD,
  calcMFI,
  calcOBV,
  calcPearsonCorrelation,
  calcROC,
  calcRSI,
  calcSMA,
  calcStochastic,
  calcSupertrend,
  calcVWAP,
  calcWilliamsR,
  calcWMA,
  computeIndicatorSnapshot,
} from '../lib/quant/indicators';
import { evaluateStrategyAtBar } from '../lib/quant/strategies';
import { runHistoricalBacktest } from '../lib/quant/backtest';
import {
  runBlockBootstrapMonteCarlo,
  runParameterGridOptimization,
  runWalkForwardValidation,
} from '../lib/quant/research';
import {
  DEFAULT_CUSTOM_YAML,
  backtestYamlStrategy,
  evaluateYamlStrategyAtBar,
  parseAndValidateYamlStrategy,
} from '../lib/quant/yaml-strategy';
import { DEFAULT_RISK_POLICY, evaluatePreTradeRisk } from '../lib/engine/risk';
import { findInstrument } from '../lib/market/instruments';
import { CLI_AUTOCOMPLETE_COMMANDS, parseQuantCommand } from '../lib/terminal/cli-parser';
import {
  renderAsciiDrawdownCurve,
  renderAsciiEquityCurve,
  renderAsciiMarketChart,
  renderSparkline,
} from '../lib/terminal/ascii-chart';
import {
  renderDensityGauge,
  renderDensitySparkTape,
} from '../lib/terminal/ascii-telemetry';
import { renderAsciiTelemetryCard } from '../lib/terminal/ascii-art';
import { buildAsciiPriceVisualizerModel } from '../lib/terminal/ascii-price-visualizer';
import { renderCompactBlockTime } from '../lib/terminal/ascii-clock';
import { filesBelow, fixturesOnDisk, readManifest, without } from './golden-manifest';

const FROZEN_NOW = 1767225600000; // 2026-01-01T00:00:00Z
Date.now = () => FROZEN_NOW;
(performance as unknown as { now: () => number }).now = () => 0;

const NL = String.fromCharCode(10);
const SOURCE_TAG = 'web-reference-v0';
const SOURCE_COMMIT = '1689d0f49b4ade94708b9fce824d31ac45e7e38c';

const ROOT = process.cwd();
const DATASETS_DIR = path.join(ROOT, 'fixtures', 'datasets');
const GOLDEN_DIR = path.join(ROOT, 'fixtures', 'golden');
const CHECK = process.argv.includes('--check');
const OUT_DIR = path.join(ROOT, 'fixtures', '.golden-check');

const ALL_STRATEGIES: StrategyId[] = [
  'ema_crossover',
  'rsi_mean_reversion',
  'macd_momentum',
  'bollinger_reversion',
  'donchian_breakout',
  'vwap_reversion',
  'volatility_breakout',
  'regime_adaptive',
  'multi_factor_confluence',
  'supertrend_ichimoku_fusion',
  'mean_reversion_sniper',
  'keltner_squeeze_breakout',
  'smart_money_flow',
  'ai_adaptive_ensemble',
];

interface Dataset {
  id: string;
  symbol: string;
  provider: ProviderId;
  timeframe: Timeframe;
  candles: Candle[];
}

let written = 0;

function ensureDir(dir: string): void {
  fs.mkdirSync(dir, { recursive: true });
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function canonical(value: unknown): unknown {
  if (value === undefined) return null;
  if (typeof value === 'number') return Number.isFinite(value) ? value : null;
  if (Array.isArray(value)) return value.map(canonical);
  if (isPlainObject(value)) {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value).sort()) out[key] = canonical(value[key]);
    return out;
  }
  return value;
}

function stableJson(value: unknown): string {
  return JSON.stringify(canonical(value), null, 2);
}

function writeGolden(
  area: string,
  name: string,
  functionName: string,
  input: unknown,
  output: unknown
): void {
  const doc = {
    schema: 1,
    source_tag: SOURCE_TAG,
    source_commit: SOURCE_COMMIT,
    function: functionName,
    input,
    output,
  };
  const text = stableJson(doc);
  const useGzip = Buffer.byteLength(text, 'utf8') > 64 * 1024;
  const rel = path.join(area, `${name}${useGzip ? '.json.gz' : '.json'}`);
  const abs = path.join(OUT_DIR, rel);
  ensureDir(path.dirname(abs));
  fs.writeFileSync(abs, useGzip ? zlib.gzipSync(Buffer.from(text, 'utf8'), { level: 9 }) : text);
  written += 1;
}

function loadDatasets(): Dataset[] {
  if (!fs.existsSync(DATASETS_DIR)) {
    throw new Error(`Missing ${DATASETS_DIR}. Run npm run fixtures:record first (P0-T05).`);
  }
  const files = fs
    .readdirSync(DATASETS_DIR)
    .filter((f) => f.endsWith('.json') && f !== 'MANIFEST.json')
    .sort();
  const datasets: Dataset[] = files.map((file) => {
    const raw = JSON.parse(fs.readFileSync(path.join(DATASETS_DIR, file), 'utf8')) as {
      id: string;
      symbol: string;
      provider: ProviderId;
      timeframe: Timeframe;
      candles: Candle[];
    };
    if (!raw.id || !Array.isArray(raw.candles) || raw.candles.length === 0) {
      throw new Error(`Dataset ${file} is empty or malformed.`);
    }
    for (let i = 0; i < raw.candles.length; i++) {
      const c = raw.candles[i];
      const finite = [c.time, c.open, c.high, c.low, c.close, c.volume].every(
        (v) => typeof v === 'number' && Number.isFinite(v)
      );
      if (!finite) throw new Error(`Dataset ${file} bar ${i} has a non-finite value.`);
      if (i > 0 && c.time <= raw.candles[i - 1].time) {
        throw new Error(`Dataset ${file} bar ${i} is not strictly increasing.`);
      }
      if (c.high < Math.max(c.open, c.close) || c.low > Math.min(c.open, c.close)) {
        throw new Error(`Dataset ${file} bar ${i} violates OHLC bounds.`);
      }
    }
    return { id: raw.id, symbol: raw.symbol, provider: raw.provider, timeframe: raw.timeframe, candles: raw.candles };
  });
  const ids = datasets.map((d) => d.id);
  for (const expected of ['btc_1h', 'eth_15m', 'spy_1h', 'eurusd_1h', 'paxg_1d']) {
    if (!ids.includes(expected)) throw new Error(`Missing required dataset: ${expected}`);
  }
  return datasets;
}

function exportIndicators(datasets: Dataset[]): void {
  for (const ds of datasets) {
    const closes = ds.candles.map((c) => c.close);
    const volumes = ds.candles.map((c) => c.volume);

    for (const period of [20, 10, 50]) {
      writeGolden('indicators', `${ds.id}__calcSMA__${period}`, 'calcSMA', { dataset: ds.id, series: 'close', params: { period } }, calcSMA(closes, period));
    }
    for (const period of [20, 10, 50]) {
      writeGolden('indicators', `${ds.id}__calcEMA__${period}`, 'calcEMA', { dataset: ds.id, series: 'close', params: { period } }, calcEMA(closes, period));
    }
    for (const period of [14, 7, 21]) {
      writeGolden('indicators', `${ds.id}__calcRSI__${period}`, 'calcRSI', { dataset: ds.id, series: 'close', params: { period } }, calcRSI(closes, period));
    }
    for (const [fast, slow, signal] of [[12, 26, 9], [8, 21, 5], [20, 50, 10]] as const) {
      writeGolden('indicators', `${ds.id}__calcMACD__${fast}_${slow}_${signal}`, 'calcMACD', { dataset: ds.id, series: 'close', params: { fast, slow, signalPeriod: signal } }, calcMACD(closes, fast, slow, signal));
    }
    for (const [period, mult] of [[20, 2], [10, 1.5], [30, 2.5]] as const) {
      writeGolden('indicators', `${ds.id}__calcBollingerBands__${period}_${mult}`, 'calcBollingerBands', { dataset: ds.id, series: 'close', params: { period, stdDevMult: mult } }, calcBollingerBands(closes, period, mult));
    }
    for (const period of [14, 7, 21]) {
      writeGolden('indicators', `${ds.id}__calcATR__${period}`, 'calcATR', { dataset: ds.id, series: 'candles', params: { period } }, calcATR(ds.candles, period));
    }
    for (const period of [14, 7, 21]) {
      writeGolden('indicators', `${ds.id}__calcADX__${period}`, 'calcADX', { dataset: ds.id, series: 'candles', params: { period } }, calcADX(ds.candles, period));
    }
    writeGolden('indicators', `${ds.id}__calcVWAP__default`, 'calcVWAP', { dataset: ds.id, series: 'candles' }, calcVWAP(ds.candles));
    for (const period of [20, 10, 55]) {
      writeGolden('indicators', `${ds.id}__calcDonchian__${period}`, 'calcDonchian', { dataset: ds.id, series: 'candles', params: { period } }, calcDonchian(ds.candles, period));
    }
    writeGolden('indicators', `${ds.id}__calcPearsonCorrelation__close_volume`, 'calcPearsonCorrelation', { dataset: ds.id, series: 'close+volume' }, calcPearsonCorrelation(closes, volumes));
    writeGolden('indicators', `${ds.id}__calcLogReturns__close`, 'calcLogReturns', { dataset: ds.id, series: 'close' }, calcLogReturns(closes));
    for (const period of [20, 10, 50]) {
      writeGolden('indicators', `${ds.id}__calcWMA__${period}`, 'calcWMA', { dataset: ds.id, series: 'close', params: { period } }, calcWMA(closes, period));
    }
    for (const period of [20, 9, 55]) {
      writeGolden('indicators', `${ds.id}__calcHMA__${period}`, 'calcHMA', { dataset: ds.id, series: 'close', params: { period } }, calcHMA(closes, period));
    }
    for (const [period, mult] of [[10, 3], [7, 2], [14, 4]] as const) {
      writeGolden('indicators', `${ds.id}__calcSupertrend__${period}_${mult}`, 'calcSupertrend', { dataset: ds.id, series: 'candles', params: { period, mult } }, calcSupertrend(ds.candles, period, mult));
    }
    writeGolden('indicators', `${ds.id}__calcIchimoku__default`, 'calcIchimoku', { dataset: ds.id, series: 'candles' }, calcIchimoku(ds.candles));
    for (const [kPeriod, dPeriod] of [[14, 3], [9, 3], [21, 5]] as const) {
      writeGolden('indicators', `${ds.id}__calcStochastic__${kPeriod}_${dPeriod}`, 'calcStochastic', { dataset: ds.id, series: 'candles', params: { kPeriod, dPeriod } }, calcStochastic(ds.candles, kPeriod, dPeriod));
    }
    for (const period of [20, 10, 40]) {
      writeGolden('indicators', `${ds.id}__calcCCI__${period}`, 'calcCCI', { dataset: ds.id, series: 'candles', params: { period } }, calcCCI(ds.candles, period));
    }
    for (const period of [14, 7, 21]) {
      writeGolden('indicators', `${ds.id}__calcWilliamsR__${period}`, 'calcWilliamsR', { dataset: ds.id, series: 'candles', params: { period } }, calcWilliamsR(ds.candles, period));
    }
    for (const period of [12, 6, 24]) {
      writeGolden('indicators', `${ds.id}__calcROC__${period}`, 'calcROC', { dataset: ds.id, series: 'close', params: { period } }, calcROC(closes, period));
    }
    for (const [period, mult] of [[20, 2], [10, 1.5], [40, 3]] as const) {
      writeGolden('indicators', `${ds.id}__calcKeltnerChannels__${period}_${mult}`, 'calcKeltnerChannels', { dataset: ds.id, series: 'candles', params: { period, atrMult: mult } }, calcKeltnerChannels(ds.candles, period, mult));
    }
    writeGolden('indicators', `${ds.id}__calcOBV__default`, 'calcOBV', { dataset: ds.id, series: 'candles' }, calcOBV(ds.candles));
    for (const period of [14, 7, 21]) {
      writeGolden('indicators', `${ds.id}__calcMFI__${period}`, 'calcMFI', { dataset: ds.id, series: 'candles', params: { period } }, calcMFI(ds.candles, period));
    }
    for (const period of [20, 10, 40]) {
      writeGolden('indicators', `${ds.id}__calcCMF__${period}`, 'calcCMF', { dataset: ds.id, series: 'candles', params: { period } }, calcCMF(ds.candles, period));
    }
  }
}

function exportSnapshots(datasets: Dataset[]): void {
  for (const ds of datasets) {
    const n = ds.candles.length;
    const indices: number[] = [];
    for (let k = 0; k < 50; k++) {
      const idx = n === 1 ? 0 : Math.round((k * (n - 1)) / 49);
      if (!indices.includes(idx)) indices.push(idx);
    }
    const samples = indices.map((i) => {
      const prefix = ds.candles.slice(0, i + 1);
      const snap = computeIndicatorSnapshot(prefix);
      return {
        index: i,
        length: prefix.length,
        latest: snap.latest,
        structure: snap.structure,
        regime: snap.regime,
      };
    });
    writeGolden('snapshot', ds.id, 'computeIndicatorSnapshot', { dataset: ds.id, indices, mode: 'candles.slice(0, index + 1)' }, samples);
  }
}

function exportStrategies(datasets: Dataset[]): void {
  for (const ds of datasets) {
    const indicators = computeIndicatorSnapshot(ds.candles);
    for (const strategyId of ALL_STRATEGIES) {
      const signals: string[] = [];
      for (let i = 35; i < ds.candles.length; i++) {
        signals.push(evaluateStrategyAtBar(strategyId, ds.candles, indicators, i));
      }
      writeGolden('strategies', `${ds.id}__${strategyId}`, 'evaluateStrategyAtBar', { dataset: ds.id, strategyId, startIndex: 35 }, signals);
    }
  }
}

interface DslSpec {
  caseId: string;
  yaml: string;
  valid: boolean;
}

function yamlSpec(
  name: string,
  description: string,
  entry: string[],
  exit: string[],
  risk: string[]
): string {
  return [
    `name: ${name}`,
    `description: ${JSON.stringify(description)}`,
    'entry:',
    '  conditions:',
    ...entry.map((c) => `    - ${c}`),
    'exit:',
    '  conditions:',
    ...exit.map((c) => `    - ${c}`),
    'risk:',
    ...risk.map((r) => `  ${r}`),
  ].join(NL) + NL;
}

function dslSpecs(): DslSpec[] {
  const riskDefault = ['risk_per_trade_percent: 1.0', 'stop_loss_atr_multiplier: 2.0', 'leverage: 1'];
  const valid: DslSpec[] = [
    { caseId: 'case_01_supertrend_rsi', yaml: DEFAULT_CUSTOM_YAML, valid: true },
    { caseId: 'case_02_ema_trend', yaml: yamlSpec('ema_trend', 'EMA trend with ADX filter', ['ema_20 > ema_50', 'adx_14 > 20'], ['ema_20 < ema_50'], riskDefault), valid: true },
    { caseId: 'case_03_ema_pullback', yaml: yamlSpec('ema_pullback', 'Pullback into trend', ['close > ema_50', 'rsi_14 < 40', 'supertrend_up'], ['close < ema_20'], ['risk_per_trade_percent: 0.5', 'stop_loss_atr_multiplier: 1.2', 'leverage: 1']), valid: true },
    { caseId: 'case_04_macd_flow', yaml: yamlSpec('macd_flow', 'MACD and money flow', ['macd_hist > 0', 'cmf_20 > 0'], ['macd_hist < 0'], riskDefault), valid: true },
    { caseId: 'case_05_bb_reversion', yaml: yamlSpec('bb_reversion', 'Bollinger mean reversion', ['close < bb_lower', 'rsi_14 < 35'], ['close > ema_20'], ['risk_per_trade_percent: 1.5', 'stop_loss_atr_multiplier: 2.5', 'take_profit_rr: 2.0', 'leverage: 1']), valid: true },
    { caseId: 'case_06_keltner_breakout', yaml: yamlSpec('keltner_breakout', 'Keltner squeeze breakout', ['close > keltner_upper', 'volume_above_avg'], ['close < ema_20'], riskDefault), valid: true },
    { caseId: 'case_07_ichimoku_trend', yaml: yamlSpec('ichimoku_trend', 'Ichimoku trend with VWAP', ['ichimoku_bullish', 'close > vwap'], ['ichimoku_bearish'], ['risk_per_trade_percent: 0.75', 'stop_loss_atr_multiplier: 2.0', 'trailing_stop_atr_multiplier: 1.8', 'leverage: 1']), valid: true },
    { caseId: 'case_08_stoch_reversion', yaml: yamlSpec('stoch_reversion', 'Stochastic reversion', ['stoch_k < 25', 'rsi_14 < 40'], ['stoch_k > 75'], riskDefault), valid: true },
    { caseId: 'case_09_cci_momentum', yaml: yamlSpec('cci_momentum', 'CCI momentum', ['cci_20 > 100', 'adx_14 > 25'], ['cci_20 < -100'], riskDefault), valid: true },
    { caseId: 'case_10_mfi_flow', yaml: yamlSpec('mfi_flow', 'MFI flow with VWAP', ['mfi_14 < 30', 'close > vwap'], ['mfi_14 > 70'], ['risk_per_trade_percent: 1.0', 'stop_loss_atr_multiplier: 3.0', 'cooldown_bars: 2', 'leverage: 1']), valid: true },
    { caseId: 'case_11_roc_trend', yaml: yamlSpec('roc_trend', 'ROC trend with HMA', ['roc_12 > 0', 'close > hma_20'], ['roc_12 < 0'], riskDefault), valid: true },
    { caseId: 'case_12_upper_breakout', yaml: yamlSpec('upper_breakout', 'Upper band breakout', ['close > bb_upper', 'adx_14 > 20'], ['close < ema_20'], riskDefault), valid: true },
    { caseId: 'case_13_leverage_clamp', yaml: yamlSpec('leverage_clamp', 'Parser clamps leverage above 1x', ['supertrend_up', 'macd_hist > 0'], ['supertrend_down'], ['risk_per_trade_percent: 3.5', 'stop_loss_atr_multiplier: 6.0', 'leverage: 3']), valid: true },
  ];

  const invalid: DslSpec[] = [
    { caseId: 'case_14_invalid_empty', yaml: '', valid: false },
    { caseId: 'case_15_invalid_oversize', yaml: 'name: oversize' + NL + 'description: ' + 'x'.repeat(6100) + NL, valid: false },
    { caseId: 'case_16_invalid_top_level_array', yaml: '- name: a' + NL + '- name: b' + NL, valid: false },
    { caseId: 'case_17_invalid_yaml_syntax', yaml: 'name: [unclosed' + NL, valid: false },
    { caseId: 'case_18_invalid_missing_name', yaml: yamlSpec('', 'No name', ['supertrend_up'], ['supertrend_down'], riskDefault), valid: false },
    { caseId: 'case_19_invalid_missing_conditions', yaml: ['name: missing_conditions', 'entry:', '  conditions: []', 'exit:', '  conditions: []'].join(NL) + NL, valid: false },
    { caseId: 'case_20_invalid_unsupported_condition', yaml: yamlSpec('unsupported', 'Unsupported predicate', ['rm -rf everything'], ['supertrend_down'], riskDefault), valid: false },
  ];

  return [...valid, ...invalid];
}

function exportDsl(datasets: Dataset[]): void {
  const btc = datasets.find((d) => d.id === 'btc_1h');
  if (!btc) throw new Error('btc_1h dataset is required for the DSL fixtures.');
  const indicators = computeIndicatorSnapshot(btc.candles);
  const specs = dslSpecs();
  const inputDir = path.join(OUT_DIR, 'dsl', 'inputs');
  ensureDir(inputDir);

  for (const spec of specs) {
    const inputRel = `dsl/inputs/${spec.caseId}.yaml`;
    fs.writeFileSync(path.join(OUT_DIR, inputRel), spec.yaml);

    const parsed = parseAndValidateYamlStrategy(spec.yaml);
    if (parsed.valid !== spec.valid) {
      throw new Error(`DSL case ${spec.caseId}: expected valid=${spec.valid}, got ${parsed.valid}.`);
    }

    if (!parsed.valid || !parsed.strategy) {
      writeGolden('dsl', spec.caseId, 'parseAndValidateYamlStrategy', { yamlFile: inputRel }, { parse: parsed });
      continue;
    }

    const signals: string[] = [];
    for (let i = 25; i < btc.candles.length; i++) {
      signals.push(evaluateYamlStrategyAtBar(parsed.strategy, btc.candles, indicators, i));
    }
    const backtest = backtestYamlStrategy({
      strategy: parsed.strategy,
      symbol: btc.symbol,
      timeframe: btc.timeframe,
      candles: btc.candles,
      provider: btc.provider,
      initialCapital: 100_000,
      feeBps: 4,
      slippageBps: 3,
    });
    writeGolden(
      'dsl',
      spec.caseId,
      'parseAndValidateYamlStrategy + evaluateYamlStrategyAtBar + backtestYamlStrategy',
      { yamlFile: inputRel, dataset: btc.id },
      { parse: parsed, signals, backtest }
    );
  }
}

const BACKTEST_PARAMS = {
  initialCapital: 100_000,
  feeBps: 4,
  slippageBps: 3,
  riskPerTradePct: 1.0,
  stopLossAtrMult: 2.0,
};

function exportBacktests(datasets: Dataset[]): Map<string, Map<StrategyId, BacktestResult>> {
  const byDataset = new Map<string, Map<StrategyId, BacktestResult>>();
  for (const ds of datasets) {
    const results = new Map<StrategyId, BacktestResult>();
    for (const strategyId of ALL_STRATEGIES) {
      const request: BacktestRequest = {
        symbol: ds.symbol,
        timeframe: ds.timeframe,
        strategyId,
        ...BACKTEST_PARAMS,
      };
      const result = runHistoricalBacktest(request, ds.candles, ds.provider);
      results.set(strategyId, result);
      writeGolden('backtest', `${ds.id}__${strategyId}`, 'runHistoricalBacktest', { dataset: ds.id, request }, result);
    }
    byDataset.set(ds.id, results);
  }
  return byDataset;
}

function exportResearch(datasets: Dataset[], backtests: Map<string, Map<StrategyId, BacktestResult>>): void {
  for (const datasetId of ['btc_1h', 'spy_1h']) {
    const ds = datasets.find((d) => d.id === datasetId);
    if (!ds) throw new Error(`Missing dataset ${datasetId} for research fixtures.`);
    const base = {
      symbol: ds.symbol,
      timeframe: ds.timeframe,
      strategyId: 'ema_crossover' as StrategyId,
      candles: ds.candles,
      provider: ds.provider,
      initialCapital: 100_000,
      feeBps: 4,
      slippageBps: 3,
    };
    const grid = runParameterGridOptimization(base);
    writeGolden('research', `${datasetId}__grid`, 'runParameterGridOptimization', { dataset: datasetId, params: { strategyId: base.strategyId, initialCapital: 100_000, feeBps: 4, slippageBps: 3 } }, grid);

    const wf = runWalkForwardValidation(base);
    writeGolden('research', `${datasetId}__walk_forward`, 'runWalkForwardValidation', { dataset: datasetId, params: { strategyId: base.strategyId, initialCapital: 100_000, feeBps: 4, slippageBps: 3 } }, wf);

    const bt = backtests.get(datasetId)?.get('ema_crossover');
    if (!bt) throw new Error(`Missing ema_crossover backtest for ${datasetId}.`);
    const mc = runBlockBootstrapMonteCarlo(bt, 400, 5);
    writeGolden('research', `${datasetId}__monte_carlo`, 'runBlockBootstrapMonteCarlo', { dataset: datasetId, baseBacktest: `${datasetId}__ema_crossover`, iterations: 400, blockSize: 5 }, mc);
  }
}

const quoteTemplate = (overrides: Partial<MarketQuote> = {}): MarketQuote => ({
  symbol: 'BTC/USD',
  name: 'Bitcoin Perpetual',
  assetClass: 'CRYPTO',
  instrumentType: 'PERPETUAL',
  exchange: 'Hyperliquid',
  provider: 'HYPERLIQUID',
  price: 60_000,
  bid: 59_999,
  ask: 60_001,
  prevClose: 59_500,
  change24h: 500,
  changePct24h: 0.84,
  high24h: 61_000,
  low24h: 58_000,
  volume24h: 1_000_000_000,
  fundingRate: 0.0001,
  openInterest: 500_000,
  status: 'LIVE',
  sessionState: 'OPEN_24_7',
  timestamp: FROZEN_NOW,
  receivedAt: FROZEN_NOW,
  latencyMs: 10,
  dataQualityScore: 99,
  tradableInPaper: true,
  ...overrides,
});

const positionTemplate = (overrides: Partial<PaperPosition> = {}): PaperPosition => ({
  symbol: 'ETH/USD',
  qty: 1,
  avgEntryPrice: 3_000,
  markPrice: 3_100,
  marketValueUsd: 3_100,
  unrealizedPnlUsd: 100,
  unrealizedPnlPct: 3.33,
  realizedPnlUsd: 0,
  feesPaidUsd: 1.2,
  openedAt: FROZEN_NOW - 86_400_000,
  updatedAt: FROZEN_NOW,
  ...overrides,
});

const portfolioTemplate = (overrides: Partial<PortfolioState> = {}): PortfolioState => ({
  mode: 'PAPER',
  startingCapitalUsd: 100_000,
  netDepositsUsd: 100_000,
  cashBalanceUsd: 100_000,
  lockedMarginUsd: 0,
  equityUsd: 100_000,
  realizedPnlUsd: 0,
  unrealizedPnlUsd: 0,
  totalFeesUsd: 0,
  peakEquityUsd: 100_000,
  drawdownPct: 0,
  dailyStartEquityUsd: 100_000,
  dailyPnlPct: 0,
  leverage: 0,
  positions: [],
  equityHistory: [],
  attribution: [],
  openOrdersCount: 0,
  filledOrdersCount: 0,
  updatedAt: FROZEN_NOW,
  ...overrides,
});

interface RiskCaseInput {
  instrumentSymbol: string;
  quote: MarketQuote;
  side: 'BUY' | 'SELL';
  qty: number;
  orderPrice: number;
  spreadBps: number | null;
  reduceOnly: boolean;
  requestedMode: 'PAPER' | 'LIVE';
  portfolio: PortfolioState;
  policy: RiskPolicy;
  evaluatedAt: number;
}

interface RiskCase {
  caseId: string;
  input: RiskCaseInput;
  output: ReturnType<typeof evaluatePreTradeRisk>;
}

function exportRiskFixtures(): void {
  const instruments = new Map<string, Instrument>();
  for (const symbol of ['BTC/USD', 'ETH/USD', 'SPY', 'SPX', 'EUR/USD']) {
    const instrument = findInstrument(symbol);
    if (!instrument) throw new Error(`Instrument ${symbol} not found.`);
    instruments.set(symbol, instrument);
  }

  const cases: RiskCase[] = [];
  const passRules = new Set<string>();
  const blockRules = new Set<string>();

  const runCase = (
    caseId: string,
    instrumentSymbol: string,
    quote: MarketQuote,
    side: 'BUY' | 'SELL',
    qty: number,
    orderPrice: number,
    spreadBps: number | null,
    reduceOnly: boolean,
    requestedMode: 'PAPER' | 'LIVE',
    portfolio: PortfolioState,
    policy: RiskPolicy,
    evaluatedAt = FROZEN_NOW
  ): void => {
    if (cases.length >= 200) return;
    const instrument = instruments.get(instrumentSymbol);
    if (!instrument) throw new Error(`Unknown instrument ${instrumentSymbol}`);
    const frozen = Date.now;
    Date.now = () => evaluatedAt;
    const output = evaluatePreTradeRisk({
      instrument,
      quote,
      side,
      qty,
      orderPrice,
      spreadBps,
      reduceOnly,
      requestedMode,
      portfolio,
      policy,
    });
    Date.now = frozen;
    for (const check of output.checks) {
      if (check.passed) passRules.add(check.rule);
      else blockRules.add(check.rule);
    }
    cases.push({
      caseId,
      input: {
        instrumentSymbol,
        quote,
        side,
        qty,
        orderPrice,
        spreadBps,
        reduceOnly,
        requestedMode,
        portfolio,
        policy,
        evaluatedAt,
      },
      output,
    });
  };

  const btc = quoteTemplate();
  const eth = quoteTemplate({ symbol: 'ETH/USD', name: 'Ethereum Perpetual', price: 3_000, bid: 2_999, ask: 3_001, prevClose: 2_950, change24h: 50, high24h: 3_100, low24h: 2_900 });
  const spy = quoteTemplate({ symbol: 'SPY', name: 'SPDR S&P 500 ETF', assetClass: 'STOCKS', instrumentType: 'ETF', exchange: 'NYSE Arca', provider: 'YAHOO_FINANCE', price: 500, bid: 499.9, ask: 500.1, prevClose: 498, change24h: 2, high24h: 505, low24h: 495, sessionState: 'REGULAR' });
  const spx = quoteTemplate({ symbol: 'SPX', name: 'S&P 500 Index', assetClass: 'INDICES', instrumentType: 'INDEX', exchange: 'CBOE', provider: 'YAHOO_FINANCE', price: 5_000, bid: 4_999, ask: 5_001, prevClose: 4_980, change24h: 20, high24h: 5_050, low24h: 4_950, sessionState: 'REGULAR' });
  const eurusd = quoteTemplate({ symbol: 'EUR/USD', name: 'Euro / US Dollar', assetClass: 'FOREX', instrumentType: 'FX_PAIR', exchange: 'FX', provider: 'ECB_FRANKFURTER', price: 1.08, bid: 1.0799, ask: 1.0801, prevClose: 1.078, change24h: 0.002, high24h: 1.085, low24h: 1.075, sessionState: 'OPEN_24_7' });

  // Baseline pass cases.
  runCase('pass_btc_market_buy', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('pass_eth_market_buy', 'ETH/USD', eth, 'BUY', 2, 3_000, 2, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('pass_spy_limit_buy', 'SPY', spy, 'BUY', 10, 500, 2, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('pass_eurusd_buy', 'EUR/USD', eurusd, 'BUY', 10_000, 1.08, 1, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('pass_reduce_only_close', 'BTC/USD', btc, 'SELL', 0.1, 60_000, 1.5, true, 'PAPER', portfolioTemplate({ positions: [positionTemplate({ symbol: 'BTC/USD', qty: 0.1, avgEntryPrice: 55_000, markPrice: 60_000, marketValueUsd: 6_000 })] }), DEFAULT_RISK_POLICY);
  runCase('pass_kill_switch_reduce_only', 'BTC/USD', btc, 'SELL', 0.1, 60_000, 1.5, true, 'PAPER', portfolioTemplate({ positions: [positionTemplate({ symbol: 'BTC/USD', qty: 0.1, avgEntryPrice: 55_000, markPrice: 60_000, marketValueUsd: 6_000 })] }), { ...DEFAULT_RISK_POLICY, killSwitchActive: true });
  runCase('pass_freeze_reduce_only', 'BTC/USD', btc, 'SELL', 0.1, 60_000, 1.5, true, 'PAPER', portfolioTemplate({ positions: [positionTemplate({ symbol: 'BTC/USD', qty: 0.1, avgEntryPrice: 55_000, markPrice: 60_000, marketValueUsd: 6_000 })] }), { ...DEFAULT_RISK_POLICY, freezeNewPositions: true });
  runCase('pass_blackout_inactive', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), { ...DEFAULT_RISK_POLICY, blackoutWindowEnabled: true, blackoutMinutesBeforeAfter: 30 });

  // One block case per rule.
  runCase('block_live_execution_lock', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'LIVE', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_kill_switch', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), { ...DEFAULT_RISK_POLICY, killSwitchActive: true });
  runCase('block_reduce_only_guard', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), { ...DEFAULT_RISK_POLICY, freezeNewPositions: true });
  runCase('block_reduce_only_flag', 'BTC/USD', btc, 'SELL', 0.1, 60_000, 1.5, true, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_instrument_eligibility', 'SPX', spx, 'BUY', 1, 5_000, 2, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_order_parameters_zero_qty', 'BTC/USD', btc, 'BUY', 0, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_order_parameters_zero_price', 'BTC/USD', btc, 'BUY', 0.1, 0, 1.5, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_data_freshness', 'BTC/USD', quoteTemplate({ receivedAt: FROZEN_NOW - 600_000 }), 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_spread_threshold', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 500, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_max_order_notional', 'BTC/USD', btc, 'BUY', 1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_available_capital', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate({ cashBalanceUsd: 100 }), DEFAULT_RISK_POLICY);
  runCase('block_leverage_short', 'BTC/USD', btc, 'SELL', 1, 60_000, 1.5, false, 'PAPER', portfolioTemplate(), DEFAULT_RISK_POLICY);
  runCase('block_position_concentration', 'BTC/USD', btc, 'BUY', 0.5, 60_000, 1.5, false, 'PAPER', portfolioTemplate({ equityUsd: 50_000 }), DEFAULT_RISK_POLICY);
  runCase('block_max_open_positions', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate({ positions: [
    positionTemplate({ symbol: 'ETH/USD' }),
    positionTemplate({ symbol: 'SOL/USD' }),
    positionTemplate({ symbol: 'SPY' }),
    positionTemplate({ symbol: 'EUR/USD' }),
    positionTemplate({ symbol: 'XAU/USD' }),
    positionTemplate({ symbol: 'PAXG/USD' }),
  ] }), DEFAULT_RISK_POLICY);
  runCase('block_daily_loss_breaker', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate({ dailyPnlPct: -6 }), DEFAULT_RISK_POLICY);
  runCase('block_max_drawdown_breaker', 'BTC/USD', btc, 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate({ drawdownPct: 15 }), DEFAULT_RISK_POLICY);

  // Blackout block: evaluate at a frozen high-impact event timestamp (US NFP, 2026-01-02 13:30 UTC).
  const nfpAt = Date.UTC(2026, 0, 2, 13, 30, 0);
  runCase('block_blackout_window', 'BTC/USD', quoteTemplate({ receivedAt: nfpAt, timestamp: nfpAt }), 'BUY', 0.1, 60_000, 1.5, false, 'PAPER', portfolioTemplate({ updatedAt: nfpAt }), { ...DEFAULT_RISK_POLICY, blackoutWindowEnabled: true, blackoutMinutesBeforeAfter: 240 }, nfpAt);

  // Deterministic variation grid to exercise interactions and reach ~200 cases.
  const symbols: [string, MarketQuote][] = [['BTC/USD', btc], ['ETH/USD', eth], ['SPY', spy], ['EUR/USD', eurusd]];
  const quantities = [0.01, 0.05, 0.1, 0.25, 0.5];
  const prices = [50_000, 60_000, 62_000];
  const spreads = [1, 10, 150];
  const policies: RiskPolicy[] = [
    DEFAULT_RISK_POLICY,
    { ...DEFAULT_RISK_POLICY, maxOrderNotionalUsd: 5_000 },
    { ...DEFAULT_RISK_POLICY, maxOpenPositions: 0 },
    { ...DEFAULT_RISK_POLICY, blackoutWindowEnabled: true, blackoutMinutesBeforeAfter: 30 },
  ];
  const portfolios: PortfolioState[] = [
    portfolioTemplate(),
    portfolioTemplate({ cashBalanceUsd: 5_000 }),
    portfolioTemplate({ equityUsd: 40_000, drawdownPct: 5, dailyPnlPct: -1 }),
    portfolioTemplate({ positions: [positionTemplate({ symbol: 'ETH/USD' }), positionTemplate({ symbol: 'SPY' }), positionTemplate({ symbol: 'EUR/USD' })] }),
  ];

  let gi = 0;
  while (cases.length < 200) {
    const [sym, q] = symbols[gi % symbols.length];
    const side: 'BUY' | 'SELL' = gi % 3 === 0 ? 'SELL' : 'BUY';
    const qty = quantities[gi % quantities.length];
    const price = sym === 'BTC/USD' ? prices[gi % prices.length] : q.price ?? 1;
    const spread = spreads[gi % spreads.length];
    const policy = policies[gi % policies.length];
    const portfolio = portfolios[gi % portfolios.length];
    const reduceOnly = gi % 11 === 0;
    runCase(`grid_${String(gi + 1).padStart(3, '0')}`, sym, q, side, qty, price, spread, reduceOnly, 'PAPER', portfolio, policy);
    gi += 1;
    if (gi > 500) throw new Error('Risk case grid failed to reach 200 cases.');
  }

  const requiredRules = [
    'LIVE_EXECUTION_LOCK',
    'GLOBAL_KILL_SWITCH',
    'REDUCE_ONLY_GUARD',
    'REDUCE_ONLY_FLAG',
    'ECONOMIC_BLACKOUT_WINDOW',
    'INSTRUMENT_ELIGIBILITY',
    'ORDER_PARAMETERS',
    'DATA_FRESHNESS',
    'SPREAD_THRESHOLD',
    'MAX_ORDER_NOTIONAL',
    'AVAILABLE_CAPITAL',
    'LEVERAGE_AND_SHORT_POLICY',
    'POSITION_CONCENTRATION',
    'MAX_OPEN_POSITIONS',
    'DAILY_LOSS_BREAKER',
    'MAX_DRAWDOWN_BREAKER',
  ];
  const missingPass = requiredRules.filter((r) => !passRules.has(r));
  const missingBlock = requiredRules.filter((r) => !blockRules.has(r));
  if (missingPass.length || missingBlock.length) {
    throw new Error(
      `Risk rule coverage incomplete. Missing pass: [${missingPass.join(', ')}]; missing block: [${missingBlock.join(', ')}]`
    );
  }

  writeGolden(
    'risk',
    'cases',
    'evaluatePreTradeRisk',
    { note: 'Synthetic cases; no warn tier exists in the reference risk engine (checks are pass/block).', caseCount: cases.length },
    cases
  );
}

function exportCliFixtures(): void {
  const commands: string[] = [...CLI_AUTOCOMPLETE_COMMANDS];
  const extra = [
    '',
    '   ',
    'quant quote btc/usd',
    'QUOTE BTC/USD',
    '  quote   BTC/USD  ',
    'quote',
    'quote BTC/USD extra args',
    'chart BTC/USD -t 1h',
    'chart BTC/USD --timeframe 5m',
    'chart BTC/USD --timeframe 2h',
    'orderbook ETH/USD',
    'backtest unknown_strategy --symbol BTC/USD',
    'backtest ema-crossover --symbol eth/usd -t 15m',
    'backtest rsi_mean_reversion --symbol SPY --timeframe 1d',
    'backtest',
    'bot',
    'bot start',
    'bot invalid x',
    'bot pause btc-ema',
    'trade preview ETH/USD --side sell --qty 2 --reduce-only',
    'trade preview BTC/USD --side hold --qty nope',
    'trade preview BTC/USD',
    'trade confirm int-123',
    'trade confirm',
    'trade',
    'kill-switch',
    'killswitch reset',
    'theme alabaster',
    'theme invalid',
    'ascii',
    'ascii OFF',
    'crt',
    'crt off',
    'ai ask "hello world"',
    'ai explain supertrend',
    'ai ',
    'system status',
    'system',
    'unknown command here',
    'help me',
    '?',
    'cls',
    'markets all',
    'markets fx',
    'markets bonds',
    'markets',
    'positions extra',
    'risk now',
    'doctor please',
    'quant ',
    'quant',
    'quote btc/usd --json',
    'chart eth/usd -t 4h',
    'chart eth/usd -t 1w',
    'backtest ai_adaptive_ensemble --symbol BTC/USD',
    'backtest volatility_breakout --symbol ETH/USD --timeframe 15m',
  ];
  commands.push(...extra);

  const symbols = ['BTC/USD', 'ETH/USD', 'SPY', 'EUR/USD', 'XAU/USD', 'PAXG/USD'];
  const timeframes = ['1m', '5m', '15m', '1h', '4h', '1d'];
  let i = 0;
  while (commands.length < 100) {
    const s = symbols[i % symbols.length];
    const tf = timeframes[i % timeframes.length];
    commands.push(i % 2 === 0 ? `quote ${s}` : `chart ${s} --timeframe ${tf}`);
    i += 1;
  }

  const cases = commands.slice(0, 100).map((input) => ({ input, output: parseQuantCommand(input) }));
  writeGolden('cli', 'commands', 'parseQuantCommand', { count: cases.length }, cases);
}

function exportRenderFixtures(datasets: Dataset[]): void {
  const ds = datasets.find((d) => d.id === 'btc_1h');
  if (!ds) throw new Error('btc_1h dataset is required for render fixtures.');
  const candles = ds.candles.slice(-140);
  const indicators: IndicatorSnapshot = computeIndicatorSnapshot(candles);
  const quote = quoteTemplate({ price: candles[candles.length - 1].close });
  const orderBook: OrderBookSnapshot = {
    symbol: 'BTC/USD',
    provider: 'HYPERLIQUID',
    status: 'LIVE',
    timestamp: FROZEN_NOW,
    receivedAt: FROZEN_NOW,
    latencyMs: 10,
    bids: [
      { price: quote.bid ?? 0, size: 2.5, total: 2.5 },
      { price: (quote.bid ?? 0) - 1, size: 4.1, total: 6.6 },
    ],
    asks: [
      { price: quote.ask ?? 0, size: 1.8, total: 1.8 },
      { price: (quote.ask ?? 0) + 1, size: 3.4, total: 5.2 },
    ],
    bestBid: quote.bid,
    bestAsk: quote.ask,
    spreadAbs: (quote.ask ?? 0) - (quote.bid ?? 0),
    spreadBps: 0.17,
    imbalanceRatio: 0.21,
  };
  const portfolio = portfolioTemplate({ equityUsd: 104_250, cashBalanceUsd: 60_000, unrealizedPnlUsd: 1_250, realizedPnlUsd: 3_000, positions: [positionTemplate({ symbol: 'BTC/USD', qty: 0.5, avgEntryPrice: 58_000, markPrice: quote.price ?? 60_000, marketValueUsd: 30_000 })] });

  const chartBase = {
    candles,
    indicators,
    strictAscii: false,
    widthCols: 80,
    heightRows: 20,
    panOffset: 0,
    precision: 2,
  };
  writeGolden('render', 'chart_candle_unicode', 'renderAsciiMarketChart', { candles: 'btc_1h last 140', mode: 'CANDLE', overlays: { ema20: true, ema50: true, vwap: true, bbands: true, srLevels: true }, strictAscii: false }, renderAsciiMarketChart({ ...chartBase, mode: 'CANDLE', overlays: { ema20: true, ema50: true, vwap: true, bbands: true, srLevels: true } }));
  writeGolden('render', 'chart_heikin_strict', 'renderAsciiMarketChart', { candles: 'btc_1h last 140', mode: 'HEIKIN_ASHI', overlays: { ema20: false, ema50: true, vwap: false, bbands: false, srLevels: true }, strictAscii: true }, renderAsciiMarketChart({ ...chartBase, mode: 'HEIKIN_ASHI', overlays: { ema20: false, ema50: true, vwap: false, bbands: false, srLevels: true }, strictAscii: true, widthCols: 60, heightRows: 14 }));

  const sparkValues = candles.slice(-40).map((c) => c.close);
  writeGolden('render', 'sparkline_unicode', 'renderSparkline', { values: 'btc_1h last 40 closes', strictAscii: false }, renderSparkline(sparkValues, false));
  writeGolden('render', 'sparkline_strict', 'renderSparkline', { values: 'btc_1h last 40 closes', strictAscii: true }, renderSparkline(sparkValues, true));

  const curve = Array.from({ length: 240 }, (_, i) => {
    const equity = 100_000 + i * 40 + Math.sin(i / 7) * 1_500;
    const peak = 100_000 + i * 40 + 1_500;
    return { time: FROZEN_NOW - (240 - i) * 3_600_000, equity, drawdownPct: ((peak - equity) / peak) * 100 };
  });
  writeGolden('render', 'equity_curve_unicode', 'renderAsciiEquityCurve', { points: '240 synthetic points', width: 58, height: 8, strictAscii: false }, renderAsciiEquityCurve(curve, 58, 8, false));
  writeGolden('render', 'equity_curve_strict', 'renderAsciiEquityCurve', { points: '240 synthetic points', width: 40, height: 5, strictAscii: true }, renderAsciiEquityCurve(curve, 40, 5, true));
  writeGolden('render', 'drawdown_curve_unicode', 'renderAsciiDrawdownCurve', { points: '240 synthetic points', width: 58, height: 4, strictAscii: false }, renderAsciiDrawdownCurve(curve, 58, 4, false));
  writeGolden('render', 'drawdown_curve_strict', 'renderAsciiDrawdownCurve', { points: '240 synthetic points', width: 40, height: 3, strictAscii: true }, renderAsciiDrawdownCurve(curve, 40, 3, true));

  writeGolden('render', 'gauge_unicode', 'renderDensityGauge', { value: 0.42, max: 1, width: 10, strictAscii: false }, renderDensityGauge(0.42, 1, 10, false));
  writeGolden('render', 'gauge_strict', 'renderDensityGauge', { value: 0.87, max: 1, width: 16, strictAscii: true }, renderDensityGauge(0.87, 1, 16, true));
  writeGolden('render', 'spark_tape_unicode', 'renderDensitySparkTape', { values: [0.1, 0.25, 0.5, 0.75, 0.95, 0.3, 0.6], max: 1, width: 16, strictAscii: false }, renderDensitySparkTape([0.1, 0.25, 0.5, 0.75, 0.95, 0.3, 0.6], 1, 16, false));
  writeGolden('render', 'spark_tape_strict', 'renderDensitySparkTape', { values: [0.2, 0.4, 0.8], max: 1, width: 8, strictAscii: true }, renderDensitySparkTape([0.2, 0.4, 0.8], 1, 8, true));

  writeGolden('render', 'telemetry_card_strict', 'renderAsciiTelemetryCard', { symbol: 'BTC/USD', timeframe: '1h', strictAscii: true }, renderAsciiTelemetryCard({ symbol: 'BTC/USD', timeframe: '1h', quote, indicators, orderBook, portfolio, strictAscii: true }));

  writeGolden('render', 'price_visualizer_unicode', 'buildAsciiPriceVisualizerModel', { symbol: 'BTC/USD', timeframe: '1h', windowBars: 48, rows: 5, strictAscii: false }, buildAsciiPriceVisualizerModel({ symbol: 'BTC/USD', timeframe: '1h', candles, quote, windowBars: 48, rows: 5, strictAscii: false }));
  writeGolden('render', 'price_visualizer_strict', 'buildAsciiPriceVisualizerModel', { symbol: 'BTC/USD', timeframe: '1h', windowBars: 36, rows: 4, strictAscii: true }, buildAsciiPriceVisualizerModel({ symbol: 'BTC/USD', timeframe: '1h', candles, quote, windowBars: 36, rows: 4, strictAscii: true }));

  writeGolden('render', 'clock_compact_unicode', 'renderCompactBlockTime', { text: '12:34', strictAscii: false }, renderCompactBlockTime('12:34', false));
  writeGolden('render', 'clock_compact_strict', 'renderCompactBlockTime', { text: '12:34', strictAscii: true }, renderCompactBlockTime('12:34', true));
}

function buildAll(): void {
  fs.rmSync(OUT_DIR, { recursive: true, force: true });
  ensureDir(OUT_DIR);

  const datasets = loadDatasets();
  console.log(`Loaded datasets: ${datasets.map((d) => `${d.id}(${d.candles.length})`).join(', ')}`);

  exportIndicators(datasets);
  console.log(`Indicators: ${written} files`);
  exportSnapshots(datasets);
  console.log(`Snapshots: ${written} files total`);
  exportStrategies(datasets);
  console.log(`Strategies: ${written} files total`);
  exportDsl(datasets);
  console.log(`DSL: ${written} files total`);
  const backtests = exportBacktests(datasets);
  console.log(`Backtests: ${written} files total`);
  exportResearch(datasets, backtests);
  console.log(`Research: ${written} files total`);
  exportRiskFixtures();
  console.log(`Risk: ${written} files total`);
  exportCliFixtures();
  console.log(`CLI: ${written} files total`);
  exportRenderFixtures(datasets);
  console.log(`Render: ${written} files total`);
}

/** Compares text, not compression: another zlib build may pack the same text differently (D-002). */
function matchesExport(file: string): boolean {
  const golden = fs.readFileSync(path.join(GOLDEN_DIR, file));
  const exported = fs.readFileSync(path.join(OUT_DIR, file));
  if (!file.endsWith('.gz')) return golden.equals(exported);
  try {
    return zlib.gunzipSync(golden).equals(zlib.gunzipSync(exported));
  } catch {
    return false; // The golden file is damaged.
  }
}

function fail(problems: string[]): void {
  console.error(`fixtures:${CHECK ? 'check' : 'export'} FAILED`);
  for (const problem of problems) console.error(`  ${problem}`);
  process.exitCode = 1;
}

function main(): void {
  const manifest = readManifest(GOLDEN_DIR);
  if (manifest.problems.length) return fail(manifest.problems);

  buildAll();
  const exported = filesBelow(OUT_DIR);
  const onDisk = fixturesOnDisk(GOLDEN_DIR);
  const missing = without(manifest.all, onDisk);
  const notExported = without(manifest.web, exported);
  const differing = without(manifest.web, [...missing, ...notExported]).filter((file) => !matchesExport(file));
  const wrongSet = [
    ...without(exported, manifest.web).map((file) => `exported but not listed: ${file}`),
    ...notExported.map((file) => `listed but not exported: ${file}`),
  ];

  if (CHECK) {
    const problems = [
      ...wrongSet,
      ...missing.map((file) => `listed but not on disk: ${file}`),
      ...without(onDisk, manifest.all).map((file) => `on disk but not listed: ${file}`),
      ...differing.map((file) => `differs from the export: ${file}`),
    ];
    if (problems.length) return fail(problems);
    console.log(`fixtures:check OK (${exported.length} web fixtures match, ${manifest.all.length} files listed)`);
  } else {
    if (wrongSet.length) return fail(wrongSet);
    const stale = [...manifest.web.filter((file) => missing.includes(file)), ...differing];
    for (const file of stale) {
      ensureDir(path.dirname(path.join(GOLDEN_DIR, file)));
      fs.copyFileSync(path.join(OUT_DIR, file), path.join(GOLDEN_DIR, file));
      console.log(`  rewritten: ${file}`);
    }
    console.log(`fixtures:export OK (${stale.length} of ${exported.length} web fixtures rewritten)`);
  }
  fs.rmSync(OUT_DIR, { recursive: true, force: true });
}

main();
