import Base
import ./LAWS.bend as Laws

# By induction on x. The step rewrites with the induction hypothesis.
def Laws.succ_add(x, y):
  match x:
    case 0n:
      {==}
    case 1n+p:
      %Laws.succ_add(p, y) : {2n+Nat.add(p, y) == 1n+_ : Nat}
      {==}

# By induction on the amount moved. One unit at a time leaves the sender and reaches the receiver.
def Laws.transfer_conserves(m, rest, b):
  match m:
    case 0n:
      {==}
    case 1n+p:
      %Laws.succ_add(rest, Nat.add(p, b)) : {1n+Nat.add(Nat.add(p, rest), b) == _ : Nat}
      %Laws.transfer_conserves(p, rest, b) : {1n+Nat.add(Nat.add(p, rest), b) == 1n+_ : Nat}
      {==}
