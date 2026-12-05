import { NextRequest, NextResponse } from 'next/server';
import {
  createAlertRule,
  deleteAlertRule,
  evaluateAlertRules,
  listAlertsState,
  toggleAlertRule,
} from '@/lib/engine/alerts';
import { authorizeRequest } from '@/lib/engine/auth';
import { getEngineSnapshot } from '@/lib/engine/store';
import { fetchAllMarketQuotes, fetchCandlesForSymbol } from '@/lib/market/providers';
import { computeIndicatorSnapshot } from '@/lib/quant/indicators';
import type { AlertConditionType } from '@/lib/types';

export const dynamic = 'force-dynamic';

const VALID_CONDITIONS = new Set<AlertConditionType>([
  'PRICE_ABOVE',
  'PRICE_BELOW',
  'RSI_ABOVE',
  'RSI_BELOW',
  'DRAWDOWN_ABOVE',
]);

/**
 * Webhook URLs are credentials (Discord/Slack/Telegram embed the secret in the
 * path). GET responses expose only the origin plus a fixed marker.
 */
function redactWebhookUrl(url?: string): string | undefined {
  if (!url) return undefined;
  try {
    return `${new URL(url).origin}/…redacted`;
  } catch {
    return undefined;
  }
}

export async function GET() {
  try {
    const state = listAlertsState();
    return NextResponse.json({
      ...state,
      rules: state.rules.map((rule) => ({
        ...rule,
        webhookUrl: redactWebhookUrl(rule.webhookUrl),
      })),
    });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Failed to load alerts' },
      { status: 500 }
    );
  }
}

export async function POST(req: NextRequest) {
  try {
    const body = (await req.json()) as Record<string, unknown>;
    const action = String(body.action ?? '').trim();

    if (action === 'create') {
      const auth = authorizeRequest(req, 'TRADER');
      if (!auth.allowed) return NextResponse.json({ error: auth.error }, { status: 403 });

      const condition = String(body.condition ?? 'PRICE_ABOVE').toUpperCase() as AlertConditionType;
      if (!VALID_CONDITIONS.has(condition)) {
        return NextResponse.json({ error: `Invalid alert condition: ${condition}` }, { status: 400 });
      }
      const severityRaw = String(body.severity ?? 'WARN').toUpperCase();
      const severity: 'INFO' | 'WARN' | 'CRITICAL' =
        severityRaw === 'CRITICAL' ? 'CRITICAL' : severityRaw === 'INFO' ? 'INFO' : 'WARN';

      const rule = createAlertRule({
        symbol: String(body.symbol ?? 'BTC/USD'),
        condition,
        threshold: Number(body.threshold),
        severity,
        cooldownSec: body.cooldownSec ? Number(body.cooldownSec) : 300,
        webhookUrl: body.webhookUrl ? String(body.webhookUrl) : undefined,
      });
      return NextResponse.json({ rule, ...listAlertsState() });
    }

    if (action === 'delete') {
      const auth = authorizeRequest(req, 'TRADER');
      if (!auth.allowed) return NextResponse.json({ error: auth.error }, { status: 403 });
      const id = String(body.id ?? '').trim();
      if (!id) return NextResponse.json({ error: 'Alert rule id is required.' }, { status: 400 });
      deleteAlertRule(id);
      return NextResponse.json(listAlertsState());
    }

    if (action === 'toggle') {
      const auth = authorizeRequest(req, 'TRADER');
      if (!auth.allowed) return NextResponse.json({ error: auth.error }, { status: 403 });
      const id = String(body.id ?? '').trim();
      const enabled = Boolean(body.enabled);
      toggleAlertRule(id, enabled);
      return NextResponse.json(listAlertsState());
    }

    if (action === 'evaluate') {
      const quotes = await fetchAllMarketQuotes();
      const quotesMap = new Map(quotes.map((q) => [q.symbol, q]));
      const engine = getEngineSnapshot(quotesMap);
      const current = listAlertsState();

      // Fetch RSI only for symbols referenced by enabled RSI alert rules
      const rsiSymbols = Array.from(
        new Set(
          current.rules
            .filter((r) => r.enabled && (r.condition === 'RSI_ABOVE' || r.condition === 'RSI_BELOW'))
            .map((r) => r.symbol)
        )
      ).slice(0, 6);

      const rsiBySymbol = new Map<string, number>();
      await Promise.all(
        rsiSymbols.map(async (sym) => {
          try {
            const c = await fetchCandlesForSymbol(sym, '15m', 60);
            const snap = computeIndicatorSnapshot(c.candles);
            if (snap.latest.rsi14 !== null) rsiBySymbol.set(sym, snap.latest.rsi14);
          } catch {
            // Skip unavailable RSI feed
          }
        })
      );

      const triggered = await evaluateAlertRules({
        quotesMap,
        portfolio: engine.portfolio,
        rsiBySymbol,
      });
      return NextResponse.json({ triggered, ...listAlertsState() });
    }

    return NextResponse.json({ error: `Unsupported alert action: ${action}` }, { status: 400 });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Alert operation failed' },
      { status: 400 }
    );
  }
}
