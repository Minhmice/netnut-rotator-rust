use netnut_rotator_rust::engine::{Flow, next_step};

#[test]
fn activation_readback_precedes_deactivation() {
    assert_eq!(
        next_step(false, Some(true), Some(false), 2, true),
        Flow::Enable
    );
    assert_eq!(
        next_step(false, Some(true), Some(true), 3, true),
        Flow::Confirm
    );
    assert_eq!(
        next_step(true, Some(true), Some(true), 3, true),
        Flow::Disable
    );
    assert_eq!(
        next_step(true, Some(false), Some(true), 2, true),
        Flow::Finish
    );
}

#[test]
fn ambiguous_writes_are_read_before_recovery_and_never_open_a_fourth_slot() {
    assert_eq!(next_step(false, Some(true), None, 2, true), Flow::Hold);
    assert_eq!(
        next_step(false, Some(true), Some(false), 3, true),
        Flow::Hold
    );
    assert_eq!(
        next_step(true, Some(true), Some(false), 2, true),
        Flow::Hold
    );
    assert_eq!(
        next_step(true, Some(true), Some(true), 3, false),
        Flow::Hold
    );
}
