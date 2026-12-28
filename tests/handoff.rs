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
fn paused_handoff_never_drains_or_enables() {
    assert_eq!(
        next_step(false, Some(true), Some(false), 8, false),
        Flow::Hold
    );
    assert_eq!(
        next_step(false, Some(true), Some(false), 2, false),
        Flow::Hold
    );
    assert_eq!(
        next_step(true, Some(true), Some(true), 3, false),
        Flow::Hold
    );
}

#[test]
fn ambiguous_writes_resume_without_opening_a_ninth_slot() {
    assert_eq!(next_step(false, Some(true), None, 2, true), Flow::Hold);
    assert_eq!(
        next_step(false, Some(true), Some(false), 8, true),
        Flow::Drain
    );
    assert_eq!(
        next_step(false, Some(false), Some(false), 7, true),
        Flow::Enable
    );
    assert_eq!(
        next_step(false, Some(true), Some(false), 9, true),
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
