#!/usr/bin/env python3
"""Quantitative simulation and exact verification for the 10-minute mining epoch study.

Deterministic (fixed PRNG seeds), pure stdlib, zero external dependencies.
Cross-checks:
  1. Exact emission schedule & mined_cap = 150M conservation (Fraction / int).
  2. Exact spot-check overclaim economics (matching chain/mining/src/odds.rs).
  3. Claim-and-run debt recycling & Option (c) free-option Sybil economics.
  4. Chain load, bandwidth, live state, validator CPU, answer-lane drain, and phone battery/data.
  5. Monte Carlo fairness: diurnal variance, mobile session completion/void loss,
     newcomer spendability ramp, and fleet_stop consecutive-epoch reset hazard.
"""

from __future__ import annotations

import json
import math
import random
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path

MINE = 10**18
DAY_MS = 86_400_000
BLOCK_MS = 200
BLOCKS_PER_DAY = DAY_MS // BLOCK_MS  # 432,000
MINUTES_PER_DAY = 1_440

# Measured constants from docs/build/MINING-CHAIN.md, MINING.md, WEBMINE.md
CLAIM_BYTES = 145
ANSWER_ENV_BYTES = 105 + 8 + 32 + 4  # envelope + hour + account + count (~149; measured 3-proof = 1688 => 149 + 3*513 = 1688)
PROVEN_MINUTE_BYTES = 513  # 1 + 256 + 256
BEACON_BYTES = 625  # 520 + 105
FIRST_CHECK_BYTES = 657

PROOF_VERIFY_MS = 0.43  # ~1.3 ms for 3 proofs on fleet EPYC (MINING-CHAIN.md 6.1)
BEACON_RUST_S = 94.4  # 36M squarings + proof in Rust crate (MINING.md 7.1)
BEACON_GMP_S = 54.2  # 36M squarings with GMP (MINING.md 8.5)
PROOF_CACHE_OVERHEAD_LO = 0.13  # MINING-WAIT.md: 22.6s vs 20.0s
PROOF_CACHE_OVERHEAD_HI = 0.18  # MINING-CHAIN.md: 8.5s vs 7.2s


@dataclass(frozen=True)
class Profile:
    name: str
    epoch_min: int
    credit_after: int
    checks: int
    proving_min: float
    answers_per_block: int
    beacon_squarings: int = 36_000_000

    @property
    def epoch_ms(self) -> int:
        return self.epoch_min * 60_000

    @property
    def day_epochs(self) -> int:
        assert MINUTES_PER_DAY % self.epoch_min == 0
        return MINUTES_PER_DAY // self.epoch_min

    @property
    def scale(self) -> int:
        assert 60 % self.epoch_min == 0
        return 60 // self.epoch_min

    @property
    def epoch_pool_mine(self) -> int:
        assert 15_000 % self.scale == 0
        return 15_000 // self.scale

    @property
    def halving_epochs(self) -> int:
        return 5_000 * self.scale

    @property
    def minute_pool_mine(self) -> int:
        assert self.epoch_pool_mine % self.epoch_min == 0
        return self.epoch_pool_mine // self.epoch_min

    @property
    def fleet_stop_epochs(self) -> int:
        return 30 * self.day_epochs

    @property
    def backstop_epoch(self) -> int:
        return 4 * 365 * self.day_epochs

    @property
    def answer_bytes(self) -> int:
        return 149 + self.checks * PROVEN_MINUTE_BYTES

    @property
    def answer_verify_ms(self) -> float:
        return self.checks * PROOF_VERIFY_MS

    @property
    def finality_after_close_min(self) -> float:
        # max((credit_after - 1) * epoch_min, beacon + proving_min)
        beacon_min = (5.0 + BEACON_RUST_S) / 60.0
        by_kernel = (self.credit_after - 1) * self.epoch_min
        by_proving = beacon_min + self.proving_min
        return max(by_kernel, by_proving)

    @property
    def reopen_window_min(self) -> float:
        beacon_min = (5.0 + BEACON_RUST_S) / 60.0
        return max(0.0, self.finality_after_close_min - beacon_min)


PROFILES = [
    Profile("hourly_today", epoch_min=60, credit_after=3, checks=3, proving_min=30.0, answers_per_block=16),
    Profile("hourly_ca2", epoch_min=60, credit_after=2, checks=3, proving_min=30.0, answers_per_block=16),
    Profile("30min_k2", epoch_min=30, credit_after=2, checks=2, proving_min=15.0, answers_per_block=24),
    Profile("20min_k2", epoch_min=20, credit_after=2, checks=2, proving_min=10.0, answers_per_block=24),
    Profile("10min_k2_ca2", epoch_min=10, credit_after=2, checks=2, proving_min=5.0, answers_per_block=24),
    Profile("10min_k3_ca2", epoch_min=10, credit_after=2, checks=3, proving_min=5.0, answers_per_block=16),
    Profile("10min_k2_ca1", epoch_min=10, credit_after=1, checks=2, proving_min=5.0, answers_per_block=24),
]


def section_1_emission() -> dict:
    out = {}
    for p in PROFILES:
        schedule_sum = 2 * p.epoch_pool_mine * p.halving_epochs
        era_hours = Fraction(p.halving_epochs * p.epoch_min, 60)
        assert schedule_sum == 150_000_000, f"{p.name}: {schedule_sum}"
        assert p.minute_pool_mine == 250
        assert p.day_epochs * p.epoch_ms == DAY_MS
        assert era_hours == 5_000
        out[p.name] = {
            "epoch_ms": p.epoch_ms,
            "minutes": p.epoch_min,
            "day_epochs": p.day_epochs,
            "epoch_pool_mine": p.epoch_pool_mine,
            "halving_epochs": p.halving_epochs,
            "minute_pool_mine": p.minute_pool_mine,
            "mined_cap_exact": schedule_sum,
            "era_days": float(era_hours / 24),
            "credit_after_epochs": p.credit_after,
            "fleet_stop_epochs": p.fleet_stop_epochs,
            "backstop_epoch": p.backstop_epoch,
            "finality_min_range": [
                round(p.finality_after_close_min, 2),
                round(p.finality_after_close_min + p.epoch_min, 2),
            ],
            "reopen_window_min": round(p.reopen_window_min, 2),
        }
    return out


def section_2_odds() -> dict:
    """Exact overclaim odds matching chain/mining/src/odds.rs."""
    out = {}
    for M in (10, 20, 30, 60):
        for k in (1, 2, 3):
            best_ratio = Fraction(0, 1)
            best_pair = (0, 0)
            all_lose = True
            for d in range(1, M):
                for c in range(d + 1, M + 1):
                    kk = min(k, c)
                    pass_p = Fraction(math.comb(d, kk), math.comb(c, kk))
                    exp_shares = c * pass_p
                    ratio = exp_shares / d
                    if ratio >= 1:
                        all_lose = False
                    if ratio > best_ratio:
                        best_ratio = ratio
                        best_pair = (d, c)
            # 20% skipped case: d = 0.8 * M, c = M
            d20 = int(round(0.8 * M))
            p20 = Fraction(math.comb(d20, k), math.comb(M, k))
            r20 = (M * p20) / d20
            reprove_cpu_pct = round(100.0 * k * (1.0 + PROOF_CACHE_OVERHEAD_LO) / M, 2)
            out[f"M{M}_k{k}"] = {
                "overclaim_strictly_loses": all_lose,
                "best_cheat_d_c": list(best_pair),
                "best_cheat_ratio": round(float(best_ratio), 4),
                "skip_20pct_d_c": [d20, M],
                "skip_20pct_pass_prob": round(float(p20), 4),
                "skip_20pct_ratio": round(float(r20), 4),
                "reprove_cpu_overhead_pct": reprove_cpu_pct,
                "cached_proof_cpu_overhead_pct_range": [
                    round(100 * PROOF_CACHE_OVERHEAD_LO, 1),
                    round(100 * PROOF_CACHE_OVERHEAD_HI, 1),
                ],
            }
    return out


def section_3_cheat_and_option_c() -> dict:
    """Claim-and-run debt recycling & Option (c) free-option Sybil math."""
    debt_cycles = {}
    for p in PROFILES:
        # FirstCheck key: 1 honest minute => checked = 1*s.
        # Each void cycle takes credit_after epochs to clear in_play (or 1 epoch + finality_after_close_min).
        cycle_min = p.epoch_min + p.finality_after_close_min
        # Debt starts at 0; in epoch of M minutes, once debt >= M*s, nothing lands in a single epoch.
        # (Across credit_after open epochs concurrently, debt saturates at credit_after*M*s if claiming continuously,
        #  but single-epoch clean cycle is M cycles, each stealing s.)
        single_epoch_cycles = p.epoch_min
        total_time_hr = single_epoch_cycles * cycle_min / 60.0
        drain_rate_s_per_hr = single_epoch_cycles / total_time_hr
        # Veteran key with 60*s checked (1 honest hour) doing 1 claim-and-run wave across open epochs:
        # Max unchecked landed before first void = (credit_after) * M * s, capped by checked = 60*s.
        vet_single_wave_s = min(60, p.credit_after * p.epoch_min)
        debt_cycles[p.name] = {
            "firstcheck_cycles_before_single_epoch_saturation": single_epoch_cycles,
            "firstcheck_total_stolen_s": single_epoch_cycles,
            "cycle_minutes": round(cycle_min, 2),
            "firstcheck_total_hours_to_saturate": round(total_time_hr, 2),
            "firstcheck_drain_velocity_s_per_hr": round(drain_rate_s_per_hr, 3),
            "veteran_1hr_key_single_wave_max_s": vet_single_wave_s,
        }

    # Option (c): Free-option Sybil attack on an unbacked advance B (even WITH full principal clawback!)
    # Attacker bets B on game with multiplier M_mult and win probability p_win:
    #   Win (p_win): payout = M_mult * B, clawback takes B, attacker nets (M_mult - 1) * B.
    #   Lose (1 - p_win): payout = 0, throwaway key abandoned with debt B (cost to attacker = 0).
    #   Expected free profit / B = p_win * (M_mult - 1).
    # Table ring (FARMS.md): 24% to 48% of B transferred to colluding friend.
    option_c_attacks = {
        "equinox_coinflip_1.96x": {
            "p_win": 0.5,
            "multiplier": 1.96,
            "net_profit_fraction_of_B": round(0.5 * (1.96 - 1.0), 4),
        },
        "american_roulette_straight_36x": {
            "p_win": round(1 / 38, 5),
            "multiplier": 36.0,
            "net_profit_fraction_of_B": round((1 / 38) * (36.0 - 1.0), 4),
        },
        "limbo_100x_98pct_rtp": {
            "p_win": 0.0098,
            "multiplier": 100.0,
            "net_profit_fraction_of_B": round(0.0098 * (100.0 - 1.0), 4),
        },
        "limbo_500x_98pct_rtp": {
            "p_win": 0.00196,
            "multiplier": 500.0,
            "net_profit_fraction_of_B": round(0.00196 * (500.0 - 1.0), 4),
        },
        "public_table_ring_farms_md": {
            "net_profit_fraction_of_B_range": [0.24, 0.48],
        },
        "sybil_rate_limit_keys_per_hour": 500 * 60,  # newcomer_claims_per_minute = 500
    }
    return {"debt_recycling": debt_cycles, "option_c_free_option_sybil": option_c_attacks}


def section_4_load_and_cost() -> dict:
    out = {}
    for n in (1_000, 10_000, 30_000, 100_000):
        out[str(n)] = {}
        claims_per_day = n * MINUTES_PER_DAY
        claim_bytes_day = claims_per_day * CLAIM_BYTES
        for p in PROFILES:
            beacons_day = p.day_epochs
            answers_day = n * p.day_epochs
            answer_bytes_day = answers_day * p.answer_bytes
            beacon_bytes_day = beacons_day * BEACON_BYTES
            total_mining_bytes_day = claim_bytes_day + answer_bytes_day + beacon_bytes_day

            # Validator proof verify CPU per day (seconds of 1 core)
            verify_core_s_day = answers_day * p.answer_verify_ms / 1000.0
            # Beacon VDF work across whole set vs single validator (4 devnet / 31 mainnet / 1-down worst case)
            beacon_total_core_min_day = beacons_day * BEACON_RUST_S / 60.0
            beacon_per_val_31_min_day = beacon_total_core_min_day / 31.0
            beacon_per_val_4_min_day = beacon_total_core_min_day / 4.0
            beacon_fallback_duty_pct = 100.0 * beacon_total_core_min_day / 1440.0

            # Live state peak: (credit_after + 1) open epochs
            open_epochs = p.credit_after + 1
            # Mc leaf: 8 (marks) + 1 (passed) + 32 * M commitments (+ 40 key)
            mc_leaf_bytes = 9 + 32 * p.epoch_min
            mc_live_mb = open_epochs * n * mc_leaf_bytes / (1024 * 1024)
            km_live_leaves = open_epochs * n
            mo_live_leaves = open_epochs * p.epoch_min
            # Kernel settle + prune mutations per day (Mc + km + ka touched on finalize & prune)
            settle_events_day = n * p.day_epochs

            # Answer-lane drain time (at 5 blocks/s)
            answers_per_sec = p.answers_per_block * (1000.0 / BLOCK_MS)
            drain_min = (n / answers_per_sec) / 60.0
            fits_reopen_window = drain_min < p.reopen_window_min

            # Phone data per hour (1 device):
            # claims (60 * 145B) + Mo reads (60 * ~1500B) + answer upload + PendingWatch reads (240/hr * (credit_after+2) leaves * ~1200B)
            # Note: Mc proof leaf shrinks with epoch_min!
            pending_epochs_polled = p.credit_after + 2
            # Share leaf ~1100B proven; hour/claims only read when pending/unlisted (~1.5 epochs active avg)
            pending_poll_bytes_hr = 240 * (pending_epochs_polled * 1_100 + 2 * (1_100 + 900 + mc_leaf_bytes))
            answer_upload_bytes_hr = (60 // p.epoch_min) * p.answer_bytes
            phone_data_mb_hr = (60 * (CLAIM_BYTES + 1_500) + answer_upload_bytes_hr + pending_poll_bytes_hr) / (1024 * 1024)

            out[str(n)][p.name] = {
                "blocks_per_day": BLOCKS_PER_DAY,
                "claims_per_day": claims_per_day,
                "beacons_per_day": beacons_day,
                "answers_per_day": answers_day,
                "claim_gb_day": round(claim_bytes_day / 1e9, 3),
                "answer_gb_day": round(answer_bytes_day / 1e9, 3),
                "total_mining_gb_day": round(total_mining_bytes_day / 1e9, 3),
                "verify_core_s_day": round(verify_core_s_day, 1),
                "verify_core_pct": round(100.0 * verify_core_s_day / 86_400.0, 3),
                "beacon_total_core_min_day": round(beacon_total_core_min_day, 1),
                "beacon_per_val_4_min_day": round(beacon_per_val_4_min_day, 1),
                "beacon_per_val_31_min_day": round(beacon_per_val_31_min_day, 1),
                "beacon_fallback_duty_pct": round(beacon_fallback_duty_pct, 2),
                "peak_live_mc_mb": round(mc_live_mb, 2),
                "peak_live_km_leaves": km_live_leaves,
                "peak_live_mo_leaves": mo_live_leaves,
                "settle_events_day": settle_events_day,
                "answer_drain_min": round(drain_min, 2),
                "reopen_window_min": round(p.reopen_window_min, 2),
                "drain_fits_window": fits_reopen_window,
                "phone_data_mb_hr": round(phone_data_mb_hr, 2),
            }
    return out


def section_5_fairness_and_sessions() -> dict:
    rng = random.Random(20261120)

    # 5A. Diurnal & stochastic earnings variance (30 days = 43,200 minutes)
    # Realistic diurnal wave: mean 2,000 miners, 2.5x peak-to-trough (1,143 trough -> 2,857 peak)
    # plus AR(1) burst noise (sigma = 8%).
    total_mins = 30 * MINUTES_PER_DAY
    n_t = []
    eps = 0.0
    for m in range(total_mins):
        phase = 2.0 * math.pi * (m % MINUTES_PER_DAY) / MINUTES_PER_DAY
        base = 2_000.0 * (1.0 + 0.4285 * math.sin(phase))  # 2.5x peak/trough
        eps = 0.85 * eps + rng.gauss(0.0, 0.06)
        n = max(100, int(round(base * math.exp(eps))))
        n_t.append(n)
    per_min_share = [250.0 / n for n in n_t]

    variance = {}
    for epoch_min in (60, 30, 20, 10):
        # Epoch payouts for a continuous miner
        n_ep = total_mins // epoch_min
        ep_payouts = [sum(per_min_share[i * epoch_min : (i + 1) * epoch_min]) for i in range(n_ep)]
        mean_ep = sum(ep_payouts) / n_ep
        std_ep = math.sqrt(sum((x - mean_ep) ** 2 for x in ep_payouts) / n_ep)
        # Hourly cumulative earnings (identical across all epoch lengths!)
        hr_payouts = [sum(per_min_share[i * 60 : (i + 1) * 60]) for i in range(total_mins // 60)]
        mean_hr = sum(hr_payouts) / len(hr_payouts)
        std_hr = math.sqrt(sum((x - mean_hr) ** 2 for x in hr_payouts) / len(hr_payouts))
        # Casual miner: 10 random contiguous minutes per day
        casual = []
        for day in range(30):
            start = day * MINUTES_PER_DAY + rng.randrange(0, MINUTES_PER_DAY - 10)
            casual.append(sum(per_min_share[start : start + 10]))
        mean_c = sum(casual) / len(casual)
        std_c = math.sqrt(sum((x - mean_c) ** 2 for x in casual) / len(casual))
        variance[f"{epoch_min}m"] = {
            "per_epoch_mean_mine": round(mean_ep, 4),
            "per_epoch_cv_pct": round(100.0 * std_ep / mean_ep, 2),
            "per_hour_mean_mine": round(mean_hr, 4),
            "per_hour_cv_pct": round(100.0 * std_hr / mean_hr, 2),
            "casual_10m_day_cv_pct": round(100.0 * std_c / mean_c, 2),
        }

    # 5B. Mobile browser session completion & no-relay void loss (20,000 sessions per duration)
    # Session starts at uniform random offset within an epoch, runs for L minutes, then closes.
    # For each epoch touched:
    #   - If epoch's beacon lands BEFORE session ends (plus 1.5 min to prove/answer), answered in-session!
    #   - If epoch finalizes BEFORE session ends, user witnesses a full finalized check in-session!
    #   - Otherwise (closed before beacon+prove): without a relay, user reopens before finality with
    #     realistic mobile return model: exponential inter-session gap with mean 4 hours (lambda = 1/240 min),
    #     so P(reopen inside window W) = 1 - exp(-W / 240).
    beacon_delay_min = (5.0 + BEACON_RUST_S) / 60.0  # 1.66 min
    prove_time_cached_min = 0.05  # instant with cached proofs
    prove_time_reprove_min = 1.5  # ~90s browser re-prove
    mean_return_gap_min = 240.0  # 4 hours between mobile visits

    sessions = {}
    trials = 10_000
    for p in PROFILES:
        sessions[p.name] = {}
        for L in (5, 10, 15, 20, 30, 60):
            answered_in_session_mins = 0.0
            finalized_in_session_count = 0
            survived_no_relay_mins = 0.0
            total_mined_mins = float(L * trials)
            prove_t = prove_time_cached_min if p.epoch_min == 10 else prove_time_reprove_min
            for _ in range(trials):
                start = rng.random() * p.epoch_min
                end = start + L
                first_ep = int(start // p.epoch_min)
                last_ep = int((end - 1e-9) // p.epoch_min)
                saw_final = False
                for ep in range(first_ep, last_ep + 1):
                    ep_start = ep * p.epoch_min
                    ep_end = (ep + 1) * p.epoch_min
                    overlap = max(0.0, min(end, ep_end) - max(start, ep_start))
                    beacon_at = ep_end + beacon_delay_min
                    answer_done_at = beacon_at + prove_t
                    final_at = ep_end + p.finality_after_close_min
                    if end >= final_at:
                        saw_final = True
                    if end >= answer_done_at:
                        answered_in_session_mins += overlap
                        survived_no_relay_mins += overlap
                    else:
                        # Tab closed before answering; user must reopen between max(end, beacon_at) and final_at - prove_t
                        win = max(0.0, (final_at - prove_t) - max(end, beacon_at))
                        p_return = 1.0 - math.exp(-win / mean_return_gap_min)
                        survived_no_relay_mins += overlap * p_return
                if saw_final:
                    finalized_in_session_count += 1
            sessions[p.name][f"{L}m"] = {
                "pct_minutes_answered_in_session": round(100.0 * answered_in_session_mins / total_mined_mins, 1),
                "pct_sessions_witnessing_finality": round(100.0 * finalized_in_session_count / trials, 1),
                "pct_minutes_voided_no_relay": round(100.0 * (1.0 - survived_no_relay_mins / total_mined_mins), 1),
                "pct_minutes_voided_with_relay": 0.0,
            }

    # 5C. Newcomer spendability ramp (% of mined MINE spendable at minute t, starting at uniform epoch offset)
    # Assumes FirstCheck works (minute 1 sets checked = 1*s).
    # Spendable at t = min(t, 1 + sum of minutes in finalized epochs).
    ramp = {}
    for p in PROFILES:
        ramp[p.name] = {}
        for t in (5, 10, 15, 20, 30, 60, 120, 180):
            spend_sum = 0.0
            stake_sum = 0.0
            n_tr = 4_000
            for _ in range(n_tr):
                start = rng.random() * p.epoch_min
                end = start + t
                first_ep = int(start // p.epoch_min)
                last_ep = int((end - 1e-9) // p.epoch_min)
                checked_mins = 0.0
                for ep in range(first_ep, last_ep + 1):
                    ep_start = ep * p.epoch_min
                    ep_end = (ep + 1) * p.epoch_min
                    overlap = max(0.0, min(end, ep_end) - max(start, ep_start))
                    final_at = ep_end + p.finality_after_close_min
                    if end >= final_at:
                        checked_mins += overlap
                spendable = min(float(t), max(1.0, checked_mins + min(checked_mins, float(t) - checked_mins)))
                # Wait: Decision 75: you can spend all checked_mins + up to (checked_mins + 1 if firstcheck not yet finalized)
                # Specifically: if ep0 not finalized, checked = 1, so spendable = min(t, 1) (1*s fresh spent using checked=1*s).
                # Once ep0..k finalized (checked = C), checked balance is C (all spendable), plus fresh (t-C) spendable up to C!
                # Total spendable = min(t, 2*C) when C>=1, else min(t, 1).
                c_eff = checked_mins if checked_mins >= 1.0 else 0.0
                spendable = min(float(t), 2.0 * c_eff if c_eff > 0 else 1.0)
                stakable = checked_mins
                spend_sum += spendable / t
                stake_sum += stakable / t
            ramp[p.name][f"{t}m"] = {
                "pct_spendable_with_firstcheck": round(100.0 * spend_sum / n_tr, 1),
                "pct_stakable_or_no_firstcheck_landed": round(100.0 * stake_sum / n_tr, 1),
            }

    # 5D. Fleet-stop consecutive-epoch reset hazard (500 simulated 30-day runs per mean share)
    # Fleet holds 10 accounts mining 100% of minutes. External miners have diurnal 2.5x peak/trough
    # (so at 04:00 UTC trough, external miners drop to 0.57x mean -> fleet share rises ~1.7x!).
    # Plus Poisson / AR(1) 12% jitter in external participation.
    fleet_hazard = {}
    for mean_fleet_pct in (2.0, 2.5, 3.0, 3.5, 4.0):
        fleet_hazard[f"mean_{mean_fleet_pct}pct"] = {}
        mean_ext = 10.0 * (100.0 - mean_fleet_pct) / mean_fleet_pct
        for epoch_min in (60, 20, 10):
            target_epochs = 30 * (MINUTES_PER_DAY // epoch_min)
            triggers = 0
            max_streak_sum = 0
            runs = 300
            for _ in range(runs):
                streak = 0
                best_streak = 0
                eps = 0.0
                for ep in range(target_epochs):
                    # Diurnal phase at epoch midpoint
                    min_of_day = ((ep + 0.5) * epoch_min) % MINUTES_PER_DAY
                    phase = 2.0 * math.pi * min_of_day / MINUTES_PER_DAY
                    # Moderate 1.8x diurnal swing (trough = 0.71x mean) + AR(1) noise scaled by 1/sqrt(epoch_min)
                    diurnal = 1.0 + 0.285 * math.sin(phase)
                    sigma = 0.14 / math.sqrt(epoch_min / 10.0)
                    eps = 0.6 * eps + rng.gauss(0.0, sigma)
                    ext = max(10.0, mean_ext * diurnal * math.exp(eps))
                    share = 10.0 / (10.0 + ext)
                    if share < 0.05:
                        streak += 1
                        if streak > best_streak:
                            best_streak = streak
                    else:
                        streak = 0
                if best_streak >= target_epochs:
                    triggers += 1
                max_streak_sum += best_streak
            fleet_hazard[f"mean_{mean_fleet_pct}pct"][f"{epoch_min}m"] = {
                "target_consecutive_epochs": target_epochs,
                "pct_30d_runs_triggering_stop": round(100.0 * triggers / runs, 1),
                "mean_longest_streak_days": round((max_streak_sum / runs) * epoch_min / MINUTES_PER_DAY, 2),
            }

    return {
        "earnings_variance": variance,
        "mobile_sessions": sessions,
        "newcomer_ramp": ramp,
        "fleet_stop_hazard": fleet_hazard,
    }


def main() -> None:
    report = {
        "emission": section_1_emission(),
        "odds": section_2_odds(),
        "cheat_and_option_c": section_3_cheat_and_option_c(),
        "load_and_cost": section_4_load_and_cost(),
        "fairness_and_sessions": section_5_fairness_and_sessions(),
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
