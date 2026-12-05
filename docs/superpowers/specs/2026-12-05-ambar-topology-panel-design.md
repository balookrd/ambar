# Дизайн панели топологии хостов, реплик и потоков нагрузки DRBD (`ambar`)

**Дата:** 2026-12-05
**Статус:** утверждён

## Цель

Создать визуальную панель мониторинга в Grafana для `ambar`, отображающую все хосты кластера (колонки), вложенные в них реплики томов с человекочитаемыми именами PVC (`pvc_namespace`/`pvc_name`), локальную дисковую нагрузку и межхостовые потоки репликации DRBD между репликами и хостами.

Выбранный вариант размещения:
- отдельный полноэкранный дашборд `ambar-topology.json` (`uid: ambar-topology`) с перекрёстными ссылками в шапке между `ambar-storage.json` и `ambar-topology.json`; основной дашборд `ambar-storage.json` остаётся без дополнительных панелей.

## Архитектура данных в `ambar` (`:9770/metrics`)

### 1. Парсер `drbdsetup status --json` (`src/drbd/status.rs`)

Структуры `Device`, `PeerDevice` и `Connection` расширяются счётчиками с `#[serde(default)]` (совместимость со старыми семплами и частичным выводом DRBD):
- `Device`: `read: u64`, `written: u64`, `upper_pending: u32` (`upper-pending`), `lower_pending: u32` (`lower-pending`).
- `PeerDevice`: `received: u64`, `sent: u64`, `pending: u32`, `unacked: u32`.
- `Connection`: `congested: bool`, `ap_in_flight: u32` (`ap-in-flight`), `rs_in_flight: u32` (`rs-in-flight`).

### 2. Разрешение имени PVC по имени PV (`pvc-<uuid>`)

Имя ресурса DRBD в `ambar` совпадает с именем `PersistentVolume` (`pvc-<uuid>`). Для отображения человекочитаемого имени PVC без нагрузки на API-сервер при каждом рендере метрик:
- В трейт `Volumes` (`src/agent/kube.rs`) добавляется метод `resolve_volume_claim(&self, volume: &str) -> Result<Option<(String, String)>, ApiError>` (дефолтная реализация возвращает `Ok(None)`).
- В `KubeVolumes` метод читает `PersistentVolume` (под `API_CALL_TIMEOUT`) и извлекает `(claim_ref.namespace, claim_ref.name)`.
- В `deploy/rbac.yaml` для `ClusterRole` `ambar-agent` добавляется право `get` на ресурс `persistentvolumes`.
- В `MetricsHolder` (`src/metrics.rs`) хранится потокобезопасный кэш `claims: Arc<RwLock<HashMap<String, (String, String)>>>` с методами `get_claim`, `set_claim`, `retain_claims`.
- В `Agent::tick_failures` (`src/agent/run.rs`) кэш очищается по `active_volumes`, а разрешение имени через K8s API выполняется один раз для неизвестных томов уже после немедленной публикации локальных DRBD-метрик, чтобы недоступность API-сервера не блокировала обновление метрик.

### 3. Новые метрики Prometheus (`src/metrics.rs`)

Все 8 существующих метрик сохраняются без изменений. Добавляются 9 новых метрик (все KiB-счётчики DRBD переводятся в байты умножением на `1024`):

| Метрика | Тип | Лейблы | Описание |
| :--- | :--- | :--- | :--- |
| `ambar_volume_replica_info` | `gauge` (`1`) | `node`, `volume`, `pvc_namespace`, `pvc_name`, `minor`, `role`, `disk_state`, `client`, `open` | Метаданные реплики тома на узле и её PVC |
| `ambar_volume_size_bytes` | `gauge` | `node`, `volume` | Полезный размер устройства тома в байтах (`device.size * 1024`) |
| `ambar_volume_read_bytes_total` | `counter` | `node`, `volume` | Локальное чтение с устройства DRBD (`device.read * 1024`) |
| `ambar_volume_written_bytes_total` | `counter` | `node`, `volume` | Локальная запись на устройство DRBD (`device.written * 1024`) |
| `ambar_volume_pending_ios` | `gauge` | `node`, `volume`, `layer` (`"upper"`/`"lower"`) | Число ожидающих I/O операций на верхнем/нижнем уровне |
| `ambar_volume_peer_sent_bytes_total` | `counter` | `node`, `peer`, `volume` | Объём данных, отправленных пиру по сети (`peer_device.sent * 1024`) |
| `ambar_volume_peer_received_bytes_total` | `counter` | `node`, `peer`, `volume` | Объём данных, полученных от пира (`peer_device.received * 1024`) |
| `ambar_volume_peer_in_flight` | `gauge` | `node`, `peer`, `volume`, `kind` (`"ap"`/`"rs"`) | Пакеты данных/ресинхронизации в полёте (`ap-in-flight`, `rs-in-flight`) |
| `ambar_volume_peer_status` | `gauge` (`1`/`0`) | `node`, `peer`, `volume`, `connection_state`, `replication_state`, `peer_role`, `peer_disk_state`, `congested` | `1`, если соединение с пиром в состоянии `Connected`, иначе `0` |

## Дизайн панелей в Grafana

### Визуальная панель (`marcusolsson-dynamictext-panel`)

Движок `renderMode: "data"` + SVG в `afterRender`:
1. **Панель управления**:
   - Чекбокс `Только активные I/O` (скрывает тома в полном простое без трафика и проблем).
   - Фильтр тома (показывает человекочитаемое имя `pvc_namespace/pvc_name (volume)`).
   - Переключатель режима связей: `Реплика → Реплика + Хост ⇄ Хост` или `Только Хост ⇄ Хост`.
   - Легенда цветов: `Primary (open)` (`#73BF69`), `Secondary (UpToDate)` (`#5794F2`), `Client / Witness` (`#B877D9`), `Resync / OOS` (`#FF9830`), `Error / StandAlone / No Quorum` (`#E02F44`).
2. **Верхняя магистраль `Хост ⇄ Хост`**:
   - Арочные дуги между парами хостов с суммарным межхостовым трафиком (`→ B/s · ← B/s`) и суммарным `OOS`.
3. **Колонки хостов**:
   - Шапка: имя узла, статус `ONLINE` / `TAINTED`, занятый бюджет LVM (`GiB`) и суммарная дисковая нагрузка узла (`Σ R / Σ W`).
   - Выровненные по строкам томов карточки реплик:
     - Строка 1: человекочитаемое имя PVC (`pvc_namespace/pvc_name` или имя `volume`), размер и бейдж роли/диска.
     - Строка 2: PV (`pvc-...`), устройство `drbd<minor>` и локальная нагрузка диска (`R / W / pending`).
     - Строка 3: направления репликации с пирами (`↑`/`↓`, скорость, `in-flight`, `OOS`).
4. **Межрепликовые потоки и интерактивность**:
   - Кривые Безье с анимацией `stroke-dasharray` между репликами одного тома (от `Primary`/`SyncSource` к `Secondary`/`SyncTarget`).
   - При наведении на реплику или дугу хоста все прочие тома приглушаются (`opacity: 0.16`), подсвечиваются все связи выбранного тома (включая `idle`-соединения), а в нижней строке статуса выводятся точные показатели.

### Изменения в дашбордах

- `ops/grafana/dashboards/ambar-storage.json`:
  - Добавлена перекрёстная ссылка в шапке на `/d/ambar-topology` (`Ambar Topology Flow`); существующие панели и сетка сохранены без изменений.
- `ops/grafana/dashboards/ambar-topology.json`:
  - Полноэкранный дашборд (`uid: ambar-topology`, `refresh: 10s`) с панелью топологии (`w: 24, h: 18`) и обратной ссылкой на `/d/ambar-storage`.
