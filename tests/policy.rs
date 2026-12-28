use netnut_rotator_rust::rotation::{Account, Decision, DecisionInput, Quota, QuotaWindow, decide};
use std::collections::HashMap;

#[test]
fn reserve_shortage_distinguishes_unknown() {
    use netnut_rotator_rust::alerts::reserve_shortage;
    assert_eq!(reserve_shortage(1, 1, 2), None);
    assert_eq!(reserve_shortage(1, 0, 2), Some(true));
    assert_eq!(reserve_shortage(2, 9, 2), Some(false));
}

#[test]
fn preview_uses_same_policy() {
    use netnut_rotator_rust::rotation::preview;
    let accounts = [
        active("a", known(50.0, None), 10),
        standby("b", known(21.0, None)),
    ];
    let input = input(&accounts, 2);
    assert_eq!(preview(&input, &HashMap::new()), decide(&input));
}

#[test]
fn standby_eligibility_distinguishes_unknown_and_manual_off() {
    use netnut_rotator_rust::engine::AccountView;
    let mut view = AccountView {
        id: "account".into(),
        active: false,
        quota: Quota::Unknown,
        ready: false,
        threshold: None,
        checked_at: None,
    };
    assert_eq!(view.eligibility(false), "unread");
    assert_eq!(view.eligibility(true), "manual_off");
    view.checked_at = Some(1);
    assert_eq!(view.eligibility(false), "quota_missing");
    view.quota = known(20.0, None);
    assert_eq!(view.eligibility(false), "insufficient_quota");
    view.quota = known(21.0, None);
    view.ready = true;
    assert_eq!(view.eligibility(false), "ready");
}

fn known(percent: f64, reset_at: Option<i64>) -> Quota {
    with_weekly(percent, reset_at, Some(100.0))
}

fn with_weekly(percent: f64, reset_at: Option<i64>, weekly: Option<f64>) -> Quota {
    Quota::Known {
        percent,
        reset_at,
        weekly: weekly.map(|percent| QuotaWindow {
            percent,
            reset_at: None,
        }),
    }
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
        (with_weekly(100.0, None, None), Decision::Keep),
        (with_weekly(100.0, None, Some(0.0)), Decision::ReadStandbys),
        (
            Quota::WeeklyOnly(QuotaWindow {
                percent: 0.0,
                reset_at: None,
            }),
            Decision::ReadStandbys,
        ),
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
    assert_eq!(decide(&data), Decision::Hold("No eligible Codex standby"));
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
fn fills_and_replaces_at_every_supported_target() {
    for target in 2..=8 {
        let mut accounts: Vec<_> = (1..target)
            .map(|id| active(&id.to_string(), known(80.0, None), 10))
            .collect();
        accounts.push(standby("new", known(99.0, None)));
        let mut data = input(&accounts, target);
        assert_eq!(decide(&data), Decision::ReadStandbys);
        data.standbys_read = true;
        assert_eq!(decide(&data), Decision::Fill("new".into()));

        accounts.push(active("old", Quota::AccountFault, 5));
        let mut data = input(&accounts, target);
        assert_eq!(decide(&data), Decision::ReadStandbys);
        data.standbys_read = true;
        assert_eq!(
            decide(&data),
            Decision::Replace {
                old: "old".into(),
                new: "new".into()
            },
        );
    }
}

#[test]
fn invalid_targets_and_capacity_overruns_hold() {
    let accounts: Vec<_> = (0..9)
        .map(|id| active(&id.to_string(), known(80.0, None), 10))
        .collect();
    for target in [0, 1, 9, u8::MAX] {
        assert_eq!(
            decide(&input(&accounts[..2], target)),
            Decision::Hold("Target must be 2–8 slots")
        );
    }
    let pending = HashMap::new();
    let mut data = input(&accounts, 8);
    data.retire_authorized = true;
    data.pending = Some(&pending);
    assert_eq!(
        decide(&data),
        Decision::Hold("More than 8 active slots; reconcile manually")
    );
}

#[test]
fn retirement_needs_authorization_fresh_pending_and_two_healthy_survivors() {
    let mut accounts = [
        active("a", known(70.0, None), 5),
        active("b", known(80.0, None), 10),
        active("boost", known(70.0, None), 10),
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
    data.boosted_id = Some("b");
    assert_eq!(decide(&data), Decision::Retire("a".into()));
    let busy = HashMap::from([("a".into(), 1), ("b".into(), 0), ("boost".into(), 1)]);
    data.pending = Some(&busy);
    assert_eq!(decide(&data), Decision::Retire("b".into()));

    accounts[2].quota = Quota::Unknown;
    let mut data = input(&accounts, 2);
    data.retire_authorized = true;
    data.pending = Some(&busy);
    assert!(matches!(decide(&data), Decision::Hold(_)));
    data.pending = Some(&empty);
    assert_eq!(decide(&data), Decision::Retire("boost".into()));
    accounts[0].quota = known(5.0, None);
    let mut data = input(&accounts, 2);
    data.retire_authorized = true;
    data.pending = Some(&empty);
    assert!(matches!(decide(&data), Decision::Hold(_)));
}

#[test]
fn retirement_keeps_target_healthy_survivors_and_prefers_unhealthy() {
    let mut accounts: Vec<_> = (0..5)
        .map(|id| active(&id.to_string(), known(40.0, None), 5))
        .collect();
    accounts.push(active("spent", known(5.0, None), 5));
    accounts.push(active("fault", Quota::AccountFault, 5));
    let empty = HashMap::new();
    let busy = HashMap::from([("fault".into(), 1), ("spent".into(), 1)]);
    let mut data = input(&accounts, 5);
    data.retire_authorized = true;
    data.boosted_id = Some("0");
    data.pending = Some(&empty);
    assert_eq!(decide(&data), Decision::Retire("fault".into()));
    data.pending = Some(&busy);
    assert!(matches!(decide(&data), Decision::Hold(_)));

    accounts[0].quota = Quota::Unknown;
    let mut data = input(&accounts, 5);
    data.retire_authorized = true;
    data.pending = Some(&empty);
    assert!(matches!(decide(&data), Decision::Hold(_)));
}
