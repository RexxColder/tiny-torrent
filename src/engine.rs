use std::{
    net::{Ipv6Addr, SocketAddr},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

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
}

impl TorrentView {
    pub fn fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.progress_bytes as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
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

    pub fn is_complete(&self) -> bool {
        self.finished || (self.total_bytes > 0 && self.progress_bytes >= self.total_bytes)
    }

    pub fn is_error(&self) -> bool {
        self.state == UiTorrentState::Error
    }

    pub fn magnet(&self) -> String {
        format!("magnet:?xt=urn:btih:{}", self.info_hash)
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
            let mut total_bytes = total_bytes;
            if matches!(state, TorrentStatsState::Initializing { .. }) {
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

            TorrentView {
                id,
                name,
                info_hash,
                state,
                progress_bytes,
                total_bytes,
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
}
