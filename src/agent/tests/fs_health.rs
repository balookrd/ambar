use std::collections::HashSet;

use super::*;

#[test]
fn evicts_once_when_ext4_errors_increase_and_quorum_is_available() {
    let mut tracker = FsHealthTracker::new();
    let e0 = Ext4Errors {
        errors_count: 1,
        last_error_time: 1000,
    };
    let e1 = Ext4Errors {
        errors_count: 2,
        last_error_time: 1050,
    };

    // Baseline recorded on first observation (pre-existing superblock errors do not trigger).
    assert_eq!(tracker.check("vol-a", true, true, Some(e0)), FsHealthAction::None);

    // Error happens while quorum is lost -> wait for quorum recovery (or QuorumTracker).
    assert_eq!(tracker.check("vol-a", true, false, Some(e1)), FsHealthAction::None);

    // Quorum recovers while ext4 is broken -> evict once.
    assert_eq!(
        tracker.check("vol-a", true, true, Some(e1)),
        FsHealthAction::EvictPods {
            prev_errors: 1,
            curr_errors: 2,
        }
    );

    // Subsequent ticks do not re-evict.
    assert_eq!(tracker.check("vol-a", true, true, Some(e1)), FsHealthAction::None);

    // Unmount clears baseline; remount starts fresh with e1 as new baseline.
    assert_eq!(tracker.check("vol-a", false, true, None), FsHealthAction::None);
    assert_eq!(tracker.check("vol-a", true, true, Some(e1)), FsHealthAction::None);
}

#[test]
fn retry_eviction_rearms_trigger_after_api_failure() {
    let mut tracker = FsHealthTracker::new();
    let e0 = Ext4Errors {
        errors_count: 0,
        last_error_time: 0,
    };
    let e1 = Ext4Errors {
        errors_count: 1,
        last_error_time: 2000,
    };

    assert_eq!(tracker.check("vol-a", true, true, Some(e0)), FsHealthAction::None);
    assert_eq!(
        tracker.check("vol-a", true, true, Some(e1)),
        FsHealthAction::EvictPods {
            prev_errors: 0,
            curr_errors: 1,
        }
    );
    tracker.retry_eviction("vol-a");
    assert_eq!(
        tracker.check("vol-a", true, true, Some(e1)),
        FsHealthAction::EvictPods {
            prev_errors: 0,
            curr_errors: 1,
        }
    );
}

#[test]
fn read_ext4_errors_parses_sysfs_files_and_returns_none_when_unmounted() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read_ext4_errors(dir.path(), 1000), None);

    let dev = dir.path().join("fs/ext4/drbd1000");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::write(dev.join("errors_count"), "3\n").unwrap();
    std::fs::write(dev.join("last_error_time"), "1796299976\n").unwrap();

    assert_eq!(
        read_ext4_errors(dir.path(), 1000),
        Some(Ext4Errors {
            errors_count: 3,
            last_error_time: 1796299976,
        })
    );
}

#[test]
fn retain_volumes_drops_vanished_entries() {
    let mut tracker = FsHealthTracker::new();
    let e0 = Ext4Errors {
        errors_count: 0,
        last_error_time: 0,
    };
    tracker.check("vol-a", true, true, Some(e0));
    assert!(!tracker.states.is_empty());

    let empty = HashSet::new();
    tracker.retain_volumes(&empty);
    assert!(tracker.states.is_empty());
}
