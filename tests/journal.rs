use netnut_rotator_rust::journal::{Config, Intent, Journal};
use rusqlite::Connection;

#[test]
fn reserve_and_intent_time_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.sqlite");
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.reserve_min().unwrap(), 1);
    assert!(journal.set_reserve_min(0).is_err());
    assert!(journal.set_reserve_min(9).is_err());
    journal.set_reserve_min(8).unwrap();
    let intent = Intent {
        old: Some("a".into()),
        new: Some("b".into()),
        threshold: None,
        confirmed: false,
        boosted: false,
    };
    journal.begin(&intent).unwrap();
    let started = journal.intent_started_at().unwrap().unwrap();
    assert!(started > 0);
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.reserve_min().unwrap(), 8);
    assert_eq!(journal.intent_started_at().unwrap(), Some(started));
    journal.finish().unwrap();
    assert_eq!(journal.intent_started_at().unwrap(), None);
}

#[test]
fn legacy_upgrade_preserves_pending_handoff_and_settings() {
    for (legacy_interval, expected_interval) in [(60, 180), (300, 300)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE settings (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                url TEXT NOT NULL, enabled INTEGER NOT NULL, interval INTEGER NOT NULL,
                target INTEGER NOT NULL CHECK (target IN (2, 3)), autostart INTEGER NOT NULL,
                boosted_id TEXT
            );
            CREATE TABLE handoff (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                old_id TEXT, new_id TEXT, threshold INTEGER CHECK (threshold BETWEEN 5 AND 10),
                confirmed INTEGER NOT NULL, boosted INTEGER NOT NULL
            );
            CREATE TABLE thresholds (
                id TEXT PRIMARY KEY NOT NULL, threshold INTEGER NOT NULL CHECK (threshold BETWEEN 5 AND 10)
            );
            INSERT INTO handoff VALUES (1, 'old', 'new', 7, 1, 1);
            INSERT INTO thresholds VALUES ('old', 6);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO settings VALUES (1, 'https://legacy.invalid', 1, ?1, 3, 1, 'old')",
            [legacy_interval],
        )
        .unwrap();
        drop(db);

        let journal = Journal::open(&path).unwrap();
        let config = journal.config().unwrap();
        assert_eq!(
            config,
            Config {
                url: "https://legacy.invalid".into(),
                enabled: true,
                interval: expected_interval,
                target: 3,
                autostart: true,
                auto: false,
                min_slots: 2,
                max_slots: 8,
                rpm_per_slot: 10,
                standby_interval: 1800,
            }
        );
        assert_eq!(journal.threshold("old").unwrap(), Some(6));
        assert_eq!(journal.boosted_id().unwrap().as_deref(), Some("old"));
        assert_eq!(
            journal.intent().unwrap(),
            Some(Intent {
                old: Some("old".into()),
                new: Some("new".into()),
                threshold: Some(7),
                confirmed: true,
                boosted: true,
            })
        );
        assert!(
            journal
                .save_config(&Config {
                    url: "https://replacement.invalid".into(),
                    ..config.clone()
                })
                .is_err()
        );

        let updated = Config {
            interval: 60,
            target: 8,
            auto: true,
            min_slots: 3,
            max_slots: 7,
            rpm_per_slot: 15,
            standby_interval: 1200,
            ..config
        };
        journal.save_config(&updated).unwrap();
        drop(journal);
        assert_eq!(Journal::open(&path).unwrap().config().unwrap(), updated);
    }
}

#[test]
fn invalid_settings_do_not_replace_saved_config() {
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal.sqlite")).unwrap();
    let valid = Config {
        interval: 15,
        target: 8,
        min_slots: 8,
        max_slots: 8,
        rpm_per_slot: 1000,
        standby_interval: 86400,
        ..Config::default()
    };
    journal.save_config(&valid).unwrap();
    let invalid = [
        Config {
            interval: 14,
            ..valid.clone()
        },
        Config {
            interval: 3601,
            ..valid.clone()
        },
        Config {
            target: 1,
            ..valid.clone()
        },
        Config {
            target: 9,
            ..valid.clone()
        },
        Config {
            min_slots: 1,
            ..valid.clone()
        },
        Config {
            min_slots: 9,
            ..valid.clone()
        },
        Config {
            min_slots: 2,
            max_slots: 1,
            ..valid.clone()
        },
        Config {
            max_slots: 9,
            ..valid.clone()
        },
        Config {
            max_slots: 7,
            ..valid.clone()
        },
        Config {
            rpm_per_slot: 0,
            ..valid.clone()
        },
        Config {
            rpm_per_slot: 1001,
            ..valid.clone()
        },
        Config {
            standby_interval: 59,
            ..valid.clone()
        },
        Config {
            standby_interval: 86401,
            ..valid.clone()
        },
    ];
    for config in invalid {
        assert!(journal.save_config(&config).is_err(), "{config:?}");
        assert_eq!(journal.config().unwrap(), valid);
    }
    journal
        .save_config(&Config {
            interval: 3600,
            target: 2,
            min_slots: 2,
            max_slots: 2,
            rpm_per_slot: 1,
            standby_interval: 60,
            ..valid
        })
        .unwrap();
}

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
