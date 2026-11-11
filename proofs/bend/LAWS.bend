import Base

# The first invariant of the proof trial, in its smallest form: a transfer conserves supply.
#
# A ledger of two accounts. The sender holds `m` plus `rest`, the receiver holds `b`. A transfer of
# `m` leaves the sender `rest` and the receiver `m` plus `b`. Writing the sender's balance as a sum
# is how "no account spends what it does not hold" is said here: the transfer exists only for an
# amount the sender has.
#
# Balances are `Nat`, which has no upper bound: Bend 2.0.40 has no 64-bit or 128-bit integer. So
# this law says nothing about overflow, which the Rust kernel must also rule out.

# A helper the Base library does not have: a successor moves out of the right of a sum.
law succ_add:
  for x: Nat
  for +y: Nat
  {1n+Nat.add(x, y) == Nat.add(x, 1n+y) : Nat}

# Conservation: the two balances add up to the same total before and after.
law transfer_conserves:
  for +m: Nat
  for +rest: Nat
  for +b: Nat
  {Nat.add(Nat.add(m, rest), b) == Nat.add(rest, Nat.add(m, b)) : Nat}
