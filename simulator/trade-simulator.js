const https = require('https');

class Signal {
  constructor({ pair, side, entry, stoploss, takeprofits, source }) {
    this.pair = pair;
    this.side = side;
    this.entry = entry;
    this.stoploss = stoploss;
    this.takeprofits = takeprofits;
    this.source = source;
  }
}

class TradeSimulator {
  constructor(config, options = {}) {
    this.config = normalizeConfig(config);
    this.restBaseUrl = this.config.rest_base_url;
    this.configDir = options.configDir || process.cwd();
  }

  async run(signalEnvelopes) {
    const filtered = this.filterSignals(signalEnvelopes);
    if (filtered.length === 0) {
      return {
        summary: {
          starting_equity: this.config.starting_equity,
          ending_equity: this.config.starting_equity,
          total_trades: 0,
          win_rate: 0,
          max_drawdown: 0,
        },
        trades: [],
        equity_curve: [],
      };
    }

    const markets = collectMarkets(filtered);
    const ranges = computeMarketRanges(filtered, this.config);
    const marketData = await this.loadMarketData(markets, ranges);
    const fundingData = await this.loadFundingData(filtered, ranges);

    return this.simulate(filtered, marketData, fundingData);
  }

  filterSignals(signalEnvelopes) {
    const { symbols, intervals, signal_kind_filters: filters } = this.config;
    return signalEnvelopes
      .filter((envelope) => envelope && envelope.signal)
      .filter((envelope) => {
        if (symbols.length && !symbols.includes(envelope.symbol)) return false;
        if (intervals.length && !intervals.includes(envelope.interval)) return false;
        return signalMatches(envelope.signal, filters);
      })
      .map((envelope, index) => ({
        id: `${envelope.symbol}-${envelope.interval}-${index}`,
        symbol: envelope.symbol,
        interval: envelope.interval,
        signal: envelope.signal,
        event_time: resolveSignalEventTime(envelope.signal),
        candle_time: envelope.signal.time,
      }))
      .sort((a, b) => a.event_time - b.event_time);
  }

  async loadMarketData(markets, ranges) {
    const output = new Map();
    for (const market of markets) {
      const range = ranges.get(market);
      const [symbol, interval] = market.split('|');
      const candles = await this.fetchKlines(symbol, interval, range.start_ms, range.end_ms);
      const interval_ms = intervalToMs(interval);
      const timeIndex = new Map();
      candles.forEach((candle, idx) => timeIndex.set(candle.open_time_sec, idx));
      const atr = computeAtrSeries(candles, this.config.atr_length);
      output.set(market, { symbol, interval, candles, interval_ms, timeIndex, atr });
    }
    return output;
  }

  async loadFundingData(signals, ranges) {
    if (!this.config.funding.enabled) return new Map();
    const bySymbol = new Map();
    for (const [market, range] of ranges.entries()) {
      const [symbol] = market.split('|');
      const existing = bySymbol.get(symbol);
      const start = existing ? Math.min(existing.start_ms, range.start_ms) : range.start_ms;
      const end = existing ? Math.max(existing.end_ms, range.end_ms) : range.end_ms;
      bySymbol.set(symbol, { start_ms: start, end_ms: end });
    }
    const output = new Map();
    for (const [symbol, range] of bySymbol.entries()) {
      const rates = await this.fetchFundingRates(symbol, range.start_ms, range.end_ms);
      output.set(symbol, rates);
    }
    return output;
  }

  simulate(signals, marketData, fundingData) {
    let equity = this.config.starting_equity;
    const equityCurve = [{ time: signals[0].event_time, equity }];
    const openTrades = [];
    const closedTrades = [];
    let maxOpenTradesUsed = 0;

    for (const event of signals) {
      const eventTime = event.event_time;
      closeTradesBefore(eventTime, openTrades, closedTrades, equityCurve);
      equity = equityCurve[equityCurve.length - 1].equity;

      if (openTrades.length >= this.config.max_open_trades) {
        continue;
      }

      const marketKey = `${event.symbol}|${event.interval}`;
      const market = marketData.get(marketKey);
      if (!market) continue;

      const trade = simulateTrade({
        event,
        market,
        fundingRates: fundingData.get(event.symbol) || [],
        equity,
        config: this.config,
      });
      if (!trade) continue;

      openTrades.push(trade);
      if (openTrades.length > maxOpenTradesUsed) {
        maxOpenTradesUsed = openTrades.length;
      }
    }

    closeTradesBefore(Number.POSITIVE_INFINITY, openTrades, closedTrades, equityCurve);

    const summary = buildSummary(equityCurve, closedTrades, this.config.starting_equity, {
      max_open_trades_used: maxOpenTradesUsed,
    });

    return {
      summary,
      trades: closedTrades.map((trade) => tradeToOutput(trade, this.config)),
      equity_curve: equityCurve,
    };
  }

  async fetchKlines(symbol, interval, startMs, endMs) {
    const candles = [];
    const limit = 1500;
    const interval_ms = intervalToMs(interval);
    let cursor = startMs;
    while (cursor <= endMs) {
      const url = `${this.restBaseUrl}/fapi/v1/klines?symbol=${symbol}&interval=${interval}&startTime=${cursor}&endTime=${endMs}&limit=${limit}`;
      const data = await fetchJson(url);
      if (!Array.isArray(data) || data.length === 0) break;
      for (const entry of data) {
        if (entry.length < 6) continue;
        candles.push({
          open_time_ms: entry[0],
          open_time_sec: Math.floor(entry[0] / 1000),
          open: Number(entry[1]),
          high: Number(entry[2]),
          low: Number(entry[3]),
          close: Number(entry[4]),
          volume: Number(entry[5]),
        });
      }
      const lastOpen = data[data.length - 1][0];
      const next = lastOpen + interval_ms;
      if (next <= cursor) break;
      cursor = next;
    }
    return candles;
  }

  async fetchFundingRates(symbol, startMs, endMs) {
    const rates = [];
    const limit = 1000;
    let cursor = startMs;
    while (cursor <= endMs) {
      const url = `${this.restBaseUrl}/fapi/v1/fundingRate?symbol=${symbol}&startTime=${cursor}&endTime=${endMs}&limit=${limit}`;
      const data = await fetchJson(url);
      if (!Array.isArray(data) || data.length === 0) break;
      for (const entry of data) {
        const time = Number(entry.fundingTime);
        rates.push({ time_ms: time, rate: Number(entry.fundingRate) });
      }
      const last = data[data.length - 1].fundingTime;
      if (!last || last <= cursor) break;
      cursor = last + 1;
    }
    return rates;
  }
}

function normalizeConfig(config) {
  return {
    signal_log_path: config.signal_log_path,
    output_path: config.output_path || 'simulation-output.json',
    rest_base_url: config.rest_base_url || 'https://fapi.binance.com',
    symbols: Array.isArray(config.symbols) ? config.symbols : [],
    intervals: Array.isArray(config.intervals) ? config.intervals : [],
    starting_equity: Number(config.starting_equity || 0),
    risk_per_trade_pct: Number(config.risk_per_trade_pct || 0),
    leverage: Number(config.leverage || 1),
    maker_fee_rate: Number(config.maker_fee_rate || 0),
    maintenance_margin_rate: Number(config.maintenance_margin_rate || 0),
    max_open_trades: Number(config.max_open_trades || 1),
    max_hold_bars: Number(config.max_hold_bars || 0),
    atr_length: Number(config.atr_length || 14),
    sl_atr_multiplier: Number(config.sl_atr_multiplier || 1.5),
    risk_reward: Array.isArray(config.risk_reward) ? config.risk_reward : [2],
    tp_splits: Array.isArray(config.tp_splits) ? config.tp_splits : [],
    entry_spread_bps: Number(config.entry_spread_bps || 0),
    entry_timing: config.entry_timing || 'signal_close',
    signal_kind_filters: Array.isArray(config.signal_kind_filters)
      ? config.signal_kind_filters
      : [],
    funding: {
      enabled: config.funding ? Boolean(config.funding.enabled) : false,
    },
    source: config.source || 'opportunity-trading',
    price_precision: Number.isFinite(config.price_precision) ? config.price_precision : 6,
  };
}

function collectMarkets(signals) {
  const set = new Set();
  signals.forEach((signal) => set.add(`${signal.symbol}|${signal.interval}`));
  return Array.from(set);
}

function computeMarketRanges(signals, config) {
  const ranges = new Map();
  signals.forEach((signal) => {
    const key = `${signal.symbol}|${signal.interval}`;
    const interval_ms = intervalToMs(signal.interval);
    const time_ms = signal.candle_time * 1000;
    const lookback = (config.atr_length + 2) * interval_ms;
    const forward = Math.max(config.max_hold_bars, 5) * interval_ms;
    const start_ms = time_ms - lookback;
    const end_ms = time_ms + forward;
    const existing = ranges.get(key);
    if (!existing) {
      ranges.set(key, { start_ms, end_ms });
      return;
    }
    existing.start_ms = Math.min(existing.start_ms, start_ms);
    existing.end_ms = Math.max(existing.end_ms, end_ms);
  });
  return ranges;
}

function signalMatches(signal, filters) {
  if (!filters || filters.length === 0) return true;
  const kind = String(signal.kind || '');
  return filters.some((filter) => {
    if (filter === 'divergence') return kind.includes('divergence');
    if (filter === 'confluence') return kind.includes('confluence');
    if (filter === 'volume_spike') return kind === 'volume_spike';
    if (filter === 'all') return true;
    return kind.includes(filter);
  });
}

function resolveSignalEventTime(signal) {
  return Number(signal.detected_time ?? signal.time);
}

function intervalToMs(interval) {
  const unit = interval.slice(-1);
  const value = Number(interval.slice(0, -1));
  if (!Number.isFinite(value)) return 60000;
  switch (unit) {
    case 'm':
      return value * 60 * 1000;
    case 'h':
      return value * 60 * 60 * 1000;
    case 'd':
      return value * 24 * 60 * 60 * 1000;
    default:
      return 60 * 1000;
  }
}

function computeAtrSeries(candles, length) {
  const out = Array(candles.length).fill(null);
  if (length === 0 || candles.length < length + 1) return out;
  const tr = [];
  tr.push(candles[0].high - candles[0].low);
  for (let i = 1; i < candles.length; i += 1) {
    const high = candles[i].high;
    const low = candles[i].low;
    const prevClose = candles[i - 1].close;
    const value = Math.max(high - low, Math.abs(high - prevClose), Math.abs(low - prevClose));
    tr.push(value);
  }
  let sum = 0;
  for (let i = 0; i < length; i += 1) {
    sum += tr[i];
  }
  let atr = sum / length;
  out[length - 1] = atr;
  for (let i = length; i < tr.length; i += 1) {
    atr = (atr * (length - 1) + tr[i]) / length;
    out[i] = atr;
  }
  return out;
}

function simulateTrade({ event, market, fundingRates, equity, config }) {
  const entryIndex = market.timeIndex.get(event.candle_time);
  if (entryIndex === undefined) return null;
  const entryCandleIndex =
    config.entry_timing === 'next_open' ? entryIndex + 1 : entryIndex;
  if (entryCandleIndex >= market.candles.length) return null;

  const entryCandle = market.candles[entryCandleIndex];
  const atrValue = market.atr[entryCandleIndex];
  if (!atrValue || atrValue <= 0) return null;

  const side = deriveSide(event.signal, entryCandle);
  if (!side) return null;

  const spread = config.entry_spread_bps / 10000;
  const entryPrice =
    side === 'LONG'
      ? entryCandle.close * (1 + spread)
      : entryCandle.close * (1 - spread);
  const riskPerUnit = atrValue * config.sl_atr_multiplier;
  const riskAmount = equity * config.risk_per_trade_pct;
  if (riskPerUnit <= 0 || riskAmount <= 0) return null;

  const qty = riskAmount / riskPerUnit;
  const notional = qty * entryPrice;
  const entryFee = notional * config.maker_fee_rate;

  const slPrice =
    side === 'LONG' ? entryPrice - riskPerUnit : entryPrice + riskPerUnit;
  const rrLevels = config.risk_reward.map((rr) => Number(rr)).filter((rr) => rr > 0);
  const tpPrices = rrLevels.map((rr) =>
    side === 'LONG' ? entryPrice + riskPerUnit * rr : entryPrice - riskPerUnit * rr,
  );
  const tpSplits = buildTpSplits(rrLevels.length, config.tp_splits);
  const liquidationPrice = computeLiquidationPrice(
    entryPrice,
    side,
    config.leverage,
    config.maintenance_margin_rate,
  );

  let remainingQty = qty;
  let pnl = 0;
  let fees = entryFee;
  let funding = 0;
  let exitPrice = entryPrice;
  let exitTime = entryCandle.open_time_sec;
  let exitReason = 'open';
  let tpHitCount = 0;
  let fundingIndex = findFundingStartIndex(fundingRates, entryCandle.open_time_ms);
  const maxIndex = Math.min(
    market.candles.length - 1,
    entryCandleIndex + config.max_hold_bars,
  );

  for (let i = entryCandleIndex + 1; i <= maxIndex; i += 1) {
    const candle = market.candles[i];
    const candleEnd = candle.open_time_ms + market.interval_ms;
    while (fundingIndex < fundingRates.length && fundingRates[fundingIndex].time_ms <= candleEnd) {
      const rate = fundingRates[fundingIndex].rate;
      funding += fundingPayment(rate, remainingQty, entryPrice, side);
      fundingIndex += 1;
    }

    const { hit, price } = checkStopOrLiq(candle, side, slPrice, liquidationPrice);
    if (hit) {
      exitPrice = price;
      exitTime = candle.open_time_sec;
      exitReason = price === liquidationPrice ? 'liquidation' : 'stoploss';
      pnl += side === 'LONG' ? (exitPrice - entryPrice) * remainingQty : (entryPrice - exitPrice) * remainingQty;
      fees += exitPrice * remainingQty * config.maker_fee_rate;
      remainingQty = 0;
      break;
    }

    if (tpPrices.length > 0) {
      const tpFill = checkTakeProfits(candle, side, tpPrices, tpSplits, qty, remainingQty);
      if (tpFill.filled) {
        tpHitCount += tpFill.hits.length;
        tpFill.hits.forEach((hit) => {
          pnl += side === 'LONG' ? (hit.price - entryPrice) * hit.qty : (entryPrice - hit.price) * hit.qty;
          fees += hit.price * hit.qty * config.maker_fee_rate;
          remainingQty -= hit.qty;
          exitPrice = hit.price;
          exitTime = candle.open_time_sec;
        });
        if (remainingQty <= 0) {
          exitReason = 'takeprofit';
          break;
        }
      }
    }

    if (i === maxIndex) {
      exitPrice = candle.close;
      exitTime = candle.open_time_sec;
      exitReason = 'max_hold';
      pnl += side === 'LONG' ? (exitPrice - entryPrice) * remainingQty : (entryPrice - exitPrice) * remainingQty;
      fees += exitPrice * remainingQty * config.maker_fee_rate;
      remainingQty = 0;
      break;
    }
  }

  const netPnl = pnl + funding - fees;
  const result = netPnl >= 0 ? 'win' : 'loss';

  return {
    symbol: event.symbol,
    interval: event.interval,
    side,
    signal_kind: event.signal.kind || 'unknown',
    signal_time: event.signal.time,
    detected_time: event.signal.detected_time ?? event.signal.time,
    entry_time: entryCandle.open_time_sec,
    exit_time: exitTime,
    entry_price: entryPrice,
    exit_price: exitPrice,
    sl_price: slPrice,
    tp_prices: tpPrices,
    liquidation_price: liquidationPrice,
    qty,
    notional,
    pnl: netPnl,
    gross_pnl: pnl,
    fees,
    funding,
    result,
    exit_reason: exitReason,
    tp_hits: tpHitCount,
    signal: buildSignalObject({
      symbol: event.symbol,
      side,
      entry: entryPrice,
      stoploss: slPrice,
      takeprofits: tpPrices,
      source: config.source,
      precision: config.price_precision,
    }),
  };
}

function deriveSide(signal, candle) {
  if (signal.side === 'LONG' || signal.side === 'SHORT') return signal.side;
  if (typeof signal.kind === 'string') {
    if (signal.kind.includes('bullish')) return 'LONG';
    if (signal.kind.includes('bearish')) return 'SHORT';
  }
  if (signal.kind === 'volume_spike') {
    return candle.close >= candle.open ? 'LONG' : 'SHORT';
  }
  return null;
}

function buildSignalObject({ symbol, side, entry, stoploss, takeprofits, source, precision }) {
  const format = (value) => Number(value).toFixed(precision);
  return new Signal({
    pair: symbol.toLowerCase(),
    side: side.toLowerCase(),
    entry: format(entry),
    stoploss: format(stoploss),
    takeprofits: takeprofits.map(format),
    source,
  });
}

function buildTpSplits(count, splits) {
  if (count === 0) return [];
  if (splits && splits.length === count) {
    const total = splits.reduce((sum, value) => sum + value, 0);
    if (total > 0) {
      return splits.map((value) => value / total);
    }
  }
  return Array(count).fill(1 / count);
}

function computeLiquidationPrice(entry, side, leverage, mmr) {
  if (leverage <= 0) return entry;
  const base = 1 / leverage;
  if (side === 'LONG') {
    return entry * (1 - base + mmr);
  }
  return entry * (1 + base - mmr);
}

function checkStopOrLiq(candle, side, slPrice, liqPrice) {
  if (side === 'LONG') {
    if (candle.low <= liqPrice) return { hit: true, price: liqPrice };
    if (candle.low <= slPrice) return { hit: true, price: slPrice };
  } else {
    if (candle.high >= liqPrice) return { hit: true, price: liqPrice };
    if (candle.high >= slPrice) return { hit: true, price: slPrice };
  }
  return { hit: false, price: null };
}

function checkTakeProfits(candle, side, tpPrices, tpSplits, qty, remainingQty) {
  const hits = [];
  if (tpPrices.length === 0) return { filled: false, hits };
  for (let i = 0; i < tpPrices.length; i += 1) {
    const price = tpPrices[i];
    const reached = side === 'LONG' ? candle.high >= price : candle.low <= price;
    if (!reached) continue;
    const targetQty = qty * tpSplits[i];
    const closeQty = Math.min(remainingQty, targetQty);
    if (closeQty <= 0) continue;
    hits.push({ price, qty: closeQty });
    remainingQty -= closeQty;
    if (remainingQty <= 0) break;
  }
  return { filled: hits.length > 0, hits };
}

function fundingPayment(rate, qty, entryPrice, side) {
  const notional = qty * entryPrice;
  if (side === 'LONG') return -notional * rate;
  if (side === 'SHORT') return notional * rate;
  return 0;
}

function findFundingStartIndex(rates, startMs) {
  for (let i = 0; i < rates.length; i += 1) {
    if (rates[i].time_ms >= startMs) return i;
  }
  return rates.length;
}

function closeTradesBefore(timeSec, openTrades, closedTrades, equityCurve) {
  const stillOpen = [];
  for (const trade of openTrades) {
    if (trade.exit_time <= timeSec) {
      const equity = equityCurve[equityCurve.length - 1].equity + trade.pnl;
      equityCurve.push({ time: trade.exit_time, equity });
      closedTrades.push(trade);
    } else {
      stillOpen.push(trade);
    }
  }
  openTrades.length = 0;
  stillOpen.forEach((trade) => openTrades.push(trade));
}

function buildSummary(equityCurve, trades, startingEquity, extras) {
  let wins = 0;
  let losses = 0;
  let liquidations = 0;
  let totalFees = 0;
  let totalFunding = 0;
  trades.forEach((trade) => {
    if (trade.pnl >= 0) wins += 1;
    else losses += 1;
    if (trade.exit_reason === 'liquidation') liquidations += 1;
    totalFees += trade.fees;
    totalFunding += trade.funding;
  });

  const endingEquity = equityCurve.length
    ? equityCurve[equityCurve.length - 1].equity
    : startingEquity;
  const totalPnl = endingEquity - startingEquity;
  const winRate = trades.length ? (wins / trades.length) * 100 : 0;
  const maxDrawdown = computeMaxDrawdown(equityCurve);

  return {
    starting_equity: startingEquity,
    ending_equity: endingEquity,
    total_pnl: totalPnl,
    total_fees: totalFees,
    total_funding: totalFunding,
    total_trades: trades.length,
    wins,
    losses,
    win_rate: winRate,
    max_drawdown: maxDrawdown,
    liquidations,
    max_open_trades_used: extras.max_open_trades_used || 0,
  };
}

function computeMaxDrawdown(equityCurve) {
  let peak = equityCurve[0]?.equity ?? 0;
  let maxDrawdown = 0;
  for (const point of equityCurve) {
    if (point.equity > peak) {
      peak = point.equity;
      continue;
    }
    const drawdown = peak > 0 ? (peak - point.equity) / peak : 0;
    if (drawdown > maxDrawdown) maxDrawdown = drawdown;
  }
  return maxDrawdown;
}

function tradeToOutput(trade, config) {
  return {
    signal: trade.signal,
    symbol: trade.symbol,
    interval: trade.interval,
    side: trade.side,
    signal_kind: trade.signal_kind,
    signal_time: trade.signal_time,
    detected_time: trade.detected_time,
    entry_time: trade.entry_time,
    exit_time: trade.exit_time,
    entry_price: trade.entry_price,
    exit_price: trade.exit_price,
    stoploss: trade.sl_price,
    takeprofits: trade.tp_prices,
    liquidation_price: trade.liquidation_price,
    qty: trade.qty,
    notional: trade.notional,
    pnl: trade.pnl,
    gross_pnl: trade.gross_pnl,
    fees: trade.fees,
    funding: trade.funding,
    result: trade.result,
    exit_reason: trade.exit_reason,
    tp_hits: trade.tp_hits,
  };
}

async function fetchJson(url) {
  if (typeof fetch === 'function') {
    const response = await fetch(url);
    if (!response.ok) {
      const text = await response.text();
      throw new Error(`Request failed ${response.status}: ${text}`);
    }
    return response.json();
  }
  return fetchJsonViaHttps(url);
}

function fetchJsonViaHttps(url) {
  return new Promise((resolve, reject) => {
    const request = https.get(url, (response) => {
      let body = '';
      response.on('data', (chunk) => {
        body += chunk;
      });
      response.on('end', () => {
        if (response.statusCode < 200 || response.statusCode >= 300) {
          reject(new Error(`Request failed ${response.statusCode}: ${body}`));
          return;
        }
        try {
          resolve(JSON.parse(body));
        } catch (err) {
          reject(err);
        }
      });
    });
    request.on('error', reject);
  });
}

module.exports = { TradeSimulator, Signal };
