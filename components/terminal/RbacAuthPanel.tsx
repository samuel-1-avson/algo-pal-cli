'use client';

import React, { useState } from 'react';
import { KeyRound, Lock, ShieldCheck, Unlock } from 'lucide-react';
import type { AuthStatus, OperatorRole } from '@/lib/types';

interface RbacAuthPanelProps {
  authStatus: AuthStatus | null;
  onClaimAdmin: (passcode: string) => Promise<void>;
  onLogin: (passcode: string, role: OperatorRole) => Promise<void>;
  onLogout: () => void;
  onToggleRbac: (enforced: boolean) => Promise<void>;
}

export default function RbacAuthPanel({
  authStatus,
  onClaimAdmin,
  onLogin,
  onLogout,
  onToggleRbac,
}: RbacAuthPanelProps) {
  const [passcode, setPasscode] = useState('');
  const [loginRole, setLoginRole] = useState<OperatorRole>('ADMIN');
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ text: string; err?: boolean } | null>(null);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!authStatus) return;
    setBusy(true);
    setMsg(null);
    try {
      if (!authStatus.adminConfigured) {
        await onClaimAdmin(passcode);
        setMsg({ text: 'First-run Admin credential hashed (scrypt) in SQLite and RBAC enabled.' });
      } else {
        await onLogin(passcode, loginRole);
        setMsg({ text: `Authenticated in-memory session as ${loginRole}.` });
      }
      setPasscode('');
    } catch (err) {
      setMsg({ text: err instanceof Error ? err.message : 'Authentication failed', err: true });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="border border-[var(--term-border)] bg-[var(--term-bg)] p-2 space-y-2 text-[10px]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 font-bold text-[var(--term-fg-bright)]">
          <KeyRound className="h-3 w-3 text-[var(--term-accent)]" aria-hidden="true" />
          <span>OPERATOR RBAC &amp; SESSION SECURITY</span>
        </div>
        <span
          className={`font-bold ${
            authStatus?.rbacEnforced ? 'text-[var(--term-up)]' : 'text-[var(--term-warn)]'
          }`}
        >
          {authStatus?.rbacEnforced ? 'RBAC: ENFORCED' : 'RBAC: PREVIEW OPEN'} · ROLE:{' '}
          {authStatus?.role ?? 'ADMIN'}
        </span>
      </div>

      <div className="text-[var(--term-fg-muted)]">
        {authStatus?.usingEnvPasscode
          ? 'Admin passcode managed via server QUANT_OS_ADMIN_PASSCODE secret. Tokens are held strictly in browser memory.'
          : authStatus?.adminConfigured
          ? 'Admin credential claimed in SQLite (scrypt + salt). Sign in to obtain an in-memory Bearer token for write actions.'
          : 'First-run workspace: claim an Admin passcode (min 8 chars) before sharing/deploying to enforce VIEWER/TRADER/ADMIN write guards.'}
      </div>

      {authStatus?.authenticated ? (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="inline-flex items-center gap-1 text-[var(--term-up)] font-semibold">
            <ShieldCheck className="h-3 w-3" aria-hidden="true" />
            SIGNED IN: {authStatus.operatorLabel}
          </span>
          <div className="flex items-center gap-1.5">
            {authStatus.role === 'ADMIN' && !authStatus.usingEnvPasscode && (
              <button
                type="button"
                onClick={() => onToggleRbac(!authStatus.rbacEnforced)}
                className="inline-flex items-center gap-1 border border-[var(--term-border-strong)] px-2 py-0.5 cursor-pointer hover:border-[var(--term-accent)]"
              >
                {authStatus.rbacEnforced ? <Unlock className="h-2.5 w-2.5" /> : <Lock className="h-2.5 w-2.5" />}
                <span>{authStatus.rbacEnforced ? 'DISABLE RBAC GUARD' : 'ENFORCE RBAC'}</span>
              </button>
            )}
            <button
              type="button"
              onClick={onLogout}
              className="rounded border border-[var(--term-down)] px-2 py-0.5 text-[var(--term-down)] cursor-pointer hover:bg-[var(--term-down)] hover:text-[var(--term-down-fg)] transition-colors"
            >
              SIGN OUT
            </button>
          </div>
        </div>
      ) : (
        <form onSubmit={handleSubmit} className="flex flex-wrap items-center gap-1.5">
          {authStatus?.adminConfigured && (
            <select
              aria-label="Operator Role"
              value={loginRole}
              onChange={(e) => setLoginRole(e.target.value as OperatorRole)}
              className="bg-[var(--term-surface)] border border-[var(--term-border)] px-1.5 py-1 text-[10px]"
            >
              <option value="ADMIN">ADMIN</option>
              <option value="TRADER">TRADER</option>
              <option value="VIEWER">VIEWER</option>
            </select>
          )}
          <input
            type="password"
            value={passcode}
            onChange={(e) => setPasscode(e.target.value)}
            placeholder={authStatus?.adminConfigured ? 'Operator passcode' : 'Set first-run admin passcode (8+ chars)'}
            aria-label="Operator Passcode"
            className="flex-1 min-w-[160px] bg-[var(--term-surface)] border border-[var(--term-border)] px-2 py-1 text-[10px] text-[var(--term-fg-bright)]"
          />
          <button
            type="submit"
            disabled={busy || (!passcode && loginRole !== 'VIEWER')}
            className="rounded border border-[var(--term-accent)] bg-[var(--term-surface-alt)] px-2.5 py-1 font-bold text-[var(--term-fg-bright)] hover:bg-[var(--term-accent)] hover:text-[var(--term-accent-fg)] transition-colors cursor-pointer disabled:opacity-40"
          >
            {busy ? '...' : authStatus?.adminConfigured ? 'SIGN IN' : 'CLAIM ADMIN'}
          </button>
        </form>
      )}

      {msg && (
        <div className={msg.err ? 'text-[var(--term-down)]' : 'text-[var(--term-up)]'}>{msg.text}</div>
      )}
    </div>
  );
}
