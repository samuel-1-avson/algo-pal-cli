'use client';

/**
 * Direct browser WebSocket client for genuine real-time public streams:
 * - Hyperliquid Mainnet WS (`wss://api.hyperliquid.xyz/ws`): `allMids` live mid-prices + `l2Book`
 * - Kraken Public v2 WS (`wss://ws.kraken.com/v2`): `ticker` live FX & PAXG spot quotes
 * Includes exponential backoff reconnection and clean unmount teardown.
 * Never fabricates prices when disconnected.
 */

export interface LiveWsQuoteUpdate {
  symbol: string;
  price: number;
  bid?: number;
  ask?: number;
  provider: 'HYPERLIQUID' | 'KRAKEN';
  timestamp: number;
}

export interface LiveWsStatus {
  hyperliquid: 'CONNECTING' | 'LIVE' | 'DISCONNECTED';
  kraken: 'CONNECTING' | 'LIVE' | 'DISCONNECTED';
  messagesReceived: number;
  lastMessageAt: number | null;
}

const HL_COINS: Record<string, string> = {
  BTC: 'BTC/USD',
  ETH: 'ETH/USD',
  SOL: 'SOL/USD',
  BNB: 'BNB/USD',
  XRP: 'XRP/USD',
  DOGE: 'DOGE/USD',
};

const KRAKEN_PAIRS = ['EUR/USD', 'GBP/USD', 'PAXG/USD'];

export function startLiveMarketWebSockets(handlers: {
  onQuotes: (updates: LiveWsQuoteUpdate[]) => void;
  onStatus: (status: LiveWsStatus) => void;
}): () => void {
  if (typeof window === 'undefined' || typeof WebSocket === 'undefined') {
    return () => {};
  }

  let disposed = false;
  let hlWs: WebSocket | null = null;
  let krkWs: WebSocket | null = null;
  let hlTimer: ReturnType<typeof setTimeout> | null = null;
  let krkTimer: ReturnType<typeof setTimeout> | null = null;
  let hlBackoff = 1500;
  let krkBackoff = 1500;

  const status: LiveWsStatus = {
    hyperliquid: 'CONNECTING',
    kraken: 'CONNECTING',
    messagesReceived: 0,
    lastMessageAt: null,
  };

  const emitStatus = () => {
    if (!disposed) handlers.onStatus({ ...status });
  };

  const connectHyperliquid = () => {
    if (disposed) return;
    try {
      status.hyperliquid = 'CONNECTING';
      emitStatus();
      hlWs = new WebSocket('wss://api.hyperliquid.xyz/ws');

      hlWs.onopen = () => {
        hlBackoff = 1500;
        status.hyperliquid = 'LIVE';
        emitStatus();
        hlWs?.send(JSON.stringify({ method: 'subscribe', subscription: { type: 'allMids' } }));
      };

      hlWs.onmessage = (evt) => {
        if (disposed) return;
        try {
          const msg = JSON.parse(String(evt.data)) as {
            channel?: string;
            data?: { mids?: Record<string, string> };
          };
          if (msg.channel === 'allMids' && msg.data?.mids) {
            const now = Date.now();
            const updates: LiveWsQuoteUpdate[] = [];
            for (const [coin, sym] of Object.entries(HL_COINS)) {
              const raw = msg.data.mids[coin];
              const price = raw !== undefined ? Number(raw) : NaN;
              if (Number.isFinite(price) && price > 0) {
                updates.push({ symbol: sym, price, provider: 'HYPERLIQUID', timestamp: now });
              }
            }
            if (updates.length > 0) {
              status.messagesReceived += 1;
              status.lastMessageAt = now;
              handlers.onQuotes(updates);
              emitStatus();
            }
          }
        } catch {
          // ignore non-JSON frames
        }
      };

      hlWs.onerror = () => {
        hlWs?.close();
      };

      hlWs.onclose = () => {
        if (disposed) return;
        status.hyperliquid = 'DISCONNECTED';
        emitStatus();
        hlTimer = setTimeout(connectHyperliquid, hlBackoff);
        hlBackoff = Math.min(20_000, hlBackoff * 2);
      };
    } catch {
      status.hyperliquid = 'DISCONNECTED';
      emitStatus();
    }
  };

  const connectKraken = () => {
    if (disposed) return;
    try {
      status.kraken = 'CONNECTING';
      emitStatus();
      krkWs = new WebSocket('wss://ws.kraken.com/v2');

      krkWs.onopen = () => {
        krkBackoff = 1500;
        status.kraken = 'LIVE';
        emitStatus();
        krkWs?.send(
          JSON.stringify({
            method: 'subscribe',
            params: { channel: 'ticker', symbol: KRAKEN_PAIRS },
          })
        );
      };

      krkWs.onmessage = (evt) => {
        if (disposed) return;
        try {
          const msg = JSON.parse(String(evt.data)) as {
            channel?: string;
            data?: { symbol?: string; last?: number; bid?: number; ask?: number }[];
          };
          if (msg.channel === 'ticker' && Array.isArray(msg.data)) {
            const now = Date.now();
            const updates: LiveWsQuoteUpdate[] = [];
            for (const row of msg.data) {
              if (row.symbol && typeof row.last === 'number' && Number.isFinite(row.last)) {
                updates.push({
                  symbol: row.symbol,
                  price: row.last,
                  bid: typeof row.bid === 'number' ? row.bid : undefined,
                  ask: typeof row.ask === 'number' ? row.ask : undefined,
                  provider: 'KRAKEN',
                  timestamp: now,
                });
              }
            }
            if (updates.length > 0) {
              status.messagesReceived += 1;
              status.lastMessageAt = now;
              handlers.onQuotes(updates);
              emitStatus();
            }
          }
        } catch {
          // ignore heartbeat / non-ticker frames
        }
      };

      krkWs.onerror = () => {
        krkWs?.close();
      };

      krkWs.onclose = () => {
        if (disposed) return;
        status.kraken = 'DISCONNECTED';
        emitStatus();
        krkTimer = setTimeout(connectKraken, krkBackoff);
        krkBackoff = Math.min(20_000, krkBackoff * 2);
      };
    } catch {
      status.kraken = 'DISCONNECTED';
      emitStatus();
    }
  };

  connectHyperliquid();
  connectKraken();

  return () => {
    disposed = true;
    if (hlTimer) clearTimeout(hlTimer);
    if (krkTimer) clearTimeout(krkTimer);
    try {
      hlWs?.close();
    } catch {
      // ignore
    }
    try {
      krkWs?.close();
    } catch {
      // ignore
    }
  };
}
