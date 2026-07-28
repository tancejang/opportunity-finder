#!/usr/bin/env python3
"""
binance_download.py

Download Binance USDT-M futures klines (OHLCV) + optional funding rate history + optional open interest stats.
- Klines endpoint: /fapi/v1/klines (limit up to 1500)  :contentReference[oaicite:1]{index=1}
- Open Interest Statistics endpoint (history-ish) is limited to latest ~1 month :contentReference[oaicite:2]{index=2}

Usage examples:
  python binance_download.py --symbol BTCUSDT --interval 5m --start "2025-01-01" --end "2025-03-01" --out data/btc_5m.csv
  python binance_download.py --symbol BTCUSDT --interval 5m --start "2026-01-01" --end "2026-02-21" --out data/btc_5m.csv --with-funding
  python binance_download.py --symbol BTCUSDT --interval 5m --start "2026-01-25" --end "2026-02-21" --out data/btc_5m.csv --with-oi
"""

from __future__ import annotations

import argparse
import csv
import dataclasses
import datetime as dt
import json
import math
import time
from typing import Any, Dict, Iterable, List, Optional, Tuple

import requests


BASE_FAPI = "https://fapi.binance.com"  # USDT-M Futures


def parse_yyyy_mm_dd(s: str) -> dt.datetime:
    return dt.datetime.strptime(s, "%Y-%m-%d").replace(tzinfo=dt.timezone.utc)


def ms(ts: dt.datetime) -> int:
    return int(ts.timestamp() * 1000)


def sleep_backoff(attempt: int) -> None:
    # Exponential-ish backoff with cap
    t = min(2 ** attempt, 30)
    time.sleep(t)


@dataclasses.dataclass
class Kline:
    open_time_ms: int
    open: float
    high: float
    low: float
    close: float
    volume: float
    close_time_ms: int
    quote_asset_volume: float
    num_trades: int
    taker_buy_base_volume: float
    taker_buy_quote_volume: float


def http_get_json(url: str, params: Dict[str, Any], timeout: int = 20) -> Any:
    for attempt in range(8):
        try:
            r = requests.get(url, params=params, timeout=timeout)
            if r.status_code == 429 or r.status_code >= 500:
                sleep_backoff(attempt)
                continue
            r.raise_for_status()
            return r.json()
        except Exception:
            sleep_backoff(attempt)
    raise RuntimeError(f"Failed GET {url} after retries. params={params}")


def fetch_klines(symbol: str, interval: str, start_ms: int, end_ms: int, limit: int = 1500) -> List[Kline]:
    # Binance returns klines inclusive of startTime, and stops at endTime if provided.
    url = f"{BASE_FAPI}/fapi/v1/klines"
    out: List[Kline] = []
    cur = start_ms

    while True:
        params = {
            "symbol": symbol,
            "interval": interval,
            "startTime": cur,
            "endTime": end_ms,
            "limit": limit,
        }
        data = http_get_json(url, params)
        if not data:
            break

        for row in data:
            out.append(
                Kline(
                    open_time_ms=int(row[0]),
                    open=float(row[1]),
                    high=float(row[2]),
                    low=float(row[3]),
                    close=float(row[4]),
                    volume=float(row[5]),
                    close_time_ms=int(row[6]),
                    quote_asset_volume=float(row[7]),
                    num_trades=int(row[8]),
                    taker_buy_base_volume=float(row[9]),
                    taker_buy_quote_volume=float(row[10]),
                )
            )

        last_open = int(data[-1][0])
        next_open = last_open + 1  # move forward 1ms to avoid duplicates
        if next_open >= end_ms:
            break
        if next_open == cur:
            break
        cur = next_open

        # gentle pacing
        time.sleep(0.2)

    # de-dup by open_time_ms
    uniq = {}
    for k in out:
        uniq[k.open_time_ms] = k
    return [uniq[t] for t in sorted(uniq.keys())]


def fetch_funding_rate(symbol: str, start_ms: int, end_ms: int, limit: int = 1000) -> List[Dict[str, Any]]:
    # GET /fapi/v1/fundingRate (public)
    url = f"{BASE_FAPI}/fapi/v1/fundingRate"
    out: List[Dict[str, Any]] = []
    cur = start_ms

    while True:
        params = {"symbol": symbol, "startTime": cur, "endTime": end_ms, "limit": limit}
        data = http_get_json(url, params)
        if not data:
            break
        out.extend(data)

        last = int(data[-1]["fundingTime"])
        nxt = last + 1
        if nxt >= end_ms or nxt == cur:
            break
        cur = nxt
        time.sleep(0.2)

    # keep the latest per fundingTime
    uniq = {}
    for r in out:
        uniq[int(r["fundingTime"])] = r
    return [uniq[t] for t in sorted(uniq.keys())]


def fetch_open_interest_hist(symbol: str, period: str, start_ms: int, end_ms: int, limit: int = 500) -> List[Dict[str, Any]]:
    """
    Open Interest Statistics endpoint.
    IMPORTANT: Binance documents that only latest ~30 days / 1 month is available. :contentReference[oaicite:3]{index=3}
    Endpoint path depends on API; this one works for USDT-M futures:
      GET /futures/data/openInterestHist
    """
    url = f"{BASE_FAPI}/futures/data/openInterestHist"
    params = {"symbol": symbol, "period": period, "limit": limit, "startTime": start_ms, "endTime": end_ms}
    return http_get_json(url, params)


def write_csv(path: str, rows: List[Dict[str, Any]], fieldnames: List[str]) -> None:
    import os

    os.makedirs(os.path.dirname(path), exist_ok=True) if os.path.dirname(path) else None
    with open(path, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=fieldnames)
        w.writeheader()
        for r in rows:
            w.writerow(r)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--symbol", required=True, help="e.g. BTCUSDT")
    ap.add_argument("--interval", default="5m", help="e.g. 1m, 5m, 15m, 1h")
    ap.add_argument("--start", required=True, help="YYYY-MM-DD (UTC)")
    ap.add_argument("--end", required=True, help="YYYY-MM-DD (UTC)")
    ap.add_argument("--out", required=True, help="output CSV for klines (joined data)")
    ap.add_argument("--with-funding", action="store_true", help="also fetch funding rate history and join")
    ap.add_argument("--with-oi", action="store_true", help="also fetch open interest stats and join (<= ~30 days)")
    args = ap.parse_args()

    start = parse_yyyy_mm_dd(args.start)
    end = parse_yyyy_mm_dd(args.end)
    start_ms = ms(start)
    end_ms = ms(end)

    kl = fetch_klines(args.symbol, args.interval, start_ms, end_ms)
    if not kl:
        raise SystemExit("No klines returned. Check symbol/interval/date range.")

    # base rows keyed by open_time_ms
    rows_by_t: Dict[int, Dict[str, Any]] = {}
    for k in kl:
        rows_by_t[k.open_time_ms] = {
            "timestamp_ms": k.open_time_ms,
            "open": k.open,
            "high": k.high,
            "low": k.low,
            "close": k.close,
            "volume": k.volume,
            "quote_asset_volume": k.quote_asset_volume,
            "num_trades": k.num_trades,
            "taker_buy_base_volume": k.taker_buy_base_volume,
            "taker_buy_quote_volume": k.taker_buy_quote_volume,
        }

    if args.with_funding:
        fr = fetch_funding_rate(args.symbol, start_ms, end_ms)
        # funding is every 8 hours; join by nearest previous fundingTime
        funding_points = [(int(r["fundingTime"]), float(r["fundingRate"])) for r in fr]
        funding_points.sort()

        def lookup_funding(t: int) -> Optional[float]:
            # binary search last fundingTime <= t
            lo, hi = 0, len(funding_points) - 1
            ans = None
            while lo <= hi:
                mid = (lo + hi) // 2
                ft, fv = funding_points[mid]
                if ft <= t:
                    ans = fv
                    lo = mid + 1
                else:
                    hi = mid - 1
            return ans

        for t in rows_by_t.keys():
            rows_by_t[t]["funding_rate"] = lookup_funding(t)

    if args.with_oi:
        # period should match or be coarser than your bar; use 5m for 5m bars.
        period = args.interval
        oi = fetch_open_interest_hist(args.symbol, period, start_ms, end_ms)
        # oi rows have "timestamp" in ms and "sumOpenInterest"
        oi_points = [(int(r["timestamp"]), float(r["sumOpenInterest"])) for r in oi]
        oi_points.sort()
        oi_map = {t: v for (t, v) in oi_points}

        # join by exact timestamp if present, else leave blank
        for t in rows_by_t.keys():
            rows_by_t[t]["open_interest"] = oi_map.get(t)

    # final sorted rows
    rows = [rows_by_t[t] for t in sorted(rows_by_t.keys())]

    # write
    fieldnames = list(rows[0].keys())
    write_csv(args.out, rows, fieldnames)
    print(f"Wrote {len(rows)} rows to {args.out}")


if __name__ == "__main__":
    main()