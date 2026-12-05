import crypto from 'node:crypto';
import { NextRequest, NextResponse } from 'next/server';
import {
  fetchAllMarketQuotes,
  fetchCandlesForSymbol,
  fetchOrderBookForSymbol,
} from '@/lib/market/providers';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import { evaluateStrategyAtBar } from '@/lib/quant/strategies';
import {
  evaluateYamlStrategyAtBar,
  parseAndValidateYamlStrategy,
} from '@/lib/quant/yaml-strategy';
import { authorizeRequest } from '@/lib/engine/auth';
import { candleClosureTime, filterClosedCandles } from '@/lib/engine/market-time';
import {
  applyBatchBotGovernance,
  cancelAllOpenOrders,
  claimBotBarEvaluation,
  confirmOrderIntent,
  createOrderIntent,
  createTradingBot,
  deleteCustomStrategyRecord,
  deleteTradingBot,
  deployRecommendedBotFleet,
  depositOrWithdrawCash,
  getEngineSnapshot,
  recordBotEvaluation,
  resetPaperAccount,
  saveCustomStrategyRecord,
  setBotStatus,
  updateBotAllocations,
  updateRiskPolicy,
} from '@/lib/engine/store';
import type {
  CustomStrategyRecord,
  MarketQuote,
  OrderSide,
  OrderType,
  RiskPolicy,
  StrategyId,
  TimeInForce,
  Timeframe,
} from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_ORDER_TYPES = new Set<OrderType>([
  'MARKET',
  'LIMIT',
  'STOP_LOSS',
  'STOP_LIMIT',
  'BRACKET',
  'TWAP',
]);

const VALID_TIF = new Set<TimeInForce>(['GTC', 'IOC', 'FOK', 'POST_ONLY']);

async function getQuotesMap(): Promise<Map<string, MarketQuote>> {
  const quotes = await fetchAllMarketQuotes();
  return new Map(quotes.map((q) => [q.symbol, q]));
}

export async function GET(req: NextRequest) {
  const auth = authorizeRequest(req, 'VIEWER');
  if (!auth.allowed) {
    return NextResponse.json({ error: auth.error }, { status: 403 });
  }
  try {
    const quotesMap = await getQuotesMap();
    const snapshot = getEngineSnapshot(quotesMap);
    return NextResponse.json(snapshot);
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to load trading engine state' },
      { status: 500 }
    );
  }
}

export async function POST(req: NextRequest) {
  try {
    const body = (await req.json()) as Record<string, unknown>;
    const action = String(body.action ?? '');

    // Enforce RBAC role requirements when RBAC enforcement is active
    const adminActions = new Set([
      'toggle_kill_switch',
      'update_risk_policy',
      'reset_paper_account',
      'deposit_withdraw',
    ]);
    const requiredRole = adminActions.has(action) ? 'ADMIN' : 'TRADER';
    const auth = authorizeRequest(req, requiredRole);
    if (!auth.allowed) {
      return NextResponse.json({ error: auth.error }, { status: 403 });
    }

    const quotesMap = await getQuotesMap();

    switch (action) {
      case 'preview_order': {
        const symbol = String(body.symbol ?? '').trim().toUpperCase();
        const side: OrderSide = String(body.side ?? 'BUY').toUpperCase() === 'SELL' ? 'SELL' : 'BUY';
        const rawOrderType = String(body.orderType ?? 'MARKET').toUpperCase() as OrderType;
        const orderType: OrderType = VALID_ORDER_TYPES.has(rawOrderType) ? rawOrderType : 'MARKET';
        const rawTif = String(body.timeInForce ?? 'GTC').toUpperCase() as TimeInForce;
        const timeInForce: TimeInForce = VALID_TIF.has(rawTif) ? rawTif : 'GTC';

        const qty = Number(body.qty);
        const limitPrice = body.limitPrice ? Number(body.limitPrice) : undefined;
        const stopPrice = body.stopPrice ? Number(body.stopPrice) : undefined;
        const stopLossPrice = body.stopLossPrice ? Number(body.stopLossPrice) : undefined;
        const takeProfitPrice = body.takeProfitPrice ? Number(body.takeProfitPrice) : undefined;
        const twapSlices = body.twapSlices ? Number(body.twapSlices) : undefined;
        const reduceOnly = Boolean(body.reduceOnly);

        const quote = quotesMap.get(symbol);
        if (!quote) {
          return NextResponse.json({ error: `No quote available for ${symbol}` }, { status: 400 });
        }
        const ob = await fetchOrderBookForSymbol(symbol);
        const intent = createOrderIntent({
          symbol,
          side,
          orderType,
          timeInForce,
          qty,
          limitPrice,
          stopPrice,
          stopLossPrice,
          takeProfitPrice,
          twapSlices,
          reduceOnly,
          quote,
          spreadBps: ob.spreadBps,
          quotesMap,
        });
        return NextResponse.json({ intent, state: getEngineSnapshot(quotesMap) });
      }

      case 'confirm_order': {
        const intentId = String(body.intentId ?? '').trim().toUpperCase();
        if (!intentId) {
          return NextResponse.json({ error: 'intentId is required' }, { status: 400 });
        }
        const snap = getEngineSnapshot(quotesMap);
        const intent = snap.intents.find((i) => i.id === intentId);
        if (!intent) {
          return NextResponse.json({ error: `Order intent ${intentId} not found` }, { status: 404 });
        }
        const quote = quotesMap.get(intent.symbol);
        if (!quote) {
          return NextResponse.json({ error: `No live quote for ${intent.symbol}` }, { status: 400 });
        }
        const ob = await fetchOrderBookForSymbol(intent.symbol);
        const { order, portfolio } = confirmOrderIntent(intentId, quote, ob.spreadBps, quotesMap);
        return NextResponse.json({ order, portfolio, state: getEngineSnapshot(quotesMap) });
      }

      case 'cancel_all_orders': {
        const canceled = cancelAllOpenOrders();
        return NextResponse.json({ canceled, state: getEngineSnapshot(quotesMap) });
      }

      case 'deposit_withdraw': {
        const transferType =
          String(body.type ?? 'DEPOSIT').toUpperCase() === 'WITHDRAWAL' ? 'WITHDRAWAL' : 'DEPOSIT';
        const amountUsd = Number(body.amountUsd);
        const note = body.note ? String(body.note) : undefined;
        const { entry, portfolio } = depositOrWithdrawCash(transferType, amountUsd, note, quotesMap);
        return NextResponse.json({ entry, portfolio, state: getEngineSnapshot(quotesMap) });
      }

      case 'save_custom_strategy': {
        const yamlSource = String(body.yamlSource ?? '');
        const parsed = parseAndValidateYamlStrategy(yamlSource);
        if (!parsed.valid || !parsed.strategy) {
          return NextResponse.json({ error: parsed.errors.join(' | ') }, { status: 400 });
        }
        const rec: CustomStrategyRecord = {
          id: `YAML-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
          name: parsed.strategy.name,
          description: parsed.strategy.description,
          yamlSource,
          entryConditions: parsed.strategy.entryConditions,
          exitConditions: parsed.strategy.exitConditions,
          riskPerTradePct: parsed.strategy.riskPerTradePct,
          stopLossAtrMult: parsed.strategy.stopLossAtrMult,
          takeProfitRR: parsed.strategy.takeProfitRR ?? null,
          trailingStopAtrMult: parsed.strategy.trailingStopAtrMult ?? null,
          cooldownBars: parsed.strategy.cooldownBars ?? 0,
          createdBy: body.createdBy === 'AI_DRAFT' ? 'AI_DRAFT' : 'USER',
          createdAt: Date.now(),
        };
        saveCustomStrategyRecord(rec);
        return NextResponse.json({ strategy: rec, state: getEngineSnapshot(quotesMap) });
      }

      case 'delete_custom_strategy': {
        const id = String(body.id ?? '').trim();
        if (!id) return NextResponse.json({ error: 'Strategy id is required.' }, { status: 400 });
        deleteCustomStrategyRecord(id);
        return NextResponse.json({ state: getEngineSnapshot(quotesMap) });
      }

      case 'toggle_kill_switch': {
        const active = Boolean(body.active);
        const riskPolicy = updateRiskPolicy({ killSwitchActive: active }, 'USER');
        return NextResponse.json({ riskPolicy, state: getEngineSnapshot(quotesMap) });
      }

      case 'update_risk_policy': {
        const patch = (body.patch ?? {}) as Partial<RiskPolicy>;
        const sanitized: Partial<RiskPolicy> = {};
        if (typeof patch.maxOrderNotionalUsd === 'number')
          sanitized.maxOrderNotionalUsd = Math.max(100, Math.min(100_000, patch.maxOrderNotionalUsd));
        if (typeof patch.maxPositionConcentrationPct === 'number')
          sanitized.maxPositionConcentrationPct = Math.max(5, Math.min(100, patch.maxPositionConcentrationPct));
        if (typeof patch.maxDailyLossPct === 'number')
          sanitized.maxDailyLossPct = Math.max(1, Math.min(25, patch.maxDailyLossPct));
        if (typeof patch.maxAccountDrawdownPct === 'number')
          sanitized.maxAccountDrawdownPct = Math.max(2, Math.min(50, patch.maxAccountDrawdownPct));
        if (typeof patch.maxOpenPositions === 'number')
          sanitized.maxOpenPositions = Math.max(1, Math.min(20, patch.maxOpenPositions));
        if (typeof patch.freezeNewPositions === 'boolean')
          sanitized.freezeNewPositions = patch.freezeNewPositions;
        if (typeof patch.reduceOnlyMode === 'boolean')
          sanitized.reduceOnlyMode = patch.reduceOnlyMode;
        if (typeof patch.killSwitchActive === 'boolean')
          sanitized.killSwitchActive = patch.killSwitchActive;
        if (typeof patch.blackoutWindowEnabled === 'boolean')
          sanitized.blackoutWindowEnabled = patch.blackoutWindowEnabled;
        if (typeof patch.blackoutMinutesBeforeAfter === 'number')
          sanitized.blackoutMinutesBeforeAfter = Math.max(5, Math.min(120, patch.blackoutMinutesBeforeAfter));

        const riskPolicy = updateRiskPolicy(sanitized, 'USER');
        return NextResponse.json({ riskPolicy, state: getEngineSnapshot(quotesMap) });
      }

      case 'create_bot': {
        let validatedYaml: string | undefined;
        let validatedStratName: string | undefined;
        let resolvedRiskPct = Number(body.riskPerTradePct ?? 0.5);
        let resolvedStopAtr = Number(body.stopLossAtrMult ?? 2.0);

        if (typeof body.customYaml === 'string' && body.customYaml.trim().length > 0) {
          const parsedYaml = parseAndValidateYamlStrategy(body.customYaml);
          if (!parsedYaml.valid || !parsedYaml.strategy) {
            return NextResponse.json(
              { error: `Invalid custom YAML strategy: ${parsedYaml.errors.join(' | ')}` },
              { status: 400 }
            );
          }
          validatedYaml = body.customYaml;
          validatedStratName =
            typeof body.customStrategyName === 'string' && body.customStrategyName.trim().length > 0
              ? body.customStrategyName.trim().slice(0, 40)
              : parsedYaml.strategy.name;
          if (!body.riskPerTradePct) resolvedRiskPct = parsedYaml.strategy.riskPerTradePct;
          if (!body.stopLossAtrMult) resolvedStopAtr = parsedYaml.strategy.stopLossAtrMult;
        }

        const bot = createTradingBot({
          name: String(body.name ?? ''),
          strategyId: String(body.strategyId ?? 'ema_crossover') as StrategyId,
          symbol: String(body.symbol ?? 'BTC/USD').toUpperCase(),
          timeframe: String(body.timeframe ?? '15m') as Timeframe,
          allocatedCapitalUsd: Number(body.allocatedCapitalUsd ?? 10_000),
          riskPerTradePct: resolvedRiskPct,
          stopLossAtrMult: resolvedStopAtr,
          customYaml: validatedYaml,
          customStrategyName: validatedStratName,
          autoStart: Boolean(body.autoStart),
        });
        return NextResponse.json({ bot, state: getEngineSnapshot(quotesMap) });
      }

      case 'bot_action': {
        const botId = String(body.botId ?? '').trim();
        const op = String(body.op ?? '').toLowerCase() as 'start' | 'pause' | 'stop';
        if (!['start', 'pause', 'stop'].includes(op)) {
          return NextResponse.json({ error: 'Invalid bot action' }, { status: 400 });
        }
        const bot = setBotStatus(botId, op);
        return NextResponse.json({ bot, state: getEngineSnapshot(quotesMap) });
      }

      case 'delete_bot': {
        const botId = String(body.botId ?? '').trim();
        if (!botId) return NextResponse.json({ error: 'botId is required' }, { status: 400 });
        deleteTradingBot(botId);
        return NextResponse.json({ state: getEngineSnapshot(quotesMap) });
      }

      case 'deploy_bot_fleet': {
        const autoStart = Boolean(body.autoStart);
        const deployed = deployRecommendedBotFleet(autoStart);
        return NextResponse.json({ deployed, state: getEngineSnapshot(quotesMap) });
      }

      case 'execute_predicted_trade': {
        const symbol = String(body.symbol ?? 'BTC/USD').trim().toUpperCase();
        const side: OrderSide = String(body.side ?? 'BUY').toUpperCase() === 'SELL' ? 'SELL' : 'BUY';
        const stopLossPrice = body.stopLossPrice ? Number(body.stopLossPrice) : undefined;
        const takeProfitPrice = body.takeProfitPrice ? Number(body.takeProfitPrice) : undefined;
        const allocatedUsd = Math.max(500, Math.min(20_000, Number(body.allocatedUsd ?? 5_000)));
        const riskPct = Math.max(0.25, Math.min(2.0, Number(body.riskPct ?? 0.75)));

        const quote = quotesMap.get(symbol);
        if (!quote || quote.price === null || quote.price <= 0) {
          return NextResponse.json({ error: `No live quote available for ${symbol}` }, { status: 400 });
        }
        const snap = getEngineSnapshot(quotesMap);
        const ob = await fetchOrderBookForSymbol(symbol);

        if (side === 'SELL') {
          const openPos = snap.portfolio.positions.find((p) => p.symbol === symbol && p.qty > 0);
          if (!openPos) {
            return NextResponse.json(
              {
                error: `Paper spot/unlevered engine has no open ${symbol} long position to sell. Switch to a bullish setup or open a long first.`,
              },
              { status: 400 }
            );
          }
          const intent = createOrderIntent({
            symbol,
            side: 'SELL',
            orderType: 'MARKET',
            qty: openPos.qty,
            reduceOnly: true,
            quote,
            spreadBps: ob.spreadBps,
            quotesMap,
          });
          if (!intent.riskEvaluation.approved) {
            return NextResponse.json(
              { error: intent.riskEvaluation.blockedReasons.join('; '), intent, state: getEngineSnapshot(quotesMap) },
              { status: 400 }
            );
          }
          const { order, portfolio } = confirmOrderIntent(intent.id, quote, ob.spreadBps, quotesMap);
          return NextResponse.json({ order, portfolio, state: getEngineSnapshot(quotesMap) });
        }

        // BUY with ATR-normalized risk sizing and automatic BRACKET Stop-Loss / Take-Profit protection
        const px = quote.price;
        const hasValidBracket =
          stopLossPrice !== undefined &&
          takeProfitPrice !== undefined &&
          stopLossPrice > 0 &&
          stopLossPrice < px &&
          takeProfitPrice > px;

        const stopDist = hasValidBracket ? px - stopLossPrice! : px * 0.018;
        const riskBudgetUsd = snap.portfolio.equityUsd * (riskPct / 100);
        const riskQty = stopDist > 0 ? riskBudgetUsd / stopDist : allocatedUsd / px;
        const maxCapQty = Math.min(allocatedUsd, snap.riskPolicy.maxOrderNotionalUsd * 0.85) / px;
        const qty = Number(Math.max(0.0001, Math.min(riskQty, maxCapQty)).toFixed(px < 10 ? 2 : 4));

        const intent = createOrderIntent({
          symbol,
          side: 'BUY',
          orderType: hasValidBracket ? 'BRACKET' : 'MARKET',
          qty,
          stopLossPrice: hasValidBracket ? Number(stopLossPrice!.toFixed(px < 10 ? 5 : 2)) : undefined,
          takeProfitPrice: hasValidBracket ? Number(takeProfitPrice!.toFixed(px < 10 ? 5 : 2)) : undefined,
          quote,
          spreadBps: ob.spreadBps,
          quotesMap,
        });
        if (!intent.riskEvaluation.approved) {
          return NextResponse.json(
            { error: intent.riskEvaluation.blockedReasons.join('; '), intent, state: getEngineSnapshot(quotesMap) },
            { status: 400 }
          );
        }
        const { order, portfolio } = confirmOrderIntent(intent.id, quote, ob.spreadBps, quotesMap);
        return NextResponse.json({ order, portfolio, state: getEngineSnapshot(quotesMap) });
      }

      case 'tick_bots': {
        const snap = getEngineSnapshot(quotesMap);
        const activeBots = snap.bots.filter((b) => b.status === 'PAPER_TRADING');
        const evaluations: { botId: string; symbol: string; signal: string; outcome: string }[] = [];
        const nowMs = Date.now();

        for (const bot of activeBots) {
          const quote = quotesMap.get(bot.symbol);
          if (!quote || quote.price === null) {
            recordBotEvaluation(bot.id, 'HOLD', 0, `Skipped: feed ${quote?.status ?? 'UNAVAILABLE'}`);
            continue;
          }
          const series = await fetchCandlesForSymbol(bot.symbol, bot.timeframe, 120);
          // Strategies must only see bars whose period had already ended when
          // this series was fetched. The last fetched candle is normally still
          // forming and is dropped here; a cached series uses its fetch time.
          const closedCandles = filterClosedCandles(
            series.candles,
            bot.timeframe,
            candleClosureTime(nowMs, series.fetchedAt)
          );
          if (closedCandles.length < 35) {
            recordBotEvaluation(bot.id, 'HOLD', quote.price, 'Warmup: insufficient closed candles');
            continue;
          }
          const lastClosedBarTime = closedCandles[closedCandles.length - 1].time;
          // Reserve the bar before any further async work, so two concurrent
          // tick_bots requests cannot both act on it.
          if (!claimBotBarEvaluation(bot.id, lastClosedBarTime)) {
            continue;
          }
          const ind = computeIndicatorSnapshot(closedCandles);
          const customParsed = bot.customYaml
            ? parseAndValidateYamlStrategy(bot.customYaml)
            : null;
          const activeCustom =
            customParsed && customParsed.valid && customParsed.strategy
              ? customParsed.strategy
              : null;

          const signal = activeCustom
            ? evaluateYamlStrategyAtBar(
                activeCustom,
                closedCandles,
                ind,
                closedCandles.length - 1
              )
            : evaluateStrategyAtBar(
                bot.strategyId,
                closedCandles,
                ind,
                closedCandles.length - 1
              );
          const latestSnap = getEngineSnapshot(quotesMap);
          const pos = latestSnap.portfolio.positions.find((p) => p.symbol === bot.symbol);
          const atrVal = ind.latest.atr14 ?? quote.price * 0.012;
          const regimeLabel = ind.regime.classification.replace(/_/g, ' ');
          const conf = Math.round(Math.min(92, Math.max(40, ind.regime.confidence * 100)));
          let outcome = `${series.provider} ${bot.timeframe} closed bar @ ${quote.price} -> ${signal}`;

          if (signal === 'BUY' && !pos && !latestSnap.riskPolicy.killSwitchActive) {
            const effectiveStopMult = activeCustom?.stopLossAtrMult ?? bot.stopLossAtrMult;
            const effectiveTpRR = activeCustom?.takeProfitRR ?? 2.0;
            const stopDist = Math.max(atrVal * effectiveStopMult, quote.price * 0.004);
            const slPrice = Number(Math.max(0.0001, quote.price - stopDist).toFixed(quote.price < 10 ? 5 : 2));
            const tpPrice = Number((quote.price + stopDist * effectiveTpRR).toFixed(quote.price < 10 ? 5 : 2));
            const riskBudget = bot.allocatedCapitalUsd * (bot.riskPerTradePct / 100);
            const riskQty = riskBudget / stopDist;
            const maxCapNotional = Math.min(bot.allocatedCapitalUsd * 0.35, 8000);
            const qty = Number(Math.min(riskQty, maxCapNotional / quote.price).toFixed(quote.price < 10 ? 2 : 4));

            if (qty > 0) {
              const ob = await fetchOrderBookForSymbol(bot.symbol);
              const intent = createOrderIntent({
                symbol: bot.symbol,
                side: 'BUY',
                orderType: 'BRACKET',
                qty,
                stopLossPrice: slPrice,
                takeProfitPrice: tpPrice,
                quote,
                spreadBps: ob.spreadBps,
                botId: bot.id,
                quotesMap,
              });
              if (intent.riskEvaluation.approved) {
                const { order } = confirmOrderIntent(intent.id, quote, ob.spreadBps, quotesMap);
                outcome = `BUY BRACKET executed (${order.id}) SL ${slPrice} / TP ${tpPrice}`;
              } else {
                outcome = `BUY blocked by Risk Engine: ${intent.riskEvaluation.blockedReasons[0]}`;
              }
            }
          } else if (signal === 'SELL' && pos && pos.qty > 0) {
            const ob = await fetchOrderBookForSymbol(bot.symbol);
            const intent = createOrderIntent({
              symbol: bot.symbol,
              side: 'SELL',
              orderType: 'MARKET',
              qty: pos.qty,
              reduceOnly: true,
              quote,
              spreadBps: ob.spreadBps,
              botId: bot.id,
              quotesMap,
            });
            if (intent.riskEvaluation.approved) {
              const { order } = confirmOrderIntent(intent.id, quote, ob.spreadBps, quotesMap);
              outcome = `SELL exit executed (${order.id}) via Risk Engine`;
            }
          }

          recordBotEvaluation(bot.id, signal, quote.price, outcome, {
            confidence: conf,
            prediction: `${regimeLabel} · ${signal}`,
            barTime: lastClosedBarTime,
          });
          evaluations.push({ botId: bot.id, symbol: bot.symbol, signal, outcome });
        }

        return NextResponse.json({ evaluations, state: getEngineSnapshot(quotesMap) });
      }

      case 'apply_bot_allocations': {
        const rawUpdates = Array.isArray(body.updates) ? body.updates : [];
        const sanitized = rawUpdates
          .slice(0, 40)
          .map((item) => {
            const rec = (item ?? {}) as Record<string, unknown>;
            return {
              botId: String(rec.botId ?? '').trim(),
              allocatedCapitalUsd:
                typeof rec.allocatedCapitalUsd === 'number' && Number.isFinite(rec.allocatedCapitalUsd)
                  ? rec.allocatedCapitalUsd
                  : undefined,
              riskPerTradePct:
                typeof rec.riskPerTradePct === 'number' && Number.isFinite(rec.riskPerTradePct)
                  ? rec.riskPerTradePct
                  : undefined,
            };
          })
          .filter((u) => u.botId.length > 0);

        if (sanitized.length === 0) {
          return NextResponse.json({ error: 'No valid bot allocation updates provided.' }, { status: 400 });
        }
        const updated = updateBotAllocations(
          sanitized,
          'RISK_PARITY_REBALANCE',
          'Applied correlation-adjusted inverse-volatility risk-parity weights'
        );
        return NextResponse.json({ updatedCount: updated.length, state: getEngineSnapshot(quotesMap) });
      }

      case 'apply_regime_routing': {
        const rawOps = Array.isArray(body.ops) ? body.ops : [];
        const ops = rawOps
          .slice(0, 40)
          .map((item) => {
            const rec = (item ?? {}) as Record<string, unknown>;
            const rawOp = String(rec.op ?? '').toLowerCase();
            return {
              botId: String(rec.botId ?? '').trim(),
              op: (rawOp === 'start' || rawOp === 'pause' ? rawOp : 'pause') as 'start' | 'pause',
            };
          })
          .filter((o) => o.botId.length > 0);

        if (ops.length === 0) {
          return NextResponse.json({ error: 'No regime routing actions required.' }, { status: 400 });
        }
        const result = applyBatchBotGovernance(
          ops,
          'REGIME_AUTO_ROUTE',
          'Synced active bot fleet with detected live market regimes'
        );
        return NextResponse.json({ ...result, state: getEngineSnapshot(quotesMap) });
      }

      case 'enforce_drift_guard': {
        const rawOps = Array.isArray(body.ops) ? body.ops : [];
        const ops = rawOps
          .slice(0, 40)
          .map((item) => {
            const rec = (item ?? {}) as Record<string, unknown>;
            const rawOp = String(rec.op ?? '').toLowerCase();
            return {
              botId: String(rec.botId ?? '').trim(),
              op: (rawOp === 'scale_50' ? 'scale_50' : 'pause') as 'pause' | 'scale_50',
            };
          })
          .filter((o) => o.botId.length > 0);

        if (ops.length === 0) {
          return NextResponse.json({ error: 'No drifting bots flagged for guard enforcement.' }, { status: 400 });
        }
        const result = applyBatchBotGovernance(
          ops,
          'DRIFT_GUARD_ENFORCED',
          'Auto-degradation guard applied to drifting bots'
        );
        return NextResponse.json({ ...result, state: getEngineSnapshot(quotesMap) });
      }

      case 'reset_paper_account': {
        resetPaperAccount();
        return NextResponse.json({ state: getEngineSnapshot(quotesMap) });
      }

      default:
        return NextResponse.json({ error: `Unsupported action: ${action}` }, { status: 400 });
    }
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Engine operation failed' },
      { status: 400 }
    );
  }
}
