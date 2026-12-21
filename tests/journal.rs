use netnut_rotator_rust::journal::{Config, Intent, Journal};

#[test]
fn pending_intent_survives_restart_and_fences_router_switch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.sqlite");
    let original = Config {
        url: "https://first.invalid".into(),
        ..Config::default()
    };
    let replacement = Config {
        url: "https://second.invalid".into(),
        enabled: true,
        ..Config::default()
    };
    let intent = Intent {
        old: Some("old".into()),
        new: Some("new".into()),
        threshold: Some(7),
        confirmed: false,
        boosted: true,
    };

    let journal = Journal::open(&path).unwrap();
    journal.save_config(&original).unwrap();
    journal.save_threshold("old", 6).unwrap();
    journal.set_boosted_id(Some("old")).unwrap();
    journal.begin(&intent).unwrap();
    journal.set_confirmed().unwrap();
    drop(journal);

    let journal = Journal::open(&path).unwrap();
    assert!(journal.begin(&intent).is_err());
    assert!(journal.save_config(&replacement).is_err());
    assert_eq!(journal.config().unwrap(), original);
    assert_eq!(journal.threshold("old").unwrap(), Some(6));
    assert_eq!(journal.boosted_id().unwrap().as_deref(), Some("old"));
    assert_eq!(
        journal.intent().unwrap(),
        Some(Intent {
            confirmed: true,
            ..intent
        })
    );

    journal.finish().unwrap();
    journal.save_config(&replacement).unwrap();
    drop(journal);

    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.intent().unwrap(), None);
    assert_eq!(journal.threshold("old").unwrap(), None);
    assert_eq!(journal.boosted_id().unwrap(), None);
    assert_eq!(
        journal.config().unwrap(),
        Config {
            enabled: false,
            ..replacement
        }
    );
}
