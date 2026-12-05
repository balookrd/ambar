//! Prometheus exposition format metrics for ambar (R38).
//!
//! Generates OpenMetrics / Prometheus text representation for node-level
//! and volume-level replication and quorum health.

use crate::drbd::status::{ConnectionState, DiskState, ResourceStatus};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::{Arc, RwLock};

pub struct VolumeMetricData<'a> {
    pub name: &'a str,
    pub pvc_namespace: Option<&'a str>,
    pub pvc_name: Option<&'a str>,
    pub status: Option<&'a ResourceStatus>,
    pub manual_check_needed: bool,
}

pub struct NodeMetricData<'a> {
    pub node: &'a str,
    pub drbd_version: Option<&'a str>,
    pub is_tainted: bool,
    pub allocated_bytes: u64,
    pub volumes: Vec<VolumeMetricData<'a>>,
}

fn escape_label(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for c in val.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out
}

/// Потокобезопасное хранилище последнего отрендеренного текста метрик и кэша PVC claim-ов.
#[derive(Clone)]
pub struct MetricsHolder {
    rendered: Arc<RwLock<Arc<str>>>,
    claims: Arc<RwLock<HashMap<String, (String, String)>>>,
}

impl Default for MetricsHolder {
    fn default() -> Self {
        Self::new()
    }
}

impl MetricsHolder {
    pub fn new() -> Self {
        Self {
            rendered: Arc::new(RwLock::new(Arc::from(""))),
            claims: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn update(&self, text: String) {
        let mut lock = self.rendered.write().unwrap_or_else(|e| e.into_inner());
        *lock = Arc::from(text);
    }

    pub fn get(&self) -> Arc<str> {
        self.rendered.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Возвращает кэшированную пару `(pvc_namespace, pvc_name)` для тома.
    pub fn get_claim(&self, volume: &str) -> Option<(String, String)> {
        self.claims
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(volume)
            .cloned()
    }

    /// Сохраняет `(pvc_namespace, pvc_name)` для тома в кэше.
    pub fn set_claim(&self, volume: String, namespace: String, name: String) {
        self.claims
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(volume, (namespace, name));
    }

    /// Удаляет из кэша записи о томах, которых больше нет среди активных.
    pub fn retain_claims(&self, active_volumes: &HashSet<&str>) {
        self.claims
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|vol, _| active_volumes.contains(vol.as_str()));
    }

    #[cfg(test)]
    pub(crate) fn write_guard_for_test(&self) -> std::sync::RwLockWriteGuard<'_, Arc<str>> {
        self.rendered.write().unwrap_or_else(|e| e.into_inner())
    }
}

/// Renders Prometheus text-format exposition for all node metrics.
pub fn render_metrics(data: &NodeMetricData<'_>) -> String {
    let mut out = String::new();
    let node_escaped = escape_label(data.node);

    // 1. ambar_module_info
    out.push_str("# HELP ambar_module_info Loaded DRBD kernel module version.\n");
    out.push_str("# TYPE ambar_module_info gauge\n");
    if let Some(version) = data.drbd_version {
        let _ = writeln!(out, "ambar_module_info{{version=\"{}\"}} 1", escape_label(version));
    }

    // 2. ambar_node_allocated_bytes
    out.push_str("# HELP ambar_node_allocated_bytes Total allocated volume storage on this node in bytes.\n");
    out.push_str("# TYPE ambar_node_allocated_bytes gauge\n");
    let _ = writeln!(
        out,
        "ambar_node_allocated_bytes{{node=\"{node_escaped}\"}} {}",
        data.allocated_bytes
    );

    // 3. ambar_node_tainted
    out.push_str("# HELP ambar_node_tainted 1 if this node carries no-quorum taint, 0 otherwise.\n");
    out.push_str("# TYPE ambar_node_tainted gauge\n");
    let _ = writeln!(
        out,
        "ambar_node_tainted{{node=\"{node_escaped}\"}} {}",
        if data.is_tainted { 1 } else { 0 }
    );

    // 4. ambar_volume_uptodate_replicas
    out.push_str("# HELP ambar_volume_uptodate_replicas Number of replicas in UpToDate disk state for this volume.\n");
    out.push_str("# TYPE ambar_volume_uptodate_replicas gauge\n");
    for vol in &data.volumes {
        let vol_escaped = escape_label(vol.name);
        let uptodate_count = match vol.status {
            Some(status) => {
                let local = status.device().is_some_and(|d| d.disk_state == DiskState::UpToDate) as usize;
                let peers = status
                    .connections
                    .iter()
                    .filter(|c| {
                        c.connection_state == ConnectionState::Connected
                            && c.peer_devices
                                .iter()
                                .any(|d| d.volume == 0 && d.peer_disk_state == DiskState::UpToDate)
                    })
                    .count();
                local + peers
            }
            None => 0,
        };
        let _ = writeln!(
            out,
            "ambar_volume_uptodate_replicas{{node=\"{node_escaped}\",volume=\"{vol_escaped}\"}} {uptodate_count}"
        );
    }

    // 5. ambar_volume_out_of_sync_bytes
    out.push_str("# HELP ambar_volume_out_of_sync_bytes Out of sync bytes with peer.\n");
    out.push_str("# TYPE ambar_volume_out_of_sync_bytes gauge\n");
    for vol in &data.volumes {
        let vol_escaped = escape_label(vol.name);
        if let Some(status) = vol.status {
            for conn in &status.connections {
                let peer_escaped = escape_label(&conn.name);
                let oos_bytes = conn
                    .peer_devices
                    .iter()
                    .find(|d| d.volume == 0)
                    .map_or(0, |d| d.out_of_sync * 1024);
                let _ = writeln!(
                    out,
                    "ambar_volume_out_of_sync_bytes{{node=\"{node_escaped}\",peer=\"{peer_escaped}\",volume=\"{vol_escaped}\"}} {oos_bytes}"
                );
            }
        }
    }

    // 6. ambar_volume_quorum
    out.push_str("# HELP ambar_volume_quorum 1 if this node has quorum for the volume, 0 otherwise.\n");
    out.push_str("# TYPE ambar_volume_quorum gauge\n");
    for vol in &data.volumes {
        let vol_escaped = escape_label(vol.name);
        let quorum = vol.status.is_some_and(|s| s.quorum()) as usize;
        let _ = writeln!(
            out,
            "ambar_volume_quorum{{node=\"{node_escaped}\",volume=\"{vol_escaped}\"}} {quorum}"
        );
    }

    // 7. ambar_volume_standalone_connections
    out.push_str("# HELP ambar_volume_standalone_connections Number of connections in StandAlone state.\n");
    out.push_str("# TYPE ambar_volume_standalone_connections gauge\n");
    for vol in &data.volumes {
        let vol_escaped = escape_label(vol.name);
        let standalone_count = vol.status.map_or(0, |s| {
            s.connections
                .iter()
                .filter(|c| c.connection_state == ConnectionState::StandAlone)
                .count()
        });
        let _ = writeln!(
            out,
            "ambar_volume_standalone_connections{{node=\"{node_escaped}\",volume=\"{vol_escaped}\"}} {standalone_count}"
        );
    }

    // 8. ambar_volume_manual_check_needed
    out.push_str(
        "# HELP ambar_volume_manual_check_needed 1 if volume requires manual split-brain resolution, 0 otherwise.\n",
    );
    out.push_str("# TYPE ambar_volume_manual_check_needed gauge\n");
    for vol in &data.volumes {
        let vol_escaped = escape_label(vol.name);
        let needed = vol.manual_check_needed as usize;
        let _ = writeln!(
            out,
            "ambar_volume_manual_check_needed{{node=\"{node_escaped}\",volume=\"{vol_escaped}\"}} {needed}"
        );
    }

    render_replica_and_io_metrics(&mut out, &node_escaped, &data.volumes);
    render_peer_metrics(&mut out, &node_escaped, &data.volumes);

    out
}

fn render_replica_and_io_metrics(out: &mut String, node_escaped: &str, volumes: &[VolumeMetricData<'_>]) {
    // 9. ambar_volume_replica_info
    out.push_str("# HELP ambar_volume_replica_info Replica metadata including role, disk state and PVC claim.\n");
    out.push_str("# TYPE ambar_volume_replica_info gauge\n");
    for vol in volumes {
        if let Some(status) = vol.status
            && let Some(dev) = status.device()
        {
            let vol_escaped = escape_label(vol.name);
            let pvc_ns = escape_label(vol.pvc_namespace.unwrap_or(""));
            let pvc_name = escape_label(vol.pvc_name.unwrap_or(""));
            let role = escape_label(status.role.as_str());
            let disk_state = escape_label(dev.disk_state.as_str());
            let _ = writeln!(
                out,
                "ambar_volume_replica_info{{node=\"{node_escaped}\",volume=\"{vol_escaped}\",pvc_namespace=\"{pvc_ns}\",pvc_name=\"{pvc_name}\",minor=\"{}\",role=\"{role}\",disk_state=\"{disk_state}\",client=\"{}\",open=\"{}\"}} 1",
                dev.minor, dev.client, dev.open
            );
        }
    }

    // 10. ambar_volume_size_bytes
    out.push_str("# HELP ambar_volume_size_bytes Usable DRBD volume size on this node in bytes.\n");
    out.push_str("# TYPE ambar_volume_size_bytes gauge\n");
    render_device_u64_metric(out, "ambar_volume_size_bytes", node_escaped, volumes, |d| {
        d.size.saturating_mul(1024)
    });

    // 11. ambar_volume_read_bytes_total
    out.push_str("# HELP ambar_volume_read_bytes_total Total bytes read locally from the DRBD device.\n");
    out.push_str("# TYPE ambar_volume_read_bytes_total counter\n");
    render_device_u64_metric(out, "ambar_volume_read_bytes_total", node_escaped, volumes, |d| {
        d.read.saturating_mul(1024)
    });

    // 12. ambar_volume_written_bytes_total
    out.push_str("# HELP ambar_volume_written_bytes_total Total bytes written locally to the DRBD device.\n");
    out.push_str("# TYPE ambar_volume_written_bytes_total counter\n");
    render_device_u64_metric(out, "ambar_volume_written_bytes_total", node_escaped, volumes, |d| {
        d.written.saturating_mul(1024)
    });

    // 13. ambar_volume_pending_ios
    out.push_str("# HELP ambar_volume_pending_ios Number of pending I/O requests on upper/lower device layers.\n");
    out.push_str("# TYPE ambar_volume_pending_ios gauge\n");
    for vol in volumes {
        if let Some(status) = vol.status
            && let Some(dev) = status.device()
        {
            let vol_escaped = escape_label(vol.name);
            let _ = writeln!(
                out,
                "ambar_volume_pending_ios{{node=\"{node_escaped}\",volume=\"{vol_escaped}\",layer=\"upper\"}} {}",
                dev.upper_pending
            );
            let _ = writeln!(
                out,
                "ambar_volume_pending_ios{{node=\"{node_escaped}\",volume=\"{vol_escaped}\",layer=\"lower\"}} {}",
                dev.lower_pending
            );
        }
    }
}

fn render_device_u64_metric(
    out: &mut String,
    metric_name: &str,
    node_escaped: &str,
    volumes: &[VolumeMetricData<'_>],
    extract: impl Fn(&crate::drbd::status::Device) -> u64,
) {
    for vol in volumes {
        if let Some(status) = vol.status
            && let Some(dev) = status.device()
        {
            let vol_escaped = escape_label(vol.name);
            let _ = writeln!(
                out,
                "{metric_name}{{node=\"{node_escaped}\",volume=\"{vol_escaped}\"}} {}",
                extract(dev)
            );
        }
    }
}

fn render_peer_metrics(out: &mut String, node_escaped: &str, volumes: &[VolumeMetricData<'_>]) {
    // 14. ambar_volume_peer_sent_bytes_total
    out.push_str("# HELP ambar_volume_peer_sent_bytes_total Total replication bytes sent to peer.\n");
    out.push_str("# TYPE ambar_volume_peer_sent_bytes_total counter\n");
    render_peer_u64_metric(out, "ambar_volume_peer_sent_bytes_total", node_escaped, volumes, |pd| {
        pd.sent.saturating_mul(1024)
    });

    // 15. ambar_volume_peer_received_bytes_total
    out.push_str("# HELP ambar_volume_peer_received_bytes_total Total replication bytes received from peer.\n");
    out.push_str("# TYPE ambar_volume_peer_received_bytes_total counter\n");
    render_peer_u64_metric(
        out,
        "ambar_volume_peer_received_bytes_total",
        node_escaped,
        volumes,
        |pd| pd.received.saturating_mul(1024),
    );

    // 16. ambar_volume_peer_in_flight
    out.push_str("# HELP ambar_volume_peer_in_flight In-flight application and resync requests to peer.\n");
    out.push_str("# TYPE ambar_volume_peer_in_flight gauge\n");
    for vol in volumes {
        let Some(status) = vol.status else { continue };
        let vol_escaped = escape_label(vol.name);
        for conn in &status.connections {
            let peer_escaped = escape_label(&conn.name);
            let _ = writeln!(
                out,
                "ambar_volume_peer_in_flight{{node=\"{node_escaped}\",peer=\"{peer_escaped}\",volume=\"{vol_escaped}\",kind=\"ap\"}} {}",
                conn.ap_in_flight
            );
            let _ = writeln!(
                out,
                "ambar_volume_peer_in_flight{{node=\"{node_escaped}\",peer=\"{peer_escaped}\",volume=\"{vol_escaped}\",kind=\"rs\"}} {}",
                conn.rs_in_flight
            );
        }
    }

    // 17. ambar_volume_peer_status
    out.push_str("# HELP ambar_volume_peer_status 1 if peer connection is Connected, 0 otherwise.\n");
    out.push_str("# TYPE ambar_volume_peer_status gauge\n");
    for vol in volumes {
        let Some(status) = vol.status else { continue };
        let vol_escaped = escape_label(vol.name);
        for conn in &status.connections {
            let peer_escaped = escape_label(&conn.name);
            let pd = conn.peer_devices.iter().find(|d| d.volume == 0);
            let conn_state = escape_label(conn.connection_state.as_str());
            let repl_state = escape_label(pd.map_or("Off", |d| d.replication_state.as_str()));
            let peer_role = escape_label(conn.peer_role.as_str());
            let peer_disk = escape_label(pd.map_or("DUnknown", |d| d.peer_disk_state.as_str()));
            let val = usize::from(conn.connection_state == ConnectionState::Connected);
            let _ = writeln!(
                out,
                "ambar_volume_peer_status{{node=\"{node_escaped}\",peer=\"{peer_escaped}\",volume=\"{vol_escaped}\",connection_state=\"{conn_state}\",replication_state=\"{repl_state}\",peer_role=\"{peer_role}\",peer_disk_state=\"{peer_disk}\",congested=\"{}\"}} {val}",
                conn.congested
            );
        }
    }
}

fn render_peer_u64_metric(
    out: &mut String,
    metric_name: &str,
    node_escaped: &str,
    volumes: &[VolumeMetricData<'_>],
    extract: impl Fn(&crate::drbd::status::PeerDevice) -> u64,
) {
    for vol in volumes {
        let Some(status) = vol.status else { continue };
        let vol_escaped = escape_label(vol.name);
        for conn in &status.connections {
            let peer_escaped = escape_label(&conn.name);
            let val = conn.peer_devices.iter().find(|d| d.volume == 0).map_or(0, &extract);
            let _ = writeln!(
                out,
                "{metric_name}{{node=\"{node_escaped}\",peer=\"{peer_escaped}\",volume=\"{vol_escaped}\"}} {val}"
            );
        }
    }
}

#[cfg(test)]
#[path = "tests/metrics.rs"]
mod tests;
