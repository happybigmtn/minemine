//! Which test covers which refusal, and a check of the tests' own arithmetic.
//!
//! `covered_by` is an exhaustive match over `Refusal`: a variant added to the kernel without a
//! line here stops this file compiling, and a line that names a test which does not exist, or a
//! test that never mentions the variant, fails `every_refusal_has_a_test_that_names_it`.

mod common;

use common::ratio;
use mine_kernel::Refusal;

/// The file (under `tests/`) and the test that produces a refusal, asserts the exact effect and
/// asserts that the state changed in nothing but what the kernel documents.
fn covered_by(why: Refusal) -> (&'static str, &'static str) {
    const ACCOUNTS: &str = "rules_accounts.rs";
    const MINING: &str = "rules_mining.rs";
    const TABLES: &str = "rules_tables.rs";
    const STAKING: &str = "rules_staking.rs";
    const MARKET: &str = "rules_market.rs";
    const INSTRUCTIONS: &str = "rules_instructions.rs";
    const LADDER: &str = "rules_ladder.rs";
    const CREDITS: &str = "rules_credits.rs";
    const KEYS: &str = "rules_keys.rs";
    const OWNERS: &str = "rules_owners.rs";
    const FORWARD: &str = "rules_forward.rs";
    const HOUSE: &str = "rules_house.rs";
    const JACKPOT: &str = "rules_jackpot.rs";
    const BIZ: &str = "rules_biz.rs";
    const SPOT: &str = "rules_spot.rs";
    const PERP: &str = "rules_perp.rs";
    const ART: &str = "rules_art.rs";
    const CUSTODY: &str = "rules_custody.rs";
    const D505: &str = "rules_d505.rs";
    match why {
        Refusal::CustodyConfig => (CUSTODY, "custody_bounds_and_distinct_votes"),
        Refusal::CustodyProposal => (CUSTODY, "custody_bounds_and_distinct_votes"),
        Refusal::CustodyNotReady => (CUSTODY, "custody_delay_spend_allowlist_and_expiry"),
        Refusal::WrongHeight => (ACCOUNTS, "a_block_with_the_wrong_height_is_refused_whole"),
        Refusal::TimeWentBack => (ACCOUNTS, "a_block_whose_time_went_back_is_refused_whole"),
        Refusal::NoAccount => (ACCOUNTS, "a_key_with_no_account_cannot_sign"),
        Refusal::BadNonce => (
            ACCOUNTS,
            "a_nonce_that_is_not_the_signers_next_is_refused_so_nothing_is_replayed",
        ),
        Refusal::LaneFull => (
            ACCOUNTS,
            "a_block_takes_at_most_its_general_lane_of_transactions",
        ),
        Refusal::AllowanceSpent => (
            ACCOUNTS,
            "an_account_sends_at_most_its_allowance_of_general_transactions_in_an_epoch",
        ),
        Refusal::ZeroAmount => (ACCOUNTS, "a_transfer_of_nothing_is_refused"),
        Refusal::Insufficient => (ACCOUNTS, "no_account_spends_what_it_does_not_hold"),
        Refusal::SelfTransfer => (ACCOUNTS, "a_transfer_to_oneself_is_refused"),
        Refusal::NewAccountTooSmall => (
            ACCOUNTS,
            "a_transfer_that_would_make_an_account_under_one_mine_is_refused",
        ),
        Refusal::NoSuchReceiver => (
            ACCOUNTS,
            "embers_move_between_accounts_that_exist_and_may_hold_them",
        ),
        Refusal::AccountExists => (ACCOUNTS, "an_invite_to_an_account_that_exists_is_refused"),
        Refusal::NotAllowed => (
            ACCOUNTS,
            "the_projects_service_keys_send_and_receive_no_money",
        ),
        Refusal::FaucetShut => (
            ACCOUNTS,
            "the_faucet_is_shut_until_its_account_first_holds_its_opening_balance",
        ),
        Refusal::AlreadyGranted => (
            ACCOUNTS,
            "a_first_grant_is_twenty_unrestricted_mine_from_the_faucets_account_once_an_account",
        ),
        Refusal::NoSuchPlace => (ACCOUNTS, "a_place_that_does_not_exist_cannot_be_set"),
        Refusal::EvidenceShort => (
            ACCOUNTS,
            "accepted_evidence_pays_its_bounty_from_the_evidence_account_while_it_can",
        ),
        Refusal::BadMiningClose => (
            MINING,
            "an_epoch_is_made_final_at_the_close_of_the_second_hour_after_it_and_only_once",
        ),
        Refusal::TablesShut => (
            TABLES,
            "tables_are_shut_until_the_bots_account_first_holds_its_opening_balance",
        ),
        Refusal::NoSuchTier => (
            TABLES,
            "a_tier_that_does_not_exist_cannot_be_entered_or_seated",
        ),
        Refusal::AlreadyHeld => (TABLES, "a_key_holds_one_buy_in_in_a_lobby"),
        Refusal::NotHeld => (
            TABLES,
            "there_is_nothing_to_leave_or_release_where_no_buy_in_is_held",
        ),
        Refusal::BotsOut => (
            TABLES,
            "house_seats_sit_at_a_public_table_of_any_tier_and_never_in_a_private_room",
        ),
        Refusal::SessionRefused => (
            TABLES,
            "a_session_key_spends_at_most_its_budget_and_only_on_buy_ins",
        ),
        Refusal::SessionState => (
            TABLES,
            "a_key_is_delegated_once_and_there_is_nothing_to_revoke_where_nothing_is_delegated",
        ),
        Refusal::NoSuchTable => (TABLES, "a_table_that_is_not_open_cannot_be_paid_or_faulted"),
        Refusal::BadSeats => (
            TABLES,
            "seats_too_few_too_many_repeated_or_without_a_held_buy_in_are_refused",
        ),
        Refusal::FwdShut => (
            FORWARD,
            "at_the_big_bang_the_contract_settles_and_what_the_maker_and_the_bank_hold_joins_the_liquidity",
        ),
        Refusal::FwdTooSmall => (
            FORWARD,
            "a_trade_under_the_least_a_trade_may_be_is_refused",
        ),
        Refusal::FwdUnmet => (
            FORWARD,
            "a_trade_that_gives_less_than_its_least_moves_nothing",
        ),
        Refusal::FwdNoPosition => (
            FORWARD,
            "a_close_needs_the_shares_and_takes_out_the_least_a_trade_may_unless_it_is_the_whole_position",
        ),
        Refusal::FwdFault => (
            FORWARD,
            "a_sum_that_would_go_below_nothing_refuses_its_transaction_and_undoes_it_and_no_validator_stops",
        ),
        Refusal::FwdLimit => (
            "bankruptcy_remote.rs",
            "ndf_exposure_caps_and_trade_cap_refuse_over_limit",
        ),
        Refusal::GameSuspended => (
            TABLES,
            "a_suspended_game_is_not_seated_until_a_release_lifts_it",
        ),
        Refusal::SplitDoesNotAddUp => (
            TABLES,
            "a_division_that_adds_up_to_one_unit_more_than_the_pool_less_the_rake_is_refused",
        ),
        Refusal::StakingShut => (
            STAKING,
            "staking_is_shut_until_seven_days_after_tables_open",
        ),
        Refusal::BadTerm => (STAKING, "during_incubation_a_stake_has_no_term"),
        Refusal::LockShortened => (
            STAKING,
            "in_the_window_a_term_of_one_to_forty_eight_months_is_chosen_and_cannot_be_shortened",
        ),
        Refusal::NoStake => (STAKING, "notice_can_be_given_only_on_what_is_staked"),
        Refusal::Locked => (
            STAKING,
            "after_the_crossing_a_stake_does_not_leave_on_notice",
        ),
        Refusal::NotInWindow => (
            STAKING,
            "the_window_opens_thirty_days_before_the_backstop_and_not_an_hour_sooner",
        ),
        Refusal::EmberEnded => (
            MARKET,
            "after_the_last_batch_swaps_waiting_swaps_and_ember_transfers_are_refused",
        ),
        Refusal::WaitingState => (
            MARKET,
            "an_account_has_one_waiting_swap_and_cancels_only_one_it_has",
        ),
        Refusal::BadAnnouncement => (
            MARKET,
            "an_announcement_too_early_too_late_too_short_of_notice_or_not_the_first_is_refused",
        ),
        Refusal::BadBeacon => (
            MARKET,
            "the_bank_trades_once_on_each_hours_beacon_and_never_on_one_from_the_future",
        ),
        Refusal::BadMinute => (
            CREDITS,
            "after_its_first_check_a_share_lands_as_its_minute_closes_and_is_provisional",
        ),
        Refusal::BadCheck => (
            CREDITS,
            "a_check_is_refused_before_the_close_of_the_second_hour_after_or_twice_or_out_of_order",
        ),
        Refusal::BadFirstCheck => (
            CREDITS,
            "a_first_check_is_refused_twice_after_a_check_for_the_projects_keys_with_nothing_waiting_or_too_late",
        ),
        Refusal::BadNotice => (
            LADDER,
            "a_change_with_too_little_notice_or_out_of_range_is_refused",
        ),
        Refusal::BadInstructions => (
            INSTRUCTIONS,
            "instructions_whose_parts_pass_the_whole_or_that_name_the_account_itself_are_refused",
        ),
        Refusal::NoSuchKey => (
            KEYS,
            "a_key_the_account_never_authorised_or_has_revoked_signs_nothing",
        ),
        Refusal::KeyExpired => (
            KEYS,
            "a_session_key_signs_up_to_its_last_height_and_not_after",
        ),
        Refusal::OutOfScope => (KEYS, "a_session_key_does_only_what_its_scope_names"),
        Refusal::OverLimit => (
            KEYS,
            "a_session_key_spends_up_to_its_daily_limit_and_not_a_unit_more",
        ),
        Refusal::OverTips => (
            KEYS,
            "a_session_key_tips_up_to_its_daily_allowance_and_not_a_unit_more",
        ),
        Refusal::NotOwner => (KEYS, "a_session_key_can_neither_authorise_nor_revoke_a_key"),
        Refusal::KeysFull => (
            KEYS,
            "an_account_has_at_most_four_session_keys_and_an_expired_one_makes_room",
        ),
        Refusal::BadKey => (
            KEYS,
            "a_grant_that_names_the_account_no_scope_or_a_bad_expiry_is_refused",
        ),
        Refusal::OverCeiling => (
            OWNERS,
            "a_passkey_grants_a_session_key_only_inside_the_ceilings",
        ),
        Refusal::NeedsKey => (OWNERS, "a_passkey_signs_only_what_is_bounded_or_delayed"),
        Refusal::OwnerPending => (OWNERS, "one_change_waits_at_a_time"),
        Refusal::OwnerExists => (OWNERS, "an_owner_is_added_once"),
        Refusal::NoSuchOwner => (OWNERS, "an_owner_that_is_not_one_cannot_be_removed"),
        Refusal::OwnersFull => (OWNERS, "an_account_has_at_most_six_owners"),
        Refusal::LastOwner => (OWNERS, "the_last_owner_cannot_be_removed"),
        Refusal::Outranked => (
            OWNERS,
            "a_weaker_owner_neither_cancels_nor_displaces_a_strongers_change",
        ),
        Refusal::NothingPending => (
            OWNERS,
            "any_owner_cancels_a_waiting_change_and_only_a_waiting_one",
        ),
        Refusal::HouseRound => (
            HOUSE,
            "a_books_number_is_new_and_a_settlement_names_an_open_book",
        ),
        Refusal::HouseStake => (
            HOUSE,
            "a_book_stakes_at_least_the_least_and_costs_no_more_than_its_stake",
        ),
        Refusal::HouseLimit => (HOUSE, "admission_refuses_a_whole_book_over_a1_to_a4"),
        Refusal::HouseShut => (HOUSE, "a_casino_game_takes_books_only_while_switched_on"),
        Refusal::HousePool => (
            JACKPOT,
            "a_feed_that_is_not_the_pools_exact_fraction_refuses_the_whole_book",
        ),
        Refusal::BadParam => (BIZ, "admission_gates_hold"),
        Refusal::NoSuchPool => (BIZ, "receipt_binds_product_rules"),
        Refusal::NoSuchProduct => (BIZ, "receipt_binds_product_rules"),
        Refusal::PoolNotActive => (BIZ, "pause_stops_only_admissions"),
        Refusal::PoolAdmission => (BIZ, "admission_gates_hold"),
        Refusal::PoolNotFunded => (BIZ, "admission_gates_hold"),
        Refusal::ObligationSettled => (BIZ, "settle_is_terminal"),
        Refusal::ConflictingReceipt => (BIZ, "two_indexers_one_fill"),
        Refusal::StalePolicy => (BIZ, "stale_policy_receipt_refused"),
        Refusal::SpotPoolExists => (SPOT, "spot_pool_creation_gates_and_duplicates"),
        Refusal::SpotSlippage => (SPOT, "spot_lp_slippage_and_removal_bounds"),
        Refusal::PerpShut => (
            PERP,
            "a_stale_mark_stops_new_opens_and_follows_the_declared_policy",
        ),
        Refusal::PerpTerms => (PERP, "margin_sufficiency_refuses_undermargined_opens"),
        Refusal::MmGuardBound => (
            "trade_split.rs",
            "mm_guard_respects_thresholds_cooldown_and_window_budget_caps",
        ),
        Refusal::ArtNoSuchRelease => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtReleaseClosed => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtSupplyCap => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtNoSuchToken => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtTokenBurned => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtTokenListed => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtTokenNotListed => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtTokenPending => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtAskCooldown => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtSelfMatch => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtBidTooLow => (ART, "art_refusals_cover_every_guard_atomically"),
        Refusal::ArtNotRevealed => (
            ART,
            "aud03_commit_reveal_blocks_same_block_sniping_and_tie_grinding",
        ),
        Refusal::ArtRevealTooEarly => (
            ART,
            "aud03_commit_reveal_blocks_same_block_sniping_and_tie_grinding",
        ),
        Refusal::ArtAlreadyRevealed => (
            ART,
            "aud03_commit_reveal_blocks_same_block_sniping_and_tie_grinding",
        ),
        Refusal::UnsupportedRulesVersion => (
            LADDER,
            "a_rules_upgrade_notice_activates_at_its_height_and_refuses_unknown_versions",
        ),
        Refusal::BridgeDisabled => (
            D505,
            "bridge_disabled_at_genesis_refuses_usdc_transfer_and_burn",
        ),
        Refusal::RulesVersionInactive => (
            D505,
            "h3_module_gate_refuses_until_rules_version_activates",
        ),
        Refusal::LossClaimInvalid => (
            D505,
            "loss_claim_bitset_airdrop_enforces_proof_and_single_claim",
        ),
        Refusal::NothingToSweep => (D505, "sweep_expired_refuses_when_no_deposit_is_eligible"),
        Refusal::VaultCap => (
            "liquidity_rules.rs",
            "protocol_vault_enforces_listing_gate_caps_and_realized_loss",
        ),
        Refusal::OddsClosed => (
            "liquidity_rules.rs",
            "odds_v1_order_book_matches_and_resolves_atomically_from_chain_state",
        ),
        Refusal::AlreadyExists => (
            "rules_meme_canonical_auction.rs",
            "canonical_ticker_uniqueness_and_anti_snipe_refund_conservation",
        ),
        Refusal::Season1PointsInvalid => (
            "rules_v42_fable_hardening.rs",
            "v51_d437_community_split_season1_linear_release_and_lockstep_isolation",
        ),
    }
}

/// Every refusal. `covered_by` keeps this honest: a variant missing here is still a compile error
/// there, and the count below is checked against the kernel's own source.
const ALL: [Refusal; 112] = [
    Refusal::CustodyConfig,
    Refusal::CustodyProposal,
    Refusal::CustodyNotReady,
    Refusal::WrongHeight,
    Refusal::TimeWentBack,
    Refusal::NoAccount,
    Refusal::BadNonce,
    Refusal::LaneFull,
    Refusal::AllowanceSpent,
    Refusal::ZeroAmount,
    Refusal::Insufficient,
    Refusal::SelfTransfer,
    Refusal::NewAccountTooSmall,
    Refusal::NoSuchReceiver,
    Refusal::AccountExists,
    Refusal::NotAllowed,
    Refusal::FaucetShut,
    Refusal::AlreadyGranted,
    Refusal::TablesShut,
    Refusal::NoSuchTier,
    Refusal::AlreadyHeld,
    Refusal::NotHeld,
    Refusal::BotsOut,
    Refusal::SessionRefused,
    Refusal::SessionState,
    Refusal::NoSuchTable,
    Refusal::BadSeats,
    Refusal::GameSuspended,
    Refusal::FwdShut,
    Refusal::FwdTooSmall,
    Refusal::FwdUnmet,
    Refusal::FwdNoPosition,
    Refusal::FwdFault,
    Refusal::FwdLimit,
    Refusal::SplitDoesNotAddUp,
    Refusal::StakingShut,
    Refusal::BadTerm,
    Refusal::LockShortened,
    Refusal::NoStake,
    Refusal::Locked,
    Refusal::NotInWindow,
    Refusal::EmberEnded,
    Refusal::WaitingState,
    Refusal::BadInstructions,
    Refusal::BadMiningClose,
    Refusal::BadAnnouncement,
    Refusal::NoSuchPlace,
    Refusal::EvidenceShort,
    Refusal::BadBeacon,
    Refusal::BadNotice,
    Refusal::BadMinute,
    Refusal::BadCheck,
    Refusal::BadFirstCheck,
    Refusal::NoSuchKey,
    Refusal::KeyExpired,
    Refusal::OutOfScope,
    Refusal::OverLimit,
    Refusal::OverTips,
    Refusal::NotOwner,
    Refusal::KeysFull,
    Refusal::BadKey,
    Refusal::OverCeiling,
    Refusal::NeedsKey,
    Refusal::OwnerPending,
    Refusal::OwnerExists,
    Refusal::NoSuchOwner,
    Refusal::OwnersFull,
    Refusal::LastOwner,
    Refusal::NothingPending,
    Refusal::Outranked,
    Refusal::HouseRound,
    Refusal::HouseStake,
    Refusal::HouseLimit,
    Refusal::HouseShut,
    Refusal::HousePool,
    Refusal::BadParam,
    Refusal::NoSuchPool,
    Refusal::NoSuchProduct,
    Refusal::PoolNotActive,
    Refusal::PoolAdmission,
    Refusal::PoolNotFunded,
    Refusal::ObligationSettled,
    Refusal::ConflictingReceipt,
    Refusal::StalePolicy,
    Refusal::SpotPoolExists,
    Refusal::SpotSlippage,
    Refusal::PerpShut,
    Refusal::PerpTerms,
    Refusal::MmGuardBound,
    Refusal::ArtNoSuchRelease,
    Refusal::ArtReleaseClosed,
    Refusal::ArtSupplyCap,
    Refusal::ArtNoSuchToken,
    Refusal::ArtTokenBurned,
    Refusal::ArtTokenListed,
    Refusal::ArtTokenNotListed,
    Refusal::ArtTokenPending,
    Refusal::ArtAskCooldown,
    Refusal::ArtSelfMatch,
    Refusal::ArtBidTooLow,
    Refusal::ArtNotRevealed,
    Refusal::ArtRevealTooEarly,
    Refusal::ArtAlreadyRevealed,
    Refusal::UnsupportedRulesVersion,
    Refusal::BridgeDisabled,
    Refusal::RulesVersionInactive,
    Refusal::LossClaimInvalid,
    Refusal::NothingToSweep,
    Refusal::VaultCap,
    Refusal::OddsClosed,
    Refusal::AlreadyExists,
    Refusal::Season1PointsInvalid,
];

/// The text of one test function in a test file: from its `fn` line to the next line that is a
/// lone closing brace.
fn body_of<'a>(source: &'a str, test: &str) -> Option<&'a str> {
    let start = source.find(&format!("\nfn {test}("))?;
    let rest = &source[start..];
    let end = rest.find("\n}\n")?;
    Some(&rest[..end])
}

#[test]
fn every_refusal_has_a_test_that_names_it() {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for why in ALL {
        let (file, test) = covered_by(why);
        let source = std::fs::read_to_string(tests.join(file))
            .unwrap_or_else(|e| panic!("{file} cannot be read: {e}"));
        let body = body_of(&source, test).unwrap_or_else(|| {
            panic!("{why:?} is said to be covered by {test} in {file}, which is not there")
        });
        assert!(
            body.contains(&format!("Refusal::{why:?}")),
            "{test} in {file} is said to cover {why:?} and never names it"
        );
        let before = &source[..source.find(&format!("\nfn {test}(")).unwrap()];
        let attributes = before.rsplit("\n\n").next().unwrap_or("");
        assert!(
            attributes.contains("#[test]") && !attributes.contains("#[ignore"),
            "{test} in {file} must be a test that runs"
        );
    }
}

#[test]
fn the_list_of_refusals_is_the_kernels_whole_list() {
    // Each variant once.
    for (i, a) in ALL.iter().enumerate() {
        assert!(!ALL[..i].contains(a), "{a:?} is listed twice");
    }
    // And as many as the kernel declares: the variants of `Refusal` in `src/effect.rs` are the
    // lines of its body that are a bare name and a comma.
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/effect.rs"),
    )
    .expect("src/effect.rs");
    let start = source.find("pub enum Refusal {").expect("the enum");
    let body = &source[start..];
    let body = &body[..body.find("\n}\n").expect("its end")];
    let declared = body
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.ends_with(',')
                && line[..line.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric())
        })
        .count();
    assert_eq!(declared, ALL.len());
}

#[test]
fn the_tests_own_ratio_is_exact_past_128_bits() {
    // Checked against arbitrary-precision arithmetic outside this crate.
    assert_eq!(ratio(0, 5, 7), 0);
    assert_eq!(ratio(6, 7, 3), 14);
    assert_eq!(ratio(7, 7, 2), 24);
    assert_eq!(ratio(u128::MAX, 3, 6), u128::MAX / 2);
    let mine = 1_000_000_000_000_000_000u128;
    // 99.75 Embers sold into 100,000 Embers and 100 million MINE.
    assert_eq!(
        ratio(
            9_975 * mine / 100,
            100_000_000 * mine,
            100_000 * mine + 9_975 * mine / 100
        ),
        99_650_598_527_968_351_569_309
    );
    // 1,000 MINE sold into the same pool.
    assert_eq!(
        ratio(
            1_000 * mine,
            100_000 * mine,
            100_000_000 * mine + 1_000 * mine
        ),
        999_990_000_099_999_000
    );
    // All MINE times all MINE over all MINE.
    let all = 1_000_000_000 * mine;
    assert_eq!(ratio(all, all - 1, all), all - 1);
    assert_eq!(ratio(all - 1, all - 1, all), all - 2);
}
