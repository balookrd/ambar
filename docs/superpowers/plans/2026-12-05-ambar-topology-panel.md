# План реализации метрик топологии хостов, реплик и потоков нагрузки DRBD (`ambar`)

**Goal:** Расширить экспортер метрик Prometheus в `ambar` (`:9770/metrics`) детальными данными о состоянии каждой реплики на хосте, её человекочитаемом имени PVC (`pvc_namespace`/`pvc_name`), локальном дисковом I/O и межхостовых потоках репликации (`node → peer`), а также подготовить полноэкранный дашборд топологии Grafana (`ambar-topology.json`) и обновить `ambar-storage.json` на человекочитаемые имена PVC.

**Architecture:**
1. В `ambar` (`src/drbd/status.rs`) десериализуются счётчики I/O и сетевой репликации из `drbdsetup status --json` (`read`, `written`, `upper-pending`, `lower-pending`, `received`, `sent`, `pending`, `unacked`, `congested`, `ap-in-flight`, `rs-in-flight`).
2. Для разрешения человекочитаемого имени PVC (`pvc_namespace`, `pvc_name`) по имени тома `pvc-<uuid>` в трейт `Volumes` (`src/agent/kube.rs`) добавляется метод `resolve_volume_claim(&self, volume: &str)` (с дефолтной реализацией `Ok(None)` для тестовых фейков и чтением `PersistentVolume.spec.claim_ref` в `KubeVolumes`), а в `MetricsHolder` (`src/metrics.rs`) хранится неблокирующий in-memory кэш `claims: Arc<RwLock<HashMap<String, (String, String)>>>`.
3. В `src/metrics.rs` добавляются 9 новых метрик Prometheus (`ambar_volume_replica_info`, `ambar_volume_size_bytes`, `ambar_volume_read_bytes_total`, `ambar_volume_written_bytes_total`, `ambar_volume_pending_ios`, `ambar_volume_peer_sent_bytes_total`, `ambar_volume_peer_received_bytes_total`, `ambar_volume_peer_in_flight`, `ambar_volume_peer_status`) без изменения 8 существующих метрик.
4. В дашбордах Grafana добавляется полноэкранный `ambar-topology.json` (`marcusolsson-dynamictext-panel`) со ссылкой в шапке `ambar-storage.json` и отображением человекочитаемых имён PVC.

---

### Task 1: Спецификация дизайна и план реализации

**Files:**
- Create: `docs/superpowers/specs/2026-12-05-ambar-topology-panel-design.md`
- Create: `docs/superpowers/plans/2026-12-05-ambar-topology-panel.md`

- [x] Записать спецификацию дизайна и план реализации.

### Task 2: Расширение парсера `drbdsetup status --json` (`src/drbd/status.rs`)

**Files:**
- Modify: `src/drbd/status.rs`
- Modify: `src/drbd/tests/status.rs`
- Modify test literals in `src/tests/metrics.rs`, `src/agent/tests/cleanup.rs`, `src/agent/tests/stale_oos.rs`, `src/agent/tests/taint.rs`, `src/agent/tests/standalone.rs`, `src/agent/tests/run.rs`

- [x] Добавить поля I/O и сетевой репликации с `#[serde(default)]` и тесты парсинга.

### Task 3: Разрешение имени PVC и расширение экспортера метрик

**Files:**
- Modify: `src/metrics.rs`, `src/tests/metrics.rs`
- Modify: `src/agent/kube.rs`, `src/agent/tests/kube.rs`
- Modify: `src/agent/run.rs`, `src/agent/tests/run.rs`, `src/tests/volumes.rs`
- Modify: `deploy/rbac.yaml`, `README.md`, `README.ru.md`

- [x] Добавить 9 новых метрик, кэш `claims` в `MetricsHolder`, `resolve_volume_claim` в `Volumes` / `KubeVolumes` и право `get` на `persistentvolumes` в `deploy/rbac.yaml`.
- [x] Синхронно обновить `README.md` и `README.ru.md`, обновить `.code-index/` и проверить `cargo fmt --check`, `cargo clippy`, `cargo test`.

### Task 4: Дашборды Grafana

- [x] Создать полноэкранный дашборд `ambar-topology.json` и обновить `ambar-storage.json` (ссылка на `/d/ambar-topology` и человекочитаемые имена PVC).
