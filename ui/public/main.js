const chartEl = document.getElementById('chart');
const volumeEl = document.getElementById('volume-chart');
const stochEl = document.getElementById('stoch-chart');
const atrEl = document.getElementById('atr-chart');
const statusChip = document.getElementById('status-chip');
const signalList = document.getElementById('signal-list');
const stochMeta = document.getElementById('stoch-meta');
const atrMeta = document.getElementById('atr-meta');
const symbolSelect = document.getElementById('symbol-select');
const intervalSelect = document.getElementById('interval-select');
const realtimeToggle = document.getElementById('realtime-toggle');
const signalToggle = document.getElementById('signal-toggle');

const wsParam = new URLSearchParams(window.location.search).get('ws');
const wsUrl = wsParam || 'ws://127.0.0.1:8080/ws';

function timeToDate(time) {
  if (typeof time === 'number') {
    return new Date(time * 1000);
  }
  if (time && typeof time === 'object' && time.year) {
    return new Date(Date.UTC(time.year, time.month - 1, time.day));
  }
  return new Date(0);
}

function formatTimeLabel(time) {
  const date = timeToDate(time);
  return date.toLocaleString(undefined, {
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
}

function formatTickTime(time) {
  const date = timeToDate(time);
  return date.toLocaleString(undefined, {
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
}

const symbolPrecisions = new Map();

function setPrecisionMap(precisionMap) {
  symbolPrecisions.clear();
  if (!precisionMap || typeof precisionMap !== 'object') return;
  Object.entries(precisionMap).forEach(([symbol, info]) => {
    if (!info) return;
    const precision = Number(info.precision);
    const minMove = Number(info.min_move);
    if (!Number.isFinite(precision)) return;
    symbolPrecisions.set(symbol, {
      precision,
      minMove: Number.isFinite(minMove) && minMove > 0 ? minMove : 1 / Math.pow(10, precision),
    });
  });
}

function getSymbolPrecision(symbol) {
  if (!symbol) return null;
  return symbolPrecisions.get(symbol) || null;
}

function applyPriceFormatForSymbol(symbol) {
  const info = getSymbolPrecision(symbol);
  if (!info) return;
  candleSeries.applyOptions({
    priceFormat: { type: 'price', precision: info.precision, minMove: info.minMove },
  });
  emaSeries.applyOptions({
    priceFormat: { type: 'price', precision: info.precision, minMove: info.minMove },
  });
}

function formatPriceForSymbol(symbol, value) {
  const info = getSymbolPrecision(symbol);
  const precision = info ? info.precision : 2;
  return Number(value).toFixed(precision);
}

const chart = LightweightCharts.createChart(chartEl, {
  layout: {
    background: { type: 'solid', color: 'transparent' },
    textColor: '#e8ecff',
    fontFamily: 'IBM Plex Mono, monospace',
  },
  grid: {
    vertLines: { color: 'rgba(255, 255, 255, 0.05)' },
    horzLines: { color: 'rgba(255, 255, 255, 0.05)' },
  },
  rightPriceScale: {
    borderColor: 'rgba(255, 255, 255, 0.08)',
  },
  timeScale: {
    borderColor: 'rgba(255, 255, 255, 0.08)',
    timeVisible: true,
    secondsVisible: false,
    tickMarkFormatter: formatTickTime,
  },
  localization: {
    timeFormatter: formatTimeLabel,
  },
});

const candleSeries = chart.addCandlestickSeries({
  upColor: '#5dd6ff',
  downColor: '#ff6b6b',
  borderVisible: false,
  wickUpColor: '#5dd6ff',
  wickDownColor: '#ff6b6b',
});

const emaSeries = chart.addLineSeries({
  color: '#ffd166',
  lineWidth: 2,
  lastValueVisible: false,
  priceLineVisible: false,
});

let volumeChart = null;
let volumeSeries = null;

if (volumeEl) {
  volumeChart = LightweightCharts.createChart(volumeEl, {
    layout: {
      background: { type: 'solid', color: 'transparent' },
      textColor: '#d8dcff',
      fontFamily: 'IBM Plex Mono, monospace',
    },
    grid: {
      vertLines: { color: 'rgba(255, 255, 255, 0.05)' },
      horzLines: { color: 'rgba(255, 255, 255, 0.05)' },
    },
    rightPriceScale: {
      borderColor: 'rgba(255, 255, 255, 0.08)',
    },
    timeScale: {
      borderColor: 'rgba(255, 255, 255, 0.08)',
      timeVisible: true,
      secondsVisible: false,
      tickMarkFormatter: formatTickTime,
    },
    localization: {
      timeFormatter: formatTimeLabel,
    },
  });

  volumeSeries = volumeChart.addHistogramSeries({
    priceFormat: { type: 'volume' },
    lastValueVisible: false,
    priceLineVisible: false,
  });
} else {
  console.warn('Volume chart container missing, using overlay histogram.');
  volumeSeries = chart.addHistogramSeries({
    priceFormat: { type: 'volume' },
    priceScaleId: '',
    lastValueVisible: false,
    priceLineVisible: false,
  });
  volumeSeries.priceScale().applyOptions({
    scaleMargins: { top: 0.8, bottom: 0 },
  });
}

const stochChart = LightweightCharts.createChart(stochEl, {
  layout: {
    background: { type: 'solid', color: 'transparent' },
    textColor: '#d8dcff',
    fontFamily: 'IBM Plex Mono, monospace',
  },
  grid: {
    vertLines: { color: 'rgba(255, 255, 255, 0.05)' },
    horzLines: { color: 'rgba(255, 255, 255, 0.05)' },
  },
  rightPriceScale: {
    borderColor: 'rgba(255, 255, 255, 0.08)',
  },
  timeScale: {
    borderColor: 'rgba(255, 255, 255, 0.08)',
    timeVisible: true,
    secondsVisible: false,
    tickMarkFormatter: formatTickTime,
  },
  localization: {
    timeFormatter: formatTimeLabel,
  },
});

const atrChart = LightweightCharts.createChart(atrEl, {
  layout: {
    background: { type: 'solid', color: 'transparent' },
    textColor: '#d8dcff',
    fontFamily: 'IBM Plex Mono, monospace',
  },
  grid: {
    vertLines: { color: 'rgba(255, 255, 255, 0.05)' },
    horzLines: { color: 'rgba(255, 255, 255, 0.05)' },
  },
  rightPriceScale: {
    borderColor: 'rgba(255, 255, 255, 0.08)',
  },
  timeScale: {
    borderColor: 'rgba(255, 255, 255, 0.08)',
    timeVisible: true,
    secondsVisible: false,
    tickMarkFormatter: formatTickTime,
  },
  localization: {
    timeFormatter: formatTimeLabel,
  },
});

const kSeries = stochChart.addLineSeries({
  color: '#5dd6ff',
  lineWidth: 2,
});
const dSeries = stochChart.addLineSeries({
  color: '#ffb347',
  lineWidth: 2,
});

const atrSeries = atrChart.addLineSeries({
  color: '#a0ff6b',
  lineWidth: 2,
  lastValueVisible: false,
  priceLineVisible: false,
});

let markers = [];
let stochMarkers = [];
let syncing = false;
let lockToRealtime = true;
let showSignals = true;
let socket = null;
let currentSymbol = null;
let currentInterval = null;
const charts = [chart, stochChart, atrChart];
if (volumeChart) {
  charts.push(volumeChart);
}
const stochAnchorSeries = stochChart.addLineSeries({
  color: 'rgba(0, 0, 0, 0)',
  lineWidth: 1,
  lastValueVisible: false,
  priceLineVisible: false,
});
const atrAnchorSeries = atrChart.addLineSeries({
  color: 'rgba(0, 0, 0, 0)',
  lineWidth: 1,
  lastValueVisible: false,
  priceLineVisible: false,
});
const divergenceLines = {
  price: [],
  stoch: [],
};
const maxDivergenceLines = 20;
const maxSignalCards = 200;
let logSignals = [];
let logSignalKeys = new Set();

function syncLogicalRange(sourceChart, range) {
  if (syncing || !range) return;
  syncing = true;
  charts.forEach((target) => {
    if (target !== sourceChart) {
      target.timeScale().setVisibleLogicalRange(range);
    }
  });
  syncing = false;
}

charts.forEach((target) => {
  target.timeScale().subscribeVisibleLogicalRangeChange((range) => {
    syncLogicalRange(target, range);
  });
});

function setStatus(connected) {
  if (connected) {
    statusChip.textContent = 'Connected';
    statusChip.classList.add('connected');
  } else {
    statusChip.textContent = 'Disconnected';
    statusChip.classList.remove('connected');
  }
}

function setSelectOptions(select, options) {
  if (!select) return;
  select.innerHTML = '';
  options.forEach((option) => {
    const entry = document.createElement('option');
    entry.value = option;
    entry.textContent = option;
    select.appendChild(entry);
  });
}

function requestSnapshot(symbol, interval) {
  if (!socket || socket.readyState !== WebSocket.OPEN) return;
  if (!symbol || !interval) return;
  socket.send(
    JSON.stringify({
      type: 'snapshot_request',
      symbol,
      interval,
    }),
  );
}

function applyConfig(message) {
  if (symbolSelect && Array.isArray(message.symbols)) {
    setSelectOptions(symbolSelect, message.symbols);
  }
  if (intervalSelect && Array.isArray(message.intervals)) {
    setSelectOptions(intervalSelect, message.intervals);
  }
  if (message.price_precision) {
    setPrecisionMap(message.price_precision);
  }

  currentSymbol =
    currentSymbol && message.symbols && message.symbols.includes(currentSymbol)
      ? currentSymbol
      : message.default_symbol;
  currentInterval =
    currentInterval && message.intervals && message.intervals.includes(currentInterval)
      ? currentInterval
      : message.default_interval;

  if (symbolSelect && currentSymbol) {
    symbolSelect.value = currentSymbol;
  }
  if (intervalSelect && currentInterval) {
    intervalSelect.value = currentInterval;
  }
  applyPriceFormatForSymbol(currentSymbol);

  requestSnapshot(currentSymbol, currentInterval);
}

function isCurrentMarket(symbol, interval) {
  return symbol === currentSymbol && interval === currentInterval;
}

function candleToVolume(candle) {
  return {
    time: candle.time,
    value: candle.volume,
    color: candle.close >= candle.open ? 'rgba(93, 214, 255, 0.8)' : 'rgba(255, 107, 107, 0.8)',
  };
}

function buildAnchorData(candles, current) {
  const data = [];
  if (Array.isArray(candles)) {
    candles.forEach((candle) => {
      data.push({ time: candle.time, value: 50 });
    });
  }
  if (current) {
    const last = data[data.length - 1];
    if (!last || last.time !== current.time) {
      data.push({ time: current.time, value: 50 });
    }
  }
  return data;
}

function applySnapshot(message) {
  resetChartSignals();
  setSignalVisibility(showSignals);
  if (message.symbol && message.interval) {
    currentSymbol = message.symbol;
    currentInterval = message.interval;
  }
  if (symbolSelect && currentSymbol) {
    symbolSelect.value = currentSymbol;
  }
  if (intervalSelect && currentInterval) {
    intervalSelect.value = currentInterval;
  }
  candleSeries.setData(message.candles);
  applyPriceFormatForSymbol(currentSymbol);
  if (message.ema) {
    emaSeries.setData(message.ema);
  }
  volumeSeries.setData(message.candles.map(candleToVolume));
  const anchorData = buildAnchorData(message.candles, message.current);
  stochAnchorSeries.setData(anchorData);
  atrAnchorSeries.setData(anchorData);
  if (message.current) {
    candleSeries.update(message.current);
    volumeSeries.update(candleToVolume(message.current));
  }
  kSeries.setData(message.stoch_k);
  dSeries.setData(message.stoch_d);
  updateStochMeta(message.stoch_k, message.stoch_d);
  if (message.atr) {
    atrSeries.setData(message.atr);
  }
  updateAtrMeta(message.atr);
  chart.timeScale().fitContent();
  const range = chart.timeScale().getVisibleLogicalRange();
  if (range) {
    syncLogicalRange(chart, range);
  }
  if (message.signals && message.signals.length) {
    message.signals.forEach((signal) => addSignalToCharts(signal));
  }
  if (message.all_signals && message.all_signals.length) {
    setSignalLog(message.all_signals);
  } else {
    setSignalLog([]);
  }
}

function applyIndicators(message) {
  kSeries.setData(message.stoch_k);
  dSeries.setData(message.stoch_d);
  if (message.ema) {
    emaSeries.setData(message.ema);
  }
  if (message.atr) {
    atrSeries.setData(message.atr);
  }
  updateStochMeta(message.stoch_k, message.stoch_d);
  updateAtrMeta(message.atr);
  scrollToLatest();
}

function applyKline(message) {
  candleSeries.update(message.candle);
  volumeSeries.update(candleToVolume(message.candle));
  stochAnchorSeries.update({ time: message.candle.time, value: 50 });
  atrAnchorSeries.update({ time: message.candle.time, value: 50 });
  scrollToLatest();
}

function handleSignalEnvelope(envelope) {
  upsertSignalLog(envelope);
  if (isCurrentMarket(envelope.symbol, envelope.interval)) {
    addSignalToCharts(envelope.signal);
  }
}

function addSignalToCharts(signal) {
  if (!showSignals) return;
  const marker = signalMarker(signal);
  if (marker) {
    markers.push(marker);
    if (markers.length > 200) {
      markers = markers.slice(markers.length - 200);
    }
    candleSeries.setMarkers(markers);
  }
  const stochMarker = stochSignalMarker(signal);
  if (stochMarker) {
    stochMarkers.push(stochMarker);
    if (stochMarkers.length > 200) {
      stochMarkers = stochMarkers.slice(stochMarkers.length - 200);
    }
    kSeries.setMarkers(stochMarkers);
  }
  if (signal.price_line && signal.osc_line) {
    drawDivergenceLines(signal);
  }
}

function signalMarker(signal) {
  const side = signal.side || signalSide(signal.kind);
  if (signal.kind && signal.kind.startsWith('stoch_kd_')) {
    return null;
  }
  if (signal.kind === 'volume_spike' || side === 'VOLUME') {
    return {
      time: signal.time,
      position: 'aboveBar',
      color: '#ffd166',
      shape: 'circle',
      text: 'Vol',
    };
  }
  if (side === 'LONG') {
    return {
      time: signal.time,
      position: 'belowBar',
      color: '#5dd6ff',
      shape: 'arrowUp',
      text: signal.kind && signal.kind.includes('hidden') ? 'Long hid' : 'Long',
    };
  }
  if (side === 'SHORT') {
    return {
      time: signal.time,
      position: 'aboveBar',
      color: '#ff6b6b',
      shape: 'arrowDown',
      text: signal.kind && signal.kind.includes('hidden') ? 'Short hid' : 'Short',
    };
  }
  return null;
}

function stochSignalMarker(signal) {
  if (!signal.kind || !signal.kind.startsWith('stoch_kd_')) return null;
  const side = signal.side || signalSide(signal.kind);
  if (side === 'LONG') {
    return {
      time: signal.time,
      position: 'belowBar',
      color: '#5dd6ff',
      shape: 'circle',
      text: 'KD',
    };
  }
  if (side === 'SHORT') {
    return {
      time: signal.time,
      position: 'aboveBar',
      color: '#ff6b6b',
      shape: 'circle',
      text: 'KD',
    };
  }
  return null;
}

function drawDivergenceLines(signal) {
  const isBull = signal.kind === 'bullish_divergence';
  const color = isBull ? '#5dd6ff' : '#ff6b6b';
  const priceLine = chart.addLineSeries({
    color,
    lineWidth: 2,
    lineStyle: 2,
    lastValueVisible: false,
    priceLineVisible: false,
  });
  priceLine.setData(signal.price_line);
  divergenceLines.price.push(priceLine);
  if (divergenceLines.price.length > maxDivergenceLines) {
    const old = divergenceLines.price.shift();
    chart.removeSeries(old);
  }

  const oscLine = stochChart.addLineSeries({
    color,
    lineWidth: 2,
    lineStyle: 2,
    lastValueVisible: false,
    priceLineVisible: false,
  });
  oscLine.setData(signal.osc_line);
  divergenceLines.stoch.push(oscLine);
  if (divergenceLines.stoch.length > maxDivergenceLines) {
    const old = divergenceLines.stoch.shift();
    stochChart.removeSeries(old);
  }
}

function resetChartSignals() {
  markers = [];
  stochMarkers = [];
  candleSeries.setMarkers([]);
  kSeries.setMarkers([]);
  if (divergenceLines.price.length) {
    divergenceLines.price.forEach((series) => series.setData([]));
  }
  if (divergenceLines.stoch.length) {
    divergenceLines.stoch.forEach((series) => series.setData([]));
  }
  divergenceLines.price.forEach((series) => chart.removeSeries(series));
  divergenceLines.stoch.forEach((series) => stochChart.removeSeries(series));
  divergenceLines.price = [];
  divergenceLines.stoch = [];
}

function setSignalVisibility(enabled) {
  showSignals = enabled;
  if (signalToggle) {
    signalToggle.textContent = `Signals: ${enabled ? 'On' : 'Off'}`;
    signalToggle.classList.toggle('off', !enabled);
  }
  if (!enabled) {
    candleSeries.setMarkers([]);
    kSeries.setMarkers([]);
    divergenceLines.price.forEach((series) => series.setData([]));
    divergenceLines.stoch.forEach((series) => series.setData([]));
    return;
  }
  candleSeries.setMarkers(markers);
  kSeries.setMarkers(stochMarkers);
}

function setSignalLog(signals) {
  logSignals = Array.isArray(signals) ? [...signals] : [];
  sortSignalLog();
  if (logSignals.length > maxSignalCards) {
    logSignals = logSignals.slice(0, maxSignalCards);
  }
  logSignalKeys = new Set(logSignals.map(signalKey));
  renderSignalLog();
}

function upsertSignalLog(envelope) {
  const key = signalKey(envelope);
  if (logSignalKeys.has(key)) {
    return;
  }
  logSignalKeys.add(key);
  logSignals.push(envelope);
  if (logSignals.length > maxSignalCards) {
    logSignals = logSignals.slice(logSignals.length - maxSignalCards);
    logSignalKeys = new Set(logSignals.map(signalKey));
  }
  sortSignalLog();
  renderSignalLog();
}

function sortSignalLog() {
  logSignals.sort((a, b) => signalLogTime(b.signal) - signalLogTime(a.signal));
}

function renderSignalLog() {
  if (!signalList) return;
  signalList.innerHTML = '';
  logSignals.forEach((envelope) => {
    appendSignalCard(envelope);
  });
}

function signalKey(envelope) {
  return `${envelope.symbol}|${envelope.interval}|${envelope.signal.kind}|${envelope.signal.time}`;
}

function appendSignalCard(envelope) {
  const signal = envelope.signal;
  const card = document.createElement('div');
  card.className = 'signal-card';

  const type = document.createElement('div');
  type.className = 'signal-type';
  const side = signal.side || signalSide(signal.kind);
  type.textContent = `${envelope.symbol} ${envelope.interval} · ${side} · ${signal.kind.replace(/_/g, ' ')}`;

  const meta = document.createElement('div');
  meta.className = 'signal-meta';
  const time = new Date(signalLogTime(signal) * 1000).toLocaleString();
  meta.innerHTML = `<span>${time}</span><strong>${formatPriceForSymbol(envelope.symbol, signal.price)}</strong>`;

  card.appendChild(type);
  card.appendChild(meta);
  signalList.appendChild(card);
}

function signalLogTime(signal) {
  if (!signal) return 0;
  return signal.detected_time ?? signal.time;
}

function signalSide(kind) {
  if (!kind) return 'UNKNOWN';
  if (kind.includes('bullish')) return 'LONG';
  if (kind.includes('bearish')) return 'SHORT';
  if (kind === 'volume_spike') return 'VOLUME';
  return 'UNKNOWN';
}

function updateStochMeta(kData, dData) {
  if (!stochMeta) return;
  if (!kData || !dData || kData.length === 0 || dData.length === 0) {
    stochMeta.textContent = 'No Stoch RSI data yet';
    return;
  }
  const lastK = kData[kData.length - 1].value;
  const lastD = dData[dData.length - 1].value;
  stochMeta.textContent = `K ${lastK.toFixed(2)} | D ${lastD.toFixed(2)} - ${kData.length} pts`;
}

function updateAtrMeta(atrData) {
  if (!atrMeta) return;
  if (!atrData || atrData.length === 0) {
    atrMeta.textContent = 'No ATR data yet';
    return;
  }
  const last = atrData[atrData.length - 1].value;
  atrMeta.textContent = `ATR ${last.toFixed(4)} - ${atrData.length} pts`;
}

function scrollToLatest() {
  if (!lockToRealtime) return;
  chart.timeScale().scrollToRealTime();
  const range = chart.timeScale().getVisibleLogicalRange();
  if (range) {
    syncLogicalRange(chart, range);
  }
}

function setRealtimeLock(enabled) {
  lockToRealtime = enabled;
  if (realtimeToggle) {
    realtimeToggle.textContent = `Realtime: ${enabled ? 'On' : 'Off'}`;
    realtimeToggle.classList.toggle('off', !enabled);
  }
  if (enabled) {
    scrollToLatest();
  }
}

function attachManualScrollHandler(element) {
  if (!element) return;
  ['wheel', 'mousedown', 'touchstart'].forEach((eventName) => {
    element.addEventListener(eventName, () => {
      if (lockToRealtime) {
        setRealtimeLock(false);
      }
    });
  });
}

function connect() {
  socket = new WebSocket(wsUrl);

  socket.addEventListener('open', () => {
    setStatus(true);
    if (currentSymbol && currentInterval) {
      requestSnapshot(currentSymbol, currentInterval);
    }
  });

  socket.addEventListener('close', () => {
    setStatus(false);
    setTimeout(connect, 1500);
  });

  socket.addEventListener('message', (event) => {
    const message = JSON.parse(event.data);
    switch (message.type) {
      case 'config':
        applyConfig(message);
        break;
      case 'snapshot':
        applySnapshot(message);
        break;
      case 'kline':
        if (isCurrentMarket(message.symbol, message.interval)) {
          applyKline(message);
        }
        break;
      case 'indicators':
        if (isCurrentMarket(message.symbol, message.interval)) {
          applyIndicators(message);
        }
        break;
      case 'signal':
        handleSignalEnvelope(message);
        break;
      default:
        break;
    }
  });
}

connect();

if (realtimeToggle) {
  realtimeToggle.addEventListener('click', () => {
    setRealtimeLock(!lockToRealtime);
  });
  setRealtimeLock(true);
}

if (signalToggle) {
  signalToggle.addEventListener('click', () => {
    setSignalVisibility(!showSignals);
  });
  setSignalVisibility(true);
}

if (symbolSelect) {
  symbolSelect.addEventListener('change', () => {
    currentSymbol = symbolSelect.value;
    applyPriceFormatForSymbol(currentSymbol);
    requestSnapshot(currentSymbol, currentInterval);
  });
}

if (intervalSelect) {
  intervalSelect.addEventListener('change', () => {
    currentInterval = intervalSelect.value;
    requestSnapshot(currentSymbol, currentInterval);
  });
}

attachManualScrollHandler(chartEl);
attachManualScrollHandler(volumeEl);
attachManualScrollHandler(stochEl);
attachManualScrollHandler(atrEl);

window.addEventListener('resize', () => {
  chart.applyOptions({ width: chartEl.clientWidth, height: chartEl.clientHeight });
  if (volumeChart && volumeEl) {
    volumeChart.applyOptions({ width: volumeEl.clientWidth, height: volumeEl.clientHeight });
  }
  stochChart.applyOptions({ width: stochEl.clientWidth, height: stochEl.clientHeight });
  atrChart.applyOptions({ width: atrEl.clientWidth, height: atrEl.clientHeight });
});

chart.applyOptions({ width: chartEl.clientWidth, height: chartEl.clientHeight });
if (volumeChart && volumeEl) {
  volumeChart.applyOptions({ width: volumeEl.clientWidth, height: volumeEl.clientHeight });
}
stochChart.applyOptions({ width: stochEl.clientWidth, height: stochEl.clientHeight });
atrChart.applyOptions({ width: atrEl.clientWidth, height: atrEl.clientHeight });
