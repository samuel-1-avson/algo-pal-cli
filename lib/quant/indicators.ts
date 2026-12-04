import type { Candle, IndicatorSnapshot } from '../types';

/**
 * Pure, deterministic technical analysis and statistical indicators.
 * Strictly causal (no look-ahead bias): every value at index i uses only candles [0..i].
 */

export function calcSMA(values: number[], period: number): (number | null)[] {
  const out: (number | null)[] = new Array(values.length).fill(null);
  if (period <= 0) return out;
  let sum = 0;
  for (let i = 0; i < values.length; i++) {
    sum += values[i];
    if (i >= period) sum -= values[i - period];
    if (i >= period - 1) out[i] = sum / period;
  }
  return out;
}

export function calcEMA(values: number[], period: number): (number | null)[] {
  const out: (number | null)[] = new Array(values.length).fill(null);
  if (period <= 0 || values.length < period) return out;
  const k = 2 / (period + 1);
  let seed = 0;
  for (let i = 0; i < period; i++) seed += values[i];
  let prev = seed / period;
  out[period - 1] = prev;
  for (let i = period; i < values.length; i++) {
    prev = values[i] * k + prev * (1 - k);
    out[i] = prev;
  }
  return out;
}

export function calcRSI(closes: number[], period = 14): (number | null)[] {
  const out: (number | null)[] = new Array(closes.length).fill(null);
  if (closes.length <= period) return out;

  let avgGain = 0;
  let avgLoss = 0;
  for (let i = 1; i <= period; i++) {
    const diff = closes[i] - closes[i - 1];
    if (diff >= 0) avgGain += diff;
    else avgLoss += -diff;
  }
  avgGain /= period;
  avgLoss /= period;

  out[period] = avgLoss === 0 ? 100 : 100 - 100 / (1 + avgGain / avgLoss);

  for (let i = period + 1; i < closes.length; i++) {
    const diff = closes[i] - closes[i - 1];
    const gain = diff > 0 ? diff : 0;
    const loss = diff < 0 ? -diff : 0;
    avgGain = (avgGain * (period - 1) + gain) / period;
    avgLoss = (avgLoss * (period - 1) + loss) / period;
    out[i] = avgLoss === 0 ? 100 : 100 - 100 / (1 + avgGain / avgLoss);
  }
  return out;
}

export function calcMACD(
  closes: number[],
  fast = 12,
  slow = 26,
  signalPeriod = 9
): {
  line: (number | null)[];
  signal: (number | null)[];
  hist: (number | null)[];
} {
  const emaFast = calcEMA(closes, fast);
  const emaSlow = calcEMA(closes, slow);
  const line: (number | null)[] = closes.map((_, i) =>
    emaFast[i] !== null && emaSlow[i] !== null ? (emaFast[i] as number) - (emaSlow[i] as number) : null
  );

  const validIndices: number[] = [];
  const validLine: number[] = [];
  line.forEach((v, i) => {
    if (v !== null) {
      validIndices.push(i);
      validLine.push(v);
    }
  });

  const sigCompact = calcEMA(validLine, signalPeriod);
  const signal: (number | null)[] = new Array(closes.length).fill(null);
  const hist: (number | null)[] = new Array(closes.length).fill(null);

  validIndices.forEach((origIdx, j) => {
    const s = sigCompact[j];
    const l = line[origIdx];
    signal[origIdx] = s;
    hist[origIdx] = s !== null && l !== null ? l - s : null;
  });

  return { line, signal, hist };
}

export function calcBollingerBands(
  closes: number[],
  period = 20,
  stdDevMult = 2
): {
  upper: (number | null)[];
  middle: (number | null)[];
  lower: (number | null)[];
} {
  const middle = calcSMA(closes, period);
  const upper: (number | null)[] = new Array(closes.length).fill(null);
  const lower: (number | null)[] = new Array(closes.length).fill(null);

  for (let i = period - 1; i < closes.length; i++) {
    const mean = middle[i];
    if (mean === null) continue;
    let sumSq = 0;
    for (let j = i - period + 1; j <= i; j++) {
      const d = closes[j] - mean;
      sumSq += d * d;
    }
    const sd = Math.sqrt(sumSq / period);
    upper[i] = mean + stdDevMult * sd;
    lower[i] = mean - stdDevMult * sd;
  }

  return { upper, middle, lower };
}

export function calcATR(candles: Candle[], period = 14): (number | null)[] {
  const out: (number | null)[] = new Array(candles.length).fill(null);
  if (candles.length <= period) return out;

  const tr: number[] = candles.map((c, i) => {
    if (i === 0) return c.high - c.low;
    const prevClose = candles[i - 1].close;
    return Math.max(c.high - c.low, Math.abs(c.high - prevClose), Math.abs(c.low - prevClose));
  });

  let sum = 0;
  for (let i = 1; i <= period; i++) sum += tr[i];
  let atr = sum / period;
  out[period] = atr;

  for (let i = period + 1; i < candles.length; i++) {
    atr = (atr * (period - 1) + tr[i]) / period;
    out[i] = atr;
  }
  return out;
}

export function calcADX(candles: Candle[], period = 14): (number | null)[] {
  const out: (number | null)[] = new Array(candles.length).fill(null);
  if (candles.length < period * 2 + 1) return out;

  const plusDM: number[] = [0];
  const minusDM: number[] = [0];
  const tr: number[] = [candles[0].high - candles[0].low];

  for (let i = 1; i < candles.length; i++) {
    const upMove = candles[i].high - candles[i - 1].high;
    const downMove = candles[i - 1].low - candles[i].low;
    plusDM.push(upMove > downMove && upMove > 0 ? upMove : 0);
    minusDM.push(downMove > upMove && downMove > 0 ? downMove : 0);
    const prevClose = candles[i - 1].close;
    tr.push(
      Math.max(
        candles[i].high - candles[i].low,
        Math.abs(candles[i].high - prevClose),
        Math.abs(candles[i].low - prevClose)
      )
    );
  }

  let smTR = 0;
  let smPlus = 0;
  let smMinus = 0;
  for (let i = 1; i <= period; i++) {
    smTR += tr[i];
    smPlus += plusDM[i];
    smMinus += minusDM[i];
  }

  const dx: number[] = [];
  for (let i = period; i < candles.length; i++) {
    if (i > period) {
      smTR = smTR - smTR / period + tr[i];
      smPlus = smPlus - smPlus / period + plusDM[i];
      smMinus = smMinus - smMinus / period + minusDM[i];
    }
    const pDI = smTR > 0 ? (100 * smPlus) / smTR : 0;
    const mDI = smTR > 0 ? (100 * smMinus) / smTR : 0;
    const denom = pDI + mDI;
    const curDX = denom > 0 ? (100 * Math.abs(pDI - mDI)) / denom : 0;
    dx.push(curDX);
    if (dx.length === period) {
      out[i] = dx.reduce((a, b) => a + b, 0) / period;
    } else if (dx.length > period) {
      const prevAdx = out[i - 1] ?? curDX;
      out[i] = (prevAdx * (period - 1) + curDX) / period;
    }
  }
  return out;
}

export function calcVWAP(candles: Candle[]): (number | null)[] {
  let cumPV = 0;
  let cumVol = 0;
  return candles.map((c) => {
    const tp = (c.high + c.low + c.close) / 3;
    const vol = c.volume > 0 ? c.volume : 1;
    cumPV += tp * vol;
    cumVol += vol;
    return cumVol > 0 ? cumPV / cumVol : c.close;
  });
}

export function calcDonchian(
  candles: Candle[],
  period = 20
): { upper: (number | null)[]; lower: (number | null)[] } {
  const upper: (number | null)[] = new Array(candles.length).fill(null);
  const lower: (number | null)[] = new Array(candles.length).fill(null);
  for (let i = period - 1; i < candles.length; i++) {
    let hi = -Infinity;
    let lo = Infinity;
    for (let j = i - period + 1; j <= i; j++) {
      if (candles[j].high > hi) hi = candles[j].high;
      if (candles[j].low < lo) lo = candles[j].low;
    }
    upper[i] = hi;
    lower[i] = lo;
  }
  return { upper, lower };
}

export function calcPearsonCorrelation(a: number[], b: number[]): number | null {
  const n = Math.min(a.length, b.length);
  if (n < 5) return null;
  const xs = a.slice(-n);
  const ys = b.slice(-n);
  const meanX = xs.reduce((s, v) => s + v, 0) / n;
  const meanY = ys.reduce((s, v) => s + v, 0) / n;
  let num = 0;
  let denX = 0;
  let denY = 0;
  for (let i = 0; i < n; i++) {
    const dx = xs[i] - meanX;
    const dy = ys[i] - meanY;
    num += dx * dy;
    denX += dx * dx;
    denY += dy * dy;
  }
  const denom = Math.sqrt(denX * denY);
  return denom > 0 ? num / denom : 0;
}

export function calcLogReturns(closes: number[]): number[] {
  const ret: number[] = [];
  for (let i = 1; i < closes.length; i++) {
    if (closes[i - 1] > 0 && closes[i] > 0) {
      ret.push(Math.log(closes[i] / closes[i - 1]));
    }
  }
  return ret;
}

export function calcWMA(values: number[], period: number): (number | null)[] {
  const out: (number | null)[] = new Array(values.length).fill(null);
  if (period <= 0 || values.length < period) return out;
  const denom = (period * (period + 1)) / 2;
  for (let i = period - 1; i < values.length; i++) {
    let weighted = 0;
    for (let j = 0; j < period; j++) {
      weighted += values[i - period + 1 + j] * (j + 1);
    }
    out[i] = weighted / denom;
  }
  return out;
}

export function calcHMA(values: number[], period = 20): (number | null)[] {
  const half = Math.max(2, Math.floor(period / 2));
  const sqrtP = Math.max(2, Math.round(Math.sqrt(period)));
  const wmaHalf = calcWMA(values, half);
  const wmaFull = calcWMA(values, period);
  const rawIdx: number[] = [];
  const rawVals: number[] = [];
  for (let i = 0; i < values.length; i++) {
    if (wmaHalf[i] !== null && wmaFull[i] !== null) {
      rawIdx.push(i);
      rawVals.push(2 * (wmaHalf[i] as number) - (wmaFull[i] as number));
    }
  }
  const smooth = calcWMA(rawVals, sqrtP);
  const out: (number | null)[] = new Array(values.length).fill(null);
  rawIdx.forEach((orig, j) => {
    out[orig] = smooth[j];
  });
  return out;
}

export function calcSupertrend(
  candles: Candle[],
  period = 10,
  mult = 3
): { line: (number | null)[]; dir: ('UP' | 'DOWN' | null)[] } {
  const atr = calcATR(candles, period);
  const line: (number | null)[] = new Array(candles.length).fill(null);
  const dir: ('UP' | 'DOWN' | null)[] = new Array(candles.length).fill(null);
  let upperBand = 0;
  let lowerBand = 0;
  let trend: 'UP' | 'DOWN' = 'UP';

  for (let i = 0; i < candles.length; i++) {
    const a = atr[i];
    if (a === null) continue;
    const hl2 = (candles[i].high + candles[i].low) / 2;
    const basicUpper = hl2 + mult * a;
    const basicLower = hl2 - mult * a;

    if (i === 0 || line[i - 1] === null) {
      upperBand = basicUpper;
      lowerBand = basicLower;
      trend = candles[i].close >= hl2 ? 'UP' : 'DOWN';
    } else {
      const prevClose = candles[i - 1].close;
      upperBand = basicUpper < upperBand || prevClose > upperBand ? basicUpper : upperBand;
      lowerBand = basicLower > lowerBand || prevClose < lowerBand ? basicLower : lowerBand;
      if (trend === 'UP' && candles[i].close < lowerBand) trend = 'DOWN';
      else if (trend === 'DOWN' && candles[i].close > upperBand) trend = 'UP';
    }
    dir[i] = trend;
    line[i] = trend === 'UP' ? lowerBand : upperBand;
  }
  return { line, dir };
}

export function calcIchimoku(candles: Candle[]): {
  tenkan: (number | null)[];
  kijun: (number | null)[];
} {
  const midHL = (period: number): (number | null)[] => {
    const out: (number | null)[] = new Array(candles.length).fill(null);
    for (let i = period - 1; i < candles.length; i++) {
      let hi = -Infinity;
      let lo = Infinity;
      for (let j = i - period + 1; j <= i; j++) {
        if (candles[j].high > hi) hi = candles[j].high;
        if (candles[j].low < lo) lo = candles[j].low;
      }
      out[i] = (hi + lo) / 2;
    }
    return out;
  };
  return { tenkan: midHL(9), kijun: midHL(26) };
}

export function calcStochastic(
  candles: Candle[],
  kPeriod = 14,
  dPeriod = 3
): { k: (number | null)[]; d: (number | null)[] } {
  const k: (number | null)[] = new Array(candles.length).fill(null);
  for (let i = kPeriod - 1; i < candles.length; i++) {
    let hi = -Infinity;
    let lo = Infinity;
    for (let j = i - kPeriod + 1; j <= i; j++) {
      if (candles[j].high > hi) hi = candles[j].high;
      if (candles[j].low < lo) lo = candles[j].low;
    }
    k[i] = hi > lo ? ((candles[i].close - lo) / (hi - lo)) * 100 : 50;
  }
  const d: (number | null)[] = new Array(candles.length).fill(null);
  for (let i = kPeriod + dPeriod - 2; i < candles.length; i++) {
    let sum = 0;
    let cnt = 0;
    for (let j = i - dPeriod + 1; j <= i; j++) {
      if (k[j] !== null) {
        sum += k[j] as number;
        cnt++;
      }
    }
    d[i] = cnt === dPeriod ? sum / dPeriod : null;
  }
  return { k, d };
}

export function calcCCI(candles: Candle[], period = 20): (number | null)[] {
  const tp = candles.map((c) => (c.high + c.low + c.close) / 3);
  const smaTp = calcSMA(tp, period);
  const out: (number | null)[] = new Array(candles.length).fill(null);
  for (let i = period - 1; i < candles.length; i++) {
    const m = smaTp[i];
    if (m === null) continue;
    let mad = 0;
    for (let j = i - period + 1; j <= i; j++) mad += Math.abs(tp[j] - m);
    mad /= period;
    out[i] = mad > 0 ? (tp[i] - m) / (0.015 * mad) : 0;
  }
  return out;
}

export function calcWilliamsR(candles: Candle[], period = 14): (number | null)[] {
  const out: (number | null)[] = new Array(candles.length).fill(null);
  for (let i = period - 1; i < candles.length; i++) {
    let hi = -Infinity;
    let lo = Infinity;
    for (let j = i - period + 1; j <= i; j++) {
      if (candles[j].high > hi) hi = candles[j].high;
      if (candles[j].low < lo) lo = candles[j].low;
    }
    out[i] = hi > lo ? ((hi - candles[i].close) / (hi - lo)) * -100 : -50;
  }
  return out;
}

export function calcROC(closes: number[], period = 12): (number | null)[] {
  const out: (number | null)[] = new Array(closes.length).fill(null);
  for (let i = period; i < closes.length; i++) {
    out[i] = closes[i - period] > 0 ? ((closes[i] - closes[i - period]) / closes[i - period]) * 100 : 0;
  }
  return out;
}

export function calcKeltnerChannels(
  candles: Candle[],
  period = 20,
  atrMult = 2
): { upper: (number | null)[]; lower: (number | null)[] } {
  const ema = calcEMA(candles.map((c) => c.close), period);
  const atr = calcATR(candles, period);
  const upper: (number | null)[] = candles.map((_, i) =>
    ema[i] !== null && atr[i] !== null ? (ema[i] as number) + atrMult * (atr[i] as number) : null
  );
  const lower: (number | null)[] = candles.map((_, i) =>
    ema[i] !== null && atr[i] !== null ? (ema[i] as number) - atrMult * (atr[i] as number) : null
  );
  return { upper, lower };
}

export function calcOBV(candles: Candle[]): (number | null)[] {
  const out: (number | null)[] = new Array(candles.length).fill(null);
  if (candles.length === 0) return out;
  let running = 0;
  out[0] = 0;
  for (let i = 1; i < candles.length; i++) {
    if (candles[i].close > candles[i - 1].close) running += candles[i].volume;
    else if (candles[i].close < candles[i - 1].close) running -= candles[i].volume;
    out[i] = running;
  }
  return out;
}

export function calcMFI(candles: Candle[], period = 14): (number | null)[] {
  const out: (number | null)[] = new Array(candles.length).fill(null);
  if (candles.length <= period) return out;
  const tp = candles.map((c) => (c.high + c.low + c.close) / 3);
  const mf = candles.map((c, i) => tp[i] * Math.max(c.volume, 0));
  for (let i = period; i < candles.length; i++) {
    let pos = 0;
    let neg = 0;
    for (let j = i - period + 1; j <= i; j++) {
      if (tp[j] >= tp[j - 1]) pos += mf[j];
      else neg += mf[j];
    }
    out[i] = neg === 0 ? 100 : 100 - 100 / (1 + pos / neg);
  }
  return out;
}

export function calcCMF(candles: Candle[], period = 20): (number | null)[] {
  const out: (number | null)[] = new Array(candles.length).fill(null);
  for (let i = period - 1; i < candles.length; i++) {
    let mfvSum = 0;
    let volSum = 0;
    for (let j = i - period + 1; j <= i; j++) {
      const c = candles[j];
      const hl = c.high - c.low;
      const mfm = hl > 0 ? ((c.close - c.low) - (c.high - c.close)) / hl : 0;
      mfvSum += mfm * c.volume;
      volSum += c.volume;
    }
    out[i] = volSum > 0 ? mfvSum / volSum : 0;
  }
  return out;
}

function lastNonNull<T>(arr: (T | null)[]): T | null {
  for (let i = arr.length - 1; i >= 0; i--) {
    if (arr[i] !== null) return arr[i];
  }
  return null;
}

export function computeIndicatorSnapshot(candles: Candle[]): IndicatorSnapshot {
  const closes = candles.map((c) => c.close);
  const volumes = candles.map((c) => c.volume);

  const sma20 = calcSMA(closes, 20);
  const ema20 = calcEMA(closes, 20);
  const ema50 = calcEMA(closes, 50);
  const wma20 = calcWMA(closes, 20);
  const hma20 = calcHMA(closes, 20);
  const vwap = calcVWAP(candles);
  const bb = calcBollingerBands(closes, 20, 2);
  const kc = calcKeltnerChannels(candles, 20, 2);
  const donchian = calcDonchian(candles, 20);
  const st = calcSupertrend(candles, 10, 3);
  const ichi = calcIchimoku(candles);
  const rsi14 = calcRSI(closes, 14);
  const stoch = calcStochastic(candles, 14, 3);
  const cci20 = calcCCI(candles, 20);
  const williamsR14 = calcWilliamsR(candles, 14);
  const roc12 = calcROC(closes, 12);
  const macd = calcMACD(closes, 12, 26, 9);
  const atr14 = calcATR(candles, 14);
  const adx14 = calcADX(candles, 14);
  const obv = calcOBV(candles);
  const mfi14 = calcMFI(candles, 14);
  const cmf20 = calcCMF(candles, 20);
  const volumeSma20 = calcSMA(volumes, 20);

  const lastClose = closes[closes.length - 1] ?? null;
  const latestAtr = lastNonNull(atr14);
  const atrPct = latestAtr !== null && lastClose ? (latestAtr / lastClose) * 100 : null;

  // Quantitative stats on recent returns
  const logReturns = calcLogReturns(closes);
  let realizedVolAnnPct: number | null = null;
  let autocorrLag1: number | null = null;
  if (logReturns.length >= 20) {
    const window = logReturns.slice(-30);
    const mean = window.reduce((s, v) => s + v, 0) / window.length;
    const variance = window.reduce((s, v) => s + (v - mean) ** 2, 0) / (window.length - 1);
    realizedVolAnnPct = Math.sqrt(variance) * Math.sqrt(252) * 100;
    autocorrLag1 = calcPearsonCorrelation(window.slice(0, -1), window.slice(1));
  }

  let zScore20: number | null = null;
  const lastSma20 = lastNonNull(sma20);
  if (closes.length >= 20 && lastSma20 !== null && lastClose !== null) {
    const slice = closes.slice(-20);
    const sd = Math.sqrt(slice.reduce((s, v) => s + (v - lastSma20) ** 2, 0) / slice.length);
    zScore20 = sd > 0 ? (lastClose - lastSma20) / sd : 0;
  }

  const lastVol = volumes[volumes.length - 1] ?? 0;
  const lastVolSma = lastNonNull(volumeSma20);
  const volumeRatio = lastVolSma && lastVolSma > 0 ? lastVol / lastVolSma : null;

  // Heuristic Market Structure (Classic Floor Pivots + Swing High/Low + Fibonacci + BOS/CHoCH)
  const lookback = candles.slice(-20);
  const swingHigh = lookback.length ? Math.max(...lookback.map((c) => c.high)) : null;
  const swingLow = lookback.length ? Math.min(...lookback.map((c) => c.low)) : null;
  const swingSpan = swingHigh !== null && swingLow !== null ? swingHigh - swingLow : null;
  const fib382 = swingHigh !== null && swingSpan !== null ? swingHigh - swingSpan * 0.382 : null;
  const fib500 = swingHigh !== null && swingSpan !== null ? swingHigh - swingSpan * 0.5 : null;
  const fib618 = swingHigh !== null && swingSpan !== null ? swingHigh - swingSpan * 0.618 : null;

  const prev = candles.length >= 2 ? candles[candles.length - 2] : candles[0];
  const pivot = prev ? (prev.high + prev.low + prev.close) / 3 : null;
  const r1 = pivot !== null && prev ? 2 * pivot - prev.low : null;
  const s1 = pivot !== null && prev ? 2 * pivot - prev.high : null;
  const r2 = pivot !== null && prev ? pivot + (prev.high - prev.low) : null;
  const s2 = pivot !== null && prev ? pivot - (prev.high - prev.low) : null;

  // Heuristic Break of Structure (BOS) / Change of Character (CHoCH)
  let structureSignal: IndicatorSnapshot['structure']['structureSignal'] = 'NEUTRAL';
  if (candles.length >= 22 && lastClose !== null) {
    const prevWindow = candles.slice(-21, -1);
    const prevHi = Math.max(...prevWindow.map((c) => c.high));
    const prevLo = Math.min(...prevWindow.map((c) => c.low));
    const latestEma20Val = lastNonNull(ema20);
    const latestEma50Val = lastNonNull(ema50);
    const upBias = latestEma20Val !== null && latestEma50Val !== null && latestEma20Val >= latestEma50Val;
    if (lastClose > prevHi) structureSignal = upBias ? 'BOS_BULL' : 'CHOCH_UP';
    else if (lastClose < prevLo) structureSignal = !upBias ? 'BOS_BEAR' : 'CHOCH_DOWN';
  }

  // Statistical Regime Classification
  const latestEma20 = lastNonNull(ema20);
  const latestEma50 = lastNonNull(ema50);
  const latestAdx = lastNonNull(adx14);
  const volatilityState: 'HIGH' | 'NORMAL' | 'LOW' =
    atrPct !== null && atrPct > 1.8 ? 'HIGH' : atrPct !== null && atrPct < 0.35 ? 'LOW' : 'NORMAL';

  let classification: IndicatorSnapshot['regime']['classification'] = 'INSUFFICIENT_DATA';
  let confidence = 0;
  let rationale = 'Need at least 30 candles for regime classification.';

  if (candles.length >= 30 && latestEma20 !== null && latestEma50 !== null) {
    const trendSlope = (latestEma20 - latestEma50) / latestEma50;
    const adxVal = latestAdx ?? 18;
    if (volatilityState === 'HIGH' && adxVal < 20) {
      classification = 'HIGH_VOLATILITY';
      confidence = 0.72;
      rationale = `ATR% elevated (${atrPct?.toFixed(2)}%) without directional ADX dominance (${adxVal.toFixed(1)}).`;
    } else if (adxVal >= 22 && trendSlope > 0.001) {
      classification = 'TRENDING_UP';
      confidence = Math.min(0.92, 0.55 + adxVal / 100);
      rationale = `EMA20 > EMA50 (+${(trendSlope * 100).toFixed(2)}%) with ADX ${adxVal.toFixed(1)}.`;
    } else if (adxVal >= 22 && trendSlope < -0.001) {
      classification = 'TRENDING_DOWN';
      confidence = Math.min(0.92, 0.55 + adxVal / 100);
      rationale = `EMA20 < EMA50 (${(trendSlope * 100).toFixed(2)}%) with ADX ${adxVal.toFixed(1)}.`;
    } else if (autocorrLag1 !== null && autocorrLag1 < -0.15) {
      classification = 'MEAN_REVERTING';
      confidence = 0.68;
      rationale = `Negative lag-1 return autocorrelation (${autocorrLag1.toFixed(2)}) with low ADX (${adxVal.toFixed(1)}).`;
    } else if (volatilityState === 'LOW') {
      classification = 'LOW_VOLATILITY';
      confidence = 0.66;
      rationale = `Compressed ATR% (${atrPct?.toFixed(2)}%) indicating volatility contraction.`;
    } else {
      classification = 'RANGE_BOUND';
      confidence = 0.64;
      rationale = `ADX ${adxVal.toFixed(1)} < 22 and flat EMA spread (${(trendSlope * 100).toFixed(2)}%).`;
    }
  }

  return {
    sma20,
    ema20,
    ema50,
    wma20,
    hma20,
    vwap,
    bbUpper: bb.upper,
    bbMiddle: bb.middle,
    bbLower: bb.lower,
    keltnerUpper: kc.upper,
    keltnerLower: kc.lower,
    donchianUpper: donchian.upper,
    donchianLower: donchian.lower,
    supertrend: st.line,
    supertrendDir: st.dir,
    ichimokuTenkan: ichi.tenkan,
    ichimokuKijun: ichi.kijun,
    rsi14,
    stochK: stoch.k,
    stochD: stoch.d,
    cci20,
    williamsR14,
    roc12,
    macdLine: macd.line,
    macdSignal: macd.signal,
    macdHist: macd.hist,
    atr14,
    adx14,
    obv,
    mfi14,
    cmf20,
    volumeSma20,
    latest: {
      sma20: lastSma20,
      ema20: latestEma20,
      ema50: latestEma50,
      wma20: lastNonNull(wma20),
      hma20: lastNonNull(hma20),
      vwap: lastNonNull(vwap),
      bbUpper: lastNonNull(bb.upper),
      bbLower: lastNonNull(bb.lower),
      keltnerUpper: lastNonNull(kc.upper),
      keltnerLower: lastNonNull(kc.lower),
      supertrend: lastNonNull(st.line),
      supertrendDir: lastNonNull(st.dir),
      ichimokuTenkan: lastNonNull(ichi.tenkan),
      ichimokuKijun: lastNonNull(ichi.kijun),
      rsi14: lastNonNull(rsi14),
      stochK: lastNonNull(stoch.k),
      stochD: lastNonNull(stoch.d),
      cci20: lastNonNull(cci20),
      williamsR14: lastNonNull(williamsR14),
      roc12: lastNonNull(roc12),
      macdLine: lastNonNull(macd.line),
      macdSignal: lastNonNull(macd.signal),
      macdHist: lastNonNull(macd.hist),
      atr14: latestAtr,
      atrPct,
      adx14: latestAdx,
      obv: lastNonNull(obv),
      mfi14: lastNonNull(mfi14),
      cmf20: lastNonNull(cmf20),
      realizedVolAnnPct,
      zScore20,
      autocorrLag1,
      volumeRatio,
    },
    structure: {
      label: 'HEURISTIC_MARKET_STRUCTURE',
      pivot,
      r1,
      r2,
      s1,
      s2,
      swingHigh,
      swingLow,
      fib382,
      fib500,
      fib618,
      structureSignal,
    },
    regime: {
      classification,
      confidence,
      volatilityState,
      trendStrength: latestAdx ?? 0,
      rationale,
    },
  };
}
