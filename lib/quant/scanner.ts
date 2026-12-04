import type { MarketQuote, ScannerAlert } from '../types';
import { fetchCandlesForSymbol } from '../market/providers';
import { computeIndicatorSnapshot } from './indicators';

/**
 * Real-time cross-market scanner.
 * Analyzes genuine fetched market quotes + OHLCV indicators for statistically notable setups.
 * Composite score (0-100) reflects signal alignment & data quality — explicitly NOT a probability of profit.
 */
export async function runLiveMarketScanner(quotes: MarketQuote[]): Promise<ScannerAlert[]> {
  const alerts: ScannerAlert[] = [];
  const activeQuotes = quotes.filter((q) => q.price !== null && (q.status === 'LIVE' || q.status === 'DELAYED'));

  // 1. Quote-level scans (funding anomalies, large 24h moves)
  for (const q of activeQuotes) {
    if (q.price === null) continue;

    if (q.fundingRate !== undefined && q.fundingRate !== null && Math.abs(q.fundingRate) >= 0.00015) {
      const annPct = q.fundingRate * 24 * 365 * 100;
      alerts.push({
        id: `SCAN-FUND-${q.symbol}`,
        symbol: q.symbol,
        provider: q.provider,
        price: q.price,
        signalType: 'FUNDING_EXTREME',
        direction: q.fundingRate > 0 ? 'BEARISH' : 'BULLISH',
        metricLabel: `Funding ${(q.fundingRate * 100).toFixed(4)}%/hr (${annPct.toFixed(1)}% ann)`,
        score: Math.min(92, Math.round(58 + Math.abs(annPct) * 0.4)),
        rationale:
          q.fundingRate > 0
            ? 'Crowded long perpetual positioning elevating carry cost.'
            : 'Negative perpetual funding indicates crowded short positioning.',
        timestamp: q.timestamp,
      });
    }

    if (q.changePct24h !== null && Math.abs(q.changePct24h) >= 3.0) {
      alerts.push({
        id: `SCAN-MOM-${q.symbol}`,
        symbol: q.symbol,
        provider: q.provider,
        price: q.price,
        signalType: 'MOMENTUM_SURGE',
        direction: q.changePct24h > 0 ? 'BULLISH' : 'BEARISH',
        metricLabel: `24h ${q.changePct24h >= 0 ? '+' : ''}${q.changePct24h.toFixed(2)}%`,
        score: Math.min(90, Math.round(55 + Math.abs(q.changePct24h) * 4)),
        rationale: `Large directional session expansion on ${q.provider} (${q.status}).`,
        timestamp: q.timestamp,
      });
    }
  }

  // 2. Deep indicator scan on top liquid instruments across asset classes
  const deepSymbols = ['BTC/USD', 'ETH/USD', 'SOL/USD', 'EUR/USD', 'XAU/USD', 'SPY'].filter((sym) =>
    activeQuotes.some((q) => q.symbol === sym)
  );

  const seriesList = await Promise.all(
    deepSymbols.map(async (sym) => {
      const res = await fetchCandlesForSymbol(sym, '15m', 80);
      const quote = activeQuotes.find((q) => q.symbol === sym);
      return { sym, res, quote };
    })
  );

  for (const { sym, res, quote } of seriesList) {
    if (!quote || quote.price === null || res.candles.length < 30) continue;
    const ind = computeIndicatorSnapshot(res.candles);
    const { rsi14, ema20, ema50, volumeRatio, atrPct } = ind.latest;

    if (rsi14 !== null && (rsi14 >= 68 || rsi14 <= 32)) {
      alerts.push({
        id: `SCAN-RSI-${sym}`,
        symbol: sym,
        provider: res.provider,
        price: quote.price,
        signalType: rsi14 >= 68 ? 'RSI_OVERBOUGHT' : 'RSI_OVERSOLD',
        direction: rsi14 >= 68 ? 'BEARISH' : 'BULLISH',
        metricLabel: `RSI(14) = ${rsi14.toFixed(1)} (15m)`,
        score: Math.min(94, Math.round(60 + Math.abs(rsi14 - 50) * 1.1)),
        rationale: `15m RSI reached ${rsi14.toFixed(1)} in ${ind.regime.classification} regime.`,
        timestamp: res.fetchedAt,
      });
    }

    if (ema20 !== null && ema50 !== null && ind.ema20.length >= 3 && ind.ema50.length >= 3) {
      const i = ind.ema20.length - 1;
      const prev20 = ind.ema20[i - 1];
      const prev50 = ind.ema50[i - 1];
      if (prev20 !== null && prev50 !== null) {
        if (prev20 <= prev50 && ema20 > ema50) {
          alerts.push({
            id: `SCAN-EMABULL-${sym}`,
            symbol: sym,
            provider: res.provider,
            price: quote.price,
            signalType: 'EMA_BULL_CROSS',
            direction: 'BULLISH',
            metricLabel: `EMA20 > EMA50 (15m)`,
            score: 76,
            rationale: 'Fresh 15m bullish moving average crossover confirmed.',
            timestamp: res.fetchedAt,
          });
        } else if (prev20 >= prev50 && ema20 < ema50) {
          alerts.push({
            id: `SCAN-EMABEAR-${sym}`,
            symbol: sym,
            provider: res.provider,
            price: quote.price,
            signalType: 'EMA_BEAR_CROSS',
            direction: 'BEARISH',
            metricLabel: `EMA20 < EMA50 (15m)`,
            score: 76,
            rationale: 'Fresh 15m bearish moving average crossover confirmed.',
            timestamp: res.fetchedAt,
          });
        }
      }
    }

    if (volumeRatio !== null && volumeRatio >= 1.8) {
      alerts.push({
        id: `SCAN-VOL-${sym}`,
        symbol: sym,
        provider: res.provider,
        price: quote.price,
        signalType: 'VOLUME_SPIKE',
        direction: 'NEUTRAL',
        metricLabel: `Vol ${volumeRatio.toFixed(2)}x SMA20`,
        score: Math.min(88, Math.round(58 + volumeRatio * 10)),
        rationale: `Unusual 15m volume expansion (${volumeRatio.toFixed(2)}x 20-bar average).`,
        timestamp: res.fetchedAt,
      });
    }

    if (atrPct !== null && atrPct >= 1.2) {
      alerts.push({
        id: `SCAN-VOLAT-${sym}`,
        symbol: sym,
        provider: res.provider,
        price: quote.price,
        signalType: 'HIGH_VOLATILITY',
        direction: 'NEUTRAL',
        metricLabel: `ATR% ${atrPct.toFixed(2)}% (15m)`,
        score: 72,
        rationale: `Elevated short-term realized range; widen stops or reduce sizing.`,
        timestamp: res.fetchedAt,
      });
    }
  }

  return alerts.sort((a, b) => b.score - a.score).slice(0, 14);
}
