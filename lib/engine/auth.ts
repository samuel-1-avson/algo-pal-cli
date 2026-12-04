import crypto from 'node:crypto';
import type { NextRequest } from 'next/server';
import type { AuthStatus, OperatorRole } from '../types';
import { dbGetOperatorAuth, dbSaveOperatorAuth } from './db';

/**
 * Operator RBAC & Session Authentication Module.
 * - Uses `process.env.QUANT_OS_ADMIN_PASSCODE` when configured (always takes precedence).
 * - Otherwise supports one-time First-Run Admin Claim persisted as scrypt hash + per-record salt in SQLite.
 * - Issues HMAC-SHA256 signed `Authorization: Bearer <token>` tokens (held in client React memory, never localStorage).
 * - Role hierarchy: ADMIN (3) > TRADER (2) > VIEWER (1).
 */

const globalSecret = globalThis as unknown as { __quantOsSessionSecret?: string };

function getSigningSecret(): string {
  const envSec = process.env.QUANT_OS_SESSION_SECRET?.trim();
  if (envSec && envSec.length >= 16) return envSec;
  if (!globalSecret.__quantOsSessionSecret) {
    globalSecret.__quantOsSessionSecret = crypto.randomBytes(32).toString('hex');
  }
  return globalSecret.__quantOsSessionSecret;
}

const ROLE_WEIGHT: Record<OperatorRole, number> = {
  VIEWER: 1,
  TRADER: 2,
  ADMIN: 3,
};

interface SessionPayload {
  role: OperatorRole;
  label: string;
  exp: number;
}

function hashPasscode(passcode: string, salt: string): string {
  return crypto.scryptSync(passcode, salt, 64).toString('hex');
}

function constantTimeEqual(a: string, b: string): boolean {
  const ba = Buffer.from(a, 'utf8');
  const bb = Buffer.from(b, 'utf8');
  if (ba.length !== bb.length) return false;
  return crypto.timingSafeEqual(ba, bb);
}

export function issueSessionToken(role: OperatorRole, label: string): string {
  const payload: SessionPayload = {
    role,
    label,
    exp: Date.now() + 8 * 3_600_000,
  };
  const encoded = Buffer.from(JSON.stringify(payload), 'utf8').toString('base64url');
  const sig = crypto.createHmac('sha256', getSigningSecret()).update(encoded).digest('base64url');
  return `${encoded}.${sig}`;
}

export function verifySessionToken(token: string | null | undefined): SessionPayload | null {
  if (!token || !token.includes('.')) return null;
  const [encoded, sig] = token.split('.');
  if (!encoded || !sig) return null;
  const expected = crypto.createHmac('sha256', getSigningSecret()).update(encoded).digest('base64url');
  if (!constantTimeEqual(sig, expected)) return null;
  try {
    const parsed = JSON.parse(Buffer.from(encoded, 'base64url').toString('utf8')) as SessionPayload;
    if (!parsed || typeof parsed.exp !== 'number' || Date.now() > parsed.exp) return null;
    if (!['VIEWER', 'TRADER', 'ADMIN'].includes(parsed.role)) return null;
    return parsed;
  } catch {
    return null;
  }
}

export function extractBearerToken(req: NextRequest): string | null {
  const header = req.headers.get('authorization') ?? '';
  if (!header.toLowerCase().startsWith('bearer ')) return null;
  return header.slice(7).trim();
}

export function claimFirstRunAdmin(passcode: string): { token: string; role: OperatorRole } {
  const envPass = process.env.QUANT_OS_ADMIN_PASSCODE?.trim();
  if (envPass) {
    throw new Error('Admin passcode is already managed via QUANT_OS_ADMIN_PASSCODE environment variable.');
  }
  const existing = dbGetOperatorAuth();
  if (existing.adminHash) {
    throw new Error('Admin credential has already been claimed. Sign in instead.');
  }
  if (!passcode || passcode.length < 8) {
    throw new Error('Admin passcode must be at least 8 characters.');
  }

  const salt = crypto.randomBytes(16).toString('hex');
  const hash = hashPasscode(passcode, salt);
  dbSaveOperatorAuth({
    adminHash: hash,
    adminSalt: salt,
    rbacEnforced: true,
  });

  return { token: issueSessionToken('ADMIN', 'Admin Operator'), role: 'ADMIN' };
}

export function verifyOperatorLogin(passcode: string, requestedRole: OperatorRole = 'ADMIN'): {
  token: string;
  role: OperatorRole;
} {
  if (requestedRole === 'VIEWER') {
    return { token: issueSessionToken('VIEWER', 'Read-Only Viewer'), role: 'VIEWER' };
  }

  const envPass = process.env.QUANT_OS_ADMIN_PASSCODE?.trim();
  if (envPass) {
    if (!constantTimeEqual(passcode, envPass)) {
      throw new Error('Invalid operator passcode.');
    }
    return {
      token: issueSessionToken(requestedRole, requestedRole === 'ADMIN' ? 'Admin (ENV)' : 'Trader (ENV)'),
      role: requestedRole,
    };
  }

  const row = dbGetOperatorAuth();
  if (!row.adminHash || !row.adminSalt) {
    throw new Error('No admin passcode configured yet. Claim first-run admin password first.');
  }
  const computed = hashPasscode(passcode, row.adminSalt);
  if (!constantTimeEqual(computed, row.adminHash)) {
    throw new Error('Invalid operator passcode.');
  }
  return {
    token: issueSessionToken(requestedRole, requestedRole === 'ADMIN' ? 'Admin Operator' : 'Paper Trader'),
    role: requestedRole,
  };
}

export function setRbacEnforcement(enforced: boolean): void {
  const row = dbGetOperatorAuth();
  dbSaveOperatorAuth({ ...row, rbacEnforced: enforced });
}

export function getAuthStatus(req?: NextRequest): AuthStatus {
  const envPass = Boolean(process.env.QUANT_OS_ADMIN_PASSCODE?.trim());
  const row = dbGetOperatorAuth();
  const adminConfigured = envPass || Boolean(row.adminHash);
  const rbacEnforced = row.rbacEnforced || envPass;
  const session = req ? verifySessionToken(extractBearerToken(req)) : null;

  return {
    rbacEnforced,
    adminConfigured,
    usingEnvPasscode: envPass,
    authenticated: Boolean(session),
    role: session?.role ?? (rbacEnforced ? 'VIEWER' : 'ADMIN'),
    operatorLabel: session?.label ?? (rbacEnforced ? 'Locked (Read-Only Viewer)' : 'Paper Preview Operator'),
  };
}

export function authorizeRequest(
  req: NextRequest,
  requiredRole: OperatorRole
): { allowed: boolean; status: AuthStatus; error?: string } {
  const status = getAuthStatus(req);
  if (!status.rbacEnforced) {
    return { allowed: true, status };
  }
  if (!status.authenticated) {
    return {
      allowed: false,
      status,
      error: `RBAC enforcement active: sign in with ${requiredRole} credentials to perform this action.`,
    };
  }
  if (ROLE_WEIGHT[status.role] < ROLE_WEIGHT[requiredRole]) {
    return {
      allowed: false,
      status,
      error: `Insufficient role (${status.role}). Requires ${requiredRole} authorization.`,
    };
  }
  return { allowed: true, status };
}
