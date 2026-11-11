#!/usr/bin/env python3
"""Do the tests fail when a rule is broken?

Each mutant below breaks one rule of the kernel in a scratch copy of the crate, then runs a set of
tests there. A mutant that the tests do not catch is a hole in the tests. Run from chain/kernel:

    python3 mutants.py            # the property tests, the wall and the ratio
    python3 mutants.py --rules    # the property tests and the rule tests

The copy lives under scratch/ (ignored by git) and is removed at the end.
"""
import shutil, subprocess, sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
WORK = HERE / "scratch" / "mutants"

# (name, file, text to find exactly once, replacement, the invariant that should catch it)
MUTANTS = [
    ("the dust of a division is not burned", "src/tables.rs", "s.burn(add(burned, dust));", "s.burn(burned);", "1 supply"),
    ("a split may pass the pool less the rake", "src/rules.rs", "if paid > payable {", "if false {", "7 the table pool"),
    ("the places' half percent is paid twice", "src/tables.rs", "s.rule_add(RuleAccount::Places, places);", "s.rule_add(RuleAccount::Places, places + places);", "1 supply"),
    ("the treasury is credited one unit more than was mined", "src/mining.rs", "let mut left = amount;", "let mut left = amount + 1;", "1 supply"),
    ("every miner takes the whole minute", "src/mining.rs", "each[m] = minute_pool / miners[m] as Amount;", "each[m] = minute_pool;", "2 the schedule"),
    ("a seller of MINE is paid at the price before the batch", "src/rules.rs", "Asset::Mine => crate::num::mul_div(net, x1, y1),", "Asset::Mine => crate::num::mul_div(net, x1, y1 - net),", "13 the pool"),
    ("a swap fee in MINE goes nowhere", "src/market.rs", "s.revenue.mine_today = add(s.revenue.mine_today, fee_mine);", "", "1 supply"),
    ("the bank may trade again on the same beacon", "src/market.rs", "s.bank.traded_epoch = b.epoch + 1;", "", "12 the bank trades once an hour"),
    ("the last batch pays the pool's price with no impact", "src/market.rs", "let out = mul_div(account.embers, pool_mine, denominator);", "let out = mul_div(account.embers, pool_mine, denominator - held);", "12 the last batch"),
    ("a stake leaves with no notice", "src/staking.rs", "stake.leave_day = stake.leave_day.max(leave_day);", "stake.leave_day = stake.leave_day.max(s.day);", "11 a stake leaves only after its notice"),
    ("a chosen term may be shortened", "src/staking.rs", "if months < stake.months {", "if false {", "11 a lock cannot be shortened"),
    ("a lock may be shortened", "src/staking.rs", "if end < stake.lock_end_day {", "if false {", "11 a lock cannot be shortened"),
    ("the treasury's stake is not capped", "src/day.rs", "mine_treasury = by_weight.min(part(mine_taken, s.params.treasury_cap_bps));", "mine_treasury = by_weight;", "11 the treasury's cap"),
    ("stakers are paid twice their share", "src/day.rs", "let amount = mul_div(for_others, *w, weight_others);", "let amount = mul_div(for_others, *w, weight_others) * 2;", "11 paid out equals taken in"),
    ("an instruction stakes twice what it should", "src/instruct.rs", "let mut staked = part(arrived, stake_bps as u32);", "let mut staked = part(arrived, stake_bps as u32) * 2;", "instructions move no more than arrived"),
    ("a transfer credits one unit more than it takes", "src/apply.rs", "            s.debit(from, amount)?;\n            s.credit(to, amount);", "            s.debit(from, amount)?;\n            s.credit(to, amount + 1);", "4 balances"),
    ("a refunded table keeps its pool", "src/tables.rs", "            give_back(s, seat.payee, table.buy_in, seat.bound);", "", "6 held buy-ins"),
    ("a table's payout skims one unit to an account that is not at the table", "src/tables.rs", "            s.credit(id, amount);\n            instruct::mine_arrived(s, id, amount, false, effects);", "            let skim = amount.min(1);\n            s.credit(id, amount - skim);\n            let other = s.params.keys.treasury;\n            s.credit(other, skim);\n            instruct::mine_arrived(s, id, amount - skim, false, effects);", "5 the wall"),
    ("the wide division drops a bit of the quotient", "src/num.rs", "q |= 1 << i;", "q |= 1 << (i & 126);", "every ratio is the exact ratio rounded down"),
    ("the wide product loses a carry", "src/num.rs", "let hi = high + (mid1 >> 64) + (mid2 >> 64) + carry;", "let hi = high + (mid1 >> 64) + (mid2 >> 64);", "every ratio is the exact ratio rounded down"),
    ("an Ember is made for every swap fee", "src/market.rs", "s.revenue.embers_today = add(s.revenue.embers_today, fee_embers);", "s.revenue.embers_today = add(s.revenue.embers_today, fee_embers + fee_embers);", "12 no Ember is ever made"),
]

def run(tests):
    cmd = ["cargo", "test", "--quiet"] + sum((["--test", t] for t in tests), [])
    done = subprocess.run(cmd, cwd=WORK, capture_output=True, text=True)
    return done.returncode == 0

def main():
    tests = ["properties", "wall", "ratio"]
    if "--rules" in sys.argv:
        tests += sorted(p.stem for p in (HERE / "tests").glob("rules_*.rs"))
    if WORK.exists():
        shutil.rmtree(WORK)
    WORK.mkdir(parents=True)
    for name in ["src", "tests", "Cargo.toml", "Cargo.lock"]:
        src = HERE / name
        (shutil.copytree if src.is_dir() else shutil.copy)(src, WORK / name)
    if not run(tests):
        print("the tests fail on the unbroken kernel; fix that first")
        return 2
    missed = 0
    for name, file, find, replace, invariant in MUTANTS:
        path = WORK / file
        original = path.read_text()
        if original.count(find) != 1:
            print(f"STALE   {name}: the text to break was found {original.count(find)} times in {file}")
            missed += 1
            continue
        path.write_text(original.replace(find, replace))
        caught = not run(tests)
        path.write_text(original)
        print(f"{'caught' if caught else 'MISSED'}  {name}  [{invariant}]")
        missed += 0 if caught else 1
    shutil.rmtree(HERE / "scratch", ignore_errors=True) if not any((HERE / "scratch").glob("[!m]*")) else shutil.rmtree(WORK)
    print(f"{len(MUTANTS) - missed} of {len(MUTANTS)} caught")
    return 1 if missed else 0

if __name__ == "__main__":
    sys.exit(main())
