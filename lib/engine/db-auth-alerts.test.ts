import test from 'node:test';
import assert from 'node:assert/strict';
import type { AlertRule, MarketQuote } from '../types';
import { redactAlertRule, redactAlertsState, redactWebhookUrl, validateWebhookUrl } from './alerts';
import { issueSessionToken, verifySessionToken } from './auth';
import { evaluateBlackoutWindow, getUpcomingEconomicCalendar } from '../market/calendar';
import {
  confirmOrderIntent,
  createOrderIntent,
  depositOrWithdrawCash,
  getEngineSnapshot,
  resetPaperAccount,
} from './store';

function makeLiveBtcQuote(price: number): MarketQuote {
  const now = Date.now();
  return {
    symbol: 'BTC/USD',
    name: 'Bitcoin',
    assetClass: 'CRYPTO',
    instrumentType: 'PERPETUAL',
    exchange: 'Hyperliquid',
    provider: 'HYPERLIQUID',
    status: 'LIVE',
    price,
    bid: price - 1,
    ask: price + 1,
    prevClose: price - 10,
    change24h: 100,
    changePct24h: 1.2,
    high24h: price + 500,
    low24h: price - 500,
    volume24h: 100_000_000,
    fundingRate: 0.0001,
    openInterest: 500_000,
    sessionState: 'OPEN_24_7',
    timestamp: now,
    receivedAt: now,
    latencyMs: 35,
    dataQualityScore: 99,
    tradableInPaper: true,
  };
}

test('SSRF-safe webhook validator blocks private/loopback/metadata/unlisted hosts and allows Discord/Telegram/Slack HTTPS', () => {
  assert.equal(validateWebhookUrl('http://discord.com/api/webhooks/1/2').valid, false);
  assert.equal(validateWebhookUrl('https://localhost/hook').valid, false);
  assert.equal(validateWebhookUrl('https://127.0.0.1/hook').valid, false);
  assert.equal(validateWebhookUrl('https://169.254.169.254/latest/meta-data').valid, false);
  assert.equal(validateWebhookUrl('https://10.0.0.5/internal').valid, false);
  assert.equal(validateWebhookUrl('https://evil.example.com/exfil').valid, false);

  assert.equal(validateWebhookUrl('https://discord.com/api/webhooks/12345/abcdef').valid, true);
  assert.equal(validateWebhookUrl('https://hooks.slack.com/services/T0/B0/XYZ').valid, true);
  assert.equal(validateWebhookUrl('https://api.telegram.org/bot123/sendMessage').valid, true);
});

test('alert webhook redaction keeps only the origin in every response shape', () => {
  const secretUrl = 'https://discord.com/api/webhooks/12345/abcdef?token=secret';
  assert.equal(redactWebhookUrl(secretUrl), 'https://discord.com/…redacted');
  assert.equal(redactWebhookUrl(undefined), undefined);
  assert.equal(redactWebhookUrl('not a url'), undefined);

  const rule: AlertRule = {
    id: 'ALR-TEST',
    symbol: 'BTC/USD',
    condition: 'PRICE_ABOVE',
    threshold: 100_000,
    severity: 'WARN',
    cooldownSec: 300,
    webhookUrl: secretUrl,
    enabled: true,
    lastTriggeredAt: null,
    triggerCount: 0,
    createdAt: 0,
  };

  assert.equal(redactAlertRule(rule).webhookUrl, 'https://discord.com/…redacted');
  const state = redactAlertsState({ rules: [rule], events: [] });
  assert.equal(state.rules[0].webhookUrl, 'https://discord.com/…redacted');
  assert.equal(state.rules[0].symbol, 'BTC/USD');
});

test('HMAC Bearer session tokens sign, verify, and reject tampering', () => {
  const tok = issueSessionToken('ADMIN', 'Test Admin');
  const verified = verifySessionToken(tok);
  assert.ok(verified);
  assert.equal(verified.role, 'ADMIN');
  assert.equal(verifySessionToken(`${tok}tampered`), null);
});

test('Economic calendar generates official macro schedule and evaluates blackout windows', () => {
  const events = getUpcomingEconomicCalendar();
  assert.ok(events.length >= 6);
  const firstHigh = events.find((e) => e.impact === 'HIGH');
  assert.ok(firstHigh);

  const during = evaluateBlackoutWindow(true, 30, firstHigh.scheduledAt - 5 * 60_000);
  assert.equal(during.active, true);
  assert.equal(during.activeEvent?.id, firstHigh.id);

  const disabled = evaluateBlackoutWindow(false, 30, firstHigh.scheduledAt);
  assert.equal(disabled.active, false);
});

test('SQLite Decimal OMS handles Deposit/Withdrawal separation, TWAP slices, and Bracket SL auto-exit', () => {
  resetPaperAccount();

  // 1. Separate paper deposit does not create fake realized PnL
  const dep = depositOrWithdrawCash('DEPOSIT', 5000, 'Test paper deposit');
  assert.equal(dep.portfolio.cashBalanceUsd, 105_000);
  assert.equal(dep.portfolio.netDepositsUsd, 5000);
  assert.equal(dep.portfolio.realizedPnlUsd, 0);

  // 2. Bracket order attaches SL/TP and auto-triggers when price drops below SL
  const qEntry = makeLiveBtcQuote(100_000);
  const quotesEntry = new Map([[qEntry.symbol, qEntry]]);
  const intent = createOrderIntent({
    symbol: 'BTC/USD',
    side: 'BUY',
    orderType: 'BRACKET',
    timeInForce: 'GTC',
    qty: 0.05,
    stopLossPrice: 97_000,
    takeProfitPrice: 106_000,
    quote: qEntry,
    spreadBps: 2,
    quotesMap: quotesEntry,
  });
  assert.equal(intent.riskEvaluation.approved, true);
  const filled = confirmOrderIntent(intent.id, qEntry, 2, quotesEntry);
  assert.equal(filled.order.status, 'FILLED');
  assert.equal(filled.portfolio.positions.length, 1);
  assert.equal(filled.portfolio.positions[0].stopLossPrice, 97_000);

  // Simulate market drop below SL -> reconcileWorkingOrders closes position automatically
  const qDrop = makeLiveBtcQuote(96_500);
  const snapAfterDrop = getEngineSnapshot(new Map([[qDrop.symbol, qDrop]]));
  assert.equal(snapAfterDrop.portfolio.positions.length, 0);
  assert.ok(snapAfterDrop.portfolio.realizedPnlUsd < 0);

  // 3. TWAP sliced order executes cleanly
  const twapIntent = createOrderIntent({
    symbol: 'BTC/USD',
    side: 'BUY',
    orderType: 'TWAP',
    timeInForce: 'GTC',
    qty: 0.04,
    twapSlices: 4,
    quote: qDrop,
    spreadBps: 2,
    quotesMap: new Map([[qDrop.symbol, qDrop]]),
  });
  const twapRes = confirmOrderIntent(twapIntent.id, qDrop, 2, new Map([[qDrop.symbol, qDrop]]));
  assert.equal(twapRes.order.status, 'FILLED');
  assert.equal(twapRes.order.twapSlicesDone, 4);

  // Leave paper account clean after test
  resetPaperAccount();
});
