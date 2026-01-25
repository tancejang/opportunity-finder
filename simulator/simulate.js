const fs = require('fs');
const path = require('path');
const { TradeSimulator } = require('./trade-simulator');

function parseArgs() {
  const args = process.argv.slice(2);
  const configIndex = args.indexOf('--config');
  if (configIndex !== -1 && args[configIndex + 1]) {
    return { configPath: args[configIndex + 1] };
  }
  return { configPath: 'config.json' };
}

function resolvePath(basePath, target) {
  if (!target) return null;
  if (path.isAbsolute(target)) return target;
  return path.resolve(basePath, target);
}

function loadConfig(configPath) {
  const raw = fs.readFileSync(configPath, 'utf8');
  const config = JSON.parse(raw);
  return config;
}

function loadSignals(signalPath) {
  if (!fs.existsSync(signalPath)) {
    return [];
  }
  const data = fs.readFileSync(signalPath, 'utf8');
  const lines = data.split(/\r?\n/);
  const signals = [];
  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    try {
      signals.push(JSON.parse(trimmed));
    } catch (err) {
      console.warn(`Skipping invalid line: ${err.message}`);
    }
  }
  return signals;
}

function toIsoTime(seconds) {
  if (!Number.isFinite(seconds)) return null;
  return new Date(seconds * 1000).toISOString();
}

function addReadableTimes(result) {
  const trades = (result.trades || []).map((trade) => ({
    ...trade,
    signal_time_iso: toIsoTime(trade.signal_time),
    detected_time_iso: toIsoTime(trade.detected_time),
    entry_time_iso: toIsoTime(trade.entry_time),
    exit_time_iso: toIsoTime(trade.exit_time),
  }));
  const equity_curve = (result.equity_curve || []).map((point) => ({
    ...point,
    time_iso: toIsoTime(point.time),
  }));
  return {
    ...result,
    trades,
    equity_curve,
  };
}

async function main() {
  const { configPath } = parseArgs();
  const resolvedConfigPath = path.resolve(process.cwd(), configPath);
  const configDir = path.dirname(resolvedConfigPath);
  const config = loadConfig(resolvedConfigPath);
  const signalPath = resolvePath(configDir, config.signal_log_path);
  if (!signalPath) {
    throw new Error('Missing signal_log_path in config');
  }
  const signals = loadSignals(signalPath);
  const simulator = new TradeSimulator(config, { configDir });
  const result = addReadableTimes(await simulator.run(signals));
  const outputPath = resolvePath(configDir, config.output_path);
  fs.writeFileSync(outputPath, JSON.stringify(result, null, 2));
  console.log(`Simulation complete. Trades: ${result.summary.total_trades}`);
  console.log(`Win rate: ${result.summary.win_rate.toFixed(2)}%`);
  console.log(`Total PnL: ${result.summary.total_pnl.toFixed(2)}`);
  console.log(`Max drawdown: ${(result.summary.max_drawdown * 100).toFixed(2)}%`);
  console.log(`Output written to ${outputPath}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
