use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::*;
use crate::drbd::status::{Connection, Device, PeerDevice};

fn resource(role: Role, disk_state: DiskState, quorum: bool, connections: Vec<Connection>) -> ResourceStatus {
    ResourceStatus {
        name: "pvc-test".into(),
        node_id: 2,
        role,
        suspended: false,
        devices: vec![Device {
            volume: 0,
            minor: 1008,
            disk_state,
            client: disk_state == DiskState::Diskless,
            open: false,
            quorum,
            size: 266144,
            read: 0,
            written: 0,
            upper_pending: 0,
            lower_pending: 0,
        }],
        connections,
    }
}

fn peer(
    peer_node_id: u32,
    name: &str,
    conn_state: ConnectionState,
    peer_role: Role,
    replication_state: &str,
    peer_disk_state: DiskState,
    out_of_sync: u64,
) -> Connection {
    Connection {
        peer_node_id,
        name: name.into(),
        connection_state: conn_state,
        peer_role,
        congested: false,
        ap_in_flight: 0,
        rs_in_flight: 0,
        peer_devices: vec![PeerDevice {
            volume: 0,
            replication_state: replication_state.into(),
            peer_disk_state,
            peer_client: peer_disk_state == DiskState::Diskless,
            out_of_sync,
            received: 0,
            sent: 0,
            pending: 0,
            unacked: 0,
        }],
    }
}

#[test]
fn reconnects_stale_peer_after_grace_and_respects_retry_interval_and_max_attempts() {
    let mut tracker = StaleOutOfSyncTracker::new(Duration::from_secs(60), Duration::from_secs(120), 2);
    let t0 = Instant::now();
    let res = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![
            peer(
                0,
                "k3s-1",
                ConnectionState::Connected,
                Role::Secondary,
                "Established",
                DiskState::UpToDate,
                32,
            ),
            peer(
                1,
                "k3s-2",
                ConnectionState::Connected,
                Role::Primary,
                "Established",
                DiskState::UpToDate,
                0,
            ),
        ],
    );

    // First observation starts grace timer.
    assert!(tracker.check(&res, t0).is_empty());
    // Still within grace period.
    assert!(tracker.check(&res, t0 + Duration::from_secs(59)).is_empty());

    // Grace period elapsed -> attempt 1.
    let actions = tracker.check(&res, t0 + Duration::from_secs(60));
    assert_eq!(
        actions,
        vec![StalePeer {
            peer_name: "k3s-1".into(),
            peer_node_id: 0,
            out_of_sync_kib: 32,
            attempt: 1,
        }]
    );

    // Within retry interval -> no action.
    assert!(tracker.check(&res, t0 + Duration::from_secs(179)).is_empty());

    // Retry interval elapsed -> attempt 2.
    let actions = tracker.check(&res, t0 + Duration::from_secs(180));
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].attempt, 2);

    // Max attempts exhausted -> no further retries.
    assert!(tracker.check(&res, t0 + Duration::from_secs(600)).is_empty());
}

#[test]
fn reconnects_primary_peer_as_well_when_local_is_secondary() {
    let mut tracker = StaleOutOfSyncTracker::new(Duration::from_secs(60), Duration::from_secs(120), 3);
    let t0 = Instant::now();
    let res = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![peer(
            1,
            "k3s-2",
            ConnectionState::Connected,
            Role::Primary,
            "Established",
            DiskState::UpToDate,
            64,
        )],
    );

    assert!(tracker.check(&res, t0).is_empty());
    let actions = tracker.check(&res, t0 + Duration::from_secs(60));
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].peer_node_id, 1);
    assert_eq!(actions[0].peer_name, "k3s-2");
}

#[test]
fn ignores_primary_local_role_no_quorum_inconsistent_or_active_resync() {
    let mut tracker = StaleOutOfSyncTracker::new(Duration::from_secs(10), Duration::from_secs(10), 3);
    let t0 = Instant::now();
    let stale_conn = vec![peer(
        0,
        "k3s-1",
        ConnectionState::Connected,
        Role::Secondary,
        "Established",
        DiskState::UpToDate,
        32,
    )];

    // Local Primary -> never reconnect.
    let primary_res = resource(Role::Primary, DiskState::UpToDate, true, stale_conn.clone());
    assert!(tracker.check(&primary_res, t0).is_empty());
    assert!(tracker.check(&primary_res, t0 + Duration::from_secs(60)).is_empty());

    // No quorum -> never reconnect.
    let no_quorum = resource(Role::Secondary, DiskState::UpToDate, false, stale_conn.clone());
    assert!(tracker.check(&no_quorum, t0).is_empty());
    assert!(tracker.check(&no_quorum, t0 + Duration::from_secs(60)).is_empty());

    // Local disk Inconsistent with Established + peer UpToDate (aborted resync) -> reconnects.
    let inconsistent = resource(Role::Secondary, DiskState::Inconsistent, true, stale_conn.clone());
    assert!(tracker.check(&inconsistent, t0).is_empty());
    let actions = tracker.check(&inconsistent, t0 + Duration::from_secs(10));
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].peer_node_id, 0);

    // Local disk Diskless (client) -> never reconnect.
    let diskless = resource(Role::Secondary, DiskState::Diskless, true, stale_conn);
    assert!(tracker.check(&diskless, t0).is_empty());
    assert!(tracker.check(&diskless, t0 + Duration::from_secs(60)).is_empty());

    // Active SyncTarget -> never reconnect.
    let syncing = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![peer(
            0,
            "k3s-1",
            ConnectionState::Connected,
            Role::Secondary,
            "SyncTarget",
            DiskState::UpToDate,
            32,
        )],
    );
    assert!(tracker.check(&syncing, t0).is_empty());
    assert!(tracker.check(&syncing, t0 + Duration::from_secs(60)).is_empty());
}

#[test]
fn decreasing_out_of_sync_resets_stall_timer_and_recovery_clears_state() {
    let mut tracker = StaleOutOfSyncTracker::new(Duration::from_secs(60), Duration::from_secs(120), 2);
    let t0 = Instant::now();
    let r64 = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![peer(
            0,
            "k3s-1",
            ConnectionState::Connected,
            Role::Secondary,
            "Established",
            DiskState::UpToDate,
            64,
        )],
    );
    let r32 = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![peer(
            0,
            "k3s-1",
            ConnectionState::Connected,
            Role::Secondary,
            "Established",
            DiskState::UpToDate,
            32,
        )],
    );
    let r0 = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![peer(
            0,
            "k3s-1",
            ConnectionState::Connected,
            Role::Secondary,
            "Established",
            DiskState::UpToDate,
            0,
        )],
    );

    assert!(tracker.check(&r64, t0).is_empty());
    // Progress at t0+50s resets the grace period.
    assert!(tracker.check(&r32, t0 + Duration::from_secs(50)).is_empty());
    // At t0+100s only 50s elapsed since last progress -> still waiting.
    assert!(tracker.check(&r32, t0 + Duration::from_secs(100)).is_empty());
    // At t0+110s -> 60s stalled -> attempt 1.
    assert_eq!(tracker.check(&r32, t0 + Duration::from_secs(110)).len(), 1);

    // Peer recovers -> state is cleared so a future stall starts fresh at attempt 1.
    assert!(tracker.check(&r0, t0 + Duration::from_secs(115)).is_empty());
    assert!(tracker.check(&r32, t0 + Duration::from_secs(120)).is_empty());
    let actions = tracker.check(&r32, t0 + Duration::from_secs(180));
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].attempt, 1);
}

#[test]
fn retain_volumes_prunes_vanished_entries() {
    let mut tracker = StaleOutOfSyncTracker::new(Duration::from_secs(10), Duration::from_secs(10), 3);
    let t0 = Instant::now();
    let res = resource(
        Role::Secondary,
        DiskState::UpToDate,
        true,
        vec![peer(
            0,
            "k3s-1",
            ConnectionState::Connected,
            Role::Secondary,
            "Established",
            DiskState::UpToDate,
            32,
        )],
    );
    assert!(tracker.check(&res, t0).is_empty());
    assert!(!tracker.states.is_empty());

    let empty = HashSet::new();
    tracker.retain_volumes(&empty);
    assert!(tracker.states.is_empty());
}
