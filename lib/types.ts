export type AssetClass = 'CRYPTO' | 'FOREX' | 'COMMODITIES' | 'STOCKS' | 'INDICES';

export type InstrumentType =
  | 'PERPETUAL'
  | 'SPOT'
  | 'FX_PAIR'
  | 'FUTURES'
  | 'EQUITY'
  | 'ETF'
  | 'INDEX';

export type FeedStatus =
  | 'LIVE'
  | 'DELAYED'
  | 'HISTORICAL'
  | 'TESTNET'
  | 'STALE'
  | 'DISCONNECTED'
  | 'UNAVAILABLE';

export type MarketSessionState = 'OPEN_24_7' | 'REGULAR' | 'PRE_MARKET' | 'AFTER_HOURS' | 'CLOSED';

export type ProviderId = 'HYPERLIQUID' | 'KRAKEN' | 'YAHOO_FINANCE' | 'ECB_FRANKFURTER';

export type Timeframe = '1m' | '5m' | '15m' | '1h' | '4h' | '1d';

export type OperationalMode = 'RESEARCH' | 'BACKTEST' | 'PAPER' | 'TESTNET' | 'LIVE_LOCKED';

export type TerminalTheme = 'obsidian' | 'alabaster' | 'amber' | 'green' | 'mono' | 'dos' | 'cyber' | 'contrast';

export type ChartMode = 'CANDLE' | 'HEIKIN_ASHI' | 'LINE' | 'AREA';

export type ReportingCurrency = 'USD' | 'EUR' | 'GBP' | 'GHS';

export interface Instrument {
  symbol: string;
  name: string;
  provider: ProviderId;
  providerSymbol: string;
  instrumentType: InstrumentType;
  exchange: string;
  assetClass: AssetClass;
  baseCurrency: string;
  quoteCurrency: string;
  tickSize: number;
  lotSize: number;
  contractMultiplier: number;
  tradingHours: string;
  maxLeverage: number;
  pricePrecision: number;
  qtyPrecision: number;
  settlementCurrency: string;
  tradableInPaper: boolean;
  tradableNote?: string;
  hasOrderBook: boolean;
}

export interface MarketQuote {
  symbol: string;
  name: string;
  assetClass: AssetClass;
  instrumentType: InstrumentType;
  exchange: string;
  provider: ProviderId;
  price: number | null;
  bid: number | null;
  ask: number | null;
  prevClose: number | null;
  change24h: number | null;
  changePct24h: number | null;
  high24h: number | null;
  low24h: number | null;
  volume24h: number | null;
  openInterest?: number | null;
  fundingRate?: number | null;
  status: FeedStatus;
  sessionState: MarketSessionState;
  timestamp: number;
  receivedAt: number;
  latencyMs: number;
  dataQualityScore: number;
  tradableInPaper: boolean;
  tradableNote?: string;
  error?: string;
}

export interface Candle {
  time: number; // unix ms
  open: number;
  high: number;
  low: number;
  close: number;
  volume: number;
  trades?: number;
}

export interface CandleSeriesResponse {
  symbol: string;
  timeframe: Timeframe;
  provider: ProviderId;
  status: FeedStatus;
  candles: Candle[];
  fetchedAt: number;
  latencyMs: number;
  error?: string;
}

export interface OrderBookLevel {
  price: number;
  size: number;
  orders?: number;
  total: number;
}

export interface OrderBookSnapshot {
  symbol: string;
  provider: ProviderId;
  status: FeedStatus;
  timestamp: number;
  receivedAt: number;
  latencyMs: number;
  bids: OrderBookLevel[];
  asks: OrderBookLevel[];
  bestBid: number | null;
  bestAsk: number | null;
  spreadAbs: number | null;
  spreadBps: number | null;
  imbalanceRatio: number | null; // -1 to +1
  note?: string;
  error?: string;
}

export interface IndicatorSnapshot {
  sma20: (number | null)[];
  ema20: (number | null)[];
  ema50: (number | null)[];
  vwap: (number | null)[];
  bbUpper: (number | null)[];
  bbMiddle: (number | null)[];
  bbLower: (number | null)[];
  donchianUpper: (number | null)[];
  donchianLower: (number | null)[];
  rsi14: (number | null)[];
  macdLine: (number | null)[];
  macdSignal: (number | null)[];
  macdHist: (number | null)[];
  atr14: (number | null)[];
  adx14: (number | null)[];
  volumeSma20: (number | null)[];
  // Expanded Trend, Momentum, Volatility & Volume Indicators
  wma20: (number | null)[];
  hma20: (number | null)[];
  supertrend: (number | null)[];
  supertrendDir: ('UP' | 'DOWN' | null)[];
  ichimokuTenkan: (number | null)[];
  ichimokuKijun: (number | null)[];
  stochK: (number | null)[];
  stochD: (number | null)[];
  cci20: (number | null)[];
  williamsR14: (number | null)[];
  roc12: (number | null)[];
  keltnerUpper: (number | null)[];
  keltnerLower: (number | null)[];
  obv: (number | null)[];
  mfi14: (number | null)[];
  cmf20: (number | null)[];
  latest: {
    sma20: number | null;
    ema20: number | null;
    ema50: number | null;
    wma20: number | null;
    hma20: number | null;
    vwap: number | null;
    bbUpper: number | null;
    bbLower: number | null;
    keltnerUpper: number | null;
    keltnerLower: number | null;
    supertrend: number | null;
    supertrendDir: 'UP' | 'DOWN' | null;
    ichimokuTenkan: number | null;
    ichimokuKijun: number | null;
    rsi14: number | null;
    stochK: number | null;
    stochD: number | null;
    cci20: number | null;
    williamsR14: number | null;
    roc12: number | null;
    macdLine: number | null;
    macdSignal: number | null;
    macdHist: number | null;
    atr14: number | null;
    atrPct: number | null;
    adx14: number | null;
    obv: number | null;
    mfi14: number | null;
    cmf20: number | null;
    realizedVolAnnPct: number | null;
    zScore20: number | null;
    autocorrLag1: number | null;
    volumeRatio: number | null;
  };
  structure: {
    label: 'HEURISTIC_MARKET_STRUCTURE';
    pivot: number | null;
    r1: number | null;
    r2: number | null;
    s1: number | null;
    s2: number | null;
    swingHigh: number | null;
    swingLow: number | null;
    fib382: number | null;
    fib500: number | null;
    fib618: number | null;
    structureSignal: 'BOS_BULL' | 'BOS_BEAR' | 'CHOCH_UP' | 'CHOCH_DOWN' | 'NEUTRAL';
  };
  regime: {
    classification:
      | 'TRENDING_UP'
      | 'TRENDING_DOWN'
      | 'MEAN_REVERTING'
      | 'RANGE_BOUND'
      | 'HIGH_VOLATILITY'
      | 'LOW_VOLATILITY'
      | 'INSUFFICIENT_DATA';
    confidence: number;
    volatilityState: 'HIGH' | 'NORMAL' | 'LOW';
    trendStrength: number;
    rationale: string;
  };
}

export type StrategyId =
  | 'ema_crossover'
  | 'rsi_mean_reversion'
  | 'macd_momentum'
  | 'bollinger_reversion'
  | 'donchian_breakout'
  | 'vwap_reversion'
  | 'volatility_breakout'
  | 'regime_adaptive'
  | 'multi_factor_confluence'
  | 'supertrend_ichimoku_fusion'
  | 'mean_reversion_sniper'
  | 'keltner_squeeze_breakout'
  | 'smart_money_flow'
  | 'ai_adaptive_ensemble';

export interface StrategyDefinition {
  id: StrategyId;
  name: string;
  category:
    | 'TREND'
    | 'MOMENTUM'
    | 'MEAN_REVERSION'
    | 'BREAKOUT'
    | 'REGIME'
    | 'FLOW'
    | 'ENSEMBLE';
  description: string;
  defaultParams: Record<string, number>;
  rulesSummary: {
    entry: string[];
    exit: string[];
  };
  yamlTemplate: string;
  assumptions: string[];
}

export interface BacktestRequest {
  symbol: string;
  timeframe: Timeframe;
  strategyId: StrategyId;
  initialCapital: number;
  feeBps: number;
  slippageBps: number;
  riskPerTradePct: number;
  stopLossAtrMult: number;
  params?: Record<string, number>;
}

export interface BacktestTrade {
  id: string;
  entryTime: number;
  exitTime: number;
  side: 'LONG';
  entryPrice: number;
  exitPrice: number;
  qty: number;
  grossPnl: number;
  fees: number;
  slippageCost: number;
  netPnl: number;
  returnPct: number;
  exitReason: 'SIGNAL' | 'STOP_LOSS' | 'END_OF_DATA';
}

export interface BacktestResult {
  id: string;
  symbol: string;
  timeframe: Timeframe;
  strategyId: StrategyId;
  strategyName: string;
  provider: ProviderId;
  candleCount: number;
  startTime: number;
  endTime: number;
  initialCapital: number;
  finalEquity: number;
  assumptions: {
    feeBps: number;
    slippageBps: number;
    executionModel: string;
    annualizationBasis: string;
    disclaimer: string;
  };
  metrics: {
    totalReturnPct: number;
    netPnl: number;
    cagrPct: number;
    benchmarkBuyHoldPct: number;
    excessReturnPct: number;
    sharpeRatio: number;
    sortinoRatio: number;
    calmarRatio: number;
    maxDrawdownPct: number;
    avgDrawdownPct: number;
    profitFactor: number;
    winRatePct: number;
    totalTrades: number;
    avgWin: number;
    avgLoss: number;
    expectancy: number;
    exposurePct: number;
    var95Pct: number;
    expectedShortfall95Pct: number;
  };
  equityCurve: { time: number; equity: number; drawdownPct: number; benchmark: number }[];
  trades: BacktestTrade[];
  generatedAt: number;
}

export type OrderSide = 'BUY' | 'SELL';
export type OrderType = 'MARKET' | 'LIMIT' | 'STOP_LOSS' | 'STOP_LIMIT' | 'BRACKET' | 'TWAP';
export type TimeInForce = 'GTC' | 'IOC' | 'FOK' | 'POST_ONLY';

export type OrderStatus =
  | 'CREATED'
  | 'VALIDATED'
  | 'RISK_APPROVED'
  | 'SUBMITTED'
  | 'ACKNOWLEDGED'
  | 'PARTIALLY_FILLED'
  | 'FILLED'
  | 'CANCELED'
  | 'REJECTED'
  | 'EXPIRED'
  | 'UNKNOWN';

export interface RiskPolicy {
  maxOrderNotionalUsd: number;
  maxPositionConcentrationPct: number;
  maxDailyLossPct: number;
  maxAccountDrawdownPct: number;
  maxLeverage: number;
  maxSpreadBps: number;
  maxDataAgeSeconds: number;
  maxOpenPositions: number;
  killSwitchActive: boolean;
  freezeNewPositions: boolean;
  reduceOnlyMode: boolean;
  liveTradingLocked: boolean;
  blackoutWindowEnabled: boolean;
  blackoutMinutesBeforeAfter: number;
}

export interface RiskCheckItem {
  rule: string;
  passed: boolean;
  detail: string;
}

export interface RiskEvaluation {
  approved: boolean;
  blockedReasons: string[];
  checks: RiskCheckItem[];
  estimatedNotionalUsd: number;
  estimatedFeeUsd: number;
  estimatedSlippageUsd: number;
  evaluatedAt: number;
}

export interface OrderIntent {
  id: string;
  clientOrderId: string;
  symbol: string;
  side: OrderSide;
  orderType: OrderType;
  timeInForce?: TimeInForce;
  qty: number;
  limitPrice?: number;
  stopPrice?: number;
  takeProfitPrice?: number;
  stopLossPrice?: number;
  twapSlices?: number;
  referencePrice: number;
  provider: ProviderId;
  priceTimestamp: number;
  reduceOnly: boolean;
  mode: 'PAPER';
  botId?: string;
  status: 'PENDING_CONFIRMATION' | 'CONFIRMED' | 'REJECTED' | 'EXPIRED';
  riskEvaluation: RiskEvaluation;
  createdAt: number;
  expiresAt: number;
}

export interface PaperOrder {
  id: string;
  intentId: string;
  clientOrderId: string;
  symbol: string;
  side: OrderSide;
  orderType: OrderType;
  timeInForce?: TimeInForce;
  qty: number;
  filledQty: number;
  requestedPrice: number;
  stopPrice?: number;
  takeProfitPrice?: number;
  stopLossPrice?: number;
  twapSlices?: number;
  twapSlicesDone?: number;
  fillPrice: number | null;
  feeUsd: number;
  slippageUsd: number;
  status: OrderStatus;
  mode: 'PAPER';
  provider: ProviderId;
  botId?: string;
  reduceOnly: boolean;
  realizedPnlUsd?: number;
  exitReason?: string;
  rejectionReason?: string;
  createdAt: number;
  updatedAt: number;
}

export interface PaperPosition {
  symbol: string;
  qty: number; // positive = long, negative = short
  avgEntryPrice: number;
  markPrice: number;
  marketValueUsd: number;
  unrealizedPnlUsd: number;
  unrealizedPnlPct: number;
  realizedPnlUsd: number;
  feesPaidUsd: number;
  stopLossPrice?: number;
  takeProfitPrice?: number;
  botId?: string;
  openedAt: number;
  updatedAt: number;
}

export interface CashLedgerEntry {
  id: string;
  timestamp: number;
  type: 'INITIAL_CAPITAL' | 'DEPOSIT' | 'WITHDRAWAL' | 'TRADE_FILL' | 'FEE' | 'REALIZED_PNL';
  symbol?: string;
  amountUsd: number;
  balanceAfterUsd: number;
  referenceId: string;
  note: string;
}

export interface PortfolioSnapshotPoint {
  time: number;
  equity: number;
  cashUsd: number;
  drawdownPct: number;
}

export interface PortfolioAttributionRow {
  symbol: string;
  assetClass: AssetClass;
  provider: ProviderId;
  marketValueUsd: number;
  weightPct: number;
  realizedPnlUsd: number;
  unrealizedPnlUsd: number;
  feesUsd: number;
  netContributionUsd: number;
}

export interface PortfolioState {
  mode: 'PAPER';
  startingCapitalUsd: number;
  netDepositsUsd: number;
  cashBalanceUsd: number;
  lockedMarginUsd: number;
  equityUsd: number;
  realizedPnlUsd: number;
  unrealizedPnlUsd: number;
  totalFeesUsd: number;
  peakEquityUsd: number;
  drawdownPct: number;
  dailyStartEquityUsd: number;
  dailyPnlPct: number;
  leverage: number;
  positions: PaperPosition[];
  equityHistory: PortfolioSnapshotPoint[];
  attribution: PortfolioAttributionRow[];
  openOrdersCount: number;
  filledOrdersCount: number;
  updatedAt: number;
}

export type BotLifecycleStatus =
  | 'DRAFT'
  | 'VALIDATED'
  | 'BACKTESTED'
  | 'PAPER_TRADING'
  | 'PAUSED'
  | 'STOPPED'
  | 'ERROR';

export interface TradingBot {
  id: string;
  name: string;
  strategyId: StrategyId;
  customYaml?: string;
  customStrategyName?: string;
  symbol: string;
  timeframe: Timeframe;
  mode: 'PAPER';
  allocatedCapitalUsd: number;
  riskPerTradePct: number;
  stopLossAtrMult: number;
  status: BotLifecycleStatus;
  lastSignal: 'BUY' | 'SELL' | 'HOLD';
  lastConfidence?: number;
  lastPrediction?: string;
  lastEvaluatedAt: number | null;
  /** Open time (unix ms) of the last closed bar this bot evaluated. */
  lastEvaluatedBarTime?: number;
  lastPrice: number | null;
  tradesExecuted: number;
  winCount?: number;
  lossCount?: number;
  realizedPnlUsd: number;
  heartbeatAt: number;
  logs: { time: number; level: 'INFO' | 'SIGNAL' | 'ORDER' | 'RISK' | 'ERROR'; message: string }[];
  createdAt: number;
}

export interface AlgoFactorScore {
  id: 'TREND' | 'MOMENTUM' | 'FLOW' | 'VOLATILITY' | 'MEAN_REVERSION' | 'ORDERBOOK';
  label: string;
  score: number; // -100 to +100
  bias: 'BULLISH' | 'BEARISH' | 'NEUTRAL';
  summary: string;
}

export interface AlgoBenchmarkRow {
  strategyId: StrategyId;
  name: string;
  category: StrategyDefinition['category'];
  liveSignal: 'BUY' | 'SELL' | 'HOLD';
  conviction: number; // 0 to 100
  winRatePct: number;
  profitFactor: number;
  totalReturnPct: number;
  sharpeRatio: number;
  maxDrawdownPct: number;
  totalTrades: number;
  expectancyUsd: number;
  compositeScore: number; // 0 to 100 edge ranking
  rationale: string;
}

export interface TradeExecutionBlueprint {
  action: 'BUY' | 'SELL' | 'WAIT';
  entryPrice: number;
  stopLossPrice: number;
  takeProfit1Price: number;
  takeProfit2Price: number;
  riskRewardRatio: number;
  atr14: number;
  suggestedRiskPct: number;
  invalidationNote: string;
}

export interface AiStrategistBrief {
  headline: string;
  marketThesis: string;
  recommendedAlgoId: StrategyId;
  executionGuidance: string;
  keyRiskWarning: string;
  model: string;
  generatedAt: number;
}

export interface MarketPredictionBrief {
  symbol: string;
  timeframe: Timeframe;
  provider: ProviderId;
  candleCount: number;
  lastPrice: number;
  direction: 'BULLISH' | 'BEARISH' | 'NEUTRAL';
  confidencePct: number; // 0 to 100 calibrated composite
  compositeScore: number; // -100 to +100
  regime: IndicatorSnapshot['regime']['classification'];
  consensus: {
    buyCount: number;
    sellCount: number;
    holdCount: number;
    weightedScore: number; // -1 to +1
  };
  factors: AlgoFactorScore[];
  algorithms: AlgoBenchmarkRow[];
  topAlgorithm: AlgoBenchmarkRow;
  blueprint: TradeExecutionBlueprint;
  aiBrief?: AiStrategistBrief | null;
  aiBriefError?: string | null;
  generatedAt: number;
}

export interface AuditRecord {
  id: string;
  timestamp: number;
  category: 'ORDER' | 'RISK' | 'BOT' | 'KILL_SWITCH' | 'BACKTEST' | 'AI' | 'SYSTEM';
  action: string;
  actor: 'USER' | 'BOT' | 'RISK_ENGINE' | 'SYSTEM';
  status: 'OK' | 'BLOCKED' | 'WARN' | 'ERROR';
  details: string;
}

export interface NewsItem {
  id: string;
  title: string;
  summary: string;
  source: string;
  credibility: 'OFFICIAL_CENTRAL_BANK' | 'MAJOR_NEWSWIRE';
  url: string;
  publishedAt: number;
  receivedAt: number;
  category: 'MACRO' | 'CENTRAL_BANK' | 'MARKETS' | 'CRYPTO' | 'COMMODITIES';
  relatedSymbols: string[];
  sentiment: 'BULLISH' | 'BEARISH' | 'NEUTRAL';
}

export interface ScannerAlert {
  id: string;
  symbol: string;
  provider: ProviderId;
  price: number;
  signalType:
    | 'RSI_OVERBOUGHT'
    | 'RSI_OVERSOLD'
    | 'EMA_BULL_CROSS'
    | 'EMA_BEAR_CROSS'
    | 'VOLUME_SPIKE'
    | 'FUNDING_EXTREME'
    | 'HIGH_VOLATILITY'
    | 'MOMENTUM_SURGE';
  direction: 'BULLISH' | 'BEARISH' | 'NEUTRAL';
  metricLabel: string;
  score: number; // 0-100 explainable composite (NOT probability of profit)
  rationale: string;
  timestamp: number;
}

// ============================================================
// QUANT RESEARCH, YAML STRATEGY BUILDER, ALERTS, CALENDAR, RBAC
// ============================================================

export interface CustomStrategyRecord {
  id: string;
  name: string;
  description: string;
  yamlSource: string;
  entryConditions: string[];
  exitConditions: string[];
  riskPerTradePct: number;
  stopLossAtrMult: number;
  takeProfitRR?: number | null;
  trailingStopAtrMult?: number | null;
  cooldownBars?: number;
  createdBy: 'USER' | 'AI_DRAFT';
  createdAt: number;
}

export interface OptimizationTrial {
  params: Record<string, number>;
  totalReturnPct: number;
  sharpeRatio: number;
  maxDrawdownPct: number;
  totalTrades: number;
  robustScore: number; // Penalizes drawdown & excessive turnover
}

export interface OptimizationResult {
  symbol: string;
  timeframe: Timeframe;
  strategyId: StrategyId;
  provider: ProviderId;
  trials: OptimizationTrial[];
  bestTrial: OptimizationTrial | null;
  objectiveNote: string;
  generatedAt: number;
}

export interface WalkForwardWindow {
  windowIndex: number;
  inSampleReturnPct: number;
  inSampleSharpe: number;
  outOfSampleReturnPct: number;
  outOfSampleSharpe: number;
  oosMaxDrawdownPct: number;
  oosTrades: number;
  selectedParams: Record<string, number>;
}

export interface WalkForwardResult {
  symbol: string;
  timeframe: Timeframe;
  strategyId: StrategyId;
  windows: WalkForwardWindow[];
  avgInSampleSharpe: number;
  avgOutOfSampleSharpe: number;
  oosEfficiencyRatio: number;
  combinedOosReturnPct: number;
  verdict: 'ROBUST' | 'MODERATE' | 'OVERFIT_WARNING';
  generatedAt: number;
}

export interface MonteCarloResult {
  iterations: number;
  blockSize: number;
  initialCapital: number;
  p05Equity: number;
  p25Equity: number;
  medianEquity: number;
  p75Equity: number;
  p95Equity: number;
  p95MaxDrawdownPct: number;
  probLossPct: number;
  methodology: string;
}

export type AlertConditionType =
  | 'PRICE_ABOVE'
  | 'PRICE_BELOW'
  | 'RSI_ABOVE'
  | 'RSI_BELOW'
  | 'DRAWDOWN_ABOVE';

export interface AlertRule {
  id: string;
  symbol: string;
  condition: AlertConditionType;
  threshold: number;
  severity: 'INFO' | 'WARN' | 'CRITICAL';
  cooldownSec: number;
  webhookUrl?: string;
  enabled: boolean;
  lastTriggeredAt: number | null;
  triggerCount: number;
  createdAt: number;
}

export interface AlertTriggerEvent {
  id: string;
  ruleId: string;
  symbol: string;
  severity: 'INFO' | 'WARN' | 'CRITICAL';
  message: string;
  observedValue: number;
  threshold: number;
  webhookStatus?: string;
  triggeredAt: number;
}

export interface EconomicEvent {
  id: string;
  title: string;
  country: 'US' | 'EU' | 'UK' | 'JP' | 'GLOBAL';
  institution: string;
  impact: 'HIGH' | 'MEDIUM';
  scheduledAt: number; // UTC ms
  affectedAssets: string[];
  sourceUrl: string;
}

export interface BlackoutStatus {
  enabled: boolean;
  active: boolean;
  windowMinutes: number;
  activeEvent: EconomicEvent | null;
  nextHighImpactEvent: EconomicEvent | null;
}

export type OperatorRole = 'VIEWER' | 'TRADER' | 'ADMIN';

export interface AuthStatus {
  rbacEnforced: boolean;
  adminConfigured: boolean;
  usingEnvPasscode: boolean;
  authenticated: boolean;
  role: OperatorRole;
  operatorLabel: string;
}
