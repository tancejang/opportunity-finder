#!/usr/bin/env python3
"""
Validate HMM on a validation CSV produced by binance_download.py (raw OHLCV + optional oi/funding).

- Builds features in model.feature_names order
- Applies the SAME 30d rolling z-score normalization (default for 5m: 30*288=8640 bars)
- Clips to [-3,3]
- Runs forward filter to produce p(state_t | x_1..t)
- Outputs state + posterior columns + prints summary stats

Run:
  python hmm_validate_binance_csv.py --model model.json --csv validation.csv --out val_out.csv
"""

import argparse
import json
import numpy as np
import pandas as pd


# ---------- TA helpers ----------
def ema(s: pd.Series, span: int) -> pd.Series:
    return s.ewm(span=span, adjust=False).mean()

def true_range(df: pd.DataFrame) -> pd.Series:
    prev_close = df["close"].shift(1)
    tr1 = df["high"] - df["low"]
    tr2 = (df["high"] - prev_close).abs()
    tr3 = (df["low"] - prev_close).abs()
    return pd.concat([tr1, tr2, tr3], axis=1).max(axis=1)

def atr(df: pd.DataFrame, n: int = 14) -> pd.Series:
    return true_range(df).ewm(alpha=1/n, adjust=False).mean()

def adx(df: pd.DataFrame, n: int = 14) -> pd.Series:
    high = df["high"]
    low = df["low"]

    up_move = high.diff()
    down_move = -low.diff()

    plus_dm = np.where((up_move > down_move) & (up_move > 0), up_move, 0.0)
    minus_dm = np.where((down_move > up_move) & (down_move > 0), down_move, 0.0)

    tr = true_range(df)
    atr_w = tr.ewm(alpha=1/n, adjust=False).mean()

    plus_di = 100 * pd.Series(plus_dm, index=df.index).ewm(alpha=1/n, adjust=False).mean() / atr_w
    minus_di = 100 * pd.Series(minus_dm, index=df.index).ewm(alpha=1/n, adjust=False).mean() / atr_w

    dx = (100 * (plus_di - minus_di).abs() / (plus_di + minus_di)).replace([np.inf, -np.inf], np.nan)
    return dx.ewm(alpha=1/n, adjust=False).mean()

def rolling_zscore(s: pd.Series, win: int) -> pd.Series:
    m = s.rolling(win, min_periods=win).mean()
    sd = s.rolling(win, min_periods=win).std(ddof=0)
    return (s - m) / sd

def logsumexp(a: np.ndarray) -> float:
    m = np.max(a)
    return float(m + np.log(np.sum(np.exp(a - m))))

def gaussian_logpdf(x: np.ndarray, mu: np.ndarray, cov: np.ndarray) -> float:
    d = x.shape[0]
    cov = cov + np.eye(d) * 1e-9
    sign, logdet = np.linalg.slogdet(cov)
    if sign <= 0:
        cov = cov + np.eye(d) * 1e-6
        sign, logdet = np.linalg.slogdet(cov)
        if sign <= 0:
            raise ValueError("Covariance not PD after jitter.")
    inv = np.linalg.inv(cov)
    diff = x - mu
    quad = float(diff.T @ inv @ diff)
    return -0.5 * (d * np.log(2.0 * np.pi) + logdet + quad)

def forward_filter_post(X: np.ndarray, pi: np.ndarray, A: np.ndarray, mus: np.ndarray, covs: np.ndarray):
    T, _ = X.shape
    K = pi.shape[0]
    elog = np.zeros((T, K), dtype=np.float64)
    for t in range(T):
        for k in range(K):
            elog[t, k] = gaussian_logpdf(X[t], mus[k], covs[k])

    logA = np.log(A + 1e-300)
    logpi = np.log(pi + 1e-300)

    log_alpha = np.zeros((T, K), dtype=np.float64)

    log_alpha[0] = logpi + elog[0]
    ll0 = logsumexp(log_alpha[0])
    log_alpha[0] -= ll0
    total_ll = ll0

    for t in range(1, T):
        prev = log_alpha[t - 1]
        cur = np.zeros(K, dtype=np.float64)
        for k in range(K):
            cur[k] = elog[t, k] + logsumexp(prev + logA[:, k])
        llt = logsumexp(cur)
        cur -= llt
        log_alpha[t] = cur
        total_ll += llt

    post = np.exp(log_alpha)
    return post, float(total_ll)


# ---------- Feature building (must match training feature names) ----------
def build_features(df: pd.DataFrame, feature_names: list) -> pd.DataFrame:
    df = df.sort_values("timestamp_ms").reset_index(drop=True).copy()

    # Base features
    df["log_return"] = np.log(df["close"] / df["close"].shift(1))
    df["atr14"] = atr(df, 14)
    df["atr_norm"] = df["atr14"] / df["close"]

    df["ema20"] = ema(df["close"], 20)
    df["ema50"] = ema(df["close"], 50)
    df["ema_slope_20"] = (df["ema20"] - df["ema20"].shift(5)) / df["close"]
    df["ema_dist_50"] = (df["close"] - df["ema50"]) / df["atr14"]

    df["adx14"] = adx(df, 14)

    vol_sma = df["volume"].rolling(288, min_periods=288).mean()
    df["vol_impulse"] = np.log(df["volume"] / vol_sma)

    # Optional features
    if "open_interest" in df.columns:
        df["d_oi"] = df["open_interest"].diff()
        df["oi_impulse"] = rolling_zscore(df["d_oi"], 288)

    if "funding_rate" in df.columns:
        df["funding_change"] = df["funding_rate"].diff()

    missing = [c for c in feature_names if c not in df.columns]
    if missing:
        raise ValueError(f"Missing feature columns {missing}. "
                         f"Your model expects these feature names. Update build_features() accordingly.")

    return df[feature_names].copy()


def avg_duration(states: np.ndarray) -> float:
    if len(states) == 0:
        return float("nan")
    changes = np.ones_like(states, dtype=bool)
    changes[1:] = states[1:] != states[:-1]
    seg = np.cumsum(changes)
    _, counts = np.unique(seg, return_counts=True)
    return float(np.mean(counts))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--csv", required=True)
    ap.add_argument("--out", default="val_out.csv")
    ap.add_argument("--bar-minutes", type=int, default=5)
    ap.add_argument("--zwin", type=int, default=8640, help="30d window for 5m bars: 30*288=8640")
    ap.add_argument("--clip-lo", type=float, default=-3.0)
    ap.add_argument("--clip-hi", type=float, default=3.0)
    args = ap.parse_args()

    blob = json.load(open(args.model, "r"))
    m = blob["model"]

    feature_names = m["feature_names"]
    pi = np.array(m["pi"], dtype=np.float64)
    A = np.array(m["A"], dtype=np.float64)
    mus = np.array(m["mu"], dtype=np.float64)
    covs = np.array(m["cov"], dtype=np.float64)
    K = int(m["k"])

    df = pd.read_csv(args.csv)

    # build + normalize (same as training)
    feats = build_features(df, feature_names)
    for c in feature_names:
        feats[c] = rolling_zscore(feats[c], args.zwin)
    feats = feats.clip(lower=args.clip_lo, upper=args.clip_hi)

    # drop warmup NaNs
    valid = feats.dropna().index
    feats = feats.loc[valid].reset_index(drop=True)
    df2 = df.loc[valid].reset_index(drop=True)

    X = feats.to_numpy(dtype=np.float64)

    post, ll = forward_filter_post(X, pi, A, mus, covs)
    states = np.argmax(post, axis=1)

    print("\n=== Validation summary ===")
    print(f"rows_used={len(states)} K={K} total_loglik={ll:.3f} avg_loglik_per_step={ll/len(states):.6f}")
    print(f"avg_regime_duration_bars={avg_duration(states):.2f}")

    # forward returns by state (1h / 4h)
    close = df2["close"].astype(float)
    h1 = max(1, int(60 / args.bar_minutes))
    h4 = max(1, int(240 / args.bar_minutes))
    df2["state"] = states
    df2["fwd_1h"] = close.shift(-h1) / close - 1.0
    df2["fwd_4h"] = close.shift(-h4) / close - 1.0

    grp = df2.groupby("state").agg(
        count=("state", "size"),
        fwd_1h_mean=("fwd_1h", "mean"),
        fwd_1h_std=("fwd_1h", "std"),
        fwd_4h_mean=("fwd_4h", "mean"),
        fwd_4h_std=("fwd_4h", "std"),
    )
    print("\n=== Forward returns by state (validation) ===")
    print(grp)

    # output file with posteriors
    out = df2.copy()
    out["state"] = states
    for k in range(K):
        out[f"P_s{k}"] = post[:, k]
    out.to_csv(args.out, index=False)
    print(f"\nWrote {args.out}")


if __name__ == "__main__":
    main()