import type { Metadata } from 'next';
import { DM_Sans, JetBrains_Mono } from 'next/font/google';
import './globals.css';

const dmSans = DM_Sans({
  subsets: ['latin'],
  weight: ['400', '500', '600', '700'],
  variable: '--font-sans-ui',
  display: 'swap',
});

const jetbrainsMono = JetBrains_Mono({
  subsets: ['latin'],
  weight: ['400', '500', '600', '700'],
  variable: '--font-mono-term',
  display: 'swap',
});

export const metadata: Metadata = {
  title: 'QUANT//OS — Quantitative Trading Terminal',
  description:
    'Minimalist multi-asset quantitative trading operating system with live Hyperliquid, Kraken, and institutional market feeds, ASCII telemetry, technical indicator visualizers, YAML strategy lab, event-driven backtesting, deterministic risk management, paper trading OMS, and Gemini AI research.',
  openGraph: {
    title: 'QUANT//OS — Quantitative Trading Terminal',
    description:
      'Minimalist multi-asset quantitative trading operating system with live market feeds, ASCII telemetry, indicator visualizers, YAML strategy lab, backtesting, risk controls, and paper execution.',
    type: 'website',
  },
  twitter: {
    card: 'summary_large_image',
    title: 'QUANT//OS — Quantitative Trading Terminal',
    description:
      'Minimalist multi-asset quantitative trading operating system with live market feeds, YAML strategy lab, backtesting, risk controls, and paper execution.',
  },
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html
      lang="en"
      className={`${dmSans.variable} ${jetbrainsMono.variable}`}
      data-theme="obsidian"
    >
      <body suppressHydrationWarning className="min-h-screen antialiased">
        {children}
      </body>
    </html>
  );
}
