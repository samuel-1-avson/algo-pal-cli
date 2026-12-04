import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import type {
  AlertRule,
  AlertTriggerEvent,
  AuditRecord,
  CashLedgerEntry,
  CustomStrategyRecord,
  PaperOrder,
  PortfolioSnapshotPoint,
} from '../types';

/**
 * Relational SQLite persistence layer built on Node 22's `node:sqlite` (DatabaseSync).
 * - Confines DB path strictly inside `.quant-os-data/` with trailing path.sep validation.
 * - Uses 100% parameterized prepared statements (zero string interpolation in SQL).
 * - Maintains relational tables for cash_ledger, orders, portfolio_snapshots, custom_strategies,
 *   alert_rules, alert_events, audit_log, operator_auth, and engine_kv.
 */

const DATA_DIR = path.resolve(process.cwd(), '.quant-os-data');
const DB_FILE = path.resolve(DATA_DIR, 'quant-os.sqlite');

const globalDb = globalThis as unknown as { __quantOsSqlite?: DatabaseSync };

export function getQuantDb(): DatabaseSync {
  if (globalDb.__quantOsSqlite) return globalDb.__quantOsSqlite;

  if (!DB_FILE.startsWith(DATA_DIR + path.sep)) {
    throw new Error('SQLite path confinement violation.');
  }
  if (!fs.existsSync(DATA_DIR)) {
    fs.mkdirSync(DATA_DIR, { recursive: true });
  }

  const db = new DatabaseSync(DB_FILE);
  db.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;

    CREATE TABLE IF NOT EXISTS engine_kv (
      key TEXT PRIMARY KEY,
      value_json TEXT NOT NULL,
      updated_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS cash_ledger (
      id TEXT PRIMARY KEY,
      timestamp INTEGER NOT NULL,
      type TEXT NOT NULL,
      symbol TEXT,
      amount_usd REAL NOT NULL,
      balance_after_usd REAL NOT NULL,
      reference_id TEXT NOT NULL,
      note TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS orders (
      id TEXT PRIMARY KEY,
      intent_id TEXT NOT NULL,
      client_order_id TEXT NOT NULL,
      symbol TEXT NOT NULL,
      side TEXT NOT NULL,
      order_type TEXT NOT NULL,
      status TEXT NOT NULL,
      qty REAL NOT NULL,
      filled_qty REAL NOT NULL,
      fill_price REAL,
      fee_usd REAL NOT NULL,
      payload_json TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      updated_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS portfolio_snapshots (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      time INTEGER NOT NULL,
      equity REAL NOT NULL,
      cash_usd REAL NOT NULL,
      drawdown_pct REAL NOT NULL
    );

    CREATE TABLE IF NOT EXISTS custom_strategies (
      id TEXT PRIMARY KEY,
      name TEXT NOT NULL,
      description TEXT NOT NULL,
      yaml_source TEXT NOT NULL,
      payload_json TEXT NOT NULL,
      created_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS alert_rules (
      id TEXT PRIMARY KEY,
      symbol TEXT NOT NULL,
      condition TEXT NOT NULL,
      threshold REAL NOT NULL,
      enabled INTEGER NOT NULL,
      payload_json TEXT NOT NULL,
      created_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS alert_events (
      id TEXT PRIMARY KEY,
      rule_id TEXT NOT NULL,
      symbol TEXT NOT NULL,
      severity TEXT NOT NULL,
      message TEXT NOT NULL,
      observed_value REAL NOT NULL,
      threshold REAL NOT NULL,
      webhook_status TEXT,
      triggered_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS audit_log (
      id TEXT PRIMARY KEY,
      timestamp INTEGER NOT NULL,
      category TEXT NOT NULL,
      action TEXT NOT NULL,
      actor TEXT NOT NULL,
      status TEXT NOT NULL,
      details TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS operator_auth (
      id INTEGER PRIMARY KEY CHECK (id = 1),
      admin_hash TEXT,
      admin_salt TEXT,
      rbac_enforced INTEGER NOT NULL DEFAULT 0,
      updated_at INTEGER NOT NULL
    );
  `);

  globalDb.__quantOsSqlite = db;
  return db;
}

export function dbGetKv<T>(key: string): T | null {
  const db = getQuantDb();
  const row = db.prepare('SELECT value_json FROM engine_kv WHERE key = ?').get(key) as
    | { value_json: string }
    | undefined;
  if (!row) return null;
  try {
    return JSON.parse(row.value_json) as T;
  } catch {
    return null;
  }
}

export function dbSetKv(key: string, value: unknown): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT INTO engine_kv (key, value_json, updated_at) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at'
  ).run(key, JSON.stringify(value), Date.now());
}

export function dbInsertCashLedger(entry: CashLedgerEntry): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT OR REPLACE INTO cash_ledger (id, timestamp, type, symbol, amount_usd, balance_after_usd, reference_id, note) VALUES (?, ?, ?, ?, ?, ?, ?, ?)'
  ).run(
    entry.id,
    entry.timestamp,
    entry.type,
    entry.symbol ?? null,
    entry.amountUsd,
    entry.balanceAfterUsd,
    entry.referenceId,
    entry.note
  );
}

export function dbUpsertOrder(order: PaperOrder): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT OR REPLACE INTO orders (id, intent_id, client_order_id, symbol, side, order_type, status, qty, filled_qty, fill_price, fee_usd, payload_json, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)'
  ).run(
    order.id,
    order.intentId,
    order.clientOrderId,
    order.symbol,
    order.side,
    order.orderType,
    order.status,
    order.qty,
    order.filledQty,
    order.fillPrice ?? null,
    order.feeUsd,
    JSON.stringify(order),
    order.createdAt,
    order.updatedAt
  );
}

export function dbInsertAudit(rec: AuditRecord): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT OR REPLACE INTO audit_log (id, timestamp, category, action, actor, status, details) VALUES (?, ?, ?, ?, ?, ?, ?)'
  ).run(rec.id, rec.timestamp, rec.category, rec.action, rec.actor, rec.status, rec.details);
}

export function dbRecordPortfolioSnapshot(point: PortfolioSnapshotPoint): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT INTO portfolio_snapshots (time, equity, cash_usd, drawdown_pct) VALUES (?, ?, ?, ?)'
  ).run(point.time, point.equity, point.cashUsd, point.drawdownPct);
}

export function dbListPortfolioSnapshots(limit = 120): PortfolioSnapshotPoint[] {
  const db = getQuantDb();
  const rows = db
    .prepare('SELECT time, equity, cash_usd, drawdown_pct FROM portfolio_snapshots ORDER BY time DESC LIMIT ?')
    .all(limit) as { time: number; equity: number; cash_usd: number; drawdown_pct: number }[];
  return rows.reverse().map((r) => ({
    time: r.time,
    equity: r.equity,
    cashUsd: r.cash_usd,
    drawdownPct: r.drawdown_pct,
  }));
}

export function dbResetPaperTables(): void {
  const db = getQuantDb();
  db.exec(`
    DELETE FROM cash_ledger;
    DELETE FROM orders;
    DELETE FROM portfolio_snapshots;
    DELETE FROM audit_log;
  `);
}

// Custom YAML strategies
export function dbSaveCustomStrategy(rec: CustomStrategyRecord): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT OR REPLACE INTO custom_strategies (id, name, description, yaml_source, payload_json, created_at) VALUES (?, ?, ?, ?, ?, ?)'
  ).run(rec.id, rec.name, rec.description, rec.yamlSource, JSON.stringify(rec), rec.createdAt);
}

export function dbListCustomStrategies(): CustomStrategyRecord[] {
  const db = getQuantDb();
  const rows = db
    .prepare('SELECT payload_json FROM custom_strategies ORDER BY created_at DESC LIMIT 30')
    .all() as { payload_json: string }[];
  return rows.map((r) => JSON.parse(r.payload_json) as CustomStrategyRecord);
}

export function dbDeleteCustomStrategy(id: string): void {
  const db = getQuantDb();
  db.prepare('DELETE FROM custom_strategies WHERE id = ?').run(id);
}

// Alerts persistence
export function dbSaveAlertRule(rule: AlertRule): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT OR REPLACE INTO alert_rules (id, symbol, condition, threshold, enabled, payload_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)'
  ).run(rule.id, rule.symbol, rule.condition, rule.threshold, rule.enabled ? 1 : 0, JSON.stringify(rule), rule.createdAt);
}

export function dbListAlertRules(): AlertRule[] {
  const db = getQuantDb();
  const rows = db
    .prepare('SELECT payload_json FROM alert_rules ORDER BY created_at DESC LIMIT 50')
    .all() as { payload_json: string }[];
  return rows.map((r) => JSON.parse(r.payload_json) as AlertRule);
}

export function dbDeleteAlertRule(id: string): void {
  const db = getQuantDb();
  db.prepare('DELETE FROM alert_rules WHERE id = ?').run(id);
}

export function dbInsertAlertEvent(ev: AlertTriggerEvent): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT OR REPLACE INTO alert_events (id, rule_id, symbol, severity, message, observed_value, threshold, webhook_status, triggered_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)'
  ).run(
    ev.id,
    ev.ruleId,
    ev.symbol,
    ev.severity,
    ev.message,
    ev.observedValue,
    ev.threshold,
    ev.webhookStatus ?? null,
    ev.triggeredAt
  );
}

export function dbListAlertEvents(limit = 30): AlertTriggerEvent[] {
  const db = getQuantDb();
  const rows = db
    .prepare(
      'SELECT id, rule_id, symbol, severity, message, observed_value, threshold, webhook_status, triggered_at FROM alert_events ORDER BY triggered_at DESC LIMIT ?'
    )
    .all(limit) as {
    id: string;
    rule_id: string;
    symbol: string;
    severity: AlertTriggerEvent['severity'];
    message: string;
    observed_value: number;
    threshold: number;
    webhook_status: string | null;
    triggered_at: number;
  }[];
  return rows.map((r) => ({
    id: r.id,
    ruleId: r.rule_id,
    symbol: r.symbol,
    severity: r.severity,
    message: r.message,
    observedValue: r.observed_value,
    threshold: r.threshold,
    webhookStatus: r.webhook_status ?? undefined,
    triggeredAt: r.triggered_at,
  }));
}

// Operator Auth persistence
export interface OperatorAuthRow {
  adminHash: string | null;
  adminSalt: string | null;
  rbacEnforced: boolean;
}

export function dbGetOperatorAuth(): OperatorAuthRow {
  const db = getQuantDb();
  const row = db
    .prepare('SELECT admin_hash, admin_salt, rbac_enforced FROM operator_auth WHERE id = 1')
    .get() as { admin_hash: string | null; admin_salt: string | null; rbac_enforced: number } | undefined;
  if (!row) {
    return { adminHash: null, adminSalt: null, rbacEnforced: false };
  }
  return {
    adminHash: row.admin_hash,
    adminSalt: row.admin_salt,
    rbacEnforced: Boolean(row.rbac_enforced),
  };
}

export function dbSaveOperatorAuth(data: OperatorAuthRow): void {
  const db = getQuantDb();
  db.prepare(
    'INSERT INTO operator_auth (id, admin_hash, admin_salt, rbac_enforced, updated_at) VALUES (1, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET admin_hash = excluded.admin_hash, admin_salt = excluded.admin_salt, rbac_enforced = excluded.rbac_enforced, updated_at = excluded.updated_at'
  ).run(data.adminHash, data.adminSalt, data.rbacEnforced ? 1 : 0, Date.now());
}
