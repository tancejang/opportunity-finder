#!/usr/bin/env python3
"""
train_hmm.py

Train a 4-state Gaussian HMM on engineered features (EMA/ADX/ATR/OI/funding) using 5m futures data.
Exports model params to JSON for Rust inference.

Adds transition matrix smoothing to make regimes less flippy:
  A_smooth = alpha * A_raw + (1 - alpha) * I
  then row-normalize.

Install:
  pip install pandas numpy hmmlearn

Usage:
  python train_hmm.py --csv data/btc_5m.csv --out-model model/btc_5m_hmm.json

Optional:
  python train_hmm.py --csv data/btc_5m.csv --out-model model/btc_5m_hmm.json --diag-cov
  python train_hmm.py --csv data/btc_5m.csv --out-model model/btc_5m_hmm.json --smooth-alpha 0.8
  python train_hmm.py --csv data/btc_5m.csv --out-model model/btc_5m_hmm.json --no-smooth
"""

from __future__ import annotations

import argparse
import json
from dataclasses import asdict, dataclass
from typing import Dict, List, Tuple

import numpy as np
import pandas as pd
from hmmlearn.hmm import GaussianHMM


# ---------------------------
# TA helpers (pure pandas/numpy)
# ---------------------------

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
    # Wilder's ADX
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
    adx_ = dx.ewm(alpha=1/n, adjust=False).mean()
    return adx_

def rolling_zscore(s: pd.Series, win: int) -> pd.Series:
    m = s.rolling(win, min_periods=win).mean()
    sd = s.rolling(win, min_periods=win).std(ddof=0)
    return (s - m) / sd

def clip_df(X: pd.DataFrame, lo: float = -3.0, hi: float = 3.0) -> pd.DataFrame:
    return X.clip(lower=lo, upper=hi)


# ---------------------------
# Feature engineering
# ---------------------------

def build_features(df: pd.DataFrame) -> Tuple[pd.DataFrame, List[str]]:
    """
    Required input columns:
      timestamp_ms, open, high, low, close, volume
    Optional:
      open_interest, funding_rate
    """
    df = df.copy()
    df["timestamp"] = pd.to_datetime(df["timestamp_ms"], unit="ms", utc=True)
    df = df.sort_values("timestamp").reset_index(drop=True)

    # base returns
    df["log_return"] = np.log(df["close"] / df["close"].shift(1))

    # ATR + normalized ATR
    df["atr14"] = atr(df, 14)
    df["atr_norm"] = df["atr14"] / df["close"]

    # EMA slope and distance
    df["ema20"] = ema(df["close"], 20)
    df["ema50"] = ema(df["close"], 50)
    df["ema_slope_20"] = (df["ema20"] - df["ema20"].shift(5)) / df["close"]
    df["ema_dist_50"] = (df["close"] - df["ema50"]) / df["atr14"]

    # ADX
    df["adx14"] = adx(df, 14)

    # Volume impulse (log ratio)
    vol_sma = df["volume"].rolling(288, min_periods=288).mean()  # ~1 day for 5m bars
    df["vol_impulse"] = np.log(df["volume"] / vol_sma)

    feat_cols = ["log_return", "atr_norm", "ema_slope_20", "ema_dist_50", "adx14", "vol_impulse"]

    # OI impulse if present
    if "open_interest" in df.columns:
        df["d_oi"] = df["open_interest"].diff()
        df["oi_impulse"] = rolling_zscore(df["d_oi"], 288)
        feat_cols.append("oi_impulse")

    # Funding change if present
    if "funding_rate" in df.columns:
        df["funding_change"] = df["funding_rate"].diff()
        feat_cols.append("funding_change")

    feats = df[feat_cols].copy()

    # Rolling z-score normalize each feature using 30d window for 5m bars: 30*288 = 8640
    zwin = 8640
    for c in feats.columns:
        feats[c] = rolling_zscore(feats[c], zwin)

    feats = clip_df(feats, -3.0, 3.0)

    # Drop NaNs
    keep = feats.dropna().index
    feats = feats.loc[keep].reset_index(drop=True)
    df_used = df.loc[keep].reset_index(drop=True)

    # Attach timestamp for later inspection if needed
    feats.insert(0, "timestamp", df_used["timestamp"].values)

    return feats, feat_cols


# ---------------------------
# Model export schema
# ---------------------------

@dataclass
class HMMExport:
    k: int
    feature_names: List[str]
    pi: List[float]
    A: List[List[float]]
    mu: List[List[float]]
    cov: List[List[List[float]]]  # K x D x D (or diag as D x D)
    clip_lo: float
    clip_hi: float


# ---------------------------
# Regime labeling
# ---------------------------

def label_states_by_stats(state_stats: pd.DataFrame) -> Dict[int, str]:
    """
    Heuristic labeling:
    - Panic/Liquidation: very negative returns + high vol proxy (atr_norm) + high vol_impulse
    - Breakout/Expansion: high adx + high vol proxy
    - Range/Compression: low adx + low vol proxy
    - Trend/Drift: leftover
    """
    st = state_stats.copy()

    st["vol_score"] = st["atr_norm_mean"].rank(pct=True) + st["vol_impulse_mean"].rank(pct=True)
    st["adx_score"] = st["adx14_mean"].rank(pct=True)
    st["ret_score"] = (-st["log_return_mean"]).rank(pct=True)  # more negative => higher

    labels: Dict[int, str] = {}

    panic_idx = (st["ret_score"] + st["vol_score"]).idxmax()
    labels[int(panic_idx)] = "panic_liquidation"

    remaining = st.index.difference([panic_idx])
    range_idx = (st.loc[remaining, "adx_score"] + st.loc[remaining, "vol_score"]).idxmin()
    labels[int(range_idx)] = "range_compression"

    remaining2 = st.index.difference([panic_idx, range_idx])
    breakout_idx = (st.loc[remaining2, "adx_score"] + st.loc[remaining2, "vol_score"]).idxmax()
    labels[int(breakout_idx)] = "breakout_expansion"

    remaining3 = st.index.difference([panic_idx, range_idx, breakout_idx])
    for idx in remaining3:
        labels[int(idx)] = "trend_drift"

    return labels


# ---------------------------
# Transition smoothing
# ---------------------------

def smooth_transitions(A: np.ndarray, alpha: float) -> np.ndarray:
    """
    Blend the learned transition matrix toward identity to increase stickiness:
      A_smooth = alpha * A + (1 - alpha) * I
    Then row-normalize.
    alpha in [0,1]. Larger alpha keeps more of the learned A.
    """
    K = A.shape[0]
    A2 = alpha * A + (1.0 - alpha) * np.eye(K, dtype=np.float64)
    A2 = A2 / A2.sum(axis=1, keepdims=True)
    return A2

def implied_duration_bars(p_stay: float) -> float:
    # Expected duration of a geometric distribution: 1/(1-p)
    p = float(p_stay)
    if p >= 1.0:
        return float("inf")
    if p <= 0.0:
        return 1.0
    return 1.0 / (1.0 - p)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--csv", required=True)
    ap.add_argument("--out-model", required=True)
    ap.add_argument("--states", type=int, default=4)
    ap.add_argument("--diag-cov", action="store_true", help="Use diagonal covariance for stability/easy Rust inference")
    ap.add_argument("--seed", type=int, default=7)

    ap.add_argument("--smooth-alpha", type=float, default=0.7,
                    help="Transition smoothing: A_smooth = alpha*A + (1-alpha)*I. "
                         "Default 0.7 keeps most of A but adds stickiness.")
    ap.add_argument("--no-smooth", action="store_true", help="Disable transition smoothing; export raw A.")

    args = ap.parse_args()

    if not (0.0 <= args.smooth_alpha <= 1.0):
        raise SystemExit("--smooth-alpha must be in [0,1]")

    df = pd.read_csv(args.csv)
    feats, feat_cols = build_features(df)

    # X matrix (exclude timestamp col)
    X = feats[feat_cols].to_numpy(dtype=np.float64)
    scaler_mean = dict(zip(feat_cols, X.mean(axis=0).tolist()))
    scaler_std = dict(zip(feat_cols, X.std(axis=0).tolist()))

    cov_type = "diag" if args.diag_cov else "full"
    hmm = GaussianHMM(
        n_components=args.states,
        covariance_type=cov_type,
        n_iter=500,
        random_state=args.seed,
        verbose=False,
    )

    # Sticky init
    K = args.states
    A0 = np.full((K, K), 0.03 / (K - 1))
    np.fill_diagonal(A0, 0.97)
    pi0 = np.full(K, 1.0 / K)

    hmm.startprob_ = pi0
    hmm.transmat_ = A0

    hmm.fit(X)

    # Inference
    viterbi = hmm.predict(X)

    feats2 = feats.copy()
    feats2["state"] = viterbi

    stats = feats2.groupby("state").agg(
        log_return_mean=("log_return", "mean"),
        atr_norm_mean=("atr_norm", "mean"),
        ema_slope_20_mean=("ema_slope_20", "mean"),
        ema_dist_50_mean=("ema_dist_50", "mean"),
        adx14_mean=("adx14", "mean"),
        vol_impulse_mean=("vol_impulse", "mean"),
    )
    if "oi_impulse" in feats2.columns:
        stats["oi_impulse_mean"] = feats2.groupby("state")["oi_impulse"].mean()
    if "funding_change" in feats2.columns:
        stats["funding_change_mean"] = feats2.groupby("state")["funding_change"].mean()

    print("\n=== State summary (on normalized/clipped features) ===")
    print(stats)

    labels = label_states_by_stats(stats)
    print("\n=== Auto labels ===")
    for s in range(K):
        print(f"state {s}: {labels.get(s, 'unknown')}")

    # Export params
    pi = hmm.startprob_.astype(np.float64)
    A_raw = hmm.transmat_.astype(np.float64)

    if args.no_smooth:
        A_final = A_raw
        print("\n=== Transition matrix: RAW (no smoothing) ===")
    else:
        A_final = smooth_transitions(A_raw, args.smooth_alpha)
        print("\n=== Transition matrix: RAW vs SMOOTHED ===")

    np.set_printoptions(precision=6, suppress=True)
    print("A_raw:\n", A_raw)
    if not args.no_smooth:
        print("A_smooth:\n", A_final)

    # Print implied durations
    diag_raw = np.diag(A_raw)
    print("\nImplied avg duration (bars) from diag(A):")
    for k in range(K):
        print(f"  state {k}: raw p_stay={diag_raw[k]:.6f}  dur~{implied_duration_bars(diag_raw[k]):.2f} bars")

    if not args.no_smooth:
        diag_sm = np.diag(A_final)
        print("\nImplied avg duration (bars) from diag(A_smooth):")
        for k in range(K):
            print(f"  state {k}: smooth p_stay={diag_sm[k]:.6f}  dur~{implied_duration_bars(diag_sm[k]):.2f} bars")

    mu = hmm.means_.tolist()

    if cov_type == "diag":
        cov = []
        for k in range(K):
            diag = hmm.covars_[k]
            cov.append(np.diag(diag).tolist())
    else:
        cov = hmm.covars_.tolist()

    export = HMMExport(
        k=K,
        feature_names=feat_cols,
        pi=pi.tolist(),
        A=A_final.tolist(),   # <-- export smoothed transitions by default
        mu=mu,
        cov=cov,
        clip_lo=-3.0,
        clip_hi=3.0,
    )

    out = {
        "model": asdict(export),
        "state_labels": {str(k): v for k, v in labels.items()},
        "meta": {
            "trained_rows": int(X.shape[0]),
            "covariance_type": cov_type,
            "transition_smoothing": {
                "enabled": (not args.no_smooth),
                "alpha": (None if args.no_smooth else float(args.smooth_alpha)),
            },
        },
        "scaler": {
            "mean": scaler_mean,
            "std": scaler_std
        }
    }

    import os
    if os.path.dirname(args.out_model):
        os.makedirs(os.path.dirname(args.out_model), exist_ok=True)
    with open(args.out_model, "w") as f:
        json.dump(out, f, indent=2)

    print(f"\nWrote model to {args.out_model}")


if __name__ == "__main__":
    main()
