use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::routing::get;
use axum::Router;
use clap::Parser;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, Mutex, RwLock};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;
use tower_http::cors::{Any, CorsLayer};
use tracing::{error, info, warn};

#[derive(Parser, Debug)]
#[command(author, version, about)]
struct Args {
    #[arg(long, default_value = "config.json")]
    config: String,
}

#[derive(Debug, Deserialize, Clone)]
struct Config {
    binance: BinanceConfig,
    server: ServerConfig,
    params: ParamsConfig,
    notifications: Option<NotificationsConfig>,
    signal_history: Option<SignalHistoryConfig>,
    signal_store: Option<SignalStoreConfig>,
}

#[derive(Debug, Deserialize, Clone)]
struct BinanceConfig {
    symbol: Option<String>,
    interval: Option<String>,
    symbols: Option<Vec<String>>,
    intervals: Option<Vec<String>>,
    default_symbol: Option<String>,
    default_interval: Option<String>,
    backfill_candles: usize,
    rest_base_url: String,
    ws_base_url: String,
    tick_stream: String,
}

#[derive(Debug, Deserialize, Clone)]
struct ServerConfig {
    host: String,
    port: u16,
}

#[derive(Debug, Deserialize, Clone)]
struct ParamsConfig {
    indicator: IndicatorConfig,
    volume_spike: VolumeSpikeConfig,
}

#[derive(Debug, Deserialize, Clone)]
struct IndicatorConfig {
    stochrsidivergence: StochRsiDivergenceConfig,
    #[serde(default)]
    stoch_kd_crossover: StochKdCrossoverConfig,
    ema: EmaConfig,
    atr: AtrConfig,
}

#[derive(Debug, Deserialize, Clone)]
struct StochRsiDivergenceConfig {
    rsi_length: usize,
    stoch_length: usize,
    smooth_k: usize,
    smooth_d: usize,
    pivot_lookback: usize,
    min_bars_between: usize,
    max_bars_between: usize,
    max_bars_from_last: usize,
}

#[derive(Debug, Deserialize, Clone)]
struct StochKdCrossoverConfig {
    enabled: bool,
    overbought: f64,
    oversold: f64,
}

impl Default for StochKdCrossoverConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            overbought: 80.0,
            oversold: 40.0,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
struct EmaConfig {
    length: usize,
}

#[derive(Debug, Deserialize, Clone)]
struct AtrConfig {
    length: usize,
}

#[derive(Debug, Deserialize, Clone)]
struct VolumeSpikeConfig {
    sma_length: usize,
    multiplier: f64,
}

#[derive(Debug, Deserialize, Clone)]
struct NotificationsConfig {
    ntfy_topic: Option<String>,
    ntfy_base_url: Option<String>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize, Clone)]
struct SignalHistoryConfig {
    max_per_market: usize,
    max_global: usize,
}

#[derive(Debug, Deserialize, Clone)]
struct SignalStoreConfig {
    path: String,
}

#[derive(Debug, Clone)]
struct Candle {
    open_time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

#[derive(Debug, Clone)]
struct MarketState {
    candles: Vec<Candle>,
    current: Option<Candle>,
    stoch_k: Vec<Option<f64>>,
    stoch_d: Vec<Option<f64>>,
    ema: Vec<Option<f64>>,
    atr: Vec<Option<f64>>,
    last_bullish_time: Option<i64>,
    last_bearish_time: Option<i64>,
    last_volume_spike_time: Option<i64>,
    last_stoch_cross_bullish_time: Option<i64>,
    last_stoch_cross_bearish_time: Option<i64>,
    signals: Vec<UiSignal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MarketKey {
    symbol: String,
    interval: String,
}

#[derive(Debug, Clone, Serialize)]
struct UiCandle {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

#[derive(Debug, Clone, Serialize)]
struct IndicatorPoint {
    time: i64,
    value: f64,
}

#[derive(Debug, Clone, Serialize)]
struct UiTick {
    time: i64,
    symbol: String,
    bid: f64,
    ask: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UiSignal {
    kind: String,
    side: String,
    time: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    detected_time: Option<i64>,
    price: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    price_line: Option<Vec<LinePoint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    osc_line: Option<Vec<LinePoint>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UiSignalEnvelope {
    symbol: String,
    interval: String,
    signal: UiSignal,
}

#[derive(Debug, Clone, Serialize)]
struct PricePrecision {
    precision: usize,
    min_move: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LinePoint {
    time: i64,
    value: f64,
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OutgoingMessage {
    Config {
        symbols: Vec<String>,
        intervals: Vec<String>,
        default_symbol: String,
        default_interval: String,
        price_precision: HashMap<String, PricePrecision>,
    },
    Snapshot {
        symbol: String,
        interval: String,
        candles: Vec<UiCandle>,
        current: Option<UiCandle>,
        stoch_k: Vec<IndicatorPoint>,
        stoch_d: Vec<IndicatorPoint>,
        ema: Vec<IndicatorPoint>,
        atr: Vec<IndicatorPoint>,
        signals: Vec<UiSignal>,
        all_signals: Vec<UiSignalEnvelope>,
    },
    Kline {
        symbol: String,
        interval: String,
        candle: UiCandle,
        is_final: bool,
    },
    Tick {
        data: UiTick,
    },
    Indicators {
        symbol: String,
        interval: String,
        stoch_k: Vec<IndicatorPoint>,
        stoch_d: Vec<IndicatorPoint>,
        ema: Vec<IndicatorPoint>,
        atr: Vec<IndicatorPoint>,
    },
    Signal {
        symbol: String,
        interval: String,
        signal: UiSignal,
    },
}

#[derive(Debug, Deserialize)]
struct ClientMessage {
    #[serde(rename = "type")]
    kind: String,
    symbol: Option<String>,
    interval: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BinanceKlineEvent {
    #[serde(rename = "k")]
    kline: BinanceKline,
}

#[derive(Debug, Deserialize)]
struct BinanceKline {
    #[serde(rename = "t")]
    open_time: i64,
    #[serde(rename = "o")]
    open: String,
    #[serde(rename = "h")]
    high: String,
    #[serde(rename = "l")]
    low: String,
    #[serde(rename = "c")]
    close: String,
    #[serde(rename = "v")]
    volume: String,
    #[serde(rename = "x")]
    is_final: bool,
}

#[derive(Debug, Deserialize)]
struct BinanceBookTicker {
    #[serde(rename = "E")]
    event_time: i64,
    #[serde(rename = "b")]
    best_bid: String,
    #[serde(rename = "a")]
    best_ask: String,
}

#[derive(Debug)]
enum Event {
    Kline {
        symbol: String,
        interval: String,
        event: BinanceKlineEvent,
    },
    BookTicker {
        symbol: String,
        event: BinanceBookTicker,
    },
}

#[derive(Clone)]
struct AppState {
    state: Arc<RwLock<HashMap<MarketKey, MarketState>>>,
    broadcaster: broadcast::Sender<String>,
    indicator_config: Arc<StochRsiDivergenceConfig>,
    ema_config: Arc<EmaConfig>,
    atr_config: Arc<AtrConfig>,
    symbols: Arc<Vec<String>>,
    intervals: Arc<Vec<String>>,
    default_symbol: Arc<String>,
    default_interval: Arc<String>,
    symbol_to_stream: Arc<HashMap<String, String>>,
    stream_to_symbol: Arc<HashMap<String, String>>,
    notifications: Arc<NotificationsConfig>,
    signal_history: Arc<SignalHistoryConfig>,
    price_precision: Arc<HashMap<String, PricePrecision>>,
    signal_store_path: Option<PathBuf>,
    signal_store_lock: Arc<Mutex<()>>,
    http_client: Arc<reqwest::Client>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let args = Args::parse();
    let config_path = resolve_config_path(&args.config)?;
    let config = load_config(&config_path)?;
    info!("Using config: {}", config_path.display());
    let resolved = resolve_markets(&config.binance)?;
    let stream_symbols = resolved
        .symbols
        .iter()
        .filter_map(|symbol| resolved.symbol_to_stream.get(symbol))
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let price_precision =
        match fetch_price_precisions(&config.binance, &resolved.stream_to_symbol, &stream_symbols)
            .await
        {
            Ok(map) => map,
            Err(err) => {
                warn!("Failed to fetch price precision: {err:?}");
                default_price_precision_map(&resolved)
            }
        };
    let signal_history = config
        .signal_history
        .clone()
        .unwrap_or_else(default_signal_history);
    let signal_store_path = resolve_signal_store_path(&config_path, config.signal_store.as_ref());
    let persisted_signals = match signal_store_path.as_deref() {
        Some(path) => match load_signal_store(path) {
            Ok(signals) => signals,
            Err(err) => {
                warn!("Failed to load signal store: {err:?}");
                Vec::new()
            }
        },
        None => Vec::new(),
    };

    let mut states = HashMap::new();
    for symbol in &resolved.symbols {
        let stream_symbol = resolved
            .symbol_to_stream
            .get(symbol)
            .ok_or_else(|| anyhow::anyhow!("Missing stream symbol for {symbol}"))?;
        for interval in &resolved.intervals {
            let mut backfill = fetch_backfill(&config.binance, stream_symbol, interval).await?;
            let current = backfill.pop();
            let mut state = MarketState {
                candles: backfill,
                current,
                stoch_k: Vec::new(),
                stoch_d: Vec::new(),
                ema: Vec::new(),
                atr: Vec::new(),
                last_bullish_time: None,
                last_bearish_time: None,
                last_volume_spike_time: None,
                last_stoch_cross_bullish_time: None,
                last_stoch_cross_bearish_time: None,
                signals: Vec::new(),
            };
            update_indicators(
                &mut state,
                &config.params.indicator.stochrsidivergence,
                &config.params.indicator.ema,
                &config.params.indicator.atr,
            );
            states.insert(
                MarketKey {
                    symbol: stream_symbol.clone(),
                    interval: interval.clone(),
                },
                state,
            );
        }
    }

    if !persisted_signals.is_empty() {
        let mut missing = 0usize;
        for envelope in persisted_signals {
            let stream_symbol = resolved
                .symbol_to_stream
                .get(&envelope.symbol)
                .cloned()
                .unwrap_or_else(|| normalize_symbol(&envelope.symbol));
            let key = MarketKey {
                symbol: stream_symbol,
                interval: envelope.interval.clone(),
            };
            if let Some(market) = states.get_mut(&key) {
                market.signals.push(envelope.signal);
            } else {
                missing += 1;
            }
        }
        for market in states.values_mut() {
            initialize_signal_state(market, &signal_history);
        }
        if missing > 0 {
            warn!("Loaded signals for {missing} unknown markets");
        }
    }

    let (broadcaster, _) = broadcast::channel(100);
    let app_state = AppState {
        state: Arc::new(RwLock::new(states)),
        broadcaster: broadcaster.clone(),
        indicator_config: Arc::new(config.params.indicator.stochrsidivergence.clone()),
        ema_config: Arc::new(config.params.indicator.ema.clone()),
        atr_config: Arc::new(config.params.indicator.atr.clone()),
        symbols: Arc::new(resolved.symbols.clone()),
        intervals: Arc::new(resolved.intervals.clone()),
        default_symbol: Arc::new(resolved.default_symbol.clone()),
        default_interval: Arc::new(resolved.default_interval.clone()),
        symbol_to_stream: Arc::new(resolved.symbol_to_stream.clone()),
        stream_to_symbol: Arc::new(resolved.stream_to_symbol.clone()),
        notifications: Arc::new(config.notifications.clone().unwrap_or(NotificationsConfig {
            ntfy_topic: None,
            ntfy_base_url: None,
            enabled: None,
        })),
        signal_history: Arc::new(signal_history),
        price_precision: Arc::new(price_precision),
        signal_store_path,
        signal_store_lock: Arc::new(Mutex::new(())),
        http_client: Arc::new(reqwest::Client::new()),
    };

    let startup_state = app_state.clone();
    tokio::spawn(async move {
        if let Err(err) = send_startup_notification(&startup_state).await {
            warn!("Startup notification failed: {err:?}");
        }
    });

    let server_config = config.server.clone();
    let server_state = app_state.clone();
    tokio::spawn(async move {
        if let Err(err) = run_ws_server(server_config, server_state).await {
            error!("WS server error: {err:?}");
        }
    });

    let (event_tx, mut event_rx) = mpsc::channel::<Event>(200);
    let mut ticker_symbols = HashSet::new();
    for symbol in &resolved.symbols {
        let stream_symbol = resolved
            .symbol_to_stream
            .get(symbol)
            .ok_or_else(|| anyhow::anyhow!("Missing stream symbol for {symbol}"))?
            .clone();
        ticker_symbols.insert(stream_symbol.clone());
        for interval in &resolved.intervals {
            let kline_url = format!(
                "{}/ws/{}@kline_{}",
                config.binance.ws_base_url,
                stream_symbol.to_lowercase(),
                interval
            );
            let kline_tx = event_tx.clone();
            let symbol_clone = stream_symbol.clone();
            let interval_clone = interval.clone();
            tokio::spawn(async move {
                stream_kline(kline_url, kline_tx, symbol_clone, interval_clone).await
            });
        }
    }

    for stream_symbol in ticker_symbols {
        let book_ticker_url = format!(
            "{}/ws/{}@{}",
            config.binance.ws_base_url,
            stream_symbol.to_lowercase(),
            config.binance.tick_stream
        );
        let ticker_tx = event_tx.clone();
        tokio::spawn(
            async move { stream_book_ticker(book_ticker_url, ticker_tx, stream_symbol).await },
        );
    }

    while let Some(event) = event_rx.recv().await {
        handle_event(event, &config, &app_state).await;
    }

    Ok(())
}

fn resolve_config_path(config_arg: &str) -> anyhow::Result<PathBuf> {
    let path = PathBuf::from(config_arg);
    if path.exists() {
        return Ok(path);
    }
    let parent = Path::new("..").join(config_arg);
    if parent.exists() {
        return Ok(parent);
    }
    Ok(path)
}

fn load_config(path: &Path) -> anyhow::Result<Config> {
    let contents = std::fs::read_to_string(path)?;
    let config = serde_json::from_str::<Config>(&contents)?;
    Ok(config)
}

fn resolve_signal_store_path(
    config_path: &Path,
    store: Option<&SignalStoreConfig>,
) -> Option<PathBuf> {
    let store = store?;
    let raw = PathBuf::from(&store.path);
    if raw.is_absolute() {
        return Some(raw);
    }
    let base = config_path.parent().unwrap_or_else(|| Path::new("."));
    Some(base.join(raw))
}

fn load_signal_store(path: &Path) -> anyhow::Result<Vec<UiSignalEnvelope>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let file = std::fs::File::open(path)?;
    let reader = std::io::BufReader::new(file);
    let mut signals = Vec::new();
    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<UiSignalEnvelope>(trimmed) {
            Ok(signal) => signals.push(signal),
            Err(err) => warn!("Skipping invalid signal line: {err:?}"),
        }
    }
    Ok(signals)
}

fn default_price_precision() -> PricePrecision {
    PricePrecision {
        precision: 2,
        min_move: 0.01,
    }
}

fn default_price_precision_map(resolved: &ResolvedMarkets) -> HashMap<String, PricePrecision> {
    let mut map = HashMap::new();
    for symbol in &resolved.symbols {
        map.insert(symbol.clone(), default_price_precision());
    }
    map
}

fn default_signal_history() -> SignalHistoryConfig {
    SignalHistoryConfig {
        max_per_market: 200,
        max_global: 500,
    }
}

fn normalize_symbol(symbol: &str) -> String {
    symbol
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_uppercase()
}

struct ResolvedMarkets {
    symbols: Vec<String>,
    intervals: Vec<String>,
    default_symbol: String,
    default_interval: String,
    symbol_to_stream: HashMap<String, String>,
    stream_to_symbol: HashMap<String, String>,
}

fn resolve_markets(config: &BinanceConfig) -> anyhow::Result<ResolvedMarkets> {
    let mut symbols = if let Some(list) = &config.symbols {
        list.clone()
    } else if let Some(symbol) = &config.symbol {
        vec![symbol.clone()]
    } else {
        Vec::new()
    };

    if symbols.is_empty() {
        return Err(anyhow::anyhow!("No symbols configured"));
    }

    let mut intervals = if let Some(list) = &config.intervals {
        list.clone()
    } else if let Some(interval) = &config.interval {
        vec![interval.clone()]
    } else {
        Vec::new()
    };

    if intervals.is_empty() {
        return Err(anyhow::anyhow!("No intervals configured"));
    }

    let default_symbol = config
        .default_symbol
        .clone()
        .or_else(|| symbols.first().cloned())
        .ok_or_else(|| anyhow::anyhow!("Missing default symbol"))?;
    if !symbols.contains(&default_symbol) {
        symbols.push(default_symbol.clone());
    }

    let default_interval = config
        .default_interval
        .clone()
        .or_else(|| intervals.first().cloned())
        .ok_or_else(|| anyhow::anyhow!("Missing default interval"))?;
    if !intervals.contains(&default_interval) {
        intervals.push(default_interval.clone());
    }

    let mut symbol_to_stream = HashMap::new();
    let mut stream_to_symbol = HashMap::new();
    for symbol in &symbols {
        let stream = normalize_symbol(symbol);
        symbol_to_stream.insert(symbol.clone(), stream.clone());
        stream_to_symbol.insert(stream, symbol.clone());
    }

    Ok(ResolvedMarkets {
        symbols,
        intervals,
        default_symbol,
        default_interval,
        symbol_to_stream,
        stream_to_symbol,
    })
}

async fn run_ws_server(config: ServerConfig, state: AppState) -> anyhow::Result<()> {
    let addr: SocketAddr = format!("{}:{}", config.host, config.port).parse()?;
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);
    let app = Router::new()
        .route("/ws", get(ws_handler))
        .with_state(state)
        .layer(cors);

    info!("UI websocket listening on ws://{}/ws", addr);
    let listener = TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl axum::response::IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    let config_msg = OutgoingMessage::Config {
        symbols: state.symbols.as_ref().clone(),
        intervals: state.intervals.as_ref().clone(),
        default_symbol: state.default_symbol.as_ref().clone(),
        default_interval: state.default_interval.as_ref().clone(),
        price_precision: state.price_precision.as_ref().clone(),
    };
    if send_json(&mut socket, &config_msg).await.is_err() {
        return;
    }
    if let Ok(Some(snapshot)) = build_snapshot(
        &state,
        state.default_symbol.as_ref(),
        state.default_interval.as_ref(),
    )
    .await
    {
        if send_json(&mut socket, &snapshot).await.is_err() {
            return;
        }
    }

    let mut rx = state.broadcaster.subscribe();
    loop {
        tokio::select! {
            msg = rx.recv() => {
                match msg {
                    Ok(text) => {
                        if socket.send(AxumMessage::Text(text)).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(count)) => {
                        warn!("UI client lagged; dropped {count} messages");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.next() => {
                match incoming {
                    Some(Ok(AxumMessage::Close(_))) | None => break,
                    Some(Ok(AxumMessage::Text(text))) => {
                        if let Ok(message) = serde_json::from_str::<ClientMessage>(&text) {
                            if message.kind == "snapshot_request" {
                                let symbol = message
                                    .symbol
                                    .as_deref()
                                    .unwrap_or(state.default_symbol.as_ref());
                                let interval = message
                                    .interval
                                    .as_deref()
                                    .unwrap_or(state.default_interval.as_ref());
                                if let Ok(Some(snapshot)) =
                                    build_snapshot(&state, symbol, interval).await
                                {
                                    if send_json(&mut socket, &snapshot).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        warn!("Websocket error: {err:?}");
                        break;
                    }
                }
            }
        }
    }
}

async fn build_snapshot(
    state: &AppState,
    symbol: &str,
    interval: &str,
) -> anyhow::Result<Option<OutgoingMessage>> {
    let stream_symbol = state
        .symbol_to_stream
        .get(symbol)
        .cloned()
        .unwrap_or_else(|| normalize_symbol(symbol));
    let key = MarketKey {
        symbol: stream_symbol.clone(),
        interval: interval.to_string(),
    };
    let locked = state.state.read().await;
    let market = match locked.get(&key) {
        Some(market) => market,
        None => {
            warn!("Snapshot requested for unknown market {symbol} {interval}");
            return Ok(None);
        }
    };
    let mut snapshot_candles = market.candles.clone();
    if let Some(current) = &market.current {
        snapshot_candles.push(current.clone());
    }
    let (stoch_k_series, stoch_d_series) =
        compute_stoch_series(&snapshot_candles, &state.indicator_config);
    let ema_series = compute_ema_series(&snapshot_candles, state.ema_config.length);
    let atr_series = compute_atr_series(&snapshot_candles, state.atr_config.length);
    let candles = snapshot_candles.iter().map(to_ui_candle).collect();
    let current = market.current.as_ref().map(to_ui_candle);
    let stoch_k = build_indicator_points(&snapshot_candles, &stoch_k_series);
    let stoch_d = build_indicator_points(&snapshot_candles, &stoch_d_series);
    let ema = build_indicator_points(&snapshot_candles, &ema_series);
    let atr = build_indicator_points(&snapshot_candles, &atr_series);
    let display_symbol = state
        .stream_to_symbol
        .get(&stream_symbol)
        .cloned()
        .unwrap_or_else(|| symbol.to_string());

    let mut all_signals = Vec::new();
    for (key, market_state) in locked.iter() {
        let display = state
            .stream_to_symbol
            .get(&key.symbol)
            .cloned()
            .unwrap_or_else(|| key.symbol.clone());
        for signal in &market_state.signals {
            all_signals.push(UiSignalEnvelope {
                symbol: display.clone(),
                interval: key.interval.clone(),
                signal: signal.clone(),
            });
        }
    }
    all_signals.sort_by(|a, b| signal_sort_time(&b.signal).cmp(&signal_sort_time(&a.signal)));
    let max_global = state.signal_history.max_global;
    if max_global > 0 && all_signals.len() > max_global {
        all_signals.truncate(max_global);
    }

    Ok(Some(OutgoingMessage::Snapshot {
        symbol: display_symbol,
        interval: interval.to_string(),
        candles,
        current,
        stoch_k,
        stoch_d,
        ema,
        atr,
        signals: market.signals.clone(),
        all_signals,
    }))
}

fn to_ui_candle(candle: &Candle) -> UiCandle {
    UiCandle {
        time: candle.open_time / 1000,
        open: candle.open,
        high: candle.high,
        low: candle.low,
        close: candle.close,
        volume: candle.volume,
    }
}

fn build_indicator_points(candles: &[Candle], series: &[Option<f64>]) -> Vec<IndicatorPoint> {
    candles
        .iter()
        .zip(series.iter())
        .filter_map(|(candle, value)| {
            value.map(|value| IndicatorPoint {
                time: candle.open_time / 1000,
                value,
            })
        })
        .collect()
}

fn signal_sort_time(signal: &UiSignal) -> i64 {
    signal.detected_time.unwrap_or(signal.time)
}

fn initialize_signal_state(market: &mut MarketState, history: &SignalHistoryConfig) {
    if market.signals.is_empty() {
        return;
    }
    market.signals.sort_by_key(signal_sort_time);
    if history.max_per_market > 0 && market.signals.len() > history.max_per_market {
        let drop_count = market.signals.len() - history.max_per_market;
        market.signals.drain(0..drop_count);
    }
    market.last_bullish_time = market
        .signals
        .iter()
        .filter(|signal| signal.side == "LONG")
        .map(|signal| signal.time)
        .max();
    market.last_bearish_time = market
        .signals
        .iter()
        .filter(|signal| signal.side == "SHORT")
        .map(|signal| signal.time)
        .max();
    market.last_volume_spike_time = market
        .signals
        .iter()
        .filter(|signal| signal.kind == "volume_spike")
        .map(|signal| signal.time)
        .max();
    market.last_stoch_cross_bullish_time = market
        .signals
        .iter()
        .filter(|signal| {
            signal.side == "LONG" && signal.kind == "stoch_kd_bullish_cross_oversold"
        })
        .map(|signal| signal.time)
        .max();
    market.last_stoch_cross_bearish_time = market
        .signals
        .iter()
        .filter(|signal| {
            signal.side == "SHORT" && signal.kind == "stoch_kd_bearish_cross_overbought"
        })
        .map(|signal| signal.time)
        .max();
}

async fn send_json(socket: &mut WebSocket, msg: &OutgoingMessage) -> anyhow::Result<()> {
    let json = serde_json::to_string(msg)?;
    socket.send(AxumMessage::Text(json)).await?;
    Ok(())
}

async fn fetch_backfill(
    config: &BinanceConfig,
    symbol: &str,
    interval: &str,
) -> anyhow::Result<Vec<Candle>> {
    let url = format!(
        "{}/fapi/v1/klines?symbol={}&interval={}&limit={}",
        config.rest_base_url, symbol, interval, config.backfill_candles
    );
    let response = reqwest::get(&url).await?.error_for_status()?;
    let data: Vec<Vec<serde_json::Value>> = response.json().await?;
    let mut candles = Vec::with_capacity(data.len());
    for entry in data {
        if entry.len() < 7 {
            continue;
        }
        let open_time = entry[0].as_i64().unwrap_or_default();
        let open = parse_f64(&entry[1]).unwrap_or_default();
        let high = parse_f64(&entry[2]).unwrap_or_default();
        let low = parse_f64(&entry[3]).unwrap_or_default();
        let close = parse_f64(&entry[4]).unwrap_or_default();
        let volume = parse_f64(&entry[5]).unwrap_or_default();
        candles.push(Candle {
            open_time,
            open,
            high,
            low,
            close,
            volume,
        });
    }
    info!("Fetched {} candles", candles.len());
    Ok(candles)
}

#[derive(Debug, Deserialize)]
struct ExchangeInfo {
    symbols: Vec<ExchangeSymbol>,
}

#[derive(Debug, Deserialize)]
struct ExchangeSymbol {
    symbol: String,
    #[serde(rename = "pricePrecision")]
    price_precision: Option<usize>,
    filters: Vec<ExchangeFilter>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "filterType")]
enum ExchangeFilter {
    #[serde(rename = "PRICE_FILTER")]
    PriceFilter {
        #[serde(rename = "tickSize")]
        tick_size: String,
    },
    #[serde(other)]
    Other,
}

async fn fetch_price_precisions(
    config: &BinanceConfig,
    stream_to_symbol: &HashMap<String, String>,
    stream_symbols: &[String],
) -> anyhow::Result<HashMap<String, PricePrecision>> {
    if stream_symbols.is_empty() {
        return Ok(HashMap::new());
    }
    let symbols_json = serde_json::to_string(stream_symbols)?;
    let url = format!("{}/fapi/v1/exchangeInfo", config.rest_base_url);
    let client = reqwest::Client::new();
    let response = client
        .get(&url)
        .query(&[("symbols", symbols_json)])
        .send()
        .await?
        .error_for_status()?;
    let info: ExchangeInfo = response.json().await?;
    let mut map = HashMap::new();
    for entry in info.symbols {
        let display = stream_to_symbol
            .get(&entry.symbol)
            .cloned()
            .unwrap_or_else(|| entry.symbol.clone());
        let precision = parse_price_precision(&entry).unwrap_or_else(default_price_precision);
        map.insert(display, precision);
    }
    for display in stream_to_symbol.values() {
        map.entry(display.clone())
            .or_insert_with(default_price_precision);
    }
    Ok(map)
}

fn parse_price_precision(symbol: &ExchangeSymbol) -> Option<PricePrecision> {
    let mut precision = symbol.price_precision;
    let mut min_move = None;
    for filter in &symbol.filters {
        if let ExchangeFilter::PriceFilter { tick_size } = filter {
            if let Some(parsed) = precision_from_tick_size(tick_size) {
                precision = Some(parsed);
            }
            if let Ok(value) = tick_size.parse::<f64>() {
                min_move = Some(value);
            }
        }
    }
    let precision = precision?;
    let min_move = min_move.unwrap_or_else(|| 1.0 / 10_f64.powi(precision as i32));
    Some(PricePrecision {
        precision,
        min_move,
    })
}

fn precision_from_tick_size(tick_size: &str) -> Option<usize> {
    let mut trimmed = tick_size.trim().to_string();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('.') {
        while trimmed.ends_with('0') {
            trimmed.pop();
        }
        if trimmed.ends_with('.') {
            trimmed.pop();
        }
    }
    let decimals = match trimmed.split_once('.') {
        Some((_, frac)) => frac.len(),
        None => 0,
    };
    Some(decimals)
}

fn parse_f64(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::String(s) => s.parse().ok(),
        serde_json::Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

async fn stream_kline(url: String, sender: mpsc::Sender<Event>, symbol: String, interval: String) {
    stream_binance(url, sender, StreamKind::Kline { symbol, interval }).await
}

async fn stream_book_ticker(url: String, sender: mpsc::Sender<Event>, symbol: String) {
    stream_binance(url, sender, StreamKind::BookTicker { symbol }).await
}

enum StreamKind {
    Kline { symbol: String, interval: String },
    BookTicker { symbol: String },
}

async fn stream_binance(url: String, sender: mpsc::Sender<Event>, kind: StreamKind) {
    loop {
        info!("Connecting to {url}");
        match connect_async(&url).await {
            Ok((ws, _)) => {
                let (_, mut read) = ws.split();
                while let Some(message) = read.next().await {
                    match message {
                        Ok(TungsteniteMessage::Text(text)) => {
                            let event = match &kind {
                                StreamKind::Kline { symbol, interval } => {
                                    serde_json::from_str::<BinanceKlineEvent>(&text)
                                        .map(|event| Event::Kline {
                                            symbol: symbol.clone(),
                                            interval: interval.clone(),
                                            event,
                                        })
                                        .map_err(|err| {
                                            warn!("Failed to parse kline: {err:?}");
                                            err
                                        })
                                }
                                StreamKind::BookTicker { symbol } => {
                                    serde_json::from_str::<BinanceBookTicker>(&text)
                                        .map(|event| Event::BookTicker {
                                            symbol: symbol.clone(),
                                            event,
                                        })
                                        .map_err(|err| {
                                            warn!("Failed to parse bookTicker: {err:?}");
                                            err
                                        })
                                }
                            };
                            if let Ok(event) = event {
                                if sender.send(event).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Ok(TungsteniteMessage::Ping(_)) | Ok(TungsteniteMessage::Pong(_)) => {}
                        Ok(TungsteniteMessage::Close(_)) => break,
                        Ok(_) => {}
                        Err(err) => {
                            warn!("Websocket read error: {err:?}");
                            break;
                        }
                    }
                }
            }
            Err(err) => {
                warn!("Failed to connect: {err:?}");
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn handle_event(event: Event, config: &Config, state: &AppState) {
    match event {
        Event::Kline {
            symbol,
            interval,
            event: kline_event,
        } => {
            let kline = kline_event.kline;
            let candle = Candle {
                open_time: kline.open_time,
                open: kline.open.parse().unwrap_or_default(),
                high: kline.high.parse().unwrap_or_default(),
                low: kline.low.parse().unwrap_or_default(),
                close: kline.close.parse().unwrap_or_default(),
                volume: kline.volume.parse().unwrap_or_default(),
            };
            let display_symbol = state
                .stream_to_symbol
                .get(&symbol)
                .cloned()
                .unwrap_or_else(|| symbol.clone());
            let key = MarketKey {
                symbol: symbol.clone(),
                interval: interval.clone(),
            };
            if kline.is_final {
                let (indicators_msg, signals) = {
                    let mut locked = state.state.write().await;
                    let market = match locked.get_mut(&key) {
                        Some(market) => market,
                        None => {
                            warn!("Received kline for unknown market {display_symbol} {interval}");
                            return;
                        }
                    };
                    market.current = None;
                    match market.candles.last_mut() {
                        Some(last) if last.open_time == candle.open_time => {
                            *last = candle.clone();
                        }
                        _ => market.candles.push(candle.clone()),
                    }
                    trim_candles(&mut market.candles, config.binance.backfill_candles);
                    update_indicators(
                        market,
                        &config.params.indicator.stochrsidivergence,
                        &config.params.indicator.ema,
                        &config.params.indicator.atr,
                    );
                    let signals =
                        detect_signals(market, &config.params, state.signal_history.as_ref());
                    let stoch_k = build_indicator_points(&market.candles, &market.stoch_k);
                    let stoch_d = build_indicator_points(&market.candles, &market.stoch_d);
                    let ema = build_indicator_points(&market.candles, &market.ema);
                    let atr = build_indicator_points(&market.candles, &market.atr);
                    (
                        OutgoingMessage::Indicators {
                            symbol: display_symbol.clone(),
                            interval: interval.clone(),
                            stoch_k,
                            stoch_d,
                            ema,
                            atr,
                        },
                        signals,
                    )
                };

                broadcast_json(
                    &state.broadcaster,
                    OutgoingMessage::Kline {
                        symbol: display_symbol.clone(),
                        interval: interval.clone(),
                        candle: to_ui_candle(&candle),
                        is_final: true,
                    },
                );
                broadcast_json(&state.broadcaster, indicators_msg);
                for signal in signals {
                    broadcast_json(
                        &state.broadcaster,
                        OutgoingMessage::Signal {
                            symbol: display_symbol.clone(),
                            interval: interval.clone(),
                            signal: signal.clone(),
                        },
                    );
                    let notify_signal = signal.clone();
                    let notify_symbol = display_symbol.clone();
                    let notify_interval = interval.clone();
                    let notify_state = state.clone();
                    tokio::spawn(async move {
                        if let Err(err) = send_notification(
                            &notify_state,
                            notify_symbol,
                            notify_interval,
                            notify_signal,
                        )
                        .await
                        {
                            warn!("Notification failed: {err:?}");
                        }
                    });
                    if state.signal_store_path.is_some() {
                        let persist_state = state.clone();
                        let persist_symbol = display_symbol.clone();
                        let persist_interval = interval.clone();
                        let persist_signal = signal;
                        tokio::spawn(async move {
                            if let Err(err) = persist_signal_to_store(
                                &persist_state,
                                persist_symbol,
                                persist_interval,
                                persist_signal,
                            )
                            .await
                            {
                                warn!("Signal store write failed: {err:?}");
                            }
                        });
                    }
                }
            } else {
                {
                    let mut locked = state.state.write().await;
                    if let Some(market) = locked.get_mut(&key) {
                        market.current = Some(candle.clone());
                    } else {
                        warn!("Received kline for unknown market {display_symbol} {interval}");
                        return;
                    }
                }
                broadcast_json(
                    &state.broadcaster,
                    OutgoingMessage::Kline {
                        symbol: display_symbol.clone(),
                        interval: interval.clone(),
                        candle: to_ui_candle(&candle),
                        is_final: false,
                    },
                );
            }
        }
        Event::BookTicker {
            symbol,
            event: ticker,
        } => {
            let display_symbol = state
                .stream_to_symbol
                .get(&symbol)
                .cloned()
                .unwrap_or_else(|| symbol.clone());
            let tick = UiTick {
                time: ticker.event_time / 1000,
                symbol: display_symbol,
                bid: ticker.best_bid.parse().unwrap_or_default(),
                ask: ticker.best_ask.parse().unwrap_or_default(),
            };
            broadcast_json(&state.broadcaster, OutgoingMessage::Tick { data: tick });
        }
    }
}

fn trim_candles(candles: &mut Vec<Candle>, max_len: usize) {
    if candles.len() > max_len {
        let drop_count = candles.len() - max_len;
        candles.drain(0..drop_count);
    }
}

fn broadcast_json(sender: &broadcast::Sender<String>, msg: OutgoingMessage) {
    if let Ok(text) = serde_json::to_string(&msg) {
        let _ = sender.send(text);
    }
}

async fn send_notification(
    state: &AppState,
    symbol: String,
    interval: String,
    signal: UiSignal,
) -> anyhow::Result<()> {
    let (title, body) = format_signal_message(&symbol, &interval, &signal);
    post_notification(state, title, body).await
}

async fn send_startup_notification(state: &AppState) -> anyhow::Result<()> {
    let (title, body) = format_startup_message(state);
    post_notification(state, title, body).await
}

fn current_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn format_signal_message(symbol: &str, interval: &str, signal: &UiSignal) -> (String, String) {
    let time = signal.detected_time.unwrap_or(signal.time);
    let title = format!("Signal {} {} {}", symbol, signal.side, signal.kind);
    let body = format!(
        "Signal: {side} ({kind})\nMarket: {symbol} {interval}\nPrice: {price:.4}\nTime (unix): {time}",
        side = signal.side,
        kind = signal.kind,
        symbol = symbol,
        interval = interval,
        price = signal.price,
        time = time
    );
    (title, body)
}

fn format_startup_message(state: &AppState) -> (String, String) {
    let symbols = state.symbols.join(", ");
    let intervals = state.intervals.join(", ");
    let time = current_unix_timestamp();
    let title = format!("Startup");
    let body = format!(
        "Time (unix): {time}\nSymbols: {symbols}\nIntervals: {intervals}\nDefault: {default_symbol} {default_interval}",
        time = time,
        symbols = symbols,
        intervals = intervals,
        default_symbol = state.default_symbol,
        default_interval = state.default_interval
    );
    (title, body)
}

async fn post_notification(state: &AppState, title: String, body: String) -> anyhow::Result<()> {
    let enabled = state.notifications.enabled.unwrap_or(true);
    let topic = match state.notifications.ntfy_topic.as_ref() {
        Some(topic) if !topic.trim().is_empty() => topic.trim().to_string(),
        _ => return Ok(()),
    };
    if !enabled {
        return Ok(());
    }
    let base_url = state
        .notifications
        .ntfy_base_url
        .as_deref()
        .unwrap_or("https://ntfy.sh")
        .trim_end_matches('/');
    let url = format!("{}/{}/{}/{}", base_url, topic, title, body);
    state
        .http_client
        .get(url)
        .send()
        .await?
    .error_for_status()?;
    Ok(())
}

async fn persist_signal_to_store(
    state: &AppState,
    symbol: String,
    interval: String,
    signal: UiSignal,
) -> anyhow::Result<()> {
    let path = match state.signal_store_path.as_ref() {
        Some(path) => path,
        None => return Ok(()),
    };
    let envelope = UiSignalEnvelope {
        symbol,
        interval,
        signal,
    };
    let line = serde_json::to_string(&envelope)?;
    let _guard = state.signal_store_lock.lock().await;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    let payload = format!("{line}\n");
    file.write_all(payload.as_bytes())?;
    Ok(())
}

fn update_indicators(
    state: &mut MarketState,
    stoch_config: &StochRsiDivergenceConfig,
    ema_config: &EmaConfig,
    atr_config: &AtrConfig,
) {
    let (k, d) = compute_stoch_series(&state.candles, stoch_config);
    state.stoch_k = k;
    state.stoch_d = d;
    state.ema = compute_ema_series(&state.candles, ema_config.length);
    state.atr = compute_atr_series(&state.candles, atr_config.length);
}

fn compute_stoch_series(
    candles: &[Candle],
    config: &StochRsiDivergenceConfig,
) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let rsi = compute_rsi(&closes, config.rsi_length);
    let stoch_rsi = compute_stoch_rsi(&rsi, config.stoch_length);
    let k = sma(&stoch_rsi, config.smooth_k);
    let d = sma(&k, config.smooth_d);
    let k = k.into_iter().map(|v| v.map(|v| v * 100.0)).collect();
    let d = d.into_iter().map(|v| v.map(|v| v * 100.0)).collect();
    (k, d)
}

fn compute_ema_series(candles: &[Candle], length: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; candles.len()];
    if length == 0 || candles.len() < length {
        return out;
    }
    let mut sum = 0.0;
    for i in 0..candles.len() {
        sum += candles[i].close;
        if i + 1 == length {
            let mut ema = sum / length as f64;
            out[i] = Some(ema);
            let multiplier = 2.0 / (length as f64 + 1.0);
            for j in (i + 1)..candles.len() {
                ema = (candles[j].close - ema) * multiplier + ema;
                out[j] = Some(ema);
            }
            break;
        }
    }
    out
}

fn compute_atr_series(candles: &[Candle], length: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; candles.len()];
    if length == 0 || candles.len() < length + 1 {
        return out;
    }
    let mut tr_values = Vec::with_capacity(candles.len());
    tr_values.push(candles[0].high - candles[0].low);
    for i in 1..candles.len() {
        let high = candles[i].high;
        let low = candles[i].low;
        let prev_close = candles[i - 1].close;
        let tr = (high - low)
            .max((high - prev_close).abs())
            .max((low - prev_close).abs());
        tr_values.push(tr);
    }
    let mut sum = 0.0;
    for i in 0..length {
        sum += tr_values[i];
    }
    let mut atr = sum / length as f64;
    out[length - 1] = Some(atr);
    for i in length..candles.len() {
        atr = (atr * (length as f64 - 1.0) + tr_values[i]) / length as f64;
        out[i] = Some(atr);
    }
    out
}

fn compute_rsi(closes: &[f64], length: usize) -> Vec<Option<f64>> {
    let mut rsi = vec![None; closes.len()];
    if closes.len() <= length || length == 0 {
        return rsi;
    }
    let mut gains = 0.0;
    let mut losses = 0.0;
    for i in 1..=length {
        let diff = closes[i] - closes[i - 1];
        if diff >= 0.0 {
            gains += diff;
        } else {
            losses -= diff;
        }
    }
    let mut avg_gain = gains / length as f64;
    let mut avg_loss = losses / length as f64;
    rsi[length] = Some(rsi_value(avg_gain, avg_loss));
    for i in (length + 1)..closes.len() {
        let diff = closes[i] - closes[i - 1];
        let gain = diff.max(0.0);
        let loss = (-diff).max(0.0);
        avg_gain = (avg_gain * (length as f64 - 1.0) + gain) / length as f64;
        avg_loss = (avg_loss * (length as f64 - 1.0) + loss) / length as f64;
        rsi[i] = Some(rsi_value(avg_gain, avg_loss));
    }
    rsi
}

fn rsi_value(avg_gain: f64, avg_loss: f64) -> f64 {
    if avg_loss == 0.0 {
        return 100.0;
    }
    if avg_gain == 0.0 {
        return 0.0;
    }
    let rs = avg_gain / avg_loss;
    100.0 - (100.0 / (1.0 + rs))
}

fn compute_stoch_rsi(rsi: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; rsi.len()];
    if length == 0 {
        return out;
    }
    for i in 0..rsi.len() {
        if i + 1 < length {
            continue;
        }
        let start = i + 1 - length;
        let window = &rsi[start..=i];
        if window.iter().any(|v| v.is_none()) {
            continue;
        }
        let mut min = f64::MAX;
        let mut max = f64::MIN;
        for value in window.iter().flatten() {
            min = min.min(*value);
            max = max.max(*value);
        }
        if let Some(current) = rsi[i] {
            if (max - min).abs() < f64::EPSILON {
                out[i] = Some(0.0);
            } else {
                out[i] = Some((current - min) / (max - min));
            }
        }
    }
    out
}

fn sma(series: &[Option<f64>], length: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; series.len()];
    if length == 0 {
        return out;
    }
    for i in 0..series.len() {
        if i + 1 < length {
            continue;
        }
        let start = i + 1 - length;
        let window = &series[start..=i];
        if window.iter().any(|v| v.is_none()) {
            continue;
        }
        let sum: f64 = window.iter().flatten().sum();
        out[i] = Some(sum / length as f64);
    }
    out
}

fn detect_signals(
    state: &mut MarketState,
    params: &ParamsConfig,
    history: &SignalHistoryConfig,
) -> Vec<UiSignal> {
    let mut signals = Vec::new();
    let detected_time = current_unix_timestamp();
    if state.candles.is_empty() {
        return signals;
    }

    let volume_spike = is_volume_spike(&state.candles, &params.volume_spike);
    let ema_confirm_bull = is_ema_confirmed(&state.candles, &state.ema, EmaDirection::Bullish);
    let ema_confirm_bear = is_ema_confirmed(&state.candles, &state.ema, EmaDirection::Bearish);
    if volume_spike && false {
        if let Some(last) = state.candles.last() {
            let spike_time = last.open_time / 1000;
            if state.last_volume_spike_time != Some(spike_time) {
                let signal = UiSignal {
                    kind: "volume_spike".to_string(),
                    side: "VOLUME".to_string(),
                    time: spike_time,
                    detected_time: Some(detected_time),
                    price: last.close,
                    price_line: None,
                    osc_line: None,
                };
                state.last_volume_spike_time = Some(spike_time);
                state.signals.push(signal.clone());
                signals.push(signal);
            }
        }
    }

    if let Some(mut signal) = detect_stoch_kd_crossover(
        &state.candles,
        &state.stoch_k,
        &state.stoch_d,
        &params.indicator.stoch_kd_crossover,
    ) {
        if signal.side == "LONG" {
            if state.last_stoch_cross_bullish_time != Some(signal.time) {
                signal.detected_time = Some(detected_time);
                state.last_stoch_cross_bullish_time = Some(signal.time);
                state.signals.push(signal.clone());
                signals.push(signal);
            }
        } else if signal.side == "SHORT"
            && state.last_stoch_cross_bearish_time != Some(signal.time)
        {
            signal.detected_time = Some(detected_time);
            state.last_stoch_cross_bearish_time = Some(signal.time);
            state.signals.push(signal.clone());
            signals.push(signal);
        }
    }

    for flavor in [DivergenceFlavor::Regular, DivergenceFlavor::Hidden] {
        if let Some(mut signal) = detect_divergence(
            &state.candles,
            &state.stoch_k,
            &params.indicator.stochrsidivergence,
            DivergenceKind::Bullish,
            flavor,
        ) {
            if state.last_bullish_time != Some(signal.time) && (volume_spike || ema_confirm_bull) {
                signal.kind = match flavor {
                    DivergenceFlavor::Regular => "bullish_confluence".to_string(),
                    DivergenceFlavor::Hidden => "bullish_hidden_confluence".to_string(),
                };
                signal.side = "LONG".to_string();
                signal.detected_time = Some(detected_time);
                state.last_bullish_time = Some(signal.time);
                state.signals.push(signal.clone());
                signals.push(signal);
            }
        }
    }

    for flavor in [DivergenceFlavor::Regular, DivergenceFlavor::Hidden] {
        if let Some(mut signal) = detect_divergence(
            &state.candles,
            &state.stoch_k,
            &params.indicator.stochrsidivergence,
            DivergenceKind::Bearish,
            flavor,
        ) {
            if state.last_bearish_time != Some(signal.time) && (volume_spike || ema_confirm_bear) {
                signal.kind = match flavor {
                    DivergenceFlavor::Regular => "bearish_confluence".to_string(),
                    DivergenceFlavor::Hidden => "bearish_hidden_confluence".to_string(),
                };
                signal.side = "SHORT".to_string();
                signal.detected_time = Some(detected_time);
                state.last_bearish_time = Some(signal.time);
                state.signals.push(signal.clone());
                signals.push(signal);
            }
        }
    }

    if history.max_per_market > 0 && state.signals.len() > history.max_per_market {
        let drop_count = state.signals.len() - history.max_per_market;
        state.signals.drain(0..drop_count);
    }

    signals
}

fn detect_stoch_kd_crossover(
    candles: &[Candle],
    stoch_k: &[Option<f64>],
    stoch_d: &[Option<f64>],
    config: &StochKdCrossoverConfig,
) -> Option<UiSignal> {
    if !config.enabled || candles.len() < 2 {
        return None;
    }
    if stoch_k.len() < 2 || stoch_d.len() < 2 || stoch_k.len() != stoch_d.len() {
        return None;
    }
    if config.oversold >= config.overbought {
        return None;
    }

    let last_index = candles.len().saturating_sub(1);
    let prev_index = last_index.saturating_sub(1);
    let prev_k = stoch_k.get(prev_index).and_then(|v| *v)?;
    let prev_d = stoch_d.get(prev_index).and_then(|v| *v)?;
    let curr_k = stoch_k.get(last_index).and_then(|v| *v)?;
    let curr_d = stoch_d.get(last_index).and_then(|v| *v)?;
    let zone_value = (curr_k + curr_d) / 2.0;

    let bullish_cross = prev_k <= prev_d && curr_k > curr_d && zone_value <= config.oversold;
    let bearish_cross = prev_k >= prev_d && curr_k < curr_d && zone_value >= config.overbought;

    let time = candles[last_index].open_time / 1000;
    let price = candles[last_index].close;
    if bullish_cross {
        return Some(UiSignal {
            kind: "stoch_kd_bullish_cross_oversold".to_string(),
            side: "LONG".to_string(),
            time,
            detected_time: None,
            price,
            price_line: None,
            osc_line: Some(vec![
                LinePoint {
                    time: candles[prev_index].open_time / 1000,
                    value: prev_k,
                },
                LinePoint {
                    time,
                    value: curr_k,
                },
            ]),
        });
    }
    if bearish_cross {
        return Some(UiSignal {
            kind: "stoch_kd_bearish_cross_overbought".to_string(),
            side: "SHORT".to_string(),
            time,
            detected_time: None,
            price,
            price_line: None,
            osc_line: Some(vec![
                LinePoint {
                    time: candles[prev_index].open_time / 1000,
                    value: prev_k,
                },
                LinePoint {
                    time,
                    value: curr_k,
                },
            ]),
        });
    }
    None
}

#[derive(Clone, Copy)]
enum DivergenceKind {
    Bullish,
    Bearish,
}

#[derive(Clone, Copy)]
enum DivergenceFlavor {
    Regular,
    Hidden,
}

#[derive(Clone, Copy)]
struct Pivot {
    index: usize,
    value: f64,
}

fn detect_divergence(
    candles: &[Candle],
    stoch_k: &[Option<f64>],
    config: &StochRsiDivergenceConfig,
    kind: DivergenceKind,
    flavor: DivergenceFlavor,
) -> Option<UiSignal> {
    if config.pivot_lookback == 0 || candles.len() <= config.pivot_lookback * 2 {
        return None;
    }
    let closes: Vec<f64> = candles.iter().map(|c| c.close).collect();
    let price_pivots = match kind {
        DivergenceKind::Bullish => find_pivot_lows(&closes, config.pivot_lookback),
        DivergenceKind::Bearish => find_pivot_highs(&closes, config.pivot_lookback),
    };
    let (p1, p2) = last_pivot_pair(
        &price_pivots,
        config.min_bars_between,
        config.max_bars_between,
    )?;
    let last_index = candles.len().saturating_sub(1);
    let last_confirmed_index = last_index.saturating_sub(config.pivot_lookback);
    if last_confirmed_index.saturating_sub(p2.index) > config.max_bars_from_last {
        return None;
    }

    let osc_pivots = match kind {
        DivergenceKind::Bullish => find_pivot_lows_series(stoch_k, config.pivot_lookback),
        DivergenceKind::Bearish => find_pivot_highs_series(stoch_k, config.pivot_lookback),
    };
    let max_offset = config.pivot_lookback * 2;
    let osc1 = find_nearest_pivot(&osc_pivots, p1.index, max_offset)?;
    let osc2 = find_nearest_pivot(&osc_pivots, p2.index, max_offset)?;
    let candle2 = candles.get(p2.index)?;

    let (matches_price, matches_osc) = match (kind, flavor) {
        (DivergenceKind::Bullish, DivergenceFlavor::Regular) => {
            (p2.value < p1.value, osc2.value > osc1.value)
        }
        (DivergenceKind::Bullish, DivergenceFlavor::Hidden) => {
            (p2.value > p1.value, osc2.value < osc1.value)
        }
        (DivergenceKind::Bearish, DivergenceFlavor::Regular) => {
            (p2.value > p1.value, osc2.value < osc1.value)
        }
        (DivergenceKind::Bearish, DivergenceFlavor::Hidden) => {
            (p2.value < p1.value, osc2.value > osc1.value)
        }
    };

    if matches_price && matches_osc {
        let kind_str = match (kind, flavor) {
            (DivergenceKind::Bullish, DivergenceFlavor::Regular) => "bullish_divergence",
            (DivergenceKind::Bullish, DivergenceFlavor::Hidden) => "bullish_hidden_divergence",
            (DivergenceKind::Bearish, DivergenceFlavor::Regular) => "bearish_divergence",
            (DivergenceKind::Bearish, DivergenceFlavor::Hidden) => "bearish_hidden_divergence",
        };
        let side = match kind {
            DivergenceKind::Bullish => "LONG",
            DivergenceKind::Bearish => "SHORT",
        };
        return Some(UiSignal {
            kind: kind_str.to_string(),
            side: side.to_string(),
            time: candle2.open_time / 1000,
            detected_time: None,
            price: candle2.close,
            price_line: Some(vec![
                LinePoint {
                    time: candles[p1.index].open_time / 1000,
                    value: p1.value,
                },
                LinePoint {
                    time: candles[p2.index].open_time / 1000,
                    value: p2.value,
                },
            ]),
            osc_line: Some(vec![
                LinePoint {
                    time: candles[osc1.index].open_time / 1000,
                    value: osc1.value,
                },
                LinePoint {
                    time: candles[osc2.index].open_time / 1000,
                    value: osc2.value,
                },
            ]),
        });
    }
    None
}

fn find_pivot_lows(prices: &[f64], lookback: usize) -> Vec<Pivot> {
    let mut pivots = Vec::new();
    if lookback == 0 || prices.len() <= lookback * 2 {
        return pivots;
    }
    for i in lookback..(prices.len() - lookback) {
        let price = prices[i];
        let mut is_low = true;
        for j in (i - lookback)..=(i + lookback) {
            if prices[j] < price {
                is_low = false;
                break;
            }
        }
        if is_low {
            pivots.push(Pivot {
                index: i,
                value: price,
            });
        }
    }
    pivots
}

fn find_pivot_highs(prices: &[f64], lookback: usize) -> Vec<Pivot> {
    let mut pivots = Vec::new();
    if lookback == 0 || prices.len() <= lookback * 2 {
        return pivots;
    }
    for i in lookback..(prices.len() - lookback) {
        let price = prices[i];
        let mut is_high = true;
        for j in (i - lookback)..=(i + lookback) {
            if prices[j] > price {
                is_high = false;
                break;
            }
        }
        if is_high {
            pivots.push(Pivot {
                index: i,
                value: price,
            });
        }
    }
    pivots
}

fn find_pivot_lows_series(series: &[Option<f64>], lookback: usize) -> Vec<Pivot> {
    let mut pivots = Vec::new();
    if lookback == 0 || series.len() <= lookback * 2 {
        return pivots;
    }
    for i in lookback..(series.len() - lookback) {
        let value = match series[i] {
            Some(value) => value,
            None => continue,
        };
        let mut is_low = true;
        for j in (i - lookback)..=(i + lookback) {
            match series[j] {
                Some(other) if other < value => {
                    is_low = false;
                    break;
                }
                None => {
                    is_low = false;
                    break;
                }
                _ => {}
            }
        }
        if is_low {
            pivots.push(Pivot { index: i, value });
        }
    }
    pivots
}

fn find_pivot_highs_series(series: &[Option<f64>], lookback: usize) -> Vec<Pivot> {
    let mut pivots = Vec::new();
    if lookback == 0 || series.len() <= lookback * 2 {
        return pivots;
    }
    for i in lookback..(series.len() - lookback) {
        let value = match series[i] {
            Some(value) => value,
            None => continue,
        };
        let mut is_high = true;
        for j in (i - lookback)..=(i + lookback) {
            match series[j] {
                Some(other) if other > value => {
                    is_high = false;
                    break;
                }
                None => {
                    is_high = false;
                    break;
                }
                _ => {}
            }
        }
        if is_high {
            pivots.push(Pivot { index: i, value });
        }
    }
    pivots
}

fn find_nearest_pivot(pivots: &[Pivot], index: usize, max_offset: usize) -> Option<Pivot> {
    let mut best: Option<Pivot> = None;
    let mut best_dist = usize::MAX;
    for pivot in pivots {
        let dist = if pivot.index > index {
            pivot.index - index
        } else {
            index - pivot.index
        };
        if dist <= max_offset && dist < best_dist {
            best = Some(*pivot);
            best_dist = dist;
        }
    }
    best
}

fn last_pivot_pair(pivots: &[Pivot], min_bars: usize, max_bars: usize) -> Option<(Pivot, Pivot)> {
    if pivots.len() < 2 {
        return None;
    }
    for i in (1..pivots.len()).rev() {
        let p2 = pivots[i];
        for j in (0..i).rev() {
            let p1 = pivots[j];
            let bars = p2.index.saturating_sub(p1.index);
            if bars < min_bars {
                continue;
            }
            if bars > max_bars {
                break;
            }
            return Some((p1, p2));
        }
    }
    None
}

enum EmaDirection {
    Bullish,
    Bearish,
}

fn is_ema_confirmed(candles: &[Candle], ema: &[Option<f64>], direction: EmaDirection) -> bool {
    let last = match candles.last() {
        Some(last) => last,
        None => return false,
    };
    let ema_value = match ema.last().and_then(|value| *value) {
        Some(value) => value,
        None => return false,
    };
    match direction {
        EmaDirection::Bullish => last.close > ema_value,
        EmaDirection::Bearish => last.close < ema_value,
    }
}

fn is_volume_spike(candles: &[Candle], config: &VolumeSpikeConfig) -> bool {
    if candles.len() < config.sma_length || config.sma_length == 0 {
        return false;
    }
    let start = candles.len() - config.sma_length;
    let window = &candles[start..];
    let sum: f64 = window.iter().map(|c| c.volume).sum();
    let avg = sum / config.sma_length as f64;
    let last = match candles.last() {
        Some(last) => last,
        None => return false,
    };
    last.volume > avg * config.multiplier
}
