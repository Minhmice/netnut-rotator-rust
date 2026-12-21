use netnut_rotator_rust::rotation::{Account, Decision, DecisionInput, Quota, decide};
use std::collections::HashMap;

fn known(percent: f64, reset_at: Option<i64>) -> Quota {
    Quota::Known { percent, reset_at }
}

fn active(id: &str, quota: Quota, threshold: u8) -> Account {
    Account {
        id: id.into(),
        active: true,
        quota,
        threshold: Some(threshold),
    }
}

fn standby(id: &str, quota: Quota) -> Account {
    Account {
        id: id.into(),
        active: false,
        quota,
        threshold: None,
    }
}

fn input(accounts: &[Account], target: u8) -> DecisionInput<'_> {
    DecisionInput {
        accounts,
        target,
        standbys_read: false,
        retire_authorized: false,
        boosted_id: None,
        pending: None,
    }
}

#[test]
fn only_confirmed_exhaustion_or_account_fault_prompts_standby_reads() {
    for (quota, expected) in [
        (known(5.01, None), Decision::Keep),
        (known(5.0, None), Decision::ReadStandbys),
        (known(0.0, None), Decision::ReadStandbys),
        (Quota::AccountFault, Decision::ReadStandbys),
        (Quota::Unknown, Decision::Keep),
        (known(-1.0, None), Decision::Keep),
        (known(f64::NAN, None), Decision::Keep),
        (known(f64::INFINITY, None), Decision::Keep),
        (known(101.0, None), Decision::Keep),
    ] {
        let accounts = [
            active("a", quota, 5),
            active("b", known(11.0, None), 10),
            standby("c", Quota::Unknown),
        ];
        assert_eq!(decide(&input(&accounts, 2)), expected);
    }
    let accounts = [
        active("a", known(80.0, None), 5),
        active("b", known(10.0, None), 10),
        standby("c", Quota::Unknown),
    ];
    assert_eq!(decide(&input(&accounts, 2)), Decision::ReadStandbys);
}

#[test]
fn replacement_ranks_fresh_eligible_standbys_by_quota_reset_and_id() {
    let accounts = [
        active("old", known(0.0, None), 5),
        active("healthy", known(80.0, None), 10),
        standby("boundary", known(20.0, None)),
        standby("fault", Quota::AccountFault),
        standby("invalid", known(101.0, None)),
        standby("low", known(50.0, Some(1))),
        standby("no-reset", known(60.0, None)),
        standby("late-reset", known(60.0, Some(30))),
        standby("z", known(60.0, Some(10))),
        standby("a", known(60.0, Some(10))),
    ];
    let mut data = input(&accounts, 2);
    assert_eq!(decide(&data), Decision::ReadStandbys);
    data.standbys_read = true;
    assert_eq!(
        decide(&data),
        Decision::Replace {
            old: "old".into(),
            new: "a".into()
        }
    );
    data.accounts = &accounts[..5];
    assert_eq!(decide(&data), Decision::Keep);
}

#[test]
fn vacant_slot_fills_without_retiring_unknown_incumbent() {
    let accounts = [
        active("unknown", Quota::Unknown, 8),
        standby("new", known(20.01, None)),
    ];
    let mut data = input(&accounts, 2);
    assert_eq!(decide(&data), Decision::ReadStandbys);
    data.standbys_read = true;
    assert_eq!(decide(&data), Decision::Fill("new".into()));
}

#[test]
fn three_active_accounts_block_handoff_and_more_than_three_block_reconciliation() {
    let accounts = [
        active("old", Quota::AccountFault, 5),
        active("b", known(70.0, None), 10),
        active("c", known(80.0, None), 10),
        active("d", known(90.0, None), 10),
        standby("new", known(99.0, None)),
    ];
    let mut data = input(&accounts[..3], 3);
    assert!(matches!(decide(&data), Decision::Hold(_)));
    data.accounts = &accounts;
    data.target = 2;
    data.retire_authorized = true;
    data.standbys_read = true;
    let empty = HashMap::new();
    data.pending = Some(&empty);
    assert!(matches!(decide(&data), Decision::Hold(_)));
    data.target = 4;
    assert!(matches!(decide(&data), Decision::Hold(_)));
}

#[test]
fn retirement_needs_authorization_fresh_pending_and_two_healthy_survivors() {
    let mut accounts = [
        active("a", known(70.0, None), 5),
        active("b", known(80.0, None), 10),
        active("boost", known(90.0, None), 10),
    ];
    let empty = HashMap::new();
    let mut data = input(&accounts, 2);
    data.boosted_id = Some("boost");
    data.pending = Some(&empty);
    assert!(matches!(decide(&data), Decision::Hold(_)));
    data.retire_authorized = true;
    data.pending = None;
    assert!(matches!(decide(&data), Decision::Hold(_)));
    data.pending = Some(&empty);
    assert_eq!(decide(&data), Decision::Retire("boost".into()));
    let busy = HashMap::from([("a".into(), 1), ("b".into(), 0), ("boost".into(), 1)]);
    data.pending = Some(&busy);
    assert_eq!(decide(&data), Decision::Retire("b".into()));

    accounts[2].quota = Quota::Unknown;
    let mut data = input(&accounts, 2);
    data.retire_authorized = true;
    data.pending = Some(&busy);
    assert!(matches!(decide(&data), Decision::Hold(_)));
    accounts[0].quota = known(5.0, None);
    let mut data = input(&accounts, 2);
    data.retire_authorized = true;
    data.pending = Some(&empty);
    assert!(matches!(decide(&data), Decision::Hold(_)));
}
