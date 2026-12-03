//! Automatic recovery of stale `out-of-sync > 0` on `Established` peer links.
//!
//! In DRBD 9 multi-node clusters, a returning Secondary node can finish
//! resynchronising from one peer (for example, the Primary) while a resync
//! with another peer was paused on `connection dependency`. Both disks end up
//! `UpToDate` and the link transitions to `Connected` / `Established`, yet a
//! non-zero `out-of-sync` bitmap tail remains stuck indefinitely because DRBD
//! does not restart resync on an already `Established` connection.
//!
//! When a `Secondary` resource has a diskful local device (`UpToDate`,
//! `Inconsistent`, or `Outdated`) with quorum and a `Connected` / `Established`
//! peer with `peer-disk: UpToDate` keeps a non-decreasing `out-of-sync > 0`
//! longer than the grace period (including after DRBD aborts a resync on
//! `My sync source became a weak node`), this tracker requests a targeted
//! `drbdsetup disconnect` + `drbdsetup connect` for that peer. Primary nodes
//! are never disconnected.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::drbd::status::{ConnectionState, DiskState, ResourceStatus, Role};

pub const DEFAULT_STALE_OOS_GRACE: Duration = Duration::from_secs(60);
pub const DEFAULT_STALE_OOS_RETRY_INTERVAL: Duration = Duration::from_secs(120);
pub const DEFAULT_STALE_OOS_MAX_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalePeer {
    pub peer_name: String,
    pub peer_node_id: u32,
    pub out_of_sync_kib: u64,
    pub attempt: usize,
}

#[derive(Debug, Clone)]
struct PeerState {
    last_out_of_sync: u64,
    stalled_since: Instant,
    attempts_made: usize,
    last_attempt_at: Option<Instant>,
}

#[derive(Debug)]
pub struct StaleOutOfSyncTracker {
    grace_period: Duration,
    retry_interval: Duration,
    max_attempts: usize,
    states: HashMap<(String, u32), PeerState>,
}

impl Default for StaleOutOfSyncTracker {
    fn default() -> Self {
        Self::new(
            DEFAULT_STALE_OOS_GRACE,
            DEFAULT_STALE_OOS_RETRY_INTERVAL,
            DEFAULT_STALE_OOS_MAX_ATTEMPTS,
        )
    }
}

impl StaleOutOfSyncTracker {
    pub fn new(grace_period: Duration, retry_interval: Duration, max_attempts: usize) -> Self {
        Self {
            grace_period,
            retry_interval,
            max_attempts,
            states: HashMap::new(),
        }
    }

    /// Evaluates `res` at `now` and returns peers that need a reconnect.
    pub fn check(&mut self, res: &ResourceStatus, now: Instant) -> Vec<StalePeer> {
        let local_ready = res.role == Role::Secondary
            && res.device().is_some_and(|d| {
                !d.client
                    && matches!(
                        d.disk_state,
                        DiskState::UpToDate | DiskState::Inconsistent | DiskState::Outdated
                    )
                    && d.quorum
            });

        if !local_ready {
            self.forget(&res.name);
            return Vec::new();
        }

        let mut active_stale_peers = HashSet::new();
        let mut to_reconnect = Vec::new();

        for conn in &res.connections {
            if conn.connection_state != ConnectionState::Connected {
                continue;
            }
            let Some(pd) = conn.peer_devices.iter().find(|p| p.volume == 0) else {
                continue;
            };
            if pd.peer_client
                || pd.replication_state != "Established"
                || pd.peer_disk_state != DiskState::UpToDate
                || pd.out_of_sync == 0
            {
                continue;
            }

            active_stale_peers.insert(conn.peer_node_id);
            let key = (res.name.clone(), conn.peer_node_id);
            let state = self.states.entry(key).or_insert_with(|| PeerState {
                last_out_of_sync: pd.out_of_sync,
                stalled_since: now,
                attempts_made: 0,
                last_attempt_at: None,
            });

            if pd.out_of_sync < state.last_out_of_sync {
                // Resync is actively making progress; reset stall timer and attempts.
                state.last_out_of_sync = pd.out_of_sync;
                state.stalled_since = now;
                state.attempts_made = 0;
                state.last_attempt_at = None;
                continue;
            }
            if pd.out_of_sync > state.last_out_of_sync {
                state.last_out_of_sync = pd.out_of_sync;
            }

            if now.saturating_duration_since(state.stalled_since) < self.grace_period {
                continue;
            }
            if state.attempts_made >= self.max_attempts {
                continue;
            }
            if let Some(last) = state.last_attempt_at
                && now.saturating_duration_since(last) < self.retry_interval
            {
                continue;
            }

            state.attempts_made += 1;
            state.last_attempt_at = Some(now);
            to_reconnect.push(StalePeer {
                peer_name: conn.name.clone(),
                peer_node_id: conn.peer_node_id,
                out_of_sync_kib: pd.out_of_sync,
                attempt: state.attempts_made,
            });
        }

        // Auto-reset peers that recovered (out_of_sync == 0), disconnected, or vanished.
        self.states
            .retain(|(vol, peer_id), _| vol != &res.name || active_stale_peers.contains(peer_id));

        to_reconnect
    }

    pub fn forget(&mut self, volume: &str) {
        self.states.retain(|(vol, _), _| vol != volume);
    }

    pub fn retain_volumes(&mut self, active: &HashSet<&str>) {
        self.states.retain(|(vol, _), _| active.contains(vol.as_str()));
    }
}

#[cfg(test)]
#[path = "tests/stale_oos.rs"]
mod tests;
