//! Detecting ext4 filesystem errors (such as aborted journal / read-only remount
//! after a brief DRBD quorum loss under `on-no-quorum: io-error`) on mounted
//! volumes and triggering pod eviction so kubelet performs a clean remount.

use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ext4Errors {
    pub errors_count: u64,
    pub last_error_time: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsHealthAction {
    None,
    /// ext4 recorded a new error during this mount session while quorum is
    /// available; evict local pods to force a clean remount with journal replay.
    EvictPods {
        prev_errors: u64,
        curr_errors: u64,
    },
}

/// Reads `/sys/fs/ext4/drbd<minor>/{errors_count,last_error_time}`.
/// Returns `None` if ext4 is not currently mounted on `drbd<minor>`.
pub fn read_ext4_errors(sysfs_root: &Path, minor: u32) -> Option<Ext4Errors> {
    let dir = sysfs_root.join("fs").join("ext4").join(format!("drbd{minor}"));
    let count_raw = std::fs::read_to_string(dir.join("errors_count")).ok()?;
    let errors_count = count_raw.trim().parse::<u64>().ok()?;
    let last_error_time = std::fs::read_to_string(dir.join("last_error_time"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    Some(Ext4Errors {
        errors_count,
        last_error_time,
    })
}

#[derive(Debug, Default)]
pub struct FsHealthTracker {
    /// Maps volume name -> `(baseline_at_mount, eviction_triggered)`.
    states: HashMap<String, (Ext4Errors, bool)>,
}

impl FsHealthTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(
        &mut self,
        volume: &str,
        is_mounted: bool,
        has_quorum: bool,
        current: Option<Ext4Errors>,
    ) -> FsHealthAction {
        let Some(curr) = current else {
            self.states.remove(volume);
            return FsHealthAction::None;
        };
        if !is_mounted {
            self.states.remove(volume);
            return FsHealthAction::None;
        }

        match self.states.get_mut(volume) {
            None => {
                self.states.insert(volume.to_string(), (curr, false));
                FsHealthAction::None
            }
            Some((baseline, evicted)) => {
                let degraded =
                    curr.errors_count > baseline.errors_count || curr.last_error_time > baseline.last_error_time;
                if degraded && has_quorum && !*evicted {
                    *evicted = true;
                    FsHealthAction::EvictPods {
                        prev_errors: baseline.errors_count,
                        curr_errors: curr.errors_count,
                    }
                } else {
                    FsHealthAction::None
                }
            }
        }
    }

    pub fn retry_eviction(&mut self, volume: &str) {
        if let Some((_, evicted)) = self.states.get_mut(volume) {
            *evicted = false;
        }
    }

    pub fn forget(&mut self, volume: &str) {
        self.states.remove(volume);
    }

    pub fn retain_volumes(&mut self, active: &HashSet<&str>) {
        self.states.retain(|name, _| active.contains(name.as_str()));
    }
}

#[cfg(test)]
#[path = "tests/fs_health.rs"]
mod tests;
