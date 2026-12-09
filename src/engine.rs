use std::{
    collections::{HashMap, HashSet},
    net::{Ipv6Addr, SocketAddr},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::Context;
use librqbit::{
    api::TorrentIdOrHash,
    limits::LimitsConfig,
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions, Session,
    SessionOptions, SessionPersistenceConfig, TorrentStats, TorrentStatsState,
};

use crate::settings::Settings;

/// Identificador de torrent que usa la sesión (librqbit no reexporta el alias).
pub type TorrentId = usize;

// ---------------------------------------------------------------------------
// Sesión
// ---------------------------------------------------------------------------

pub fn session_options(settings: &Settings, session_dir: &Path) -> SessionOptions {
    SessionOptions {
        dht: settings.dht_enabled.then(DhtSessionConfig::default),
        fastresume: true,
        persistence: Some(SessionPersistenceConfig::Json {
            folder: Some(session_dir.to_path_buf()),
        }),
        listen: Some(ListenerOptions {
            listen_addr: SocketAddr::from((Ipv6Addr::UNSPECIFIED, settings.listen_port)),
            enable_upnp_port_forwarding: true,
            ..Default::default()
        }),
        ratelimits: LimitsConfig {
            upload_bps: kib_to_bps(settings.upload_limit_kib),
            download_bps: kib_to_bps(settings.download_limit_kib),
        },
        client_name_and_version: Some(format!("tiny-torrent/{}", env!("CARGO_PKG_VERSION"))),
        ..Default::default()
    }
}

fn kib_to_bps(kib: u32) -> Option<NonZeroU32> {
    NonZeroU32::new(kib)
        .and_then(|v| v.get().checked_mul(1024))
        .and_then(NonZeroU32::new)
}

// ---------------------------------------------------------------------------
// Resolución de metadatos y selección de archivos
// ---------------------------------------------------------------------------

/// Origen de un torrent nuevo, ya sea un enlace o un `.torrent` leído de disco.
#[derive(Clone, Debug)]
pub enum AddSource {
    Url(String),
    Bytes(Vec<u8>),
}

/// Un archivo del torrent que el usuario todavía no agregó a la sesión.
#[derive(Clone, Debug)]
pub struct SelectionFile {
    pub index: usize,
    pub path: String,
    pub len: u64,
    pub selected: bool,
}

/// Metadatos resueltos con `list_only`: el torrent no empezó a descargarse.
#[derive(Clone, Debug)]
pub struct ResolvedTorrent {
    pub name: String,
    pub info_hash: String,
    pub torrent_bytes: Vec<u8>,
    pub files: Vec<SelectionFile>,
}

impl ResolvedTorrent {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.len).sum()
    }

    pub fn selected_bytes(&self) -> u64 {
        self.files
            .iter()
            .filter(|file| file.selected)
            .map(|file| file.len)
            .sum()
    }

    pub fn selected_count(&self) -> usize {
        self.files.iter().filter(|file| file.selected).count()
    }

    /// `None` cuando están todos seleccionados: dejamos que librqbit use el
    /// comportamiento normal en vez de una lista con todos los índices.
    pub fn only_files(&self) -> Option<Vec<usize>> {
        if self.files.iter().all(|file| file.selected) {
            None
        } else {
            Some(
                self.files
                    .iter()
                    .filter(|file| file.selected)
                    .map(|file| file.index)
                    .collect(),
            )
        }
    }
}

/// Lee los metadatos del torrent sin iniciar la descarga.
pub async fn resolve_torrent(
    session: &Arc<Session>,
    source: AddSource,
    output_folder: String,
) -> anyhow::Result<ResolvedTorrent> {
    let source = match source {
        AddSource::Url(url) => AddTorrent::from_url(url),
        AddSource::Bytes(bytes) => AddTorrent::from_bytes(bytes),
    };
    let options = AddTorrentOptions {
        list_only: true,
        output_folder: Some(output_folder),
        ..Default::default()
    };

    let response = session.add_torrent(source, Some(options)).await?;
    let list = match response {
        AddTorrentResponse::ListOnly(list) => list,
        AddTorrentResponse::AlreadyManaged(..) => {
            anyhow::bail!("Ese torrent ya está en la lista.")
        }
        AddTorrentResponse::Added(..) => {
            anyhow::bail!("No se pudo leer el torrent sin iniciar la descarga.")
        }
    };

    let info_hash = list.info_hash.as_string();
    let name = list
        .info
        .name()
        .map(|name| name.into_owned())
        .unwrap_or_else(|| crate::format::short_hash(&info_hash));
    let files = list
        .info
        .iter_file_details()
        .enumerate()
        .map(|(index, file)| SelectionFile {
            index,
            path: file.filename.to_string(),
            len: file.len,
            selected: true,
        })
        .collect();

    Ok(ResolvedTorrent {
        name,
        info_hash,
        torrent_bytes: list.torrent_bytes.to_vec(),
        files,
    })
}

/// Agrega el torrent ya resuelto, descargando solo los archivos elegidos.
pub async fn add_with_files(
    session: &Arc<Session>,
    torrent_bytes: Vec<u8>,
    only_files: Option<Vec<usize>>,
    paused: bool,
    output_folder: String,
) -> anyhow::Result<String> {
    let options = AddTorrentOptions {
        paused,
        overwrite: true,
        only_files,
        output_folder: Some(output_folder),
        ..Default::default()
    };

    let response = session
        .add_torrent(AddTorrent::from_bytes(torrent_bytes), Some(options))
        .await?;
    match response {
        AddTorrentResponse::Added(_, handle) | AddTorrentResponse::AlreadyManaged(_, handle) => {
            Ok(handle
                .name()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| handle.info_hash().as_string()))
        }
        AddTorrentResponse::ListOnly(_) => {
            anyhow::bail!("librqbit devolvió solo metadatos en vez de agregar el torrent.")
        }
    }
}

// ---------------------------------------------------------------------------
// Verificar contenido (workaround: quitar y volver a agregar)
// ---------------------------------------------------------------------------

/// Todo lo necesario para volver a agregar un torrent después de quitarlo de la
/// sesión. librqbit 9.1 no tiene `Session::recheck`, así que la única forma de
/// forzar un chequeo completo es borrar la entrada y re-agregar los bytes.
#[derive(Clone, Debug)]
pub struct RecheckPlan {
    pub id: TorrentId,
    pub name: String,
    pub info_hash: String,
    pub torrent_bytes: Vec<u8>,
    pub output_folder: PathBuf,
    pub only_files: Option<Vec<usize>>,
    pub trackers: Vec<String>,
    pub was_paused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecheckOutcome {
    /// Todo el contenido coincide con el torrent.
    Complete,
    /// Faltan bytes: el chequeo marcó esas piezas como no disponibles.
    Missing { missing_bytes: u64 },
}

/// Ruta del bitfield persistido (`<session_dir>/<hash>.bitv`). librqbit lo usa
/// para el fastresume: si queda, al re-agregar no hace un chequeo completo.
pub fn bitv_path(session_dir: &Path, info_hash: &str) -> PathBuf {
    session_dir.join(format!("{}.bitv", info_hash.to_ascii_lowercase()))
}

/// Junta los datos del torrent para poder re-agregarlo. Falla si no hay
/// metadata resuelta o si está inicializando (habría carrera con el chequeo).
pub fn recheck_plan(session: &Session, id: TorrentId) -> anyhow::Result<RecheckPlan> {
    let handle = session
        .get(TorrentIdOrHash::Id(id))
        .with_context(|| format!("el torrent {id} ya no está en la lista"))?;

    if matches!(handle.stats().state, TorrentStatsState::Initializing { .. }) {
        anyhow::bail!("esperá a que termine la verificación en curso");
    }

    let (name, torrent_bytes) = handle
        .with_metadata(|metadata| {
            (
                metadata.info.name().map(|name| name.into_owned()),
                metadata.torrent_bytes.to_vec(),
            )
        })
        .context("el torrent todavía no tiene metadatos")?;

    let info_hash = handle.info_hash().as_string();
    let mut trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(ToString::to_string)
        .collect();
    trackers.sort();
    trackers.dedup();

    Ok(RecheckPlan {
        id,
        name: name
            .or_else(|| handle.name())
            .unwrap_or_else(|| crate::format::short_hash(&info_hash)),
        info_hash,
        torrent_bytes,
        output_folder: handle.output_folder().to_path_buf(),
        only_files: handle.only_files(),
        trackers,
        was_paused: handle.is_paused(),
    })
}

/// Opciones para el re-add: conserva id, carpeta, selección y trackers. `paused`
/// mantiene el estado previo y `overwrite` permite reanudar sobre archivos
/// existentes (sin esto, librqbit no siembra ni reanuda).
pub fn recheck_options(plan: &RecheckPlan) -> AddTorrentOptions {
    AddTorrentOptions {
        paused: plan.was_paused,
        overwrite: true,
        only_files: plan.only_files.clone(),
        output_folder: Some(plan.output_folder.to_string_lossy().into_owned()),
        preferred_id: Some(plan.id),
        trackers: Some(plan.trackers.clone()),
        ..Default::default()
    }
}

async fn restore_torrent(session: &Arc<Session>, plan: &RecheckPlan) -> anyhow::Result<()> {
    let response = session
        .add_torrent(
            AddTorrent::from_bytes(plan.torrent_bytes.clone()),
            Some(recheck_options(plan)),
        )
        .await?;
    match response {
        AddTorrentResponse::Added(..) | AddTorrentResponse::AlreadyManaged(..) => Ok(()),
        AddTorrentResponse::ListOnly(_) => {
            anyhow::bail!("librqbit devolvió solo metadatos en vez de agregar el torrent")
        }
    }
}

fn restore_message(result: anyhow::Result<()>) -> String {
    match result {
        Ok(()) => "el torrent se restauró en la lista".to_owned(),
        Err(err) => format!("además no se pudo restaurar el torrent: {err:#}"),
    }
}

/// Fuerza un chequeo completo: pausa (si está live), quita el torrent sin tocar
/// los archivos, borra el `.bitv` que quedó a mano y lo vuelve a agregar con el
/// mismo id. Devuelve cuánto contenido quedó validado.
///
/// No es atómico: hay una ventana entre `delete` y `add` en la que el torrent no
/// está en la lista. Si el re-add falla se intenta restaurar con los bytes
/// guardados, pero un cierre de la app justo en ese momento lo deja afuera.
pub async fn recheck_torrent(
    session: &Arc<Session>,
    session_dir: &Path,
    plan: RecheckPlan,
) -> anyhow::Result<RecheckOutcome> {
    let handle = session
        .get(TorrentIdOrHash::Id(plan.id))
        .context("el torrent ya no está en la lista")?;

    // Revalidar: entre el plan y esta tarea el estado pudo cambiar.
    let state = handle.stats().state;
    if matches!(state, TorrentStatsState::Initializing { .. }) {
        anyhow::bail!("el torrent empezó a verificarse; esperá a que termine");
    }

    if matches!(state, TorrentStatsState::Live) {
        session
            .pause(&handle)
            .await
            .context("no se pudo pausar el torrent antes de verificarlo")?;
    }

    session
        .delete(TorrentIdOrHash::Id(plan.id), false)
        .await
        .context("no se pudo quitar el torrent para volver a agregarlo")?;

    let bitv = bitv_path(session_dir, &plan.info_hash);
    if bitv.exists() {
        if let Err(err) = std::fs::remove_file(&bitv) {
            let restore = restore_torrent(session, &plan).await;
            anyhow::bail!(
                "no se pudo borrar {} ({err}); {}",
                bitv.display(),
                restore_message(restore)
            );
        }
    }

    let response = match session
        .add_torrent(AddTorrent::from_bytes(plan.torrent_bytes.clone()), Some(recheck_options(&plan)))
        .await
    {
        Ok(response) => response,
        Err(err) => {
            let restore = restore_torrent(session, &plan).await;
            anyhow::bail!(
                "no se pudo volver a agregar el torrent: {err:#}; {}",
                restore_message(restore)
            );
        }
    };

    let handle = match response {
        AddTorrentResponse::Added(_, handle) | AddTorrentResponse::AlreadyManaged(_, handle) => {
            handle
        }
        AddTorrentResponse::ListOnly(_) => {
            let restore = restore_torrent(session, &plan).await;
            anyhow::bail!(
                "librqbit no volvió a agregar el torrent; {}",
                restore_message(restore)
            );
        }
    };

    if let Err(err) = handle.wait_until_initialized().await {
        // El torrent ya está de vuelta en la lista, aunque haya quedado en error.
        anyhow::bail!("la verificación falló: {err:#}");
    }

    let stats = handle.stats();
    let missing_bytes = stats.total_bytes.saturating_sub(stats.progress_bytes);
    if missing_bytes == 0 {
        Ok(RecheckOutcome::Complete)
    } else {
        Ok(RecheckOutcome::Missing { missing_bytes })
    }
}

// ---------------------------------------------------------------------------
// Snapshot que consume la UI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiTorrentState {
    Initializing { paused: bool },
    Live,
    Paused,
    Error,
}

#[derive(Clone, Debug)]
pub struct TorrentView {
    pub id: TorrentId,
    pub name: String,
    pub info_hash: String,
    pub state: UiTorrentState,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    /// Total real del torrent, sin el recorte por archivos seleccionados.
    pub full_total_bytes: u64,
    /// Bytes chequeados durante la verificación inicial; `None` en el resto.
    pub checked_bytes: Option<u64>,
    pub uploaded_bytes: u64,
    pub down_speed: u64,
    pub up_speed: u64,
    pub eta: Option<String>,
    pub finished: bool,
    pub peers_live: u32,
    pub peers_seen: u32,
    pub error: Option<String>,
    pub output_folder: PathBuf,
    pub trackers: Vec<String>,
    /// Ruta del único archivo del torrent, si tiene exactamente uno.
    pub single_file: Option<PathBuf>,
    /// `true` si librqbit ya resolvió los metadatos (hay `.torrent` en memoria).
    pub has_metadata: bool,
}

impl TorrentView {
    pub fn fraction(&self) -> f32 {
        // Mientras verifica, librqbit informa bytes chequeados en `progress_bytes`.
        // El denominador correcto es el total real, no el subtotal seleccionado.
        let (done, total) = match self.checked_bytes {
            Some(checked) => (checked, self.full_total_bytes),
            None => (self.progress_bytes, self.total_bytes),
        };
        if total == 0 {
            0.0
        } else {
            (done as f32 / total as f32).clamp(0.0, 1.0)
        }
    }

    pub fn is_paused(&self) -> bool {
        matches!(
            self.state,
            UiTorrentState::Paused | UiTorrentState::Initializing { paused: true }
        )
    }

    pub fn is_active(&self) -> bool {
        self.state == UiTorrentState::Live && !self.finished
    }

    /// La verificación inicial no es una descarga: no debe mostrarse como
    /// completada aunque los bytes chequeados igualen al total.
    pub fn is_verifying(&self) -> bool {
        matches!(self.state, UiTorrentState::Initializing { paused: false })
    }

    pub fn is_complete(&self) -> bool {
        if matches!(self.state, UiTorrentState::Initializing { .. }) {
            return false;
        }
        self.finished || (self.total_bytes > 0 && self.progress_bytes >= self.total_bytes)
    }

    pub fn is_error(&self) -> bool {
        self.state == UiTorrentState::Error
    }

    pub fn magnet(&self) -> String {
        format!("magnet:?xt=urn:btih:{}", self.info_hash)
    }

    /// Motivo por el que no se puede verificar, o `None` si se puede.
    /// Verificar durante `Initializing` es una carrera: el chequeo en curso
    /// puede escribir el `.bitv` después del delete.
    pub fn recheck_block_reason(&self) -> Option<&'static str> {
        if !self.has_metadata {
            return Some("Esperá a que se resuelvan los metadatos.");
        }
        if matches!(self.state, UiTorrentState::Initializing { .. }) {
            return Some("Esperá a que termine la verificación en curso.");
        }
        None
    }

    pub fn can_recheck(&self) -> bool {
        self.recheck_block_reason().is_none()
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionSnapshot {
    pub torrents: Vec<TorrentView>,
    pub down_speed: u64,
    pub up_speed: u64,
    pub listen_port: Option<u16>,
}

impl SessionSnapshot {
    pub fn get(&self, id: TorrentId) -> Option<&TorrentView> {
        self.torrents.iter().find(|t| t.id == id)
    }
}

pub fn collect_snapshot(session: &Session) -> SessionSnapshot {
    let mut torrents: Vec<TorrentView> = session.with_torrents(|iter| {
        iter.map(|(id, handle)| {
            let TorrentStats {
                state,
                error,
                progress_bytes,
                uploaded_bytes,
                total_bytes,
                finished,
                live,
                ..
            } = handle.stats();

            // Mientras inicializa, librqbit informa el tamaño total del torrent.
            // Si el usuario eligió solo algunos archivos, mostramos ese subtotal
            // desde el primer momento.
            let full_total_bytes = total_bytes;
            let is_initializing = matches!(state, TorrentStatsState::Initializing { .. });
            let mut total_bytes = total_bytes;
            if is_initializing {
                if let Some(selected) = handle.only_files() {
                    if let Ok(subtotal) = handle.with_metadata(|metadata| {
                        metadata
                            .file_infos
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| selected.contains(index))
                            .map(|(_, file)| file.len)
                            .sum::<u64>()
                    }) {
                        total_bytes = subtotal;
                    }
                }
            }

            let state = match state {
                TorrentStatsState::Initializing { paused } => {
                    UiTorrentState::Initializing { paused }
                }
                TorrentStatsState::Live => UiTorrentState::Live,
                TorrentStatsState::Paused => UiTorrentState::Paused,
                TorrentStatsState::Error => UiTorrentState::Error,
            };

            let info_hash = handle.info_hash().as_string();
            let name = handle
                .name()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| crate::format::short_hash(&info_hash));

            let down_speed = live
                .as_ref()
                .map(|l| l.download_speed.as_bytes())
                .unwrap_or(0);
            let up_speed = live
                .as_ref()
                .map(|l| l.upload_speed.as_bytes())
                .unwrap_or(0);
            let eta = live
                .as_ref()
                .and_then(|l| l.time_remaining.as_ref())
                .map(ToString::to_string);
            let peers_live = live
                .as_ref()
                .map(|l| l.snapshot.peer_stats.live)
                .unwrap_or(0);
            let peers_seen = live
                .as_ref()
                .map(|l| l.snapshot.peer_stats.seen)
                .unwrap_or(0);

            let mut trackers: Vec<String> = handle
                .shared()
                .trackers
                .iter()
                .map(ToString::to_string)
                .collect();
            trackers.sort();

            let single_file = handle
                .with_metadata(|metadata| {
                    (metadata.file_infos.len() == 1).then(|| {
                        handle
                            .output_folder()
                            .join(&metadata.file_infos[0].relative_filename)
                    })
                })
                .ok()
                .flatten();
            let has_metadata = handle.with_metadata(|_| ()).is_ok();

            TorrentView {
                id,
                name,
                info_hash,
                state,
                progress_bytes,
                total_bytes,
                full_total_bytes,
                checked_bytes: is_initializing.then_some(progress_bytes),
                uploaded_bytes,
                down_speed,
                up_speed,
                eta,
                finished,
                peers_live,
                peers_seen,
                error,
                output_folder: handle.output_folder().to_path_buf(),
                trackers,
                single_file,
                has_metadata,
            }
        })
        .collect()
    });

    torrents.sort_by_key(|t| t.id);

    let down_speed = torrents.iter().map(|t| t.down_speed).sum();
    let up_speed = torrents.iter().map(|t| t.up_speed).sum();

    SessionSnapshot {
        torrents,
        down_speed,
        up_speed,
        listen_port: session.listen_addr().map(|a| a.port()),
    }
}

// ---------------------------------------------------------------------------
// Archivos y pares del torrent seleccionado
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct FileRow {
    pub index: usize,
    pub path: String,
    pub len: u64,
    pub progress: u64,
    pub selected: bool,
}

impl FileRow {
    pub fn fraction(&self) -> f32 {
        if self.len == 0 {
            1.0
        } else {
            (self.progress as f32 / self.len as f32).clamp(0.0, 1.0)
        }
    }

    pub fn is_complete(&self) -> bool {
        self.len == 0 || self.progress >= self.len
    }
}

// ---------------------------------------------------------------------------
// "Descargar en orden": clasificación y agrupado de archivos
// ---------------------------------------------------------------------------

/// Extensión en minúsculas, mirando solo el nombre del archivo.
fn extension(path: &str) -> Option<String> {
    let name = path
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// Archivos de audio o video: el contenido que tiene sentido ver/escuchar.
pub fn is_media_path(path: &str) -> bool {
    matches!(
        extension(path).as_deref(),
        Some(
            "mp4"
                | "m4v"
                | "mkv"
                | "webm"
                | "avi"
                | "mov"
                | "wmv"
                | "flv"
                | "mpg"
                | "mpeg"
                | "ts"
                | "m2ts"
                | "vob"
                | "ogv"
                | "3gp"
                | "divx"
                | "mp3"
                | "m4a"
                | "aac"
                | "flac"
                | "ogg"
                | "oga"
                | "opus"
                | "wav"
                | "wma"
                | "ape"
                | "alac"
                | "mka"
                | "aiff"
                | "aif"
        )
    )
}

/// Archivos que acompañan al audio/video (subtítulos, metadata, arte).
pub fn is_sidecar_path(path: &str) -> bool {
    matches!(
        extension(path).as_deref(),
        Some(
            "srt"
                | "ass"
                | "ssa"
                | "vtt"
                | "sub"
                | "idx"
                | "sup"
                | "smi"
                | "nfo"
                | "txt"
                | "jpg"
                | "jpeg"
                | "png"
                | "webp"
        )
    )
}

/// El modo "Descargar en orden" solo se ofrece si todo el torrent es
/// audio/video con sus sidecars, y hay al menos un archivo de media.
/// Un `.exe`, `.iso`, `.rar`, `.pdf`, `.bin`, `.apk` o similar lo descalifica.
pub fn media_only(files: &[FileRow]) -> bool {
    !files.is_empty()
        && files.iter().any(|file| is_media_path(&file.path))
        && files
            .iter()
            .all(|file| is_media_path(&file.path) || is_sidecar_path(&file.path))
}

/// Clave para juntar un media con sus sidecars: carpeta + nombre sin extensión.
/// Se compara sin distinguir mayúsculas; las carpetas se respetan.
fn group_key(path: &str) -> (String, String) {
    let (dir, name) = match path.rfind(|c| c == '/' || c == '\\') {
        Some(pos) => (&path[..pos], &path[pos + 1..]),
        None => ("", path),
    };
    let stem = match name.rfind('.') {
        Some(pos) if pos > 0 => &name[..pos],
        _ => name,
    };
    (dir.to_ascii_lowercase(), stem.to_ascii_lowercase())
}

/// Arma los grupos de descarga en orden.
///
/// - Cada archivo de audio/video abre un grupo; sus sidecars con la misma
///   carpeta y el mismo stem se suman a ese grupo.
/// - Solo se consideran archivos del `baseline` (la selección al activar).
/// - Se descartan los grupos que ya están completos, así el cursor arranca
///   directamente en el primer grupo pendiente.
/// - Los grupos se ordenan por el `relative_filename` mínimo del grupo, que es
///   el orden real de la cola interna de librqbit (no el índice del archivo).
pub fn build_sequence_groups(
    files: &[FileRow],
    baseline: &HashSet<usize>,
) -> Vec<Vec<usize>> {
    if files.is_empty() || baseline.is_empty() {
        return Vec::new();
    }

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut by_key: HashMap<(String, String), usize> = HashMap::new();

    // Primero los media: cada uno define un grupo.
    for file in files {
        if !baseline.contains(&file.index) || !is_media_path(&file.path) {
            continue;
        }
        let key = group_key(&file.path);
        match by_key.get(&key) {
            Some(&group) => {
                if !groups[group].contains(&file.index) {
                    groups[group].push(file.index);
                }
            }
            None => {
                by_key.insert(key, groups.len());
                groups.push(vec![file.index]);
            }
        }
    }

    // Después los sidecars: solo si encuentran un media del mismo stem.
    for file in files {
        if !baseline.contains(&file.index) || !is_sidecar_path(&file.path) {
            continue;
        }
        let key = group_key(&file.path);
        if let Some(&group) = by_key.get(&key) {
            if !groups[group].contains(&file.index) {
                groups[group].push(file.index);
            }
        }
    }

    // Los grupos ya completos no necesitan turno.
    let complete: HashMap<usize, bool> =
        files.iter().map(|file| (file.index, file.is_complete())).collect();
    groups.retain(|group| {
        !group
            .iter()
            .all(|index| complete.get(index).copied().unwrap_or(true))
    });

    // Orden por path relativo mínimo: es lo que usa librqbit para encolar.
    let path_of: HashMap<usize, &str> =
        files.iter().map(|file| (file.index, file.path.as_str())).collect();
    groups.sort_by(|a, b| {
        let min_a = a.iter().filter_map(|index| path_of.get(index).copied()).min();
        let min_b = b.iter().filter_map(|index| path_of.get(index).copied()).min();
        min_a
            .cmp(&min_b)
            .then_with(|| a.iter().min().cmp(&b.iter().min()))
    });

    groups
}

pub fn group_complete(group: &[usize], files: &[FileRow]) -> bool {
    group.iter().all(|index| {
        files
            .iter()
            .find(|file| file.index == *index)
            .map_or(true, FileRow::is_complete)
    })
}

pub fn collect_files(session: &Session, id: TorrentId) -> Vec<FileRow> {
    let Some(handle) = session.get(TorrentIdOrHash::Id(id)) else {
        return Vec::new();
    };
    let stats = handle.stats();
    let only_files = handle.only_files();

    let mut rows = handle
        .with_metadata(|metadata| {
            metadata
                .file_infos
                .iter()
                .enumerate()
                .map(|(index, file)| FileRow {
                    index,
                    path: file.relative_filename.to_string_lossy().into_owned(),
                    len: file.len,
                    progress: stats.file_progress.get(index).copied().unwrap_or(0),
                    selected: only_files
                        .as_ref()
                        .map_or(true, |selected| selected.contains(&index)),
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    rows.sort_by_key(|f| f.index);
    rows
}

#[derive(Clone, Debug)]
pub struct PeerRow {
    pub addr: String,
    pub client: String,
    pub down: u64,
    pub up: u64,
    pub state: String,
}

pub fn collect_peers(session: &Session, id: TorrentId) -> Vec<PeerRow> {
    let Some(handle) = session.get(TorrentIdOrHash::Id(id)) else {
        return Vec::new();
    };
    let Some(live) = handle.live() else {
        return Vec::new();
    };

    let snapshot = live.per_peer_stats_snapshot(Default::default());
    let mut peers: Vec<PeerRow> = snapshot
        .peers
        .into_iter()
        .map(|(addr, peer)| PeerRow {
            addr,
            client: peer.client_name.unwrap_or_else(|| "desconocido".into()),
            down: peer.counters.fetched_bytes,
            up: peer.counters.uploaded_bytes,
            state: peer.state.to_owned(),
        })
        .collect();
    peers.sort_by(|a, b| a.addr.cmp(&b.addr));
    peers
}

// ---------------------------------------------------------------------------
// Avisos (snackbar)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub kind: ToastKind,
    pub text: String,
    pub at: Instant,
}

pub type ToastSink = Arc<Mutex<Vec<Toast>>>;

pub fn new_toast_sink() -> ToastSink {
    Arc::new(Mutex::new(Vec::new()))
}

pub fn push_toast(sink: &ToastSink, kind: ToastKind, text: impl Into<String>) {
    if let Ok(mut toasts) = sink.lock() {
        toasts.push(Toast {
            kind,
            text: text.into(),
            at: Instant::now(),
        });
        if toasts.len() > 16 {
            let excess = toasts.len() - 16;
            toasts.drain(0..excess);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests de humo (sin ventana ni red externa)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        net::Ipv4Addr,
        path::{Path, PathBuf},
    };

    use super::*;

    fn temp_root() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "tiny-torrent-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ))
    }

    fn view(
        state: UiTorrentState,
        progress: u64,
        total: u64,
        full_total: u64,
        checked: Option<u64>,
    ) -> TorrentView {
        TorrentView {
            id: 0,
            name: "test".into(),
            info_hash: "hash".into(),
            state,
            progress_bytes: progress,
            total_bytes: total,
            full_total_bytes: full_total,
            checked_bytes: checked,
            uploaded_bytes: 0,
            down_speed: 0,
            up_speed: 0,
            eta: None,
            finished: false,
            peers_live: 0,
            peers_seen: 0,
            error: None,
            output_folder: PathBuf::new(),
            trackers: Vec::new(),
            single_file: None,
            has_metadata: true,
        }
    }

    #[test]
    fn verifying_uses_checked_bytes_and_is_not_complete() {
        let verifying = view(
            UiTorrentState::Initializing { paused: false },
            90,
            100,
            200,
            Some(90),
        );
        assert!((verifying.fraction() - 0.45).abs() < f32::EPSILON);
        assert!(!verifying.is_complete(), "verificar no es completar");
        assert!(verifying.is_verifying());

        let paused = view(
            UiTorrentState::Initializing { paused: true },
            90,
            100,
            200,
            Some(90),
        );
        assert!(!paused.is_verifying());
        assert!(!paused.is_complete());
    }

    #[test]
    fn downloading_uses_the_selected_total() {
        let downloading = view(UiTorrentState::Live, 50, 100, 200, None);
        assert!((downloading.fraction() - 0.5).abs() < f32::EPSILON);
        assert!(!downloading.is_complete());
    }

    #[test]
    fn recheck_is_blocked_while_initializing_and_without_metadata() {
        let initializing = view(
            UiTorrentState::Initializing { paused: false },
            10,
            100,
            100,
            Some(10),
        );
        assert!(initializing.recheck_block_reason().is_some());
        assert!(!initializing.can_recheck());

        let mut no_metadata = view(UiTorrentState::Live, 0, 100, 100, None);
        no_metadata.has_metadata = false;
        assert!(!no_metadata.can_recheck());

        let live = view(UiTorrentState::Live, 0, 100, 100, None);
        assert!(live.can_recheck());

        let error = view(UiTorrentState::Error, 0, 100, 100, None);
        assert!(
            error.can_recheck(),
            "en Error se ofrece verificar, con advertencia"
        );
    }

    #[test]
    fn bitv_path_matches_librqbit_persistence_name() {
        assert_eq!(
            bitv_path(Path::new("/tmp/session"), "AABBCC"),
            PathBuf::from("/tmp/session/aabbcc.bitv")
        );
    }

    fn sample_plan() -> RecheckPlan {
        RecheckPlan {
            id: 7,
            name: "tiny-test".into(),
            info_hash: "aabbcc".into(),
            torrent_bytes: vec![1, 2, 3],
            output_folder: PathBuf::from("/tmp/descargas"),
            only_files: Some(vec![0, 2]),
            trackers: vec!["udp://tracker.invalid:80".into()],
            was_paused: true,
        }
    }

    #[test]
    fn recheck_options_preserve_identity_and_selection() {
        let plan = sample_plan();
        let options = recheck_options(&plan);
        assert_eq!(options.preferred_id, Some(7));
        assert!(options.paused, "conserva el estado de pausa");
        assert!(options.overwrite, "necesario para reanudar sobre archivos");
        assert_eq!(options.only_files, Some(vec![0, 2]));
        assert_eq!(
            options.output_folder.as_deref(),
            Some("/tmp/descargas"),
            "no mueve la carpeta"
        );
        assert_eq!(
            options.trackers.as_deref(),
            Some(&["udp://tracker.invalid:80".to_string()][..])
        );
    }

    #[test]
    fn recheck_plan_collects_a_resolved_torrent() {
        let root = temp_root();
        let (runtime, session) = test_session(&root);
        let output = root.join("downloads").to_string_lossy().into_owned();
        let bytes = include_bytes!("../tests/data/multifile.torrent").to_vec();

        runtime
            .block_on(add_with_files(
                &session,
                bytes,
                Some(vec![0]),
                true,
                output.clone(),
            ))
            .expect("debería agregar el archivo elegido");

        let id = session
            .with_torrents(|iter| iter.map(|(id, _)| id).next())
            .expect("el torrent debería tener id");
        let handle = session.get(TorrentIdOrHash::Id(id)).expect("handle");
        runtime
            .block_on(handle.wait_until_initialized())
            .expect("debería terminar de inicializar");

        let plan = recheck_plan(&session, id).expect("debería armar el plan");
        assert_eq!(plan.id, id);
        assert_eq!(plan.name, "tiny-test");
        assert_eq!(plan.only_files, Some(vec![0]));
        assert!(plan.was_paused);
        assert_eq!(plan.output_folder, PathBuf::from(&output));
        assert!(!plan.torrent_bytes.is_empty());

        let options = recheck_options(&plan);
        assert_eq!(options.preferred_id, Some(id));
        assert_eq!(options.only_files, Some(vec![0]));

        runtime
            .block_on(session.delete(TorrentIdOrHash::Id(id), true))
            .unwrap();
        drop(session);
        drop(runtime);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn test_session(root: &Path) -> (tokio::runtime::Runtime, Arc<Session>) {
        let downloads = root.join("downloads");
        let session_dir = root.join("session");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::create_dir_all(&session_dir).unwrap();

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();

        // Igual que `session_options`, pero sin DHT ni UPnP para no tocar la red.
        let options = SessionOptions {
            dht: None,
            fastresume: true,
            persistence: Some(SessionPersistenceConfig::Json {
                folder: Some(session_dir.clone()),
            }),
            listen: Some(ListenerOptions {
                listen_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                enable_upnp_port_forwarding: false,
                ..Default::default()
            }),
            ..Default::default()
        };

        let session = runtime
            .block_on(Session::new_with_opts(downloads, options))
            .expect("la sesión debería iniciar");
        (runtime, session)
    }

    #[test]
    fn session_starts_and_collects_snapshot() {
        let root = temp_root();
        let (runtime, session) = test_session(&root);

        assert!(
            session.listen_addr().is_some(),
            "debería escuchar en un puerto"
        );

        let snapshot = collect_snapshot(&session);
        assert!(snapshot.torrents.is_empty());
        assert_eq!(snapshot.down_speed, 0);
        assert_eq!(snapshot.up_speed, 0);

        drop(session);
        drop(runtime);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_metadata_and_adds_only_the_selected_files() {
        let root = temp_root();
        let (runtime, session) = test_session(&root);
        let output = root.join("downloads").to_string_lossy().into_owned();
        let bytes = include_bytes!("../tests/data/multifile.torrent").to_vec();

        let resolved = runtime
            .block_on(resolve_torrent(
                &session,
                AddSource::Bytes(bytes.clone()),
                output.clone(),
            ))
            .expect("debería leer los metadatos sin descargar");

        assert_eq!(resolved.name, "tiny-test");
        assert_eq!(resolved.files.len(), 3);
        assert_eq!(resolved.total_bytes(), 25_000);
        assert_eq!(resolved.selected_count(), 3);
        assert_eq!(resolved.selected_bytes(), 25_000);
        assert_eq!(resolved.only_files(), None, "todos marcados = sin filtro");
        assert!(session.with_torrents(|iter| iter.count()) == 0, "list_only no agrega el torrent");

        let output_path = PathBuf::from(&output);
        let mut selection = resolved.clone();
        selection.files[1].selected = false;
        selection.files[2].selected = false;
        assert_eq!(selection.selected_count(), 1);
        assert_eq!(selection.selected_bytes(), 20_000);
        assert_eq!(selection.only_files(), Some(vec![0]));

        let name = runtime
            .block_on(add_with_files(
                &session,
                bytes,
                selection.only_files(),
                true,
                output,
            ))
            .expect("debería agregar solo el archivo elegido");
        assert_eq!(name, "tiny-test");

        let snapshot = collect_snapshot(&session);
        let torrent = snapshot
            .torrents
            .iter()
            .find(|torrent| torrent.info_hash == resolved.info_hash)
            .expect("el torrent agregado debería estar en la lista");
        assert_eq!(torrent.total_bytes, 20_000, "el total refleja la selección");
        assert_eq!(
            torrent.output_folder, output_path,
            "el torrent usa la carpeta indicada al agregarlo"
        );

        runtime
            .block_on(session.delete(TorrentIdOrHash::Id(torrent.id), true))
            .unwrap();
        drop(session);
        drop(runtime);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn row(index: usize, path: &str, len: u64, progress: u64) -> FileRow {
        FileRow {
            index,
            path: path.to_owned(),
            len,
            progress,
            selected: true,
        }
    }

    fn baseline(indexes: &[usize]) -> HashSet<usize> {
        indexes.iter().copied().collect()
    }

    #[test]
    fn media_only_accepts_audio_video_and_sidecars_but_rejects_other_files() {
        let video_with_subs = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 0),
            row(1, "Serie/Capitulo01.srt", 10, 0),
            row(2, "Serie/portada.jpg", 5, 0),
        ];
        assert!(media_only(&video_with_subs));

        let audio = vec![row(0, "tema.flac", 100, 0)];
        assert!(media_only(&audio));

        let with_exe = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 0),
            row(1, "instalador.exe", 10, 0),
        ];
        assert!(!media_only(&with_exe), "un .exe descalifica el modo");

        let with_iso = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 0),
            row(1, "juego.iso", 10, 0),
        ];
        assert!(!media_only(&with_iso), "un .iso descalifica el modo");

        let only_subs = vec![row(0, "Serie/Capitulo01.srt", 10, 0)];
        assert!(!media_only(&only_subs), "hace falta al menos un media");
    }

    #[test]
    fn sequence_groups_sort_by_path_not_by_index() {
        let files = vec![
            row(0, "Serie/Capitulo02.mkv", 100, 0),
            row(1, "Serie/Capitulo01.mkv", 100, 0),
        ];
        let groups = build_sequence_groups(&files, &baseline(&[0, 1]));
        assert_eq!(groups, vec![vec![1], vec![0]]);
    }

    #[test]
    fn sequence_groups_attach_sidecars_by_stem_and_folder() {
        let files = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 0),
            row(1, "Serie/Capitulo01.srt", 10, 0),
            row(2, "Serie/Capitulo01.nfo", 2, 0),
            row(3, "Serie/Capitulo02.mkv", 100, 0),
            // Mismo stem pero otra carpeta: no se mezcla.
            row(4, "Extras/Capitulo01.srt", 10, 0),
        ];
        let groups = build_sequence_groups(&files, &baseline(&[0, 1, 2, 3, 4]));
        assert_eq!(groups, vec![vec![0, 1, 2], vec![3]]);
    }

    #[test]
    fn sequence_groups_respect_baseline() {
        let files = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 0),
            row(1, "Serie/Capitulo01.srt", 10, 0),
            row(2, "Serie/Capitulo02.mkv", 100, 0),
            row(3, "Serie/Capitulo03.mkv", 100, 0),
        ];
        let groups = build_sequence_groups(&files, &baseline(&[0, 2]));
        assert_eq!(
            groups,
            vec![vec![0], vec![2]],
            "el sidecar y el episodio 3 no estaban en el baseline"
        );
    }

    #[test]
    fn sequence_groups_skip_completed_groups() {
        let files = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 100),
            row(1, "Serie/Capitulo02.mkv", 100, 0),
            row(2, "Serie/Capitulo03.mkv", 100, 100),
        ];
        let groups = build_sequence_groups(&files, &baseline(&[0, 1, 2]));
        assert_eq!(
            groups,
            vec![vec![1]],
            "los grupos completos se saltan y el cursor arranca en el incompleto"
        );

        let all_done = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 100),
            row(1, "Serie/Capitulo02.mkv", 100, 100),
        ];
        assert!(build_sequence_groups(&all_done, &baseline(&[0, 1])).is_empty());
    }

    #[test]
    fn sequence_group_completion_needs_every_file() {
        let files = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 100),
            row(1, "Serie/Capitulo01.srt", 10, 4),
        ];
        assert!(!group_complete(&[0, 1], &files));

        let done = vec![
            row(0, "Serie/Capitulo01.mkv", 100, 100),
            row(1, "Serie/Capitulo01.srt", 10, 10),
        ];
        assert!(group_complete(&[0, 1], &done));
    }
}
