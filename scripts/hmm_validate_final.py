#!/usr/bin/env python3
"""
hmm_validate_final.py

Validation for Binance-downloaded CSV (raw OHLCV [+ optional open_interest, funding_rate]) against an exported HMM JSON.

Key fixes vs your earlier script:
- Uses FIXED scaler from the model JSON if present (recommended).
- If scaler is NOT present, it will use rolling z-score *with warmup*, and only score rows >= --eval-start.
- Adds hysteresis-based regime assignment (less argmax-flip noise).
- Reports both: (a) argmax duration and (b) hysteresis duration.

Expected model JSON shape:
{
  "model": {
    "k": 4,
    "feature_names": [...],
    "pi": [...],
    "A": [[...]],
    "mu": [[...]],
    "cov": [[[...]]],
    "clip_lo": -3.0,
    "clip_hi": 3.0
  },
  "scaler": {                # OPTIONAL BUT STRONGLY RECOMMENDED
    "mean": {"feat": ...},
    "std":  {"feat": ...}
  },
  ...
}

Run:
  python hmm_validate_final.py --model model.json --csv val.csv --out val_with_states.csv
  python hmm_validate_final.py --model model.json --csv val_plus_warmup.csv --eval-start 2026-02-01 --out out.csv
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

    if "open_interest" in df.columns:
        df["d_oi"] = df["open_interest"].diff()
        df["oi_impulse"] = rolling_zscore(df["d_oi"], 288)

    if "funding_rate" in df.columns:
        df["funding_change"] = df["funding_rate"].diff()

    missing = [c for c in feature_names if c not in df.columns]
    if missing:
        raise ValueError(f"Missing feature columns {missing}. Update build_features() or model.feature_names.")
    return df[feature_names].copy()


def avg_duration(states: np.ndarray) -> float:
    if len(states) == 0:
        return float("nan")
    changes = np.ones_like(states, dtype=bool)
    changes[1:] = states[1:] != states[:-1]
    seg = np.cumsum(changes)
    _, counts = np.unique(seg, return_counts=True)
    return float(np.mean(counts))


def hysteresis_states(post: np.ndarray, enter: float = 0.70, exit_: float = 0.55) -> np.ndarray:
    """
    Less flippy regime assignment:
    - Only switch into a new state when its prob >= enter
    - Stay in current state until its prob < exit_
    """
    T, K = post.shape
    states = np.zeros(T, dtype=np.int32)
    cur = int(np.argmax(post[0]))
    states[0] = cur

    for t in range(1, T):
        pcur = post[t, cur]
        best = int(np.argmax(post[t]))
        pbest = post[t, best]

        if cur == best:
            states[t] = cur
            continue

        if pcur >= exit_:
            states[t] = cur
            continue

        if pbest >= enter:
            cur = best
        states[t] = cur

    return states


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--csv", required=True)
    ap.add_argument("--out", default="val_with_states.csv")
    ap.add_argument("--bar-minutes", type=int, default=5)

    # Only used if model has no scaler:
    ap.add_argument("--zwin", type=int, default=8640, help="Rolling z-score window (30d for 5m: 8640)")
    ap.add_argument("--eval-start", default=None,
                    help="YYYY-MM-DD (UTC). If provided and scaler missing, uses earlier rows as warmup but only evaluates >= eval-start.")

    # regime assignment hysteresis:
    ap.add_argument("--enter", type=float, default=0.70)
    ap.add_argument("--exit", dest="exit_", type=float, default=0.55)

    args = ap.parse_args()

    blob = json.load(open(args.model, "r"))
    m = blob["model"]

    feature_names = m["feature_names"]
    pi = np.array(m["pi"], dtype=np.float64)
    A = np.array(m["A"], dtype=np.float64)          # uses smoothed A if your JSON exported smoothed A
    mus = np.array(m["mu"], dtype=np.float64)
    covs = np.array(m["cov"], dtype=np.float64)
    K = int(m["k"])
    clip_lo = float(m.get("clip_lo", -3.0))
    clip_hi = float(m.get("clip_hi", 3.0))

    df = pd.read_csv(args.csv)
    if "timestamp_ms" not in df.columns:
        raise ValueError("CSV must include timestamp_ms")

    df["timestamp"] = pd.to_datetime(df["timestamp_ms"], unit="ms", utc=True)

    feats = build_features(df, feature_names)

    scaler = blob.get("scaler")

    if scaler is not None:
        mean = scaler["mean"]
        std = scaler["std"]
        X = feats.to_numpy(dtype=np.float64)
        for i, name in enumerate(feature_names):
            mu_s = float(mean[name])
            sd_s = float(std[name]) if float(std[name]) != 0.0 else 1.0
            X[:, i] = (X[:, i] - mu_s) / sd_s
        X = np.clip(X, clip_lo, clip_hi)

        valid_mask = np.isfinite(X).all(axis=1)
        df2 = df.loc[valid_mask].reset_index(drop=True)
        X2 = X[valid_mask]
        eval_mask = np.ones(len(df2), dtype=bool)
    else:
        # rolling z-score WITH warmup requirement
        for c in feature_names:
            feats[c] = rolling_zscore(feats[c], args.zwin)
        feats = feats.clip(lower=clip_lo, upper=clip_hi)

        valid_mask = feats.notna().all(axis=1).to_numpy()
        df2 = df.loc[valid_mask].reset_index(drop=True)
        feats2 = feats.loc[valid_mask].reset_index(drop=True)
        X2 = feats2.to_numpy(dtype=np.float64)

        if args.eval_start is not None:
            t0 = pd.Timestamp(args.eval_start, tz="UTC")
            eval_mask = (df2["timestamp"] >= t0).to_numpy()
            if eval_mask.sum() == 0:
                raise ValueError("eval-start is after all data. Provide earlier warmup rows or adjust eval-start.")
        else:
            eval_mask = np.ones(len(df2), dtype=bool)

    post, ll = forward_filter_post(X2, pi, A, mus, covs)
    states_argmax = np.argmax(post, axis=1)
    states_hyst = hysteresis_states(post, enter=args.enter, exit_=args.exit_)

    # Only evaluate on eval_mask if warmup was included
    post_e = post[eval_mask]
    arg_e = states_argmax[eval_mask]
    hyst_e = states_hyst[eval_mask]
    df_eval = df2.loc[eval_mask].reset_index(drop=True)

    print("\n=== Validation summary ===")
    print(f"rows_used={len(df_eval)} K={K}")
    print(f"total_loglik={ll:.3f} avg_loglik_per_step={ll/len(states_argmax):.6f}")
    print(f"avg_duration_argmax_bars={avg_duration(arg_e):.2f}")
    print(f"avg_duration_hysteresis_bars={avg_duration(hyst_e):.2f}")

    # forward returns by state (1h / 4h) using hysteresis states (less flippy)
    close = df_eval["close"].astype(float)
    h1 = max(1, int(60 / args.bar_minutes))
    h4 = max(1, int(240 / args.bar_minutes))
    tmp = df_eval.copy()
    tmp["state"] = hyst_e
    tmp["fwd_1h"] = close.shift(-h1) / close - 1.0
    tmp["fwd_4h"] = close.shift(-h4) / close - 1.0

    grp = tmp.groupby("state").agg(
        count=("state", "size"),
        fwd_1h_mean=("fwd_1h", "mean"),
        fwd_1h_std=("fwd_1h", "std"),
        fwd_4h_mean=("fwd_4h", "mean"),
        fwd_4h_std=("fwd_4h", "std"),
    )
    print("\n=== Forward returns by state (validation, hysteresis states) ===")
    print(grp)

    # output with posteriors + both state assignments (aligned to df2 rows)
    out = df2.copy()
    out["state_argmax"] = states_argmax
    out["state_hysteresis"] = states_hyst
    for k in range(K):
        out[f"P_s{k}"] = post[:, k]

    # If eval-start was used, mark warmup rows
    out["is_eval"] = eval_mask

    out.to_csv(args.out, index=False)
    print(f"\nWrote {args.out}")


if __name__ == "__main__":
    main()