import crypto from 'node:crypto';
import type {
  AlertConditionType,
  AlertRule,
  AlertTriggerEvent,
  MarketQuote,
  PortfolioState,
} from '../types';
import {
  dbDeleteAlertRule,
  dbInsertAlertEvent,
  dbListAlertEvents,
  dbListAlertRules,
  dbSaveAlertRule,
} from './db';

/**
 * Configurable Alerts & SSRF-Safe Webhook Engine.
 * - Evaluates price, RSI, and portfolio drawdown rules with cooldown deduplication.
 * - Restricts outbound webhook URLs strictly to HTTPS on explicit allowlisted hosts
 *   (Discord, Telegram, Slack) and blocks all loopback, private, and link-local hosts.
 */

const ALLOWED_WEBHOOK_HOSTS = new Set([
  'discord.com',
  'discordapp.com',
  'api.telegram.org',
  'hooks.slack.com',
]);

export function validateWebhookUrl(rawUrl?: string): { valid: boolean; normalized?: string; error?: string } {
  if (!rawUrl || !rawUrl.trim()) return { valid: true, normalized: undefined };
  let parsed: URL;
  try {
    parsed = new URL(rawUrl.trim());
  } catch {
    return { valid: false, error: 'Webhook URL is malformed.' };
  }

  if (parsed.protocol !== 'https:') {
    return { valid: false, error: 'Webhook URL must use HTTPS.' };
  }

  const host = parsed.hostname.toLowerCase();
  if (
    host === 'localhost' ||
    host === '127.0.0.1' ||
    host === '::1' ||
    host.startsWith('10.') ||
    host.startsWith('192.168.') ||
    host.startsWith('169.254.') ||
    /^172\.(1[6-9]|2\d|3[0-1])\./.test(host)
  ) {
    return { valid: false, error: 'Private, loopback, or metadata webhook hosts are strictly prohibited.' };
  }

  if (!ALLOWED_WEBHOOK_HOSTS.has(host)) {
    return {
      valid: false,
      error: `Webhook host "${host}" is not on the notification allowlist (discord.com, api.telegram.org, hooks.slack.com).`,
    };
  }

  return { valid: true, normalized: parsed.toString() };
}

export function createAlertRule(input: {
  symbol: string;
  condition: AlertConditionType;
  threshold: number;
  severity?: 'INFO' | 'WARN' | 'CRITICAL';
  cooldownSec?: number;
  webhookUrl?: string;
}): AlertRule {
  if (!Number.isFinite(input.threshold)) {
    throw new Error('Alert threshold must be a finite number.');
  }
  const hookCheck = validateWebhookUrl(input.webhookUrl);
  if (!hookCheck.valid) {
    throw new Error(hookCheck.error ?? 'Invalid webhook URL.');
  }

  const rule: AlertRule = {
    id: `ALR-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
    symbol: input.symbol.trim().toUpperCase(),
    condition: input.condition,
    threshold: input.threshold,
    severity: input.severity ?? 'WARN',
    cooldownSec: Math.max(30, Math.min(86400, Number(input.cooldownSec ?? 300))),
    webhookUrl: hookCheck.normalized,
    enabled: true,
    lastTriggeredAt: null,
    triggerCount: 0,
    createdAt: Date.now(),
  };

  dbSaveAlertRule(rule);
  return rule;
}

export interface AlertsState {
  rules: AlertRule[];
  events: AlertTriggerEvent[];
}

/**
 * Webhook URLs are credentials (Discord/Slack/Telegram embed the secret in the
 * path). Every API response exposes only the origin plus a fixed marker.
 */
export function redactWebhookUrl(url?: string): string | undefined {
  if (!url) return undefined;
  try {
    return `${new URL(url).origin}/…redacted`;
  } catch {
    return undefined;
  }
}

export function redactAlertRule(rule: AlertRule): AlertRule {
  return { ...rule, webhookUrl: redactWebhookUrl(rule.webhookUrl) };
}

export function redactAlertsState(state: AlertsState): AlertsState {
  return { ...state, rules: state.rules.map(redactAlertRule) };
}

export function listAlertsState(): AlertsState {
  return {
    rules: dbListAlertRules(),
    events: dbListAlertEvents(30),
  };
}

export function deleteAlertRule(id: string): void {
  dbDeleteAlertRule(id);
}

export function toggleAlertRule(id: string, enabled: boolean): AlertRule | null {
  const rules = dbListAlertRules();
  const target = rules.find((r) => r.id === id);
  if (!target) return null;
  const updated = { ...target, enabled };
  dbSaveAlertRule(updated);
  return updated;
}

async function dispatchWebhookSafe(url: string, message: string): Promise<string> {
  const check = validateWebhookUrl(url);
  if (!check.valid || !check.normalized) return 'BLOCKED_INVALID_HOST';
  try {
    const host = new URL(check.normalized).hostname.toLowerCase();
    const payload =
      host === 'api.telegram.org'
        ? { text: `[QUANT//OS] ${message}` }
        : host === 'hooks.slack.com'
        ? { text: `[QUANT//OS] ${message}` }
        : { content: `[QUANT//OS] ${message}` };

    const res = await fetch(check.normalized, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(4000),
    });
    return res.ok ? `SENT_${res.status}` : `HTTP_${res.status}`;
  } catch {
    return 'DELIVERY_FAILED';
  }
}

export async function evaluateAlertRules(params: {
  quotesMap: Map<string, MarketQuote>;
  portfolio: PortfolioState;
  rsiBySymbol?: Map<string, number>;
}): Promise<AlertTriggerEvent[]> {
  const rules = dbListAlertRules();
  const now = Date.now();
  const newlyTriggered: AlertTriggerEvent[] = [];

  for (const rule of rules) {
    if (!rule.enabled) continue;
    if (rule.lastTriggeredAt && now - rule.lastTriggeredAt < rule.cooldownSec * 1000) {
      continue; // Cooldown deduplication
    }

    let observed: number | null = null;
    let triggered = false;

    if (rule.condition === 'PRICE_ABOVE' || rule.condition === 'PRICE_BELOW') {
      const q = params.quotesMap.get(rule.symbol);
      if (q && q.price !== null) {
        observed = q.price;
        triggered = rule.condition === 'PRICE_ABOVE' ? observed >= rule.threshold : observed <= rule.threshold;
      }
    } else if (rule.condition === 'RSI_ABOVE' || rule.condition === 'RSI_BELOW') {
      const rsi = params.rsiBySymbol?.get(rule.symbol) ?? null;
      if (rsi !== null) {
        observed = rsi;
        triggered = rule.condition === 'RSI_ABOVE' ? rsi >= rule.threshold : rsi <= rule.threshold;
      }
    } else if (rule.condition === 'DRAWDOWN_ABOVE') {
      observed = params.portfolio.drawdownPct;
      triggered = observed >= rule.threshold;
    }

    if (triggered && observed !== null) {
      const msg = `${rule.symbol} ${rule.condition.replace('_', ' ')} ${rule.threshold} (observed ${observed.toFixed(
        4
      )})`;
      const webhookStatus = rule.webhookUrl
        ? await dispatchWebhookSafe(rule.webhookUrl, msg)
        : undefined;

      const ev: AlertTriggerEvent = {
        id: `AEV-${crypto.randomBytes(3).toString('hex').toUpperCase()}`,
        ruleId: rule.id,
        symbol: rule.symbol,
        severity: rule.severity,
        message: msg,
        observedValue: observed,
        threshold: rule.threshold,
        webhookStatus,
        triggeredAt: now,
      };
      dbInsertAlertEvent(ev);
      dbSaveAlertRule({
        ...rule,
        lastTriggeredAt: now,
        triggerCount: rule.triggerCount + 1,
      });
      newlyTriggered.push(ev);
    }
  }

  return newlyTriggered;
}
