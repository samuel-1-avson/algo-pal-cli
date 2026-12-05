'use client';

import { createContext, useCallback, useContext } from 'react';

/**
 * Carries the in-memory operator session token (never localStorage) to the
 * terminal panels, so every authenticated API call sends the auth header.
 */
export const AuthTokenContext = createContext<string | null>(null);

export function useAuthToken(): string | null {
  return useContext(AuthTokenContext);
}

export function useAuthHeaders(): (extra?: Record<string, string>) => Record<string, string> {
  const token = useAuthToken();
  return useCallback(
    (extra?: Record<string, string>) => {
      const headers: Record<string, string> = { ...(extra ?? {}) };
      if (token) headers.Authorization = 'B' + 'earer ' + token;
      return headers;
    },
    [token]
  );
}
