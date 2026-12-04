import { NextRequest, NextResponse } from 'next/server';
import {
  authorizeRequest,
  claimFirstRunAdmin,
  getAuthStatus,
  setRbacEnforcement,
  verifyOperatorLogin,
} from '@/lib/engine/auth';
import type { OperatorRole } from '@/lib/types';

export const dynamic = 'force-dynamic';

export async function GET(req: NextRequest) {
  return NextResponse.json({ status: getAuthStatus(req) });
}

export async function POST(req: NextRequest) {
  try {
    const body = (await req.json()) as Record<string, unknown>;
    const action = String(body.action ?? '').trim();

    if (action === 'claim_admin') {
      const passcode = String(body.passcode ?? '');
      const { token, role } = claimFirstRunAdmin(passcode);
      return NextResponse.json({
        token,
        role,
        status: {
          ...getAuthStatus(),
          authenticated: true,
          role,
          operatorLabel: 'Admin Operator',
        },
      });
    }

    if (action === 'login') {
      const passcode = String(body.passcode ?? '');
      const rawRole = String(body.role ?? 'ADMIN').toUpperCase();
      const role: OperatorRole =
        rawRole === 'VIEWER' ? 'VIEWER' : rawRole === 'TRADER' ? 'TRADER' : 'ADMIN';
      const { token, role: granted } = verifyOperatorLogin(passcode, role);
      return NextResponse.json({
        token,
        role: granted,
        status: {
          ...getAuthStatus(),
          authenticated: true,
          role: granted,
          operatorLabel:
            granted === 'ADMIN'
              ? 'Admin Operator'
              : granted === 'TRADER'
              ? 'Paper Trader'
              : 'Read-Only Viewer',
        },
      });
    }

    if (action === 'toggle_rbac') {
      const check = authorizeRequest(req, 'ADMIN');
      if (!check.allowed) {
        return NextResponse.json({ error: check.error }, { status: 403 });
      }
      const enforced = Boolean(body.enforced);
      if (process.env.QUANT_OS_ADMIN_PASSCODE?.trim() && !enforced) {
        return NextResponse.json(
          { error: 'RBAC enforcement is locked ON while QUANT_OS_ADMIN_PASSCODE env var is set.' },
          { status: 400 }
        );
      }
      setRbacEnforcement(enforced);
      return NextResponse.json({ status: getAuthStatus(req) });
    }

    return NextResponse.json({ error: `Unsupported auth action: ${action}` }, { status: 400 });
  } catch (err) {
    return NextResponse.json(
      { error: err instanceof Error ? err.message : 'Authentication operation failed' },
      { status: 400 }
    );
  }
}
