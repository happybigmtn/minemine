//! Property tests of the registry: whatever the operators send and whatever ceremonies report,
//! the rules that shape it hold after every input.
use crate::{
    handoff::OperatorId,
    registry::*,
    registry_tests::{minority, open_full, outsider, shared_key, World, OUTSIDERS},
};
use proptest::prelude::*;

/// What must hold of any registry, after any input.
fn check(w: &World, seated_before: &[OperatorId], ceremony: bool) -> Result<(), TestCaseError> {
    let reg = &w.reg;
    // Nothing changes the seated set but a completed ceremony.
    if !ceremony {
        prop_assert_eq!(
            &reg.seated(),
            seated_before,
            "the seated set changed without a ceremony"
        );
    }
    // The places are the stage's, each operator holds at most one, and the term's set is the
    // set that holds shares.
    prop_assert_eq!(reg.places.len(), reg.stage.rule().places as usize);
    let seated = reg.seated();
    let mut distinct = seated.clone();
    distinct.dedup();
    prop_assert_eq!(&distinct, &seated);
    prop_assert_eq!(&reg.term().set, &seated);
    // The project never holds more places than the stage gives it.
    let project = seated
        .iter()
        .filter(|id| reg.operators[*id].project)
        .count();
    prop_assert!(
        project <= reg.stage.rule().project as usize,
        "{project} project places at {:?}",
        reg.stage
    );
    // The seated set is never empty, and a quorum of it is always in good standing: removal by
    // rule stops there, so a motion can always pass and a ceremony can always be due.
    prop_assert!(!seated.is_empty(), "nobody is seated");
    prop_assert!(
        w.voters().len() >= reg.quorum() as usize,
        "{} of {} seated are in good standing, under the quorum of {}",
        w.voters().len(),
        seated.len(),
        reg.quorum()
    );
    // A quorum is a head count: n - f.
    let n = seated.len();
    prop_assert_eq!(reg.quorum() as usize, n - (n.saturating_sub(1)) / 3);
    // Terms follow one another.
    for pair in reg.terms.windows(2) {
        prop_assert_eq!(pair[1].number, pair[0].number + 1);
        prop_assert!(pair[1].start_height > pair[0].start_height);
    }
    // The state has one byte form.
    let bytes = reg.encode();
    let decoded = Registry::decode(&bytes);
    prop_assert_eq!(decoded.as_ref(), Some(reg));
    Ok(())
}

fn drive(mut w: World, script: &[u8]) -> Result<(), TestCaseError> {
    let mut bytes = script.iter().copied();
    while let (Some(kind), Some(a), Some(b)) = (bytes.next(), bytes.next(), bytes.next()) {
        let before = w.reg.clone();
        let seated = before.seated();
        let voters = w.voters();
        let voter = voters[a as usize % voters.len()];
        let someone = outsider(u64::from(b) % OUTSIDERS);
        let place = b % before.stage.rule().places;
        let mut ceremony = false;
        let result = match kind % 12 {
            0 => w
                .vote(
                    voter,
                    Motion::Admit {
                        operator: someone,
                        place,
                    },
                )
                .map(|_| ()),
            1 => w
                .vote(
                    voter,
                    Motion::Tenure {
                        operator: someone,
                        place,
                    },
                )
                .map(|_| ()),
            2 => match before.stage.next() {
                Some(to) => w.vote(voter, Motion::Advance { to }).map(|_| ()),
                None => Ok(()),
            },
            3 => w
                .slash(if b % 2 == 0 { someone } else { voter })
                .map(|_| ()),
            4 | 5 => {
                w.days(1 + u64::from(a % 3));
                Ok(())
            }
            6 => {
                w.run_to_week_boundary();
                Ok(())
            }
            7 | 8 => {
                // A ceremony the registry says is due, reported faithfully or as failed.
                if w.reg.plan(w.ctx).is_some() {
                    ceremony = true;
                    let mut outcome = w.outcome();
                    outcome.ok = a % 5 != 0;
                    w.run(outcome).map(|_| ())
                } else {
                    Ok(())
                }
            }
            9 => {
                // A ceremony nobody asked for, or for another set than the one due, is refused.
                let outcome = Outcome {
                    round: before.ceremony_round,
                    kind: if a % 2 == 0 {
                        Kind::Rekey
                    } else {
                        Kind::Reshare
                    },
                    ok: true,
                    new_set: seated.iter().copied().skip(1).collect(),
                    new_key: vec![a, b],
                    takeover_height: w.ctx.height + 10,
                    reveals: Vec::new(),
                };
                let due = w.reg.plan(w.ctx);
                let fits = due
                    .as_ref()
                    .is_some_and(|plan| plan.set == outcome.new_set && plan.kind == outcome.kind);
                let result = w.run(outcome);
                prop_assert_eq!(
                    result.is_ok(),
                    fits,
                    "a ceremony is taken exactly when it is the one that is due"
                );
                ceremony = fits;
                result.map(|_| ())
            }
            // A report on oneself is refused. (The world's own days make the honest reports.)
            10 => w.probe(voter, voter, 10_000, u32::from(b)).map(|_| ()),
            _ => w
                .update(
                    someone,
                    u32::from(a % 9),
                    if b % 2 == 0 { *b"DE" } else { *b"US" },
                )
                .map(|_| ()),
        };
        if result.is_err() && !matches!(kind % 12, 4..=8) {
            // A refusal leaves the state as it was, but for the signer's nonce.
            let mut now = w.reg.clone();
            for (id, op) in now.operators.iter_mut() {
                op.nonce = before.operators[id].nonce;
            }
            prop_assert_eq!(now, before, "a refused input changed the state");
        }
        check(&w, &seated, ceremony)?;
    }
    Ok(())
}

/// How many scripts each property runs.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(48)
}

proptest! {
    // 48 scripts a stage by default; PROPTEST_CASES asks for more.
    #![proptest_config(ProptestConfig { cases: cases(), .. ProptestConfig::default() })]

    #[test]
    fn the_rules_hold_after_any_input_at_shared_key(script in proptest::collection::vec(any::<u8>(), 30..240)) {
        drive(shared_key(), &script)?;
    }

    #[test]
    fn the_rules_hold_after_any_input_at_minority(script in proptest::collection::vec(any::<u8>(), 30..240)) {
        drive(minority(), &script)?;
    }

    #[test]
    fn the_rules_hold_after_any_input_at_open(script in proptest::collection::vec(any::<u8>(), 30..180)) {
        drive(open_full(), &script)?;
    }
}
