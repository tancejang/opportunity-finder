# Binance Opportunity Finder

A real-time market scanner and visual dashboard for Binance USD-M futures. The Rust backend streams market data, calculates indicators across multiple symbols and timeframes, detects configurable setups, persists signal history, and broadcasts live updates to a browser UI.

## Highlights

- Concurrent Binance kline and book-ticker streams
- Multi-symbol, multi-timeframe market state
- REST backfill followed by live WebSocket updates
- Stochastic RSI divergence and K/D crossover detection
- EMA, ATR, and volume-spike confirmation
- Browser dashboard with live candles, indicators, and signals
- JSONL signal persistence and capped in-memory history
- Optional push notifications
- Historical simulation and HMM research utilities

## Architecture

```text
Binance REST ──▶ historical backfill ─┐
                                     ├─▶ Rust market engine ─▶ WebSocket API ─▶ Browser UI
Binance WS ───▶ live candles/ticks ───┘          │
                                                 ├─▶ signal-log.jsonl
                                                 └─▶ notifications
```

## Tech stack

| Area | Technology |
| --- | --- |
| Streaming backend | Rust, Tokio, Axum |
| Exchange connectivity | reqwest, tokio-tungstenite |
| Browser client | HTML, CSS, JavaScript |
| Simulation | Node.js |
| Research scripts | Python |

## Getting started

### Prerequisites

- Rust stable toolchain
- Node.js 18 or newer for the dashboard and simulator

### Run the backend

```bash
cp config.example.json config.json
cd backend
cargo run -- --config ../config.json
```

The default API/WebSocket server listens on port `8080`.

### Run the dashboard

In a second terminal:

```bash
cd ui
npm install
npm run dev
```

Open `http://localhost:5173`.

### Run a simulation

```bash
cd simulator
npm install
npm run simulate
```

Simulation inputs and outputs remain local so repeated experiments do not clutter the repository.

## Configuration

`config.example.json` documents:

- Binance symbols, intervals, endpoints, and backfill depth
- server host and port
- Stoch RSI, crossover, EMA, ATR, and volume parameters
- signal-history retention
- JSONL persistence
- optional notification delivery

Keep `config.json` local if it contains a private notification topic.

## Quality checks

```bash
cd backend
cargo fmt --check
cargo clippy --all-targets
cargo test
```

## Research tools

The `scripts/` directory contains data download, Hidden Markov Model training, and validation utilities used to investigate market-regime filters. These are research aids rather than a requirement for the live scanner.

## Disclaimer

This project is for engineering and market-research purposes. It does not provide financial advice, and a detected setup is not a guarantee of execution quality or profitability.
