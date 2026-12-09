use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::Receiver,
        Arc,
    },
    time::{Duration, Instant},
};

use eframe::egui;
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Label, Layout, Margin, Modal, RichText, Sense,
    Stroke, TextEdit, Ui, Vec2,
};
use egui_phosphor::regular as ph;
use librqbit::{api::TorrentIdOrHash, Session, TorrentStatsState};

use crate::{
    analyze,
    boost::{self, BoostState},
    engine::{
        self, PeerRow, SessionSnapshot, Toast, ToastKind, ToastSink, TorrentId, TorrentView,
        UiTorrentState,
    },
    format,
    incoming::{Incoming, IncomingQueue},
    search::{self, Category, SearchResult, SearchSource},
    settings::{AppPaths, Settings},
    theme,
    tray::{TrayCommand, TinyTray},
    ui::widgets,
};

// ---------------------------------------------------------------------------
// Estado de la UI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    All,
    Downloading,
    Completed,
    Paused,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainView {
    Library,
    Search,
}

type SearchSlot = Arc<std::sync::Mutex<Option<(u64, search::SearchOutcome)>>>;

impl Filter {
    const ALL: [Filter; 5] = [
        Filter::All,
        Filter::Downloading,
        Filter::Completed,
        Filter::Paused,
        Filter::Error,
    ];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "Todos",
            Filter::Downloading => "Descargando",
            Filter::Completed => "Completados",
            Filter::Paused => "En pausa",
            Filter::Error => "Con errores",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Filter::All => "Todos los torrents",
            Filter::Downloading => "Descargando",
            Filter::Completed => "Completados",
            Filter::Paused => "En pausa",
            Filter::Error => "Con errores",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Filter::All => ph::LIST,
            Filter::Downloading => ph::DOWNLOAD_SIMPLE,
            Filter::Completed => ph::CHECK_CIRCLE,
            Filter::Paused => ph::PAUSE,
            Filter::Error => ph::WARNING_CIRCLE,
        }
    }

    fn matches(self, torrent: &TorrentView) -> bool {
        match self {
            Filter::All => true,
            Filter::Downloading => torrent.is_active(),
            Filter::Completed => torrent.is_complete(),
            Filter::Paused => torrent.is_paused(),
            Filter::Error => torrent.is_error(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DetailsTab {
    Overview,
    Files,
    Peers,
    Trackers,
}

impl DetailsTab {
    const ALL: [(DetailsTab, &'static str); 4] = [
        (DetailsTab::Overview, "Resumen"),
        (DetailsTab::Files, "Archivos"),
        (DetailsTab::Peers, "Pares"),
        (DetailsTab::Trackers, "Trackers"),
    ];
}

struct AddDialog {
    url: String,
    file: Option<PathBuf>,
    /// Carpeta de descarga elegida para este torrent (por defecto, la de Ajustes).
    output_text: String,
    start_paused: bool,
    error: Option<String>,
    stage: AddStage,
    /// Resultado del analizador local, calculado al resolver la metadata.
    /// `None` cuando el análisis está desactivado en Ajustes.
    analysis: Option<analyze::RiskReport>,
    /// Confirmación explícita para torrents de riesgo alto.
    risk_ack: bool,
    opened: Instant,
    content_at: Instant,
}

enum AddStage {
    Input,
    Resolving,
    SelectFiles(engine::ResolvedTorrent),
}

impl Default for AddDialog {
    fn default() -> Self {
        Self {
            url: String::new(),
            file: None,
            output_text: String::new(),
            start_paused: false,
            error: None,
            stage: AddStage::Input,
            analysis: None,
            risk_ack: false,
            opened: Instant::now(),
            content_at: Instant::now(),
        }
    }
}

type ResolveSlot = Arc<std::sync::Mutex<Option<(u64, Result<engine::ResolvedTorrent, String>)>>>;
type SeqSlot = Arc<std::sync::Mutex<Vec<(TorrentId, bool)>>>;

/// Estado en memoria de "Descargar en orden" para un torrent.
struct SeqState {
    /// Grupos de archivos: cada media con sus sidecars. Ya vienen ordenados por
    /// path relativo y sin los grupos completos.
    groups: Vec<Vec<usize>>,
    /// Grupo que se está bajando ahora.
    cursor: usize,
    /// Selección que había antes de activar el modo; se restaura al desactivar.
    baseline: HashSet<usize>,
    /// Hay un `update_only_files` en vuelo: no encolamos otro.
    pending: bool,
}

struct SettingsDialog {
    draft: Settings,
    dir_text: String,
    sources_text: String,
    focus_search: bool,
    original_theme: theme::ThemeChoice,
    applied_theme: theme::ThemeChoice,
    opened: Instant,
}

struct DeleteDialog {
    id: TorrentId,
    name: String,
    delete_files: bool,
    opened: Instant,
}

/// Confirmación del boost: dice cuántas descargas se van a pausar.
struct BoostDialog {
    id: TorrentId,
    name: String,
    to_pause: usize,
    opened: Instant,
}

/// Confirmación de “Verificar contenido…”. El workaround quita y vuelve a
/// agregar el torrent, así que siempre se pide confirmación.
struct VerifyDialog {
    id: TorrentId,
    name: String,
    total_bytes: u64,
    is_error: bool,
    opened: Instant,
}

enum RowAction {
    Select(TorrentId),
    ShowDetails(TorrentId),
    TogglePause(TorrentId),
    Boost(TorrentId),
    OpenFolder(PathBuf),
    OpenFile(PathBuf),
    OpenPartial(TorrentId),
    CopyMagnet(String),
    CopyHash(String),
    CopyName(String),
    Verify(TorrentId),
    AskDelete(TorrentId, String),
}

pub struct TinyTorrentApp {
    session: Arc<Session>,
    rt: tokio::runtime::Handle,
    ctx: egui::Context,
    paths: AppPaths,
    settings: Settings,
    incoming: IncomingQueue,
    window_size: Vec2,
    tray_rx: Option<Receiver<TrayCommand>>,
    _tray_handle: Option<ksni::Handle<TinyTray>>,
    quit_requested: bool,
    /// En X11 `Visible(false)` desmapea la ventana; en Wayland solo podemos minimizar.
    x11_backend: bool,
    /// `--minimized`: eframe muestra la ventana al terminar el primer frame,
    /// así que la ocultamos en el frame siguiente.
    startup_hide: Option<u8>,

    snapshot: SessionSnapshot,
    last_poll: Instant,
    started: Instant,

    filter: Filter,
    search: String,
    view: MainView,
    search_query: String,
    search_category: Option<Category>,
    search_results: Vec<SearchResult>,
    searching: bool,
    search_error: Option<String>,
    search_source_errors: Vec<String>,
    search_token: u64,
    search_slot: SearchSlot,
    selected: Option<TorrentId>,
    details_visible: bool,
    details_tab: DetailsTab,
    details_fade_at: Instant,

    add_dialog: Option<AddDialog>,
    resolve_slot: ResolveSlot,
    resolve_token: u64,
    settings_dialog: Option<SettingsDialog>,
    delete_dialog: Option<DeleteDialog>,
    verify_dialog: Option<VerifyDialog>,
    /// Ids con una verificación lanzada desde la app (para mostrar “Verificando”
    /// también cuando el torrent quedó en pausa). El valor es cuándo empezó.
    rechecking: HashMap<TorrentId, Instant>,
    /// Un solo boost a la vez; `None` cuando no hay ninguno activo.
    boost: Option<BoostState>,
    boost_dialog: Option<BoostDialog>,
    /// Generación del boost. Las tareas de pausa/reanudación en segundo plano
    /// la comparan para no pisar un boost más nuevo (o uno ya apagado).
    boost_token: Arc<AtomicU64>,

    files: Vec<engine::FileRow>,
    files_for: Option<TorrentId>,
    files_dirty: bool,
    last_files_poll: Instant,

    /// Modo "Descargar en orden" por torrent; solo en memoria (v1).
    sequences: HashMap<TorrentId, SeqState>,
    seq_slot: SeqSlot,

    peers: Vec<PeerRow>,
    peers_for: Option<TorrentId>,
    last_peers_poll: Instant,

    toast_sink: ToastSink,
    toasts: Vec<Toast>,
}

impl TinyTorrentApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        session: Arc<Session>,
        rt: tokio::runtime::Handle,
        incoming: IncomingQueue,
        paths: AppPaths,
        settings: Settings,
        launch_hidden: bool,
        x11_backend: bool,
    ) -> Self {
        let snapshot = engine::collect_snapshot(&session);
        let window_size = Vec2::new(settings.window_size[0], settings.window_size[1]);

        let tray = match crate::tray::spawn(&rt, cc.egui_ctx.clone()) {
            Ok(tray) => Some(tray),
            Err(err) => {
                tracing::warn!("no se pudo crear el icono de bandeja: {err:#}");
                None
            }
        };
        // Si arrancó oculta pero no hay bandeja, mostramos la ventana para no
        // dejar la app inaccesible.
        if launch_hidden && tray.is_none() {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        let (tray_rx, tray_handle) = match tray {
            Some(tray) => (Some(tray.rx), Some(tray.handle)),
            None => (None, None),
        };
        let startup_hide = (launch_hidden && tray_rx.is_some()).then_some(0);

        let app = Self {
            session,
            rt,
            ctx: cc.egui_ctx.clone(),
            paths,
            settings,
            incoming,
            window_size,
            tray_rx,
            _tray_handle: tray_handle,
            quit_requested: false,
            x11_backend,
            startup_hide,
            snapshot,
            last_poll: Instant::now() - Duration::from_secs(1),
            started: Instant::now(),
            filter: Filter::All,
            search: String::new(),
            view: MainView::Library,
            search_query: String::new(),
            search_category: None,
            search_results: Vec::new(),
            searching: false,
            search_error: None,
            search_source_errors: Vec::new(),
            search_token: 0,
            search_slot: Arc::new(std::sync::Mutex::new(None)),
            selected: None,
            details_visible: true,
            details_tab: DetailsTab::Overview,
            details_fade_at: Instant::now(),
            add_dialog: None,
            resolve_slot: Arc::new(std::sync::Mutex::new(None)),
            resolve_token: 0,
            settings_dialog: None,
            delete_dialog: None,
            verify_dialog: None,
            rechecking: HashMap::new(),
            boost: None,
            boost_dialog: None,
            boost_token: Arc::new(AtomicU64::new(0)),
            files: Vec::new(),
            files_for: None,
            files_dirty: false,
            last_files_poll: Instant::now(),
            sequences: HashMap::new(),
            seq_slot: Arc::new(std::sync::Mutex::new(Vec::new())),
            peers: Vec::new(),
            peers_for: None,
            last_peers_poll: Instant::now(),
            toast_sink: engine::new_toast_sink(),
            toasts: Vec::new(),
        };

        app
    }

    // -----------------------------------------------------------------------
    // Acciones
    // -----------------------------------------------------------------------

    fn spawn<F>(&self, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.rt.spawn(future);
    }

    fn show_window(&self) {
        tracing::debug!("mostrando ventana (x11={})", self.x11_backend);
        if self.x11_backend {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide_window(&self) {
        tracing::debug!("ocultando ventana (x11={})", self.x11_backend);
        if self.x11_backend {
            // Desmapear: sale de la barra de tareas y queda solo en la bandeja.
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            // Wayland no puede desmapear: minimizamos (restaurable desde la barra).
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    fn pump_tray(&mut self) {
        let mut show = false;
        let mut quit = false;
        if let Some(rx) = &self.tray_rx {
            while let Ok(command) = rx.try_recv() {
                match command {
                    TrayCommand::Show => show = true,
                    TrayCommand::Quit => quit = true,
                }
            }
        }
        if show {
            self.show_window();
        }
        if quit {
            self.quit_requested = true;
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        self.toasts.push(Toast {
            kind,
            text: text.into(),
            at: Instant::now(),
        });
    }

    fn open_settings(&mut self) {
        self.settings_dialog = Some(SettingsDialog {
            dir_text: self.settings.download_dir.to_string_lossy().into_owned(),
            sources_text: self.settings.search_sources.join("\n"),
            focus_search: false,
            draft: self.settings.clone(),
            original_theme: self.settings.theme,
            applied_theme: self.settings.theme,
            opened: Instant::now(),
        });
    }

    /// Abre Ajustes con la sección de búsqueda desplegada.
    fn open_search_settings(&mut self) {
        self.open_settings();
        if let Some(dialog) = &mut self.settings_dialog {
            dialog.focus_search = true;
        }
    }

    fn select(&mut self, id: TorrentId) {
        if self.selected != Some(id) {
            self.selected = Some(id);
            self.details_fade_at = Instant::now();
            self.files.clear();
            self.files_for = None;
            self.files_dirty = false;
            self.peers.clear();
            self.peers_for = None;
        }
    }

    /// Diálogo de agregar con la carpeta de descarga actual como valor inicial.
    fn new_add_dialog(&self) -> AddDialog {
        AddDialog {
            output_text: self.settings.download_dir.to_string_lossy().into_owned(),
            ..Default::default()
        }
    }

    fn begin_resolve(&mut self, source: engine::AddSource) {
        let output = self.settings.download_dir.to_string_lossy().into_owned();
        let session = self.session.clone();
        let slot = self.resolve_slot.clone();
        let ctx = self.ctx.clone();
        self.resolve_token = self.resolve_token.wrapping_add(1);
        let token = self.resolve_token;

        self.spawn(async move {
            let result = engine::resolve_torrent(&session, source, output)
                .await
                .map_err(|err| format!("{err:#}"));
            if let Ok(mut slot) = slot.lock() {
                *slot = Some((token, result));
            }
            ctx.request_repaint();
        });
    }

    /// Abre el diálogo para un torrent que llega de afuera (magnet, CLI, arrastre).
    fn open_add(&mut self, source: engine::AddSource, paused: bool) {
        if self.add_dialog.is_some() {
            self.toast(
                ToastKind::Info,
                "Terminá el agregado que está abierto y volvé a intentar.",
            );
            return;
        }
        let mut dialog = AddDialog {
            start_paused: paused,
            stage: AddStage::Resolving,
            ..self.new_add_dialog()
        };
        // Si la lectura falla, al volver atrás el enlace sigue a mano.
        if let engine::AddSource::Url(url) = &source {
            dialog.url = url.clone();
        }
        self.add_dialog = Some(dialog);
        self.begin_resolve(source);
    }

    /// Corre el analizador local sobre la lista de archivos resuelta.
    /// No descarga nada ni consulta la red.
    fn analyze_resolved(&self, torrent: &engine::ResolvedTorrent) -> Option<analyze::RiskReport> {
        if !self.settings.analysis_enabled {
            return None;
        }
        let files: Vec<analyze::FileEntry> = torrent
            .files
            .iter()
            .map(|file| analyze::FileEntry::new(file.path.clone(), file.len))
            .collect();
        Some(analyze::analyze_torrent(&torrent.name, &files))
    }

    fn apply_resolved(&mut self, result: Result<engine::ResolvedTorrent, String>) {
        match result {
            Ok(torrent) => {
                let analysis = self.analyze_resolved(&torrent);
                if let Some(dialog) = &mut self.add_dialog {
                    if matches!(dialog.stage, AddStage::Resolving) {
                        dialog.error = None;
                        dialog.stage = AddStage::SelectFiles(torrent);
                        dialog.analysis = analysis;
                        dialog.risk_ack = false;
                        dialog.content_at = Instant::now();
                    }
                }
            }
            Err(error) => {
                if let Some(dialog) = &mut self.add_dialog {
                    if matches!(dialog.stage, AddStage::Resolving) {
                        dialog.stage = AddStage::Input;
                        dialog.content_at = Instant::now();
                        dialog.error = Some(error);
                    }
                } else {
                    self.toast(ToastKind::Error, error);
                }
            }
        }
    }

    fn confirm_add(&mut self, torrent: engine::ResolvedTorrent, paused: bool, output: String) {
        let dir = crate::settings::expand_path(&output);
        if dir.as_os_str().is_empty() {
            self.toast(ToastKind::Error, "Elegí una carpeta de descarga válida.");
            return;
        }

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();
        let only_files = torrent.only_files();
        let bytes = torrent.torrent_bytes.clone();
        let name = torrent.name.clone();

        self.toast(ToastKind::Info, format!("Agregando: {name}"));
        self.spawn(async move {
            if let Err(err) = std::fs::create_dir_all(&dir) {
                engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo crear la carpeta {}: {err}", dir.display()),
                );
                ctx.request_repaint();
                return;
            }
            let output = dir.to_string_lossy().into_owned();
            match engine::add_with_files(&session, bytes, only_files, paused, output).await {
                Ok(name) => engine::push_toast(
                    &sink,
                    ToastKind::Success,
                    format!("Agregado: {name}"),
                ),
                Err(err) => engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo agregar: {err:#}"),
                ),
            }
            ctx.request_repaint();
        });
    }

    fn toggle_pause(&mut self, id: TorrentId, pause: bool) {
        if pause {
            self.deactivate_sequence(id, false);
        }

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();

        self.spawn(async move {
            let Some(handle) = session.get(TorrentIdOrHash::Id(id)) else {
                engine::push_toast(&sink, ToastKind::Error, "El torrent ya no existe.");
                ctx.request_repaint();
                return;
            };
            let result = if pause {
                session.pause(&handle).await
            } else {
                session.unpause(&handle).await
            };
            if let Err(err) = result {
                engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo cambiar el estado: {err:#}"),
                );
            }
            ctx.request_repaint();
        });
    }

    fn set_all_paused(&mut self, pause: bool) {
        // “Pausar todos” apaga el boost sin reanudar a los demás: el usuario
        // pidió pausar todo, incluidos los que el boost había pausado.
        let boost_was_active = pause && self.boost.is_some();
        if boost_was_active {
            self.deactivate_boost(
                false,
                Some("las descargas que pausó el boost quedan en pausa".to_owned()),
            );
        }

        let ids: Vec<TorrentId> = self
            .snapshot
            .torrents
            .iter()
            .filter(|t| {
                if pause {
                    !t.is_paused()
                        && !t.is_error()
                        && !matches!(t.state, UiTorrentState::Initializing { .. })
                } else {
                    t.is_paused() && !t.is_error()
                }
            })
            .map(|t| t.id)
            .collect();

        if ids.is_empty() {
            return;
        }

        if pause {
            for id in &ids {
                self.deactivate_sequence(*id, false);
            }
        }

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();

        self.spawn(async move {
            let mut errors = 0usize;
            for id in ids {
                let Some(handle) = session.get(TorrentIdOrHash::Id(id)) else {
                    continue;
                };
                let result = if pause {
                    session.pause(&handle).await
                } else {
                    session.unpause(&handle).await
                };
                if result.is_err() {
                    errors += 1;
                }
            }
            if errors > 0 {
                engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("{errors} torrents no se pudieron actualizar."),
                );
            } else if pause {
                let text = if boost_was_active {
                    "Todos los torrents en pausa. Boost desactivado."
                } else {
                    "Todos los torrents en pausa."
                };
                engine::push_toast(&sink, ToastKind::Info, text);
            } else {
                engine::push_toast(&sink, ToastKind::Info, "Torrents reanudados.");
            }
            ctx.request_repaint();
        });
    }

    // -----------------------------------------------------------------------
    // Boost experimental
    // -----------------------------------------------------------------------

    fn next_boost_token(&self) -> u64 {
        self.boost_token.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// ¿Este torrent es el del boost activo?
    fn is_boosted(&self, id: TorrentId) -> bool {
        self.boost.as_ref().is_some_and(|state| state.boosts(id))
    }

    /// Pide confirmación o apaga el boost que ya está activo.
    fn handle_boost(&mut self, id: TorrentId) {
        if !self.settings.experimental_boost {
            return;
        }

        if let Some(active_id) = self.boost.as_ref().map(|state| state.id) {
            if active_id == id {
                self.deactivate_boost(true, None);
            } else {
                let name = self
                    .snapshot
                    .get(active_id)
                    .map(|torrent| torrent.name.clone())
                    .unwrap_or_else(|| "otro torrent".to_owned());
                self.toast(
                    ToastKind::Info,
                    format!("Ya hay un boost activo en «{name}». Apagalo primero."),
                );
            }
            return;
        }

        let snapshot = engine::collect_snapshot(&self.session);
        let Some(torrent) = snapshot.get(id).cloned() else {
            self.toast(ToastKind::Error, "El torrent ya no existe.");
            return;
        };
        if !torrent.is_active() {
            let reason = if torrent.is_complete() {
                "Este torrent ya está completo."
            } else if torrent.is_paused() {
                "Reanudá el torrent para activar Boost."
            } else {
                "Esperá a que el torrent esté descargando para activar Boost."
            };
            self.toast(ToastKind::Info, reason);
            return;
        }

        let to_pause = boost::candidates(&snapshot.torrents, id).len();
        self.boost_dialog = Some(BoostDialog {
            id,
            name: torrent.name,
            to_pause,
            opened: Instant::now(),
        });
    }

    /// Activa el boost: guarda límites, los quita y pausa las otras descargas.
    fn activate_boost(&mut self, id: TorrentId) {
        if self.boost.is_some() || !self.settings.experimental_boost {
            return;
        }
        let snapshot = engine::collect_snapshot(&self.session);
        let Some(torrent) = snapshot.get(id).cloned() else {
            self.toast(ToastKind::Error, "El torrent ya no existe.");
            return;
        };
        if !torrent.is_active() {
            self.toast(ToastKind::Info, "El torrent no está descargando.");
            return;
        }

        let paused = boost::candidates(&snapshot.torrents, id);
        let saved = self.session.ratelimits.get_config();

        // Sincrónico: los límites se quitan ya, sin esperar a las pausas.
        self.session.ratelimits.set_download_bps(None);
        self.session.ratelimits.set_upload_bps(None);
        self.boost = Some(BoostState::new(
            id,
            saved.download_bps,
            saved.upload_bps,
            paused.clone(),
        ));

        let count = paused.len();
        if count == 0 {
            self.toast(
                ToastKind::Success,
                "Boost activado: no había otras descargas para pausar.",
            );
            return;
        }

        let token = self.next_boost_token();
        let expected = self.boost_token.clone();
        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();
        self.spawn(async move {
            let mut paused_ok = 0usize;
            let mut errors = 0usize;
            for other in paused {
                if expected.load(Ordering::SeqCst) != token {
                    return;
                }
                let Some(handle) = session.get(TorrentIdOrHash::Id(other)) else {
                    continue;
                };
                if handle.is_paused() {
                    continue;
                }
                // Revalidar contra el estado vivo: pausar un torrent que entró
                // en `Initializing` aborta el chequeo, y un Error no descarga.
                let stats = handle.stats();
                if stats.finished || !matches!(stats.state, TorrentStatsState::Live) {
                    continue;
                }
                match session.pause(&handle).await {
                    Ok(()) => {
                        // Si el boost se apagó mientras pausábamos, deshacer la
                        // pausa para no dejar descargas colgadas.
                        if expected.load(Ordering::SeqCst) != token {
                            let _ = session.unpause(&handle).await;
                            return;
                        }
                        paused_ok += 1;
                    }
                    Err(_) => errors += 1,
                }
            }
            if expected.load(Ordering::SeqCst) != token {
                return;
            }
            if errors > 0 {
                engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("{errors} descargas no se pudieron pausar."),
                );
            }
            engine::push_toast(
                &sink,
                ToastKind::Success,
                format!("Boost activado: {paused_ok} descargas en pausa."),
            );
            ctx.request_repaint();
        });
    }

    /// Apaga el boost: restaura límites y, si `resume`, reanuda lo que pausó.
    /// `note` explica el motivo cuando lo apaga algo que no es el usuario.
    fn deactivate_boost(&mut self, resume: bool, note: Option<String>) {
        let Some(state) = self.boost.take() else {
            return;
        };
        // Invalida las tareas de pausa/reanudación de esta generación.
        self.next_boost_token();

        self.session.ratelimits.set_download_bps(state.saved_download);
        self.session.ratelimits.set_upload_bps(state.saved_upload);

        if !resume || state.paused_count() == 0 {
            let text = match note {
                Some(note) => format!("Boost desactivado: {note}."),
                None => "Boost desactivado.".to_owned(),
            };
            self.toast(ToastKind::Info, text);
            return;
        }

        let token = self.next_boost_token();
        let expected = self.boost_token.clone();
        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();
        self.spawn(async move {
            let mut resumed = 0usize;
            for other in state.paused {
                if expected.load(Ordering::SeqCst) != token {
                    return;
                }
                let Some(handle) = session.get(TorrentIdOrHash::Id(other)) else {
                    continue;
                };
                // Solo reanudar lo que el boost pausó y sigue pausado: si el
                // usuario lo reanudó o lo borró, no hay nada que hacer.
                if !handle.is_paused() {
                    continue;
                }
                if session.unpause(&handle).await.is_ok() {
                    resumed += 1;
                }
            }
            if expected.load(Ordering::SeqCst) != token {
                return;
            }
            let text = match note {
                Some(note) => format!(
                    "Boost desactivado: {note}. Se reanudaron {resumed} descargas."
                ),
                None => format!("Boost desactivado: se reanudaron {resumed} descargas."),
            };
            engine::push_toast(&sink, ToastKind::Success, text);
            ctx.request_repaint();
        });
    }

    /// Restauración al cerrar la app. Se llama desde `Drop`, así que no puede
    /// esperar a una tarea en segundo plano: usa `block_on` sobre el runtime.
    fn restore_boost_on_exit(&mut self) {
        let Some(state) = self.boost.take() else {
            return;
        };
        self.session.ratelimits.set_download_bps(state.saved_download);
        self.session.ratelimits.set_upload_bps(state.saved_upload);

        if state.paused.is_empty() {
            return;
        }

        let session = self.session.clone();
        let _ = self.rt.block_on(async move {
            for other in state.paused {
                let Some(handle) = session.get(TorrentIdOrHash::Id(other)) else {
                    continue;
                };
                if handle.is_paused() {
                    let _ = session.unpause(&handle).await;
                }
            }
        });
    }

    fn delete_torrent(&mut self, id: TorrentId, delete_files: bool) {
        self.sequences.remove(&id);
        if self.is_boosted(id) {
            self.deactivate_boost(true, Some("el torrent se quitó".to_owned()));
        }
        if self.selected == Some(id) {
            self.selected = None;
            self.files.clear();
            self.files_for = None;
            self.peers.clear();
            self.peers_for = None;
        }

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();

        self.spawn(async move {
            match session.delete(TorrentIdOrHash::Id(id), delete_files).await {
                Ok(()) => engine::push_toast(&sink, ToastKind::Success, "Torrent quitado."),
                Err(err) => engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo quitar: {err:#}"),
                ),
            }
            ctx.request_repaint();
        });
    }

    /// Abre el modal de confirmación. No se ofrece en `Initializing` porque el
    /// chequeo en curso puede escribir el `.bitv` después del delete.
    fn open_verify_dialog(&mut self, id: TorrentId) {
        let Some(torrent) = self.snapshot.get(id) else {
            return;
        };
        let reason = torrent.recheck_block_reason();
        let name = torrent.name.clone();
        let total_bytes = torrent.full_total_bytes;
        let is_error = torrent.is_error();
        if let Some(reason) = reason {
            self.toast(ToastKind::Info, reason);
            return;
        }
        self.verify_dialog = Some(VerifyDialog {
            id,
            name,
            total_bytes,
            is_error,
            opened: Instant::now(),
        });
    }

    fn is_rechecking(&self, id: TorrentId) -> bool {
        self.rechecking.contains_key(&id)
    }

    /// `true` si hay que mostrar “Verificando”, incluso cuando el recheck se
    /// lanzó sobre un torrent pausado (`Initializing { paused: true }`).
    fn shows_verifying(&self, torrent: &TorrentView) -> bool {
        matches!(torrent.state, UiTorrentState::Initializing { .. })
            && (torrent.is_verifying() || self.is_rechecking(torrent.id))
    }

    /// Lanza el workaround: pausar, quitar sin borrar archivos, borrar el
    /// `.bitv` y volver a agregar conservando id, carpeta, selección y trackers.
    fn start_recheck(&mut self, id: TorrentId) {
        let plan = match engine::recheck_plan(&self.session, id) {
            Ok(plan) => plan,
            Err(err) => {
                self.toast(ToastKind::Error, format!("No se pudo verificar: {err:#}"));
                return;
            }
        };

        let name = plan.name.clone();
        let was_paused = plan.was_paused;
        let session = self.session.clone();
        let session_dir = self.paths.session_dir.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();

        self.rechecking.insert(id, Instant::now());
        self.toast(
            ToastKind::Info,
            format!("Verificando contenido de «{name}»…"),
        );

        self.spawn(async move {
            match engine::recheck_torrent(&session, &session_dir, plan).await {
                Ok(engine::RecheckOutcome::Complete) => engine::push_toast(
                    &sink,
                    ToastKind::Success,
                    "Contenido verificado: todo en orden.",
                ),
                Ok(engine::RecheckOutcome::Missing { missing_bytes }) => {
                    let missing = crate::format::bytes(missing_bytes);
                    if was_paused {
                        engine::push_toast(
                            &sink,
                            ToastKind::Info,
                            format!(
                                "Verificación terminada: faltan {missing}. Quedó en pausa; \
                                 reanudá para descargar lo que falta."
                            ),
                        );
                    } else {
                        engine::push_toast(
                            &sink,
                            ToastKind::Info,
                            format!(
                                "Verificación terminada: faltan {missing}. Se van a descargar."
                            ),
                        );
                    }
                }
                Err(err) => engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo verificar: {err:#}"),
                ),
            }
            ctx.request_repaint();
        });
    }

    fn apply_file_selection(&mut self, id: TorrentId) {
        let selected: HashSet<usize> = self
            .files
            .iter()
            .filter(|file| file.selected)
            .map(|file| file.index)
            .collect();

        if selected.is_empty() {
            self.toast(
                ToastKind::Error,
                "Seleccioná al menos un archivo para descargar.",
            );
            return;
        }

        // El usuario eligió a mano: el orden planificado deja de mandar.
        self.cancel_sequence(id, "Se desactivó ‘Descargar en orden’ porque cambiaste la selección.");

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();
        self.files_dirty = false;

        self.spawn(async move {
            let Some(handle) = session.get(TorrentIdOrHash::Id(id)) else {
                engine::push_toast(&sink, ToastKind::Error, "El torrent ya no existe.");
                ctx.request_repaint();
                return;
            };
            match session.update_only_files(&handle, &selected).await {
                Ok(()) => engine::push_toast(
                    &sink,
                    ToastKind::Success,
                    "Selección de archivos aplicada.",
                ),
                Err(err) => engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo aplicar: {err:#}"),
                ),
            }
            ctx.request_repaint();
        });
    }

    // -----------------------------------------------------------------------
    // Descargar en orden
    // -----------------------------------------------------------------------

    /// Saca el modo sin restaurar nada: la selección que el usuario está
    /// armando (o el nuevo "Aplicar") es la que manda.
    fn cancel_sequence(&mut self, id: TorrentId, message: &str) -> bool {
        let removed = self.sequences.remove(&id).is_some();
        if removed {
            self.toast(ToastKind::Info, message);
        }
        removed
    }

    /// Activa el modo con la selección actual como baseline.
    fn activate_sequence(&mut self, id: TorrentId) {
        let baseline: HashSet<usize> = self
            .files
            .iter()
            .filter(|file| file.selected)
            .map(|file| file.index)
            .collect();

        if baseline.is_empty() {
            self.toast(
                ToastKind::Info,
                "Seleccioná al menos un archivo para descargar.",
            );
            return;
        }
        if !engine::media_only(&self.files) {
            self.toast(ToastKind::Info, "Sólo para torrents de audio o video.");
            return;
        }

        let groups = engine::build_sequence_groups(&self.files, &baseline);
        if groups.is_empty() {
            self.toast(
                ToastKind::Success,
                "Ya está todo descargado: no queda audio o video pendiente.",
            );
            return;
        }

        self.sequences.insert(
            id,
            SeqState {
                groups,
                cursor: 0,
                baseline,
                pending: false,
            },
        );
        self.files_dirty = false;
        self.apply_sequence_window(id);
        self.toast(
            ToastKind::Info,
            "Listo: bajamos los archivos en orden. Puede tardar un poco más en completarse el torrent.",
        );
    }

    /// Desactiva el modo y restaura la selección que había antes.
    fn deactivate_sequence(&mut self, id: TorrentId, announce: bool) {
        let Some(state) = self.sequences.remove(&id) else {
            return;
        };
        if announce {
            self.toast(ToastKind::Info, "Volvimos al orden normal.");
        }

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let ctx = self.ctx.clone();
        self.spawn(async move {
            let Some(handle) = session.get(TorrentIdOrHash::Id(id)) else {
                ctx.request_repaint();
                return;
            };
            if let Err(err) = session.update_only_files(&handle, &state.baseline).await {
                engine::push_toast(
                    &sink,
                    ToastKind::Error,
                    format!("No se pudo restaurar la selección: {err:#}"),
                );
            }
            ctx.request_repaint();
        });
    }

    /// Selecciona el prefijo de grupos hasta el cursor + uno de adelanto.
    /// La ventana de 2 evita que librqbit marque el torrent como completado
    /// entre un archivo y el siguiente (y desconecte pares).
    fn apply_sequence_window(&mut self, id: TorrentId) {
        let selection = {
            let Some(state) = self.sequences.get(&id) else {
                return;
            };
            if state.groups.is_empty() {
                return;
            }
            let last = (state.cursor + 1).min(state.groups.len().saturating_sub(1));
            state.groups[..=last]
                .iter()
                .flatten()
                .copied()
                .filter(|index| state.baseline.contains(index))
                .collect::<HashSet<usize>>()
        };
        self.update_sequence_files(id, selection);
    }

    fn update_sequence_files(&mut self, id: TorrentId, selection: HashSet<usize>) {
        if let Some(state) = self.sequences.get_mut(&id) {
            state.pending = true;
        }

        let session = self.session.clone();
        let sink = self.toast_sink.clone();
        let slot = self.seq_slot.clone();
        let ctx = self.ctx.clone();
        self.spawn(async move {
            let ok = match session.get(TorrentIdOrHash::Id(id)) {
                Some(handle) => match session.update_only_files(&handle, &selection).await {
                    Ok(()) => true,
                    Err(err) => {
                        engine::push_toast(
                            &sink,
                            ToastKind::Error,
                            format!("No se pudo actualizar el orden: {err:#}"),
                        );
                        false
                    }
                },
                None => {
                    engine::push_toast(&sink, ToastKind::Error, "El torrent ya no existe.");
                    false
                }
            };
            if let Ok(mut done) = slot.lock() {
                done.push((id, ok));
            }
            ctx.request_repaint();
        });
    }

    /// Tick del sondeo (~500 ms): avanza el cursor cuando el grupo actual
    /// terminó y restaura el baseline al final. No hace nada si hay un
    /// `update_only_files` en vuelo.
    fn poll_sequences(&mut self) {
        let done: Vec<(TorrentId, bool)> = self
            .seq_slot
            .lock()
            .map(|mut done| done.drain(..).collect())
            .unwrap_or_default();
        for (id, ok) in done {
            if ok {
                if let Some(state) = self.sequences.get_mut(&id) {
                    state.pending = false;
                }
            } else if self.sequences.remove(&id).is_some() {
                self.toast(
                    ToastKind::Error,
                    "Se desactivó ‘Descargar en orden’ porque no se pudo actualizar la selección.",
                );
            }
        }

        let ids: Vec<TorrentId> = self.sequences.keys().copied().collect();
        for id in ids {
            if self.snapshot.get(id).is_none() {
                self.sequences.remove(&id);
                continue;
            }
            let pending = self
                .sequences
                .get(&id)
                .map(|state| state.pending)
                .unwrap_or(false);
            if pending {
                continue;
            }

            let files = engine::collect_files(&self.session, id);
            let (finished, advanced) = {
                let Some(state) = self.sequences.get_mut(&id) else {
                    continue;
                };
                let previous = state.cursor;
                while state.cursor < state.groups.len()
                    && engine::group_complete(&state.groups[state.cursor], &files)
                {
                    state.cursor += 1;
                }
                (state.cursor >= state.groups.len(), state.cursor > previous)
            };

            if finished {
                self.deactivate_sequence(id, false);
                self.toast(
                    ToastKind::Success,
                    "Listo: se descargaron todos los archivos en orden.",
                );
            } else if advanced {
                self.apply_sequence_window(id);
            }
        }
    }

    fn open_path(&mut self, path: &std::path::Path) {
        if let Err(err) = open::that(path) {
            self.toast(
                ToastKind::Error,
                format!("No se pudo abrir {}: {err}", path.display()),
            );
        }
    }

    /// Abre el primer archivo de audio/video/imagen que ya tenga algo descargado.
    fn open_partial(&mut self, id: TorrentId) {
        let Some(torrent) = self.snapshot.get(id) else {
            return;
        };
        let folder = torrent.output_folder.clone();
        let files = engine::collect_files(&self.session, id);
        let Some(file) = files
            .into_iter()
            .find(|file| file.progress > 0 && is_previewable(&file.path))
        else {
            self.toast(
                ToastKind::Info,
                "Todavía no hay nada descargado de este torrent.",
            );
            return;
        };
        let path = folder.join(&file.path);
        let incomplete = file.progress < file.len;
        self.open_path(&path);
        if incomplete {
            self.toast(
                ToastKind::Info,
                "El archivo está incompleto: puede cortarse o no abrir. Se sigue descargando.",
            );
        }
    }

    fn copy_text(&mut self, text: String, what: &str) {
        self.ctx.copy_text(text);
        self.toast(ToastKind::Success, format!("{what} copiado."));
    }

    // -----------------------------------------------------------------------
    // Sondeo periódico
    // -----------------------------------------------------------------------

    /// Pedidos que llegan del socket (otra instancia) o de la línea de comandos.
    fn pump_incoming(&mut self) {
        let pending: Vec<Incoming> = self
            .incoming
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for item in pending {
            match item {
                Incoming::Url(url) => {
                    tracing::info!("agregando desde otra instancia: {url}");
                    self.show_window();
                    self.open_add(engine::AddSource::Url(url), false);
                }
                Incoming::File(path) => {
                    tracing::info!(
                        "agregando archivo desde otra instancia: {}",
                        path.display()
                    );
                    self.show_window();
                    match std::fs::read(&path) {
                        Ok(bytes) => self.open_add(engine::AddSource::Bytes(bytes), false),
                        Err(err) => self.toast(
                            ToastKind::Error,
                            format!("No se pudo leer {}: {err}", path.display()),
                        ),
                    }
                }
                Incoming::Focus => self.show_window(),
            }
        }
    }

    /// Resultado de leer los metadatos con `list_only`.
    fn pump_resolution(&mut self) {
        let resolved = self
            .resolve_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some((token, result)) = resolved {
            if token == self.resolve_token {
                self.apply_resolved(result);
            }
        }
    }

    /// Dispara la búsqueda en las fuentes configuradas.
    fn run_search(&mut self) {
        let query = self.search_query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        if let Some(magnet) = search::direct_magnet(&query) {
            self.open_add(engine::AddSource::Url(magnet), false);
            return;
        }
        if !self.settings.search_enabled {
            self.toast(
                ToastKind::Info,
                "El buscador está desactivado. Activalo en Ajustes.",
            );
            return;
        }
        let sources: Vec<SearchSource> = self
            .settings
            .search_sources
            .iter()
            .filter_map(|line| SearchSource::parse_line(line))
            .collect();
        if sources.is_empty() {
            self.toast(
                ToastKind::Info,
                "No hay fuentes configuradas. Agregá una en Ajustes.",
            );
            return;
        }

        self.search_token += 1;
        let token = self.search_token;
        self.searching = true;
        self.search_error = None;
        self.search_source_errors.clear();
        self.search_results.clear();

        let slot = self.search_slot.clone();
        let ctx = self.ctx.clone();
        let limit = self.settings.search_limit.clamp(10, 300);
        let timeout = Duration::from_secs(self.settings.search_timeout_secs.clamp(3, 60));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent(concat!("tiny-torrent/", env!("CARGO_PKG_VERSION")))
            .build();

        self.spawn(async move {
            let outcome = match client {
                Ok(client) => search::search_all(&client, &sources, &query, limit, None).await,
                Err(err) => search::SearchOutcome {
                    results: Vec::new(),
                    errors: vec![format!("No se pudo crear el cliente HTTP: {err}")],
                },
            };
            if let Ok(mut slot) = slot.lock() {
                *slot = Some((token, outcome));
            }
            ctx.request_repaint();
        });
    }

    fn poll_search(&mut self) {
        let outcome = self
            .search_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some((token, outcome)) = outcome else {
            return;
        };
        if token != self.search_token {
            return;
        }
        self.searching = false;
        self.search_results = outcome.results;
        self.search_source_errors = outcome.errors;
        self.search_error = if self.search_results.is_empty()
            && !self.search_source_errors.is_empty()
        {
            Some("No se pudo consultar ninguna fuente. Revisá las URLs y que estén corriendo.".to_owned())
        } else {
            None
        };
    }

    fn poll(&mut self) {
        self.poll_search();
        if self.last_poll.elapsed() >= Duration::from_millis(500) {
            self.snapshot = engine::collect_snapshot(&self.session);
            self.last_poll = Instant::now();

            if let Some(id) = self.selected {
                if self.snapshot.get(id).is_none() && !self.is_rechecking(id) {
                    self.selected = None;
                    self.files.clear();
                    self.files_for = None;
                    self.peers.clear();
                    self.peers_for = None;
                }
            }

            // Una verificación lanzada desde la app termina cuando el torrent
            // deja de estar en `Initializing`. Damos unos segundos de gracia
            // porque entre el delete y el re-add no aparece en el snapshot.
            let now = Instant::now();
            let snapshot = &self.snapshot;
            self.rechecking.retain(|id, started| {
                match snapshot.get(*id) {
                    Some(torrent) => {
                        matches!(torrent.state, UiTorrentState::Initializing { .. })
                            || now.saturating_duration_since(*started) < Duration::from_secs(2)
                    }
                    None => now.saturating_duration_since(*started) < Duration::from_secs(120),
                }
            });

            // Al abrir con torrents guardados mostramos los detalles del primero.
            if self.selected.is_none() {
                if let Some(first) = self.snapshot.torrents.first() {
                    self.select(first.id);
                }
            }

            self.poll_sequences();
            self.check_boost_state();
        }

        if self.details_visible && self.details_tab == DetailsTab::Files && !self.files_dirty {
            if let Some(id) = self.selected {
                if self.files_for != Some(id)
                    || self.last_files_poll.elapsed() >= Duration::from_millis(1500)
                {
                    self.files = engine::collect_files(&self.session, id);
                    self.files_for = Some(id);
                    self.last_files_poll = Instant::now();
                }
            }
        }

        if self.details_visible && self.details_tab == DetailsTab::Peers {
            if let Some(id) = self.selected {
                if self.peers_for != Some(id)
                    || self.last_peers_poll.elapsed() >= Duration::from_millis(1000)
                {
                    self.peers = engine::collect_peers(&self.session, id);
                    self.peers_for = Some(id);
                    self.last_peers_poll = Instant::now();
                }
            }
        }

        if let Ok(mut incoming) = self.toast_sink.lock() {
            if !incoming.is_empty() {
                self.toasts.append(&mut incoming);
            }
        }
        let now = Instant::now();
        self.toasts
            .retain(|toast| now.duration_since(toast.at) < Duration::from_secs(4));

        let interval = if self.toasts.is_empty() {
            Duration::from_millis(500)
        } else {
            Duration::from_millis(200)
        };
        self.ctx.request_repaint_after(interval);
    }

    /// Auto-apagado: el boost no tiene sentido si el torrent elegido se pausó,
    /// se completó, dio error o desapareció. En esos casos se libera a los demás.
    fn check_boost_state(&mut self) {
        let Some(id) = self.boost.as_ref().map(|state| state.id) else {
            return;
        };
        let status = self
            .snapshot
            .get(id)
            .map(|torrent| (torrent.is_paused(), torrent.is_complete(), torrent.is_error()));
        match status {
            None => self.deactivate_boost(true, Some("el torrent ya no está".to_owned())),
            Some((true, _, _)) => {
                self.deactivate_boost(true, Some("el torrent se pausó".to_owned()))
            }
            Some((_, true, _)) => {
                self.deactivate_boost(true, Some("el torrent se completó".to_owned()))
            }
            Some((_, _, true)) => {
                self.deactivate_boost(true, Some("el torrent dio error".to_owned()))
            }
            Some((false, false, false)) => {}
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });

        for path in paths {
            let is_torrent = path
                .extension()
                .map(|ext| ext.eq_ignore_ascii_case("torrent"))
                .unwrap_or(false);
            if is_torrent {
                match std::fs::read(&path) {
                    Ok(bytes) => self.open_add(engine::AddSource::Bytes(bytes), false),
                    Err(err) => self.toast(
                        ToastKind::Error,
                        format!("No se pudo leer {}: {err}", path.display()),
                    ),
                }
            } else {
                self.toast(ToastKind::Info, "Solo se aceptan archivos .torrent.");
            }
        }
    }

    // -----------------------------------------------------------------------
    // Layout principal
    // -----------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui) {
        let frame = Frame::NONE
            .fill(theme::surface())
            .inner_margin(Margin {
                left: 16,
                right: 16,
                top: 10,
                bottom: 10,
            });

        egui::Panel::top("top_bar")
            .frame(frame)
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    self.brand(ui);

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button(ui, ph::GEAR, "Ajustes").clicked() {
                            self.open_settings();
                        }

                        if widgets::icon_button(ui, ph::SIDEBAR_SIMPLE, "Mostrar/ocultar detalles")
                            .clicked()
                        {
                            self.details_visible = !self.details_visible;
                            self.details_fade_at = Instant::now();
                        }

                        ui.add_space(2.0);

                        if widgets::primary_button(ui, &format!("{}  Agregar", ph::PLUS)).clicked() {
                            self.add_dialog = Some(self.new_add_dialog());
                        }

                        ui.add_space(8.0);

                        if widgets::icon_button(ui, ph::PAUSE, "Pausar todos").clicked() {
                            self.set_all_paused(true);
                        }
                        if widgets::icon_button(ui, ph::PLAY, "Reanudar todos").clicked() {
                            self.set_all_paused(false);
                        }

                        ui.add_space(8.0);

                        speed_chip(
                            ui,
                            &format!("↑ {}", format::speed(self.snapshot.up_speed)),
                            theme::text_dim(),
                        );
                        speed_chip(
                            ui,
                            &format!("↓ {}", format::speed(self.snapshot.down_speed)),
                            theme::secondary(),
                        );
                    });
                });
            });
    }

    fn brand(&self, ui: &mut Ui) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(9), theme::primary());
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            ph::DOWNLOAD_SIMPLE,
            theme::body(17.0),
            theme::on_primary(),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new("tiny")
                .font(theme::semibold(17.0))
                .color(theme::text()),
        );
        ui.label(
            RichText::new("torrent")
                .font(theme::semibold(17.0))
                .color(theme::primary()),
        );
        ui.add_space(4.0);
        widgets::pill(
            ui,
            concat!(
                "v",
                env!("CARGO_PKG_VERSION_MAJOR"),
                ".",
                env!("CARGO_PKG_VERSION_MINOR")
            ),
            theme::text_faint(),
        );
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let frame = Frame::NONE
            .fill(theme::surface())
            .inner_margin(Margin {
                left: 16,
                right: 16,
                top: 6,
                bottom: 6,
            });

        egui::Panel::bottom("status_bar")
            .frame(frame)
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let active = self.snapshot.torrents.iter().any(|t| t.is_active());
                    let (dot, label) = if active {
                        (theme::success(), "Activo")
                    } else {
                        (theme::text_faint(), "Inactivo")
                    };
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.0, dot);
                    ui.label(
                        RichText::new(label)
                            .font(theme::body(10.5))
                            .color(theme::text_dim()),
                    );

                    dot_separator(ui);

                    let port = self
                        .snapshot
                        .listen_port
                        .map(|port| format!(":{port}"))
                        .unwrap_or_else(|| "aleatorio".to_owned());
                    ui.label(
                        RichText::new(format!("Escuchando en {port}"))
                            .font(theme::body(10.5))
                            .color(theme::text_faint()),
                    );

                    dot_separator(ui);

                    let dht = if self.settings.dht_enabled {
                        "DHT activo"
                    } else {
                        "DHT inactivo"
                    };
                    ui.label(
                        RichText::new(dht)
                            .font(theme::body(10.5))
                            .color(theme::text_faint()),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} torrents · {}",
                                self.snapshot.torrents.len(),
                                format::uptime(self.started.elapsed().as_secs())
                            ))
                            .font(theme::body(10.5))
                            .color(theme::text_faint()),
                        );
                    });
                });
            });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let frame = Frame::NONE
            .fill(theme::surface())
            .inner_margin(Margin {
                left: 12,
                right: 12,
                top: 14,
                bottom: 12,
            });

        egui::Panel::left("sidebar")
            .frame(frame)
            .exact_size(224.0)
            .show_separator_line(false)
            .show(ui, |ui| {
                widgets::section_label(ui, "Navegación");
                ui.add_space(6.0);
                if widgets::filter_row(
                    ui,
                    ph::LIST,
                    "Biblioteca",
                    self.snapshot.torrents.len(),
                    self.view == MainView::Library,
                )
                .clicked()
                {
                    self.view = MainView::Library;
                }
                ui.add_space(2.0);
                if widgets::filter_row(
                    ui,
                    ph::MAGNIFYING_GLASS,
                    "Buscar torrents",
                    self.search_results.len(),
                    self.view == MainView::Search,
                )
                .clicked()
                {
                    self.view = MainView::Search;
                    self.details_visible = false;
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(10.0);

                if self.view == MainView::Library {
                    widgets::section_label(ui, "Filtros");
                    ui.add_space(6.0);

                    for filter in Filter::ALL {
                        let count = self
                            .snapshot
                            .torrents
                            .iter()
                            .filter(|torrent| filter.matches(torrent))
                            .count();
                        if filter == Filter::Error && count == 0 {
                            continue;
                        }
                        if widgets::filter_row(
                            ui,
                            filter.icon(),
                            filter.label(),
                            count,
                            self.filter == filter,
                        )
                        .clicked()
                        {
                            self.filter = filter;
                        }
                        ui.add_space(2.0);
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(10.0);
                }
                widgets::section_label(ui, "Sesión");
                ui.add_space(6.0);

                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(theme::ROUND_LG))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            widgets::icon_badge(
                                ui,
                                ph::DOWNLOAD_SIMPLE,
                                theme::secondary(),
                                28.0,
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(
                                    RichText::new("Descarga")
                                        .font(theme::body(10.0))
                                        .color(theme::text_faint()),
                                );
                                ui.label(
                                    RichText::new(format::speed(self.snapshot.down_speed))
                                        .font(theme::medium(12.0))
                                        .color(theme::secondary()),
                                );
                            });
                        });
                        ui.horizontal(|ui| {
                            widgets::icon_badge(ui, ph::UPLOAD_SIMPLE, theme::primary(), 28.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(
                                    RichText::new("Subida")
                                        .font(theme::body(10.0))
                                        .color(theme::text_faint()),
                                );
                                ui.label(
                                    RichText::new(format::speed(self.snapshot.up_speed))
                                        .font(theme::medium(12.0))
                                        .color(theme::text()),
                                );
                            });
                        });

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);
                        widgets::kv_row(
                            ui,
                            "Puerto",
                            &self
                                .snapshot
                                .listen_port
                                .map(|p| p.to_string())
                                .unwrap_or_else(|| "aleatorio".into()),
                        );
                        widgets::kv_row(
                            ui,
                            "DHT",
                            if self.settings.dht_enabled {
                                "Activo"
                            } else {
                                "Inactivo"
                            },
                        );
                        widgets::kv_row(
                            ui,
                            "Uptime",
                            &format::uptime(self.started.elapsed().as_secs()),
                        );
                    });

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.label(
                        RichText::new("librqbit 9.1 · egui 0.38")
                            .font(theme::body(9.5))
                            .color(theme::text_faint()),
                    );
                    ui.label(
                        RichText::new(format!("Tiny Torrent {}", env!("CARGO_PKG_VERSION")))
                            .font(theme::body(9.5))
                            .color(theme::text_faint()),
                    );
                });
            });
    }

    fn central(&mut self, ui: &mut Ui) {
        let frame = Frame::NONE.fill(theme::bg()).inner_margin(Margin {
            left: 18,
            right: 18,
            top: 14,
            bottom: 10,
        });

        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if self.view == MainView::Search {
                self.search_view(ui);
                return;
            }
            self.central_header(ui);
            ui.add_space(10.0);

            if self.snapshot.torrents.is_empty() {
                self.empty_state(ui);
            } else {
                let ids = self.filtered_ids();
                if ids.is_empty() {
                    self.no_results(ui);
                } else {
                    self.torrent_table(ui, ids);
                }
            }
        });
    }

    fn search_view(&mut self, ui: &mut Ui) {
        ui.set_max_width((ui.available_width() - 24.0).max(200.0));
        let visible_count = self
            .search_results
            .iter()
            .filter(|result| {
                self.search_category
                    .map_or(true, |category| result.category == category)
            })
            .count();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Buscar torrents")
                    .font(theme::semibold(17.0))
                    .color(theme::text()),
            );
            if visible_count > 0 {
                ui.label(
                    RichText::new(visible_count.to_string())
                        .font(theme::body(11.0))
                        .color(theme::text_faint()),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::outline_button(ui, &format!("{}  Fuentes", ph::GEAR)).clicked() {
                    self.open_search_settings();
                }
            });
        });
        ui.add_space(3.0);
        ui.label(
            RichText::new(
                "Consulta solo las fuentes Torznab que configures. Tiny Torrent no incluye un índice.",
            )
            .font(theme::body(10.5))
            .color(theme::text_faint()),
        );
        ui.add_space(10.0);

        let mut run = false;
        Frame::NONE
            .fill(theme::surface_2())
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(ph::MAGNIFYING_GLASS)
                            .font(theme::body(14.0))
                            .color(theme::text_faint()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::primary_button(
                            ui,
                            &format!("{}  Buscar", ph::MAGNIFYING_GLASS),
                        )
                        .clicked()
                        {
                            run = true;
                        }
                        let response = ui.add(
                            TextEdit::singleline(&mut self.search_query)
                                .hint_text("Buscar en tus fuentes…")
                                .frame(Frame::NONE)
                                .desired_width(ui.available_width())
                                .text_color(theme::text())
                                .font(theme::body(13.0)),
                        );
                        if response.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter))
                        {
                            run = true;
                        }
                    });
                });
            });
        if run {
            self.run_search();
        }
        ui.add_space(8.0);

        if let Some(magnet) = search::direct_magnet(&self.search_query) {
            let mut add = false;
            Frame::NONE
                .fill(theme::surface_2())
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new("Enlace directo")
                            .font(theme::medium(12.5))
                            .color(theme::text()),
                    );
                    ui.label(
                        RichText::new(&magnet)
                            .font(theme::mono(9.5))
                            .color(theme::text_faint()),
                    );
                    if widgets::primary_button(
                        ui,
                        &format!("{}  Agregar este torrent", ph::PLUS),
                    )
                    .clicked()
                    {
                        add = true;
                    }
                });
            if add {
                self.open_add(engine::AddSource::Url(magnet), false);
            }
            ui.add_space(8.0);
        }

        ui.horizontal_wrapped(|ui| {
            if widgets::chip(ui, "Todos", self.search_category.is_none()).clicked() {
                self.search_category = None;
            }
            for category in Category::ALL {
                if widgets::chip(
                    ui,
                    category.label(),
                    self.search_category == Some(category),
                )
                .clicked()
                {
                    self.search_category = Some(category);
                }
            }
        });
        ui.add_space(6.0);

        let sources: Vec<SearchSource> = self
            .settings
            .search_sources
            .iter()
            .filter_map(|line| SearchSource::parse_line(line))
            .collect();
        if !sources.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Fuentes:")
                        .font(theme::body(10.5))
                        .color(theme::text_faint()),
                );
                for source in &sources {
                    widgets::pill(ui, &source.name, theme::primary());
                }
            });
            ui.add_space(4.0);
        }

        if !self.settings.search_enabled {
            self.search_disabled(ui);
            return;
        }
        if sources.is_empty() {
            self.search_no_sources(ui);
            return;
        }

        if self.searching {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new("Buscando…")
                        .font(theme::body(11.0))
                        .color(theme::text_dim()),
                );
            });
        }
        if let Some(error) = &self.search_error {
            ui.label(
                RichText::new(error)
                    .font(theme::body(10.5))
                    .color(theme::error()),
            );
        }
        if !self.search_source_errors.is_empty() {
            ui.label(
                RichText::new(format!(
                    "{} fuente(s) con error: {}",
                    self.search_source_errors.len(),
                    self.search_source_errors.join(" · ")
                ))
                .font(theme::body(9.5))
                .color(theme::warning()),
            );
        }
        ui.add_space(4.0);

        if visible_count == 0 {
            if !self.searching {
                ui.vertical_centered(|ui| {
                    ui.add_space(30.0);
                    ui.label(
                        RichText::new(ph::MAGNIFYING_GLASS)
                            .font(theme::body(28.0))
                            .color(theme::text_faint()),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Sin resultados")
                            .font(theme::semibold(14.0))
                            .color(theme::text_dim()),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Probá con otras palabras o revisá las fuentes.")
                            .font(theme::body(10.5))
                            .color(theme::text_faint()),
                    );
                });
            }
        } else {
            let mut add_url: Option<String> = None;
            let mut details_url: Option<String> = None;
            egui::ScrollArea::vertical()
                .id_salt("search_results")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for result in self.search_results.iter().filter(|result| {
                        self.search_category
                            .map_or(true, |category| result.category == category)
                    }) {
                        Frame::NONE
                            .fill(theme::surface_2())
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.set_max_width((ui.available_width() - 24.0).max(120.0));
                                ui.set_min_width((ui.available_width() - 24.0).max(200.0));
                                ui.add(
                                    Label::new(
                                        RichText::new(&result.title)
                                            .font(theme::medium(12.5))
                                            .color(theme::text()),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&result.title);
                                ui.add_space(2.0);
                                let mut meta = vec![result.source.clone()];
                                if let Some(size) = result.size_bytes {
                                    meta.push(format::bytes(size));
                                }
                                if let Some(seeders) = result.seeders {
                                    meta.push(format!("{seeders} seeders"));
                                }
                                if let Some(leechers) = result.leechers {
                                    meta.push(format!("{leechers} leechers"));
                                }
                                if let Some(date) = &result.published {
                                    meta.push(relative_date(date));
                                }
                                if result.password == Some(true) {
                                    meta.push("con contraseña".to_owned());
                                }
                                ui.add(
                                    Label::new(
                                        RichText::new(meta.join(" · "))
                                            .font(theme::body(10.0))
                                            .color(theme::text_faint()),
                                    )
                                    .truncate(),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    let category_pill = widgets::pill(
                                        ui,
                                        result.category.label(),
                                        theme::primary(),
                                    );
                                    if let Some(hint) = &result.category_hint {
                                        category_pill.on_hover_text(format!(
                                            "Categoría de la fuente: {hint}"
                                        ));
                                    }
                                    widgets::pill(ui, "Sin analizar", theme::text_faint());
                                    ui.add_space(8.0);
                                    if let Some(url) = result.add_url() {
                                        if widgets::primary_button(
                                            ui,
                                            &format!("{}  Agregar", ph::PLUS),
                                        )
                                        .clicked()
                                        {
                                            add_url = Some(url.to_owned());
                                        }
                                        if widgets::outline_button(ui, "Ver archivos").clicked() {
                                            add_url = Some(url.to_owned());
                                        }
                                    } else if let Some(url) = &result.details_url {
                                        if widgets::outline_button(
                                            ui,
                                            &format!(
                                                "{}  Abrir página",
                                                ph::ARROW_SQUARE_OUT
                                            ),
                                        )
                                        .clicked()
                                        {
                                            details_url = Some(url.clone());
                                        }
                                    }
                                });
                            });
                        ui.add_space(4.0);
                    }
                });
            if let Some(url) = add_url {
                self.open_add(engine::AddSource::Url(url), false);
            }
            if let Some(url) = details_url {
                self.open_url(&url);
            }
        }

        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "Tiny Torrent no aloja ni indexa contenido. Verificá la licencia y la legalidad de lo que descargues; los resultados no están analizados.",
            )
            .font(theme::body(9.0))
            .color(theme::text_faint()),
        );
    }

    fn search_disabled(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(30.0);
            ui.label(
                RichText::new(ph::MAGNIFYING_GLASS)
                    .font(theme::body(30.0))
                    .color(theme::text_faint()),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new("El buscador está desactivado")
                    .font(theme::semibold(15.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new(
                    "Activalo en Ajustes y agregá una fuente Torznab (Jackett, Prowlarr o Bitmagnet local).",
                )
                .font(theme::body(11.0))
                .color(theme::text_faint()),
            );
            ui.add_space(10.0);
            if widgets::primary_button(ui, &format!("{}  Abrir Ajustes", ph::GEAR)).clicked() {
                self.open_search_settings();
            }
        });
    }

    fn search_no_sources(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(30.0);
            ui.label(
                RichText::new(ph::PLUG)
                    .font(theme::body(30.0))
                    .color(theme::text_faint()),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new("No hay fuentes configuradas")
                    .font(theme::semibold(15.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new(
                    "Agregá el endpoint Torznab de tu Jackett, Prowlarr o Bitmagnet local en Ajustes.",
                )
                .font(theme::body(11.0))
                .color(theme::text_faint()),
            );
            ui.add_space(10.0);
            if widgets::primary_button(ui, &format!("{}  Abrir Ajustes", ph::GEAR)).clicked() {
                self.open_search_settings();
            }
        });
    }

    fn open_url(&mut self, url: &str) {
        if let Err(err) = open::that(url) {
            self.toast(
                ToastKind::Error,
                format!("No se pudo abrir {url}: {err}"),
            );
        }
    }

    fn central_header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(self.filter.title())
                    .font(theme::semibold(17.0))
                    .color(theme::text()),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(self.snapshot.torrents.len().to_string())
                    .font(theme::body(11.0))
                    .color(theme::text_faint()),
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(9))
                    .inner_margin(Margin::symmetric(9, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(ph::MAGNIFYING_GLASS)
                                    .font(theme::body(12.0))
                                    .color(theme::text_faint()),
                            );
                            ui.add(
                                TextEdit::singleline(&mut self.search)
                                    .hint_text("Buscar…")
                                    .frame(Frame::NONE)
                                    .desired_width(170.0)
                                    .text_color(theme::text())
                                    .font(theme::body(12.5)),
                            );
                            if !self.search.is_empty()
                                && widgets::icon_button_sized(
                                    ui,
                                    ph::X,
                                    "Limpiar búsqueda",
                                    22.0,
                                    10.0,
                                )
                                .clicked()
                            {
                                self.search.clear();
                            }
                        });
                    });
            });
        });
    }

    fn filtered_ids(&self) -> Vec<TorrentId> {
        let query = self.search.trim().to_lowercase();
        self.snapshot
            .torrents
            .iter()
            .filter(|torrent| self.filter.matches(torrent))
            .filter(|torrent| {
                query.is_empty()
                    || torrent.name.to_lowercase().contains(&query)
                    || torrent.info_hash.contains(&query)
            })
            .map(|torrent| torrent.id)
            .collect()
    }

    fn torrent_table(&mut self, ui: &mut Ui, ids: Vec<TorrentId>) {
        use egui_extras::{Column, TableBuilder};

        let mut actions: Vec<RowAction> = Vec::new();
        // Datos del boost que el menú contextual necesita mientras `snapshot`
        // está prestado inmutablemente por la tabla.
        let boost_enabled = self.settings.experimental_boost;
        let boost_active_id = self.boost.as_ref().map(|state| state.id);
        let boost_active_name = boost_active_id
            .and_then(|id| self.snapshot.get(id))
            .map(|torrent| torrent.name.clone());
        let limits_configured = {
            let limits = self.session.ratelimits.get_config();
            limits.upload_bps.is_some() || limits.download_bps.is_some()
        };
        let active_count = self
            .snapshot
            .torrents
            .iter()
            .filter(|torrent| torrent.is_active())
            .count();
        let snapshot = &self.snapshot;
        let selected = self.selected;
        let recheck_enabled = self.settings.experimental_recheck;
        let rechecking_ids: HashSet<TorrentId> = self.rechecking.keys().copied().collect();

        TableBuilder::new(ui)
            .id_salt("torrent_table")
            .striped(false)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::remainder().at_least(250.0).resizable(true))
            .column(Column::initial(148.0).at_least(118.0).resizable(true))
            .column(Column::initial(86.0).at_least(62.0))
            .column(Column::initial(116.0).at_least(96.0))
            .header(32.0, |mut header| {
                header.col(|ui| {
                    header_label(ui, "Nombre");
                });
                header.col(|ui| {
                    header_label(ui, "Transferencia");
                });
                header.col(|ui| {
                    header_label(ui, "Restante");
                });
                header.col(|ui| {
                    header_label(ui, "Estado");
                });
            })
            .body(|body| {
                body.rows(60.0, ids.len(), |mut row| {
                    let index = row.index();
                    let id = ids[index];
                    let Some(torrent) = snapshot.get(id) else {
                        return;
                    };

                    row.set_selected(selected == Some(id));
                    let boosted = boost_active_id == Some(id);

                    row.col(|ui| {
                        torrent_name_cell(ui, torrent, boosted, rechecking_ids.contains(&id));
                    });
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                RichText::new(format!("↓ {}", format::speed(torrent.down_speed)))
                                    .font(theme::body(11.0))
                                    .color(if torrent.down_speed > 0 {
                                        theme::secondary()
                                    } else {
                                        theme::text_faint()
                                    }),
                            );
                            ui.label(
                                RichText::new(format!("↑ {}", format::speed(torrent.up_speed)))
                                    .font(theme::body(10.5))
                                    .color(theme::text_faint()),
                            );
                        });
                    });
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                RichText::new(torrent.eta.clone().unwrap_or_else(|| "—".into()))
                                    .font(theme::body(11.5))
                                    .color(if torrent.eta.is_some() {
                                        theme::text_dim()
                                    } else {
                                        theme::text_faint()
                                    }),
                            );
                            if torrent.eta.is_some() {
                                ui.label(
                                    RichText::new("restante")
                                        .font(theme::body(9.5))
                                        .color(theme::text_faint()),
                                );
                            }
                        });
                    });
                    row.col(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let (label, color, _) = state_style(torrent, rechecking_ids.contains(&id));
                            widgets::status_pill(ui, label, color);
                            let peers = if torrent.peers_live > 0 {
                                format!("{} pares", torrent.peers_live)
                            } else {
                                "sin pares".to_owned()
                            };
                            ui.label(
                                RichText::new(peers)
                                    .font(theme::body(9.5))
                                    .color(theme::text_faint()),
                            );
                        });
                    });

                    let response = row.response();
                    if response.clicked() {
                        actions.push(RowAction::Select(id));
                    }
                    if response.double_clicked() {
                        actions.push(RowAction::ShowDetails(id));
                    }
                    if response.secondary_clicked() {
                        actions.push(RowAction::Select(id));
                    }

                    let name = torrent.name.clone();
                    let magnet = torrent.magnet();
                    let hash = torrent.info_hash.clone();
                    let folder = torrent.output_folder.clone();
                    let single_file = torrent.single_file.clone();
                    let paused = torrent.is_paused();
                    let has_progress = torrent.progress_bytes > 0
                        && !matches!(torrent.state, UiTorrentState::Initializing { .. });
                    let initializing =
                        matches!(torrent.state, UiTorrentState::Initializing { .. });
                    let can_recheck =
                        recheck_enabled && torrent.can_recheck() && !rechecking_ids.contains(&id);

                    response.context_menu(|ui| {
                        let pause_label = if paused {
                            format!("{}   Reanudar", ph::PLAY)
                        } else {
                            format!("{}   Pausar", ph::PAUSE)
                        };
                        // Pausar durante `Initializing` aborta el chequeo y al
                        // reanudar puede reiniciarlo desde cero (issue #715).
                        let pause_button = ui.add_enabled(!initializing, egui::Button::new(pause_label));
                        let pause_button = if initializing {
                            pause_button.on_disabled_hover_text(
                                "Esperá a que termine la verificación: pausar puede reiniciarla.",
                            )
                        } else {
                            pause_button
                        };
                        if pause_button.clicked() {
                            actions.push(RowAction::TogglePause(id));
                            ui.close();
                        }
                        if can_recheck
                            && ui
                                .button(format!(
                                    "{}   Verificar contenido…",
                                    ph::ARROW_CLOCKWISE
                                ))
                                .on_hover_text(
                                    "Vuelve a leer los archivos y comprueba que coincidan con el \
                                     torrent. Quita y vuelve a agregar el torrent sin borrar los \
                                     archivos.",
                                )
                                .clicked()
                        {
                            actions.push(RowAction::Verify(id));
                            ui.close();
                        }
                        ui.separator();
                        if boost_enabled {
                            if boosted {
                                if ui
                                    .button(format!("{}   Apagar boost", ph::LIGHTNING_SLASH))
                                    .on_hover_text(boost::TOOLTIP)
                                    .clicked()
                                {
                                    actions.push(RowAction::Boost(id));
                                    ui.close();
                                }
                            } else {
                                let active_others = active_count
                                    .saturating_sub(if torrent.is_active() { 1 } else { 0 });
                                let available = boost::can_activate(
                                    torrent,
                                    active_others,
                                    limits_configured,
                                );
                                let enabled = boost_active_id.is_none() && available;
                                let hint = if boost_active_id.is_some() {
                                    format!(
                                        "Ya hay un boost activo en «{}». Apagalo primero.",
                                        boost_active_name.as_deref().unwrap_or("otro torrent")
                                    )
                                } else if !torrent.is_active() {
                                    if torrent.is_complete() {
                                        "Este torrent ya está completo.".to_owned()
                                    } else if torrent.is_paused() {
                                        "Reanudá el torrent para activar Boost.".to_owned()
                                    } else {
                                        "Esperá a que el torrent esté descargando.".to_owned()
                                    }
                                } else {
                                    "No hay nada que liberar: no hay otras descargas ni \
                                     límites configurados."
                                        .to_owned()
                                };
                                let response = ui.add_enabled(
                                    enabled,
                                    egui::Button::new(format!("{}   Boost…", ph::LIGHTNING)),
                                );
                                if enabled {
                                    if response.on_hover_text(boost::TOOLTIP).clicked() {
                                        actions.push(RowAction::Boost(id));
                                        ui.close();
                                    }
                                } else {
                                    response.on_disabled_hover_text(hint);
                                }
                            }
                        }
                        ui.separator();
                        if ui
                            .button(format!("{}   Abrir carpeta", ph::FOLDER_OPEN))
                            .clicked()
                        {
                            actions.push(RowAction::OpenFolder(folder.clone()));
                            ui.close();
                        }
                        if let Some(path) = single_file {
                            if ui
                                .button(format!("{}   Abrir archivo", ph::FILE))
                                .clicked()
                            {
                                actions.push(RowAction::OpenFile(path));
                                ui.close();
                            }
                        }
                        if has_progress
                            && ui
                                .button(format!("{}   Abrir lo descargado", ph::PLAY))
                                .clicked()
                        {
                            actions.push(RowAction::OpenPartial(id));
                            ui.close();
                        }
                        ui.separator();
                        let mut copied = false;
                        ui.menu_button(format!("{}   Copiar", ph::COPY), |ui| {
                            if ui
                                .button(format!("{}   Enlace magnet", ph::MAGNET))
                                .clicked()
                            {
                                actions.push(RowAction::CopyMagnet(magnet.clone()));
                                copied = true;
                                ui.close();
                            }
                            if ui
                                .button(format!("{}   Info hash", ph::COPY))
                                .clicked()
                            {
                                actions.push(RowAction::CopyHash(hash.clone()));
                                copied = true;
                                ui.close();
                            }
                            if ui
                                .button(format!("{}   Nombre", ph::TEXT_T))
                                .clicked()
                            {
                                actions.push(RowAction::CopyName(name.clone()));
                                copied = true;
                                ui.close();
                            }
                        });
                        if copied {
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(format!("{}   Detalles", ph::INFO)).clicked() {
                            actions.push(RowAction::ShowDetails(id));
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .button(
                                RichText::new(format!("{}   Quitar…", ph::TRASH))
                                    .color(theme::error()),
                            )
                            .clicked()
                        {
                            actions.push(RowAction::AskDelete(id, name.clone()));
                            ui.close();
                        }
                    });
                });
            });

        for action in actions {
            self.handle_row_action(action);
        }
    }

    fn handle_row_action(&mut self, action: RowAction) {
        match action {
            RowAction::Select(id) => self.select(id),
            RowAction::ShowDetails(id) => {
                self.select(id);
                self.details_visible = true;
                self.details_fade_at = Instant::now();
            }
            RowAction::TogglePause(id) => {
                let pause = self
                    .snapshot
                    .get(id)
                    .map(|torrent| !torrent.is_paused())
                    .unwrap_or(true);
                self.toggle_pause(id, pause);
            }
            RowAction::Boost(id) => self.handle_boost(id),
            RowAction::OpenFolder(path) => self.open_path(&path),
            RowAction::OpenFile(path) => self.open_path(&path),
            RowAction::OpenPartial(id) => self.open_partial(id),
            RowAction::CopyMagnet(magnet) => self.copy_text(magnet, "Enlace magnet"),
            RowAction::CopyHash(hash) => self.copy_text(hash, "Info hash"),
            RowAction::CopyName(name) => self.copy_text(name, "Nombre"),
            RowAction::Verify(id) => self.open_verify_dialog(id),
            RowAction::AskDelete(id, name) => {
                self.delete_dialog = Some(DeleteDialog {
                    id,
                    name,
                    delete_files: false,
                    opened: Instant::now(),
                });
            }
        }
    }

    fn empty_state(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.16).max(12.0));

            let (rect, _) = ui.allocate_exact_size(Vec2::splat(88.0), Sense::hover());
            ui.painter().circle_filled(
                rect.center(),
                44.0,
                theme::alpha(theme::primary(), 24),
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                ph::DOWNLOAD_SIMPLE,
                theme::body(40.0),
                theme::primary(),
            );

            ui.add_space(16.0);
            ui.label(
                RichText::new("Tu lista está vacía")
                    .font(theme::semibold(21.0))
                    .color(theme::text()),
            );
            ui.add_space(4.0);
            ui.add(
                Label::new(
                    RichText::new(
                        "Agregá un archivo .torrent o pegá un enlace magnet para empezar a descargar.",
                    )
                    .font(theme::body(13.0))
                    .color(theme::text_dim()),
                )
                .wrap(),
            );
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if widgets::primary_button(ui, &format!("{}  Agregar torrent", ph::PLUS)).clicked()
                {
                    self.add_dialog = Some(self.new_add_dialog());
                }
                ui.add_space(4.0);
                if widgets::outline_button(ui, &format!("{}  Abrir .torrent…", ph::FOLDER_OPEN))
                    .clicked()
                {
                    let file = rfd::FileDialog::new()
                        .add_filter("Torrent", &["torrent"])
                        .set_title("Elegir archivo .torrent")
                        .pick_file();
                    if let Some(file) = file {
                        match std::fs::read(&file) {
                            Ok(bytes) => self.open_add(engine::AddSource::Bytes(bytes), false),
                            Err(err) => self.toast(
                                ToastKind::Error,
                                format!("No se pudo leer {}: {err}", file.display()),
                            ),
                        }
                    }
                }
            });
            ui.add_space(10.0);
            ui.label(
                RichText::new("También podés arrastrar archivos .torrent a esta ventana.")
                    .font(theme::body(11.0))
                    .color(theme::text_faint()),
            );
        });
    }

    fn no_results(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.25).max(12.0));
            ui.label(
                RichText::new(ph::MAGNIFYING_GLASS)
                    .font(theme::body(30.0))
                    .color(theme::text_faint()),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new("No hay torrents en este filtro")
                    .font(theme::semibold(15.0))
                    .color(theme::text_dim()),
            );
            if !self.search.is_empty() {
                ui.add_space(6.0);
                if widgets::outline_button(ui, "Limpiar búsqueda").clicked() {
                    self.search.clear();
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // Panel de detalles
    // -----------------------------------------------------------------------

    fn details_panel(&mut self, ui: &mut Ui) {
        if !self.details_visible || self.view == MainView::Search {
            return;
        }

        let frame = Frame::NONE
            .fill(theme::surface())
            .inner_margin(Margin {
                left: 16,
                right: 16,
                top: 14,
                bottom: 12,
            });

        let mut close = false;

        egui::Panel::right("details_panel")
            .frame(frame)
            .default_size(392.0)
            .size_range(egui::Rangef::new(336.0, 560.0))
            .resizable(true)
            .show_separator_line(false)
            .show(ui, |ui| {
                let Some(id) = self.selected else {
                    self.details_placeholder(ui);
                    return;
                };
                let Some(torrent) = self.snapshot.get(id).cloned() else {
                    self.details_placeholder(ui);
                    return;
                };

                ui.horizontal(|ui| {
                    ui.add(
                        Label::new(
                            RichText::new(&torrent.name)
                                .font(theme::semibold(15.0))
                                .color(theme::text()),
                        )
                        .truncate(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, ph::X, "Cerrar detalles", 28.0, 14.0)
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let (label, color, _) = state_style(&torrent, self.is_rechecking(torrent.id));
                    widgets::status_pill(ui, label, color);
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format::short_hash(&torrent.info_hash))
                            .font(theme::mono(10.0))
                            .color(theme::text_faint()),
                    );
                    if widgets::icon_button_sized(ui, ph::COPY, "Copiar info hash", 24.0, 11.0)
                        .clicked()
                    {
                        self.copy_text(torrent.info_hash.clone(), "Info hash");
                    }
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    for (tab, label) in DetailsTab::ALL {
                        if widgets::tab_button(ui, label, self.details_tab == tab).clicked() {
                            if self.details_tab != tab {
                                self.details_tab = tab;
                                self.details_fade_at = Instant::now();
                                self.files_dirty = false;
                                self.files_for = None;
                                self.peers_for = None;
                            }
                        }
                    }
                });
                ui.add_space(2.0);
                ui.separator();
                ui.add_space(8.0);

                let fade = fade_in(ui.ctx(), self.details_fade_at, 0.18);
                ui.scope(|ui| {
                    ui.multiply_opacity(fade);
                    match self.details_tab {
                        DetailsTab::Overview => {
                            egui::ScrollArea::vertical()
                                .id_salt("overview_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    self.overview_tab(ui, &torrent);
                                });
                        }
                        DetailsTab::Files => self.files_tab(ui, &torrent),
                        DetailsTab::Peers => self.peers_tab(ui, &torrent),
                        DetailsTab::Trackers => self.trackers_tab(ui, &torrent),
                    }
                });
            });

        if close {
            self.details_visible = false;
        }
    }

    fn details_placeholder(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.32).max(12.0));
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
            ui.painter().circle_filled(
                rect.center(),
                32.0,
                theme::alpha(theme::primary(), 20),
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                ph::CURSOR_CLICK,
                theme::body(26.0),
                theme::text_faint(),
            );
            ui.add_space(12.0);
            ui.label(
                RichText::new("Seleccioná un torrent")
                    .font(theme::semibold(14.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new("Hacé clic en una fila para ver sus detalles.")
                    .font(theme::body(11.5))
                    .color(theme::text_faint()),
            );
        });
    }

    fn overview_tab(&mut self, ui: &mut Ui, torrent: &TorrentView) {
        let fraction = torrent.fraction();
        let verifying = self.shows_verifying(torrent);
        let complete = torrent.is_complete();
        let boosted = self.is_boosted(torrent.id);
        let accent = if verifying {
            theme::warning()
        } else if complete {
            theme::success()
        } else {
            theme::primary()
        };
        let (done_bytes, total_bytes) = match torrent.checked_bytes {
            Some(checked) => (checked, torrent.full_total_bytes),
            None => (torrent.progress_bytes, torrent.total_bytes),
        };
        let state_label = if verifying {
            "verificando"
        } else if complete {
            "completado"
        } else if torrent.is_paused() {
            "en pausa"
        } else {
            "en curso"
        };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format::percent(fraction))
                    .font(theme::semibold(30.0))
                    .color(accent),
            );
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(state_label)
                        .font(theme::body(10.5))
                        .color(theme::text_faint()),
                );
            });
        });

        widgets::progress_bar(ui, fraction, ui.available_width(), 8.0, accent);
        ui.add_space(5.0);
        ui.label(
            RichText::new(format!(
                "{} de {}",
                format::bytes(done_bytes),
                format::bytes(total_bytes)
            ))
            .font(theme::body(11.5))
            .color(theme::text_dim()),
        );

        if let Some(state) = self.sequences.get(&torrent.id) {
            ui.add_space(7.0);
            widgets::status_pill(
                ui,
                &format!("En orden · {} de {}", state.cursor + 1, state.groups.len()),
                theme::primary(),
            )
            .on_hover_text(
                "Baja primero los archivos de audio y video, uno por uno. \
                 Es orden por archivo: los pares pueden responder desordenado.",
            );
        }

        if boosted {
            ui.add_space(6.0);
            widgets::pill(
                ui,
                &format!("{} Boost activo", ph::LIGHTNING),
                theme::warning(),
            )
            .on_hover_text(boost::TOOLTIP);
        }

        ui.add_space(14.0);
        ui.columns(2, |columns| {
            widgets::stat_card(
                &mut columns[0],
                ph::DOWNLOAD_SIMPLE,
                "Descarga",
                &format::speed(torrent.down_speed),
                theme::secondary(),
            );
            widgets::stat_card(
                &mut columns[1],
                ph::UPLOAD_SIMPLE,
                "Subida",
                &format::speed(torrent.up_speed),
                theme::primary(),
            );
        });

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let label = if torrent.is_paused() {
                format!("{}  Reanudar", ph::PLAY)
            } else {
                format!("{}  Pausar", ph::PAUSE)
            };
            // Pausar/reanudar durante `Initializing` puede abortar o reiniciar
            // el chequeo y sobrecontar el progreso (issue #715).
            let initializing = matches!(torrent.state, UiTorrentState::Initializing { .. });
            let paused_button = ui
                .add_enabled_ui(!initializing, |ui| widgets::tonal_button(ui, &label))
                .inner;
            let paused_button = if initializing {
                paused_button.on_disabled_hover_text(
                    "Esperá a que termine la verificación: pausar puede reiniciarla.",
                )
            } else {
                paused_button
            };
            if paused_button.clicked() {
                self.toggle_pause(torrent.id, !torrent.is_paused());
            }
            if widgets::outline_button(ui, &format!("{}  Abrir carpeta", ph::FOLDER_OPEN)).clicked()
            {
                self.open_path(&torrent.output_folder);
            }
        });
        if self.settings.experimental_recheck
            && torrent.can_recheck()
            && !self.is_rechecking(torrent.id)
        {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::outline_button(
                    ui,
                    &format!("{}  Verificar contenido…", ph::ARROW_CLOCKWISE),
                )
                .on_hover_text(
                    "Vuelve a leer los archivos y comprueba que coincidan con el torrent.",
                )
                .clicked()
                {
                    self.open_verify_dialog(torrent.id);
                }
            });
        }
        if verifying {
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Verificando contenido contra el disco. No se puede cancelar; no cierres la app.",
                )
                .font(theme::body(10.5))
                .color(theme::warning()),
            );
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if widgets::filled_button(
                ui,
                &format!("{}  Quitar torrent", ph::TRASH),
                theme::alpha(theme::error(), 26),
                theme::error(),
            )
            .clicked()
            {
                self.delete_dialog = Some(DeleteDialog {
                    id: torrent.id,
                    name: torrent.name.clone(),
                    delete_files: false,
                    opened: Instant::now(),
                });
            }
        });

        ui.add_space(14.0);
        Frame::NONE
            .fill(theme::surface_2())
            .corner_radius(CornerRadius::same(theme::ROUND_LG))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let (label, _, _) = state_style(torrent, verifying);
                widgets::kv_row(ui, "Estado", label);
                widgets::kv_row(
                    ui,
                    "Restante",
                    torrent.eta.as_deref().unwrap_or("—"),
                );
                widgets::kv_row(
                    ui,
                    "Pares",
                    &format!(
                        "{} conectados · {} vistos",
                        torrent.peers_live, torrent.peers_seen
                    ),
                );
                widgets::kv_row(ui, "Subido", &format::bytes(torrent.uploaded_bytes));
                widgets::kv_row(
                    ui,
                    "Ratio",
                    &format::ratio(torrent.uploaded_bytes, torrent.progress_bytes),
                );
                widgets::mono_kv_row(ui, "Hash", &format::short_hash(&torrent.info_hash));
            });

        ui.add_space(10.0);
        ui.label(
            RichText::new("Guardado en")
                .font(theme::body(10.0))
                .color(theme::text_faint()),
        );
        let path = torrent.output_folder.to_string_lossy().into_owned();
        ui.horizontal(|ui| {
            ui.add(
                Label::new(
                    RichText::new(&path)
                        .font(theme::mono(10.0))
                        .color(theme::text_dim()),
                )
                .truncate(),
            )
            .on_hover_text(&path);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button_sized(ui, ph::FOLDER_OPEN, "Abrir carpeta", 24.0, 12.0)
                    .clicked()
                {
                    self.open_path(&torrent.output_folder);
                }
            });
        });

        if let Some(error) = &torrent.error {
            ui.add_space(12.0);
            Frame::NONE
                .fill(theme::alpha(theme::error(), 22))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("{}  {error}", ph::WARNING_CIRCLE))
                            .font(theme::body(11.0))
                            .color(theme::error()),
                    );
                });
        }
    }

    fn files_tab(&mut self, ui: &mut Ui, torrent: &TorrentView) {
        if self.files_for != Some(torrent.id) {
            self.files = engine::collect_files(&self.session, torrent.id);
            self.files_for = Some(torrent.id);
            self.last_files_poll = Instant::now();
        }

        let total = self.files.len();
        let selected_count = self.files.iter().filter(|file| file.selected).count();
        let selected_bytes: u64 = self
            .files
            .iter()
            .filter(|file| file.selected)
            .map(|file| file.len)
            .sum();

        let media_ok = engine::media_only(&self.files);
        let sequence = self
            .sequences
            .get(&torrent.id)
            .map(|state| (state.cursor + 1, state.groups.len()));
        let mut sequence_toggle: Option<bool> = None;
        let mut manual_change = false;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{total} archivos · {selected_count} seleccionados · {}",
                    format::bytes(selected_bytes)
                ))
                .font(theme::body(11.0))
                .color(theme::text_dim()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.files_dirty {
                    ui.label(
                        RichText::new("Sin cambios")
                            .font(theme::body(10.0))
                            .color(theme::text_faint()),
                    );
                }
                let apply = widgets::tonal_button(ui, "Aplicar");
                if apply.clicked() && self.files_dirty {
                    self.apply_file_selection(torrent.id);
                }

                let mut seq_on = sequence.is_some();
                ui.add_enabled_ui(media_ok, |ui| {
                    let response = ui.checkbox(&mut seq_on, "Descargar en orden");
                    let response = response
                        .on_hover_text(
                            "Baja primero los archivos de audio y video, uno por uno. \
                             Es orden por archivo: los pares pueden responder desordenado.",
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let response = if media_ok {
                        response
                    } else {
                        response.on_disabled_hover_text("Sólo para torrents de audio o video.")
                    };
                    if response.changed() {
                        sequence_toggle = Some(seq_on);
                    }
                });

                if let Some((current, groups)) = sequence {
                    widgets::pill(
                        ui,
                        &format!("En orden · {current} de {groups}"),
                        theme::primary(),
                    );
                }
            });
        });

        ui.horizontal(|ui| {
            if ui.small_button("Todos").clicked() {
                for file in &mut self.files {
                    file.selected = true;
                }
                self.files_dirty = true;
                manual_change = true;
            }
            if ui.small_button("Ninguno").clicked() {
                for file in &mut self.files {
                    file.selected = false;
                }
                self.files_dirty = true;
                manual_change = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("Los desmarcados no se descargan")
                        .font(theme::body(9.5))
                        .color(theme::text_faint()),
                );
            });
        });

        match sequence_toggle {
            Some(true) => self.activate_sequence(torrent.id),
            Some(false) => self.deactivate_sequence(torrent.id, true),
            None => {}
        }
        if manual_change {
            self.cancel_sequence(
                torrent.id,
                "Se desactivó ‘Descargar en orden’ porque cambiaste la selección.",
            );
        }

        ui.add_space(6.0);

        if self.files.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Los archivos aparecen cuando se resuelve el torrent.")
                        .font(theme::body(11.5))
                        .color(theme::text_faint()),
                );
            });
            return;
        }

        let mut changed = false;
        let mut open_file: Option<(PathBuf, bool)> = None;
        egui::ScrollArea::vertical()
            .id_salt("files_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for file in &mut self.files {
                    Frame::NONE
                        .fill(theme::surface_2())
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(9, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut file.selected, "").changed() {
                                    changed = true;
                                }
                                // Reservamos el tamaño a la derecha antes de dibujar el nombre,
                                // así la fila nunca se estira fuera del panel.
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    if file.progress > 0 && is_previewable(&file.path) {
                                        if widgets::icon_button(
                                            ui,
                                            ph::PLAY,
                                            "Abrir lo descargado",
                                        )
                                        .clicked()
                                        {
                                            open_file = Some((
                                                torrent.output_folder.join(&file.path),
                                                file.progress < file.len,
                                            ));
                                        }
                                    }
                                    ui.label(
                                        RichText::new(format::bytes(file.len))
                                            .font(theme::mono(9.5))
                                            .color(theme::text_faint()),
                                    );
                                    ui.vertical(|ui| {
                                        ui.set_width(ui.available_width());
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.add(
                                            Label::new(
                                                RichText::new(&file.path)
                                                    .font(theme::body(11.0))
                                                    .color(if file.selected {
                                                        theme::text()
                                                    } else {
                                                        theme::text_faint()
                                                    }),
                                            )
                                            .truncate(),
                                        )
                                        .on_hover_text(&file.path);
                                        let width = (ui.available_width() - 6.0).max(40.0);
                                        widgets::progress_bar(
                                            ui,
                                            file.fraction(),
                                            width,
                                            3.0,
                                            if file.selected {
                                                theme::primary()
                                            } else {
                                                theme::text_faint()
                                            },
                                        );
                                    });
                                });
                            });
                        });
                    ui.add_space(3.0);
                }
            });

        if changed {
            self.files_dirty = true;
            self.cancel_sequence(
                torrent.id,
                "Se desactivó ‘Descargar en orden’ porque cambiaste la selección.",
            );
        }
        if let Some((path, incomplete)) = open_file {
            self.open_path(&path);
            if incomplete {
                self.toast(
                    ToastKind::Info,
                    "El archivo está incompleto: puede cortarse o no abrir. Se sigue descargando.",
                );
            }
        }
    }

    fn peers_tab(&mut self, ui: &mut Ui, torrent: &TorrentView) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} pares conectados", self.peers.len()))
                    .font(theme::body(11.0))
                    .color(theme::text_dim()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("↻ cada segundo")
                        .font(theme::body(9.5))
                        .color(theme::text_faint()),
                );
            });
        });
        ui.add_space(6.0);

        if self.peers.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Sin pares conectados")
                        .font(theme::semibold(13.0))
                        .color(theme::text_dim()),
                );
                ui.add_space(3.0);
                ui.label(
                    RichText::new(if torrent.is_paused() {
                        "Reanudá el torrent para buscar pares."
                    } else {
                        "Se están buscando pares vía trackers, DHT y PEX."
                    })
                    .font(theme::body(10.5))
                    .color(theme::text_faint()),
                );
            });
            return;
        }

        egui::ScrollArea::vertical()
            .id_salt("peers_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for peer in &self.peers {
                    Frame::NONE
                        .fill(theme::surface_2())
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(9, 7))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        RichText::new(&peer.addr)
                                            .font(theme::mono(10.5))
                                            .color(theme::text()),
                                    );
                                    ui.label(
                                        RichText::new(format!("{} · {}", peer.client, peer.state))
                                            .font(theme::body(9.5))
                                            .color(theme::text_faint()),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "↓ {}  ↑ {}",
                                            format::bytes(peer.down),
                                            format::bytes(peer.up)
                                        ))
                                        .font(theme::mono(9.5))
                                        .color(theme::text_dim()),
                                    );
                                });
                            });
                        });
                    ui.add_space(3.0);
                }
            });
    }

    fn trackers_tab(&mut self, ui: &mut Ui, torrent: &TorrentView) {
        ui.label(
            RichText::new(format!("{} trackers", torrent.trackers.len()))
                .font(theme::body(11.0))
                .color(theme::text_dim()),
        );
        ui.add_space(6.0);

        if torrent.trackers.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Sin trackers")
                        .font(theme::semibold(13.0))
                        .color(theme::text_dim()),
                );
                ui.add_space(3.0);
                ui.label(
                    RichText::new("Este torrent usa solo DHT/PEX.")
                        .font(theme::body(10.5))
                        .color(theme::text_faint()),
                );
            });
            return;
        }

        egui::ScrollArea::vertical()
            .id_salt("trackers_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for tracker in &torrent.trackers {
                    Frame::NONE
                        .fill(theme::surface_2())
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(Margin::symmetric(9, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                widgets::icon_badge(ui, ph::GLOBE, theme::primary(), 24.0);
                                // El botón ocupa su lugar a la derecha antes de medir el texto,
                                // para que la URL truncada no empuje la fila fuera del panel.
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if widgets::icon_button_sized(
                                        ui,
                                        ph::COPY,
                                        "Copiar tracker",
                                        24.0,
                                        11.0,
                                    )
                                    .clicked()
                                    {
                                        self.copy_text(tracker.clone(), "Tracker");
                                    }
                                    ui.add(
                                        Label::new(
                                            RichText::new(tracker)
                                                .font(theme::mono(9.5))
                                                .color(theme::text_dim()),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(tracker);
                                });
                            });
                        });
                    ui.add_space(3.0);
                }
            });
    }

    // -----------------------------------------------------------------------
    // Diálogos
    // -----------------------------------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.show_add_dialog(ctx);
        self.show_settings_dialog(ctx);
        self.show_delete_dialog(ctx);
        self.show_boost_dialog(ctx);
        self.show_verify_dialog(ctx);
        self.snackbar(ctx);
    }

    fn show_add_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.add_dialog.take() else {
            return;
        };

        let wide = matches!(dialog.stage, AddStage::SelectFiles(_));
        let mut keep = true;
        let mut submit_source: Option<engine::AddSource> = None;
        let mut confirm: Option<engine::ResolvedTorrent> = None;
        let mut confirm_output: Option<String> = None;
        let mut back = false;
        let warn_executables = self.settings.analysis_warn_executables;

        let opacity = fade_in(ctx, dialog.opened, 0.18);
        let content_opacity = opacity * fade_in(ctx, dialog.content_at, 0.16);

        let modal = Modal::new(egui::Id::unique("add_dialog"))
            .frame(theme::dialog_frame(opacity))
            .backdrop_color(theme::dialog_backdrop(opacity))
            .show(ctx, |ui| {
                ui.multiply_opacity(content_opacity);
                ui.set_width(if wide { 560.0 } else { 460.0 });

                let title = match &dialog.stage {
                    AddStage::Input => "Agregar torrent",
                    AddStage::Resolving => "Leyendo archivos",
                    AddStage::SelectFiles(_) => "Elegí qué descargar",
                };
                ui.horizontal(|ui| {
                    widgets::icon_badge(ui, ph::DOWNLOAD_SIMPLE, theme::primary(), 34.0);
                    ui.label(
                        RichText::new(title)
                            .font(theme::semibold(17.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, ph::X, "Cerrar", 28.0, 14.0).clicked() {
                            keep = false;
                        }
                    });
                });

                match &mut dialog.stage {
                    AddStage::Input => {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "Pegá un enlace magnet o elegí un archivo .torrent. Primero se \
                                 leen los archivos, sin empezar la descarga.",
                            )
                            .font(theme::body(11.5))
                            .color(theme::text_dim()),
                        );

                        ui.add_space(10.0);
                        Frame::NONE
                            .fill(theme::surface_2())
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.add(
                                    TextEdit::multiline(&mut dialog.url)
                                        .hint_text("magnet:?xt=urn:btih:…")
                                        .desired_rows(2)
                                        .desired_width(f32::INFINITY)
                                        .frame(Frame::NONE)
                                        .font(theme::mono(11.0))
                                        .text_color(theme::text()),
                                );
                            });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if widgets::outline_button(
                                ui,
                                &format!("{}  Elegir .torrent…", ph::FOLDER_OPEN),
                            )
                            .clicked()
                            {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("Torrent", &["torrent"])
                                    .set_title("Elegir archivo .torrent")
                                    .pick_file()
                                {
                                    dialog.file = Some(path);
                                    dialog.error = None;
                                }
                            }

                            if let Some(file) = &dialog.file {
                                let name = file
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| file.to_string_lossy().into_owned());
                                ui.label(
                                    RichText::new(name)
                                        .font(theme::mono(10.0))
                                        .color(theme::success()),
                                );
                                if widgets::icon_button_sized(
                                    ui,
                                    ph::X,
                                    "Quitar archivo",
                                    22.0,
                                    10.0,
                                )
                                .clicked()
                                {
                                    dialog.file = None;
                                }
                            }
                        });

                        if let Some(error) = &dialog.error {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(error)
                                    .font(theme::body(10.5))
                                    .color(theme::error()),
                            );
                        }

                        ui.add_space(10.0);
                        ui.checkbox(&mut dialog.start_paused, "Iniciar en pausa");

                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::primary_button(ui, "Leer archivos").clicked() {
                                dialog.error = None;
                                if let Some(file) = dialog.file.clone() {
                                    match std::fs::read(&file) {
                                        Ok(bytes) => {
                                            submit_source =
                                                Some(engine::AddSource::Bytes(bytes));
                                        }
                                        Err(err) => {
                                            dialog.error = Some(format!(
                                                "No se pudo leer {}: {err}",
                                                file.display()
                                            ));
                                        }
                                    }
                                } else {
                                    let typed = dialog.url.trim().to_owned();
                                    if typed.is_empty() {
                                        dialog.error = Some(
                                            "Pegá un enlace magnet o elegí un archivo.".to_owned(),
                                        );
                                    } else {
                                        match crate::incoming::classify(&typed) {
                                            Some(Incoming::Url(url)) => {
                                                submit_source = Some(engine::AddSource::Url(url));
                                            }
                                            Some(Incoming::File(path)) => {
                                                match std::fs::read(&path) {
                                                    Ok(bytes) => {
                                                        submit_source =
                                                            Some(engine::AddSource::Bytes(bytes));
                                                    }
                                                    Err(err) => {
                                                        dialog.error = Some(format!(
                                                            "No se pudo leer {}: {err}",
                                                            path.display()
                                                        ));
                                                    }
                                                }
                                            }
                                            _ => {
                                                dialog.error = Some(
                                                    "Pegá un enlace magnet, una URL http(s) o \
                                                     una ruta a un archivo .torrent."
                                                        .to_owned(),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            ui.add_space(4.0);
                            if widgets::outline_button(ui, "Cancelar").clicked() {
                                keep = false;
                            }
                        });
                    }

                    AddStage::Resolving => {
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Buscando metadatos y leyendo la lista de archivos…")
                                    .font(theme::body(12.0))
                                    .color(theme::text_dim()),
                            );
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Los magnets pueden tardar unos segundos mientras se conecta \
                                 con los pares.",
                            )
                            .font(theme::body(10.5))
                            .color(theme::text_faint()),
                        );
                        ui.add_space(14.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::outline_button(ui, "Cancelar").clicked() {
                                keep = false;
                            }
                        });
                    }

                    AddStage::SelectFiles(torrent) => {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(&torrent.name)
                                .font(theme::semibold(13.0))
                                .color(theme::text()),
                        );
                        ui.label(
                            RichText::new(format::short_hash(&torrent.info_hash))
                                .font(theme::mono(9.5))
                                .color(theme::text_faint()),
                        );

                        if let Some(report) = dialog.analysis.as_ref() {
                            ui.add_space(8.0);
                            widgets::section_label(ui, "Análisis de riesgo");
                            ui.add_space(4.0);
                            let clear_executables = widgets::risk_summary(
                                ui,
                                report,
                                &mut dialog.risk_ack,
                                warn_executables,
                            );
                            if clear_executables {
                                // Solo cuando el usuario lo pide a mano: las apps
                                // y juegos legítimos traen ejecutables.
                                for file in &mut torrent.files {
                                    if analyze::is_executable_path(&file.path) {
                                        file.selected = false;
                                    }
                                }
                            }
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.small_button("Todos").clicked() {
                                for file in &mut torrent.files {
                                    file.selected = true;
                                }
                            }
                            if ui.small_button("Ninguno").clicked() {
                                for file in &mut torrent.files {
                                    file.selected = false;
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new("Los desmarcados no se descargan")
                                        .font(theme::body(9.5))
                                        .color(theme::text_faint()),
                                );
                            });
                        });
                        ui.add_space(4.0);

                        Frame::NONE
                            .fill(theme::surface_2())
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(6, 6))
                            .show(ui, |ui| {
                                let list_height = (ui.available_height() - 210.0).clamp(130.0, 300.0);
                                egui::ScrollArea::vertical()
                                    .id_salt("add_files_scroll")
                                    .max_height(list_height)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for file in &mut torrent.files {
                                            Frame::NONE
                                                .fill(theme::surface())
                                                .corner_radius(CornerRadius::same(7))
                                                .inner_margin(Margin::symmetric(8, 5))
                                                .show(ui, |ui| {
                                                    ui.set_min_width(ui.available_width());
                                                    ui.horizontal(|ui| {
                                                        ui.checkbox(&mut file.selected, "");
                                                        ui.with_layout(
                                                            Layout::right_to_left(Align::Center),
                                                            |ui| {
                                                                ui.label(
                                                                    RichText::new(format::bytes(
                                                                        file.len,
                                                                    ))
                                                                    .font(theme::mono(9.5))
                                                                    .color(theme::text_faint()),
                                                                );
                                                                ui.vertical(|ui| {
                                                                    ui.set_width(
                                                                        ui.available_width(),
                                                                    );
                                                                    ui.add(
                                                                        Label::new(
                                                                            RichText::new(&file.path)
                                                                                .font(theme::body(
                                                                                    10.5,
                                                                                ))
                                                                                .color(
                                                                                    if file.selected {
                                                                                        theme::text()
                                                                                    } else {
                                                                                        theme::text_faint()
                                                                                    },
                                                                                ),
                                                                        )
                                                                        .truncate(),
                                                                    )
                                                                    .on_hover_text(&file.path);
                                                                });
                                                            },
                                                        );
                                                    });
                                                });
                                            ui.add_space(2.0);
                                        }
                                    });
                            });

                        let selected_count = torrent.selected_count();
                        let risk_ack = dialog.risk_ack;
                        let risk_ok = dialog
                            .analysis
                            .as_ref()
                            .map_or(true, |report| !report.needs_ack() || risk_ack);
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{selected_count} de {} archivos",
                                    torrent.files.len()
                                ))
                                .font(theme::body(11.0))
                                .color(theme::text_dim()),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} de {}",
                                        format::bytes(torrent.selected_bytes()),
                                        format::bytes(torrent.total_bytes())
                                    ))
                                    .font(theme::mono(10.5))
                                    .color(if selected_count > 0 {
                                        theme::secondary()
                                    } else {
                                        theme::error()
                                    }),
                                );
                            });
                        });

                        ui.add_space(10.0);
                        widgets::section_label(ui, "Carpeta de descarga");
                        ui.add_space(4.0);
                        Frame::NONE
                            .fill(theme::surface_2())
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        TextEdit::singleline(&mut dialog.output_text)
                                            .frame(Frame::NONE)
                                            .desired_width(ui.available_width() - 116.0)
                                            .font(theme::mono(10.5))
                                            .text_color(theme::text()),
                                    );
                                    if widgets::outline_button(
                                        ui,
                                        &format!("{}  Elegir…", ph::FOLDER_OPEN),
                                    )
                                    .clicked()
                                    {
                                        let start =
                                            crate::settings::expand_path(&dialog.output_text);
                                        let mut picker = rfd::FileDialog::new()
                                            .set_title("Elegir carpeta de descarga");
                                        if start.is_dir() {
                                            picker = picker.set_directory(&start);
                                        }
                                        if let Some(dir) = picker.pick_folder() {
                                            dialog.output_text =
                                                dir.to_string_lossy().into_owned();
                                        }
                                    }
                                });
                            });

                        if let Some(error) = &dialog.error {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(error)
                                    .font(theme::body(10.5))
                                    .color(theme::error()),
                            );
                        }

                        ui.add_space(6.0);
                        ui.checkbox(&mut dialog.start_paused, "Iniciar en pausa");

                        if selected_count > 0 && !risk_ok {
                            ui.add_space(2.0);
                        }

                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(selected_count > 0 && risk_ok, |ui| {
                                if widgets::primary_button(ui, "Descargar").clicked() {
                                    confirm = Some(torrent.clone());
                                    confirm_output = Some(dialog.output_text.clone());
                                }
                            });
                            ui.add_space(4.0);
                            if widgets::outline_button(ui, "Volver").clicked() {
                                back = true;
                            }
                        });
                    }
                }
            });

        if modal.backdrop_response.clicked() {
            keep = false;
        }

        if let Some(source) = submit_source {
            if keep {
                dialog.stage = AddStage::Resolving;
                dialog.content_at = Instant::now();
                dialog.error = None;
                dialog.analysis = None;
                dialog.risk_ack = false;
                self.begin_resolve(source);
                self.add_dialog = Some(dialog);
            }
            return;
        }

        if let Some(torrent) = confirm {
            let paused = dialog.start_paused;
            let output = confirm_output.unwrap_or_default();
            self.confirm_add(torrent, paused, output);
            return;
        }

        if back {
            dialog.stage = AddStage::Input;
            dialog.content_at = Instant::now();
            dialog.error = None;
            dialog.analysis = None;
            dialog.risk_ack = false;
        }

        if keep {
            self.add_dialog = Some(dialog);
        } else {
            // Invalida una resolución en curso para que no abra un diálogo cerrado.
            self.resolve_token = self.resolve_token.wrapping_add(1);
        }
    }

    fn show_settings_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.settings_dialog.take() else {
            return;
        };

        let mut keep = true;
        let mut save = false;

        let opacity = fade_in(ctx, dialog.opened, 0.18);
        let modal = Modal::new(egui::Id::unique("settings_dialog"))
            .frame(theme::dialog_frame(opacity))
            .backdrop_color(theme::dialog_backdrop(opacity))
            .show(ctx, |ui| {
                ui.multiply_opacity(opacity);
                ui.set_width(500.0);
                ui.horizontal(|ui| {
                    widgets::icon_badge(ui, ph::GEAR, theme::primary(), 34.0);
                    ui.label(
                        RichText::new("Ajustes")
                            .font(theme::semibold(17.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, ph::X, "Cerrar", 28.0, 14.0).clicked() {
                            keep = false;
                        }
                    });
                });
                ui.add_space(10.0);

                egui::ScrollArea::vertical()
                    .max_height(540.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        widgets::section_label(ui, "Apariencia");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for choice in theme::ThemeChoice::ALL {
                                if widgets::theme_card(
                                    ui,
                                    choice,
                                    dialog.draft.theme == choice,
                                )
                                .clicked()
                                {
                                    dialog.draft.theme = choice;
                                }
                                ui.add_space(6.0);
                            }
                        });
                    });

                ui.add_space(12.0);
                widgets::section_label(ui, "Descargas");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Carpeta de descarga")
                                .font(theme::body(10.5))
                                .color(theme::text_faint()),
                        );
                        ui.horizontal(|ui| {
                            ui.add(
                                TextEdit::singleline(&mut dialog.dir_text)
                                    .frame(Frame::NONE)
                                    .desired_width(ui.available_width() - 110.0)
                                    .font(theme::mono(10.5))
                                    .text_color(theme::text()),
                            );
                            if widgets::outline_button(ui, &format!("{}  Elegir…", ph::FOLDER_OPEN))
                                .clicked()
                            {
                                if let Some(dir) = rfd::FileDialog::new()
                                    .set_title("Elegir carpeta de descarga")
                                    .pick_folder()
                                {
                                    dialog.dir_text = dir.to_string_lossy().into_owned();
                                }
                            }
                        });
                    });

                ui.add_space(12.0);
                widgets::section_label(ui, "Red");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Puerto de escucha")
                                    .font(theme::body(11.5))
                                    .color(theme::text_dim()),
                            );
                            ui.add(
                                egui::DragValue::new(&mut dialog.draft.listen_port)
                                    .speed(1.0)
                                    .range(0..=65535),
                            );
                            ui.label(
                                RichText::new("0 = aleatorio")
                                    .font(theme::body(9.5))
                                    .color(theme::text_faint()),
                            );
                        });
                        ui.checkbox(&mut dialog.draft.dht_enabled, "Activar DHT");
                    });

                ui.add_space(12.0);
                widgets::section_label(ui, "Límites");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Descarga máxima")
                                    .font(theme::body(11.5))
                                    .color(theme::text_dim()),
                            );
                            ui.add(
                                egui::DragValue::new(&mut dialog.draft.download_limit_kib)
                                    .speed(10.0)
                                    .range(0..=100_000_000)
                                    .suffix(" KiB/s"),
                            );
                            ui.label(
                                RichText::new("0 = ilimitado")
                                    .font(theme::body(9.5))
                                    .color(theme::text_faint()),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Subida máxima")
                                    .font(theme::body(11.5))
                                    .color(theme::text_dim()),
                            );
                            ui.add(
                                egui::DragValue::new(&mut dialog.draft.upload_limit_kib)
                                    .speed(10.0)
                                    .range(0..=100_000_000)
                                    .suffix(" KiB/s"),
                            );
                        });
                    });

                ui.add_space(12.0);
                egui::CollapsingHeader::new(
                    RichText::new("Buscar torrents")
                        .font(theme::medium(12.5))
                        .color(theme::text()),
                )
                .default_open(dialog.draft.search_enabled || dialog.focus_search)
                .show(ui, |ui| {
                    Frame::NONE
                        .fill(theme::surface_2())
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.checkbox(
                                &mut dialog.draft.search_enabled,
                                "Habilitar buscador de torrents",
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Fuentes Torznab, una por línea: Nombre | URL",
                                )
                                .font(theme::body(10.5))
                                .color(theme::text_faint()),
                            );
                            ui.add(
                                TextEdit::multiline(&mut dialog.sources_text)
                                    .desired_rows(3)
                                    .desired_width(ui.available_width())
                                    .font(theme::mono(9.5))
                                    .text_color(theme::text())
                                    .hint_text(
                                        "Jackett | http://127.0.0.1:9117/api/v2.0/indexers/all/results/torznab/api?apikey=…",
                                    ),
                            );
                            let valid = dialog
                                .sources_text
                                .lines()
                                .filter(|line| SearchSource::parse_line(line).is_some())
                                .count();
                            let total = dialog
                                .sources_text
                                .lines()
                                .filter(|line| {
                                    let line = line.trim();
                                    !line.is_empty() && !line.starts_with('#')
                                })
                                .count();
                            if valid != total {
                                ui.label(
                                    RichText::new(format!(
                                        "{valid} de {total} líneas válidas. Usá http(s) y el formato Nombre | URL."
                                    ))
                                    .font(theme::body(9.5))
                                    .color(theme::error()),
                                );
                            } else if valid > 0 {
                                ui.label(
                                    RichText::new(format!("{valid} fuente(s) válida(s)."))
                                        .font(theme::body(9.5))
                                        .color(theme::text_faint()),
                                );
                            }
                            ui.label(
                                RichText::new(
                                    "Tiny Torrent no incluye un índice: solo consulta estas fuentes. La API key queda en settings.json.",
                                )
                                .font(theme::body(9.0))
                                .color(theme::text_faint()),
                            );
                        });
                });

                ui.add_space(12.0);
                egui::CollapsingHeader::new(
                    RichText::new("Análisis de riesgo")
                        .font(theme::medium(12.5))
                        .color(theme::text()),
                )
                .default_open(false)
                .show(ui, |ui| {
                    Frame::NONE
                        .fill(theme::surface_2())
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.checkbox(
                                &mut dialog.draft.analysis_enabled,
                                "Analizar nombres, rutas y tamaños al agregar",
                            );
                            ui.checkbox(
                                &mut dialog.draft.analysis_warn_executables,
                                "Ofrecer «No seleccionar ejecutables» (manual)",
                            );
                            ui.label(
                                RichText::new(
                                    "El análisis es local y heurístico: no descarga nada, no mira el contenido y no verifica malware. Nunca desmarca archivos por su cuenta.",
                                )
                                .font(theme::body(9.5))
                                .color(theme::text_faint()),
                            );
                        });
                });

                ui.add_space(12.0);
                widgets::section_label(ui, "Funciones experimentales");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.checkbox(
                            &mut dialog.draft.experimental_recheck,
                            "Verificar contenido experimental",
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(
                                "Agrega “Verificar contenido…” al menú. Como librqbit 9.1 no \
                                 tiene una API de recheck, quita el torrent de la lista y lo vuelve \
                                 a agregar sin borrar los archivos: se pierden las estadísticas de \
                                 subida y hay una ventana breve en la que el torrent no aparece.",
                            )
                            .font(theme::body(9.5))
                            .color(theme::text_faint()),
                        );
                    });

                ui.add_space(12.0);
                widgets::section_label(ui, "Sistema");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.checkbox(
                            &mut dialog.draft.autostart,
                            "Iniciar con el sistema (oculto en la bandeja)",
                        );
                        ui.checkbox(
                            &mut dialog.draft.background_on_close,
                            "Seguir en segundo plano al cerrar la ventana",
                        );
                    });

                ui.add_space(12.0);
                widgets::section_label(ui, "Experimental");
                ui.add_space(4.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.checkbox(&mut dialog.draft.experimental_boost, "Boost experimental");
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(
                                "Agrega «Boost» al menú de cada torrent: pausa las otras \
                                 descargas y quita los límites de velocidad mientras esté activo. \
                                 No garantiza más velocidad.",
                            )
                            .font(theme::body(9.5))
                            .color(theme::text_faint()),
                        );
                    });

                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "El tema se aplica al instante. La red y los límites, al reiniciar la app. La carpeta de descarga se usa para los próximos torrents.",
                    )
                    .font(theme::body(10.0))
                    .color(theme::text_faint()),
                );

                    });

                ui.add_space(16.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary_button(ui, "Guardar").clicked() {
                        save = true;
                        keep = false;
                    }
                    ui.add_space(4.0);
                    if widgets::outline_button(ui, "Cancelar").clicked() {
                        keep = false;
                    }
                });
            });

        if modal.backdrop_response.clicked() {
            keep = false;
        }

        // Vista previa inmediata al tocar una tarjeta de tema.
        if dialog.draft.theme != dialog.applied_theme {
            theme::apply(ctx, dialog.draft.theme);
            dialog.applied_theme = dialog.draft.theme;
            ctx.request_repaint();
        }

        if save {
            dialog.draft.download_dir = crate::settings::expand_path(&dialog.dir_text);
            dialog.draft.search_sources = dialog
                .sources_text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(ToOwned::to_owned)
                .collect();
            match dialog.draft.save(&self.paths.settings_file) {
                Ok(()) => {
                    self.settings = dialog.draft;
                    // Apagar la función experimental no debe dejar un boost
                    // activo invisible (con las otras descargas en pausa).
                    if !self.settings.experimental_boost {
                        self.boost_dialog = None;
                        if self.boost.is_some() {
                            self.deactivate_boost(
                                true,
                                Some("se desactivó la función experimental".to_owned()),
                            );
                        }
                    }
                    if let Err(err) = crate::settings::apply_autostart(self.settings.autostart) {
                        self.toast(
                            ToastKind::Error,
                            format!("No se pudo actualizar el autostart: {err:#}"),
                        );
                    }
                    self.toast(
                        ToastKind::Success,
                        "Ajustes guardados. El tema ya se aplicó; la red y los límites, al reiniciar.",
                    );
                }
                Err(err) => {
                    self.toast(ToastKind::Error, format!("No se pudo guardar: {err:#}"));
                    self.settings_dialog = Some(dialog);
                }
            }
        } else if keep {
            self.settings_dialog = Some(dialog);
        } else if dialog.draft.theme != dialog.original_theme {
            // Cancelar revierte la vista previa del tema.
            theme::apply(ctx, dialog.original_theme);
        }
    }

    fn show_delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.delete_dialog.take() else {
            return;
        };

        let mut keep = true;
        let mut confirm = false;

        let opacity = fade_in(ctx, dialog.opened, 0.18);
        let modal = Modal::new(egui::Id::unique("delete_dialog"))
            .frame(theme::dialog_frame(opacity))
            .backdrop_color(theme::dialog_backdrop(opacity))
            .show(ctx, |ui| {
                ui.multiply_opacity(opacity);
                ui.set_width(420.0);
                ui.horizontal(|ui| {
                    widgets::icon_badge(ui, ph::TRASH, theme::error(), 34.0);
                    ui.label(
                        RichText::new("Quitar torrent")
                            .font(theme::semibold(17.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, ph::X, "Cerrar", 28.0, 14.0).clicked() {
                            keep = false;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "Se quitará «{}» de la lista de torrents.",
                            dialog.name
                        ))
                        .font(theme::body(12.0))
                        .color(theme::text_dim()),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);
                ui.checkbox(
                    &mut dialog.delete_files,
                    "Borrar también los archivos descargados",
                );
                if dialog.delete_files {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Esta acción no se puede deshacer.")
                            .font(theme::body(10.5))
                            .color(theme::error()),
                    );
                }

                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::filled_button(
                        ui,
                        "Quitar",
                        theme::error(),
                        theme::on_error(),
                    )
                    .clicked()
                    {
                        confirm = true;
                        keep = false;
                    }
                    ui.add_space(4.0);
                    if widgets::outline_button(ui, "Cancelar").clicked() {
                        keep = false;
                    }
                });
            });

        if modal.backdrop_response.clicked() {
            keep = false;
        }

        if confirm {
            self.delete_torrent(dialog.id, dialog.delete_files);
        } else if keep {
            self.delete_dialog = Some(dialog);
        }
    }

    fn show_boost_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.boost_dialog.take() else {
            return;
        };

        let mut keep = true;
        let mut confirm = false;

        let opacity = fade_in(ctx, dialog.opened, 0.18);
        let modal = Modal::new(egui::Id::unique("boost_dialog"))
            .frame(theme::dialog_frame(opacity))
            .backdrop_color(theme::dialog_backdrop(opacity))
            .show(ctx, |ui| {
                ui.multiply_opacity(opacity);
                ui.set_width(440.0);
                ui.horizontal(|ui| {
                    widgets::icon_badge(ui, ph::LIGHTNING, theme::warning(), 34.0);
                    ui.label(
                        RichText::new("Boost")
                            .font(theme::semibold(17.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, ph::X, "Cerrar", 28.0, 14.0).clicked() {
                            keep = false;
                        }
                    });
                });
                ui.add_space(6.0);
                let detail = if dialog.to_pause == 0 {
                    "No hay otras descargas para pausar. Igual se van a quitar los límites de \
                     velocidad mientras el boost esté activo."
                        .to_owned()
                } else if dialog.to_pause == 1 {
                    "Boost va a pausar la otra descarga y quitar los límites de velocidad \
                     mientras esté activo. ¿Activarlo?"
                        .to_owned()
                } else {
                    format!(
                        "Boost va a pausar las otras {} descargas y quitar los límites de \
                         velocidad mientras esté activo. ¿Activarlo?",
                        dialog.to_pause
                    )
                };
                ui.add(
                    Label::new(
                        RichText::new(format!("«{}»\n\n{detail}", dialog.name))
                            .font(theme::body(12.0))
                            .color(theme::text_dim()),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("No garantiza más velocidad: solo libera recursos locales.")
                        .font(theme::body(10.5))
                        .color(theme::text_faint()),
                );

                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::filled_button(
                        ui,
                        &format!("{}  Activar boost", ph::LIGHTNING),
                        theme::alpha(theme::warning(), 30),
                        theme::warning(),
                    )
                    .clicked()
                    {
                        confirm = true;
                        keep = false;
                    }
                    ui.add_space(4.0);
                    if widgets::outline_button(ui, "Cancelar").clicked() {
                        keep = false;
                    }
                });
            });

        if modal.backdrop_response.clicked() {
            keep = false;
        }

        if confirm {
            self.activate_boost(dialog.id);
        } else if keep {
            self.boost_dialog = Some(dialog);
        }
    }

    fn show_verify_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.verify_dialog.take() else {
            return;
        };

        let mut keep = true;
        let mut confirm = false;

        let opacity = fade_in(ctx, dialog.opened, 0.18);
        let modal = Modal::new(egui::Id::unique("verify_dialog"))
            .frame(theme::dialog_frame(opacity))
            .backdrop_color(theme::dialog_backdrop(opacity))
            .show(ctx, |ui| {
                ui.multiply_opacity(opacity);
                ui.set_width(460.0);
                ui.horizontal(|ui| {
                    widgets::icon_badge(ui, ph::ARROW_CLOCKWISE, theme::warning(), 34.0);
                    ui.label(
                        RichText::new("Verificar contenido")
                            .font(theme::semibold(17.0))
                            .color(theme::text()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::icon_button_sized(ui, ph::X, "Cerrar", 28.0, 14.0).clicked() {
                            keep = false;
                        }
                    });
                });
                ui.add_space(6.0);
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "Se va a verificar «{}» ({}). Se releen los archivos desde el disco.",
                            dialog.name,
                            crate::format::bytes(dialog.total_bytes)
                        ))
                        .font(theme::body(12.0))
                        .color(theme::text_dim()),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);
                Frame::NONE
                    .fill(theme::surface_2())
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "Se va a quitar el torrent de la lista y volver a agregar sin \
                                 borrar los archivos. Se reinician las estadísticas de subida. \
                                 Puede tardar y usar bastante disco.",
                            )
                            .font(theme::body(11.0))
                            .color(theme::text_dim()),
                        );
                    });
                if dialog.is_error {
                    ui.add_space(8.0);
                    Frame::NONE
                        .fill(theme::alpha(theme::warning(), 22))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(
                                    "El torrent está en error. La verificación puede fallar por \
                                     la misma causa (carpeta movida, permisos o disco lleno); \
                                     revisá “Abrir carpeta” antes de seguir.",
                                )
                                .font(theme::body(10.5))
                                .color(theme::warning()),
                            );
                        });
                }

                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::tonal_button(ui, "Verificar").clicked() {
                        confirm = true;
                        keep = false;
                    }
                    ui.add_space(4.0);
                    if widgets::outline_button(ui, "Cancelar").clicked() {
                        keep = false;
                    }
                });
            });

        if modal.backdrop_response.clicked() {
            keep = false;
        }

        if confirm {
            self.start_recheck(dialog.id);
        } else if keep {
            self.verify_dialog = Some(dialog);
        }
    }

    fn snackbar(&self, ctx: &egui::Context) {
        let Some(toast) = self.toasts.last() else {
            return;
        };

        let (icon, color) = match toast.kind {
            ToastKind::Info => (ph::INFO, theme::primary()),
            ToastKind::Success => (ph::CHECK_CIRCLE, theme::success()),
            ToastKind::Error => (ph::WARNING_CIRCLE, theme::error()),
        };

        const LIFE: f32 = 4.0;
        const ENTER: f32 = 0.18;
        const EXIT: f32 = 0.35;
        let age = toast.at.elapsed().as_secs_f32();
        let raw = if age < ENTER {
            age / ENTER
        } else if age > LIFE - EXIT {
            ((LIFE - age) / EXIT).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let fade = raw.clamp(0.0, 1.0);
        let eased = fade * fade * (3.0 - 2.0 * fade);
        if eased < 1.0 {
            ctx.request_repaint();
        }
        let offset = -42.0 + (1.0 - eased) * 10.0;

        egui::Area::new(egui::Id::unique("snackbar"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, offset))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                ui.multiply_opacity(eased);
                Frame::NONE
                    .fill(theme::surface_3())
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0, theme::outline()))
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(icon)
                                    .font(theme::body(13.0))
                                    .color(color),
                            );
                            ui.label(
                                RichText::new(&toast.text)
                                    .font(theme::body(12.0))
                                    .color(theme::text()),
                            );
                        });
                    });
            });
    }
}

/// Curva de entrada suave para diálogos y contenido que cambia.
fn fade_in(ctx: &egui::Context, since: Instant, duration: f32) -> f32 {
    let t = (since.elapsed().as_secs_f32() / duration.max(0.001)).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    t * t * (3.0 - 2.0 * t)
}

impl eframe::App for TinyTorrentApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // eframe recién muestra la ventana al terminar el primer frame; para
        // arrancar en la bandeja hay que ocultarla en el frame siguiente.
        if let Some(frame) = self.startup_hide {
            if frame == 0 {
                self.startup_hide = Some(1);
                ctx.request_repaint();
            } else {
                self.startup_hide = None;
                self.hide_window();
            }
        }

        self.pump_tray();
        self.pump_incoming();
        self.pump_resolution();

        // Cerrar la ventana no corta las descargas: se oculta a la bandeja.
        if ctx.input(|input| input.viewport().close_requested()) {
            tracing::debug!(
                "cierre pedido: segundo_plano={} salir={} bandeja={}",
                self.settings.background_on_close,
                self.quit_requested,
                self.tray_rx.is_some()
            );
            if self.settings.background_on_close && !self.quit_requested && self.tray_rx.is_some()
            {
                tracing::debug!("cancelando cierre para seguir en la bandeja");
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide_window();
            }
        }

        // Con la ventana oculta no hay repintados: este tick mantiene vivos el
        // IPC, la bandeja y las resoluciones de metadatos.
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        if let Some(size) =
            ui.ctx()
                .input(|input| input.viewport().inner_rect.map(|rect| rect.size()))
        {
            if size.x >= 200.0 && size.y >= 200.0 {
                self.window_size = size;
            }
        }

        self.poll();
        self.handle_dropped_files(ui.ctx());

        self.top_bar(ui);
        self.status_bar(ui);
        self.sidebar(ui);
        self.details_panel(ui);
        self.central(ui);
        self.dialogs(ui.ctx());
    }
}

impl Drop for TinyTorrentApp {
    fn drop(&mut self) {
        // Si la app se cierra con un boost activo, no dejar las otras descargas
        // pausadas ni los límites pisados.
        self.restore_boost_on_exit();
        self.settings.window_size = [self.window_size.x, self.window_size.y];
        if let Err(err) = self.settings.save(&self.paths.settings_file) {
            tracing::warn!("no se pudo guardar los ajustes al cerrar: {err:#}");
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers visuales
// ---------------------------------------------------------------------------

fn header_label(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::medium(10.5))
            .color(theme::text_faint()),
    );
}

fn dot_separator(ui: &mut Ui) {
    ui.label(
        RichText::new("·")
            .font(theme::body(10.0))
            .color(theme::text_faint()),
    );
}

fn speed_chip(ui: &mut Ui, text: &str, color: Color32) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::mono(10.5), color);
    let size = Vec2::new((galley.size().x + 20.0).max(92.0), 28.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(9), theme::surface_2());
    ui.painter().galley(
        egui::pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
}

fn torrent_name_cell(
    ui: &mut Ui,
    torrent: &TorrentView,
    boosted: bool,
    rechecking: bool,
) {
    ui.horizontal(|ui| {
        let (_, color, icon) = state_style(torrent, rechecking);
        widgets::icon_badge(ui, icon, color, 34.0);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                if boosted {
                    widgets::pill(
                        ui,
                        &format!("{} Boost", ph::LIGHTNING),
                        theme::warning(),
                    )
                    .on_hover_text(boost::TOOLTIP);
                }
                ui.add(
                    Label::new(
                        RichText::new(&torrent.name)
                            .font(theme::body(13.0))
                            .color(theme::text()),
                    )
                    .truncate(),
                )
                .on_hover_text(&torrent.name);
            });
            ui.horizontal(|ui| {
                let bar_width = (ui.available_width() - 118.0).max(50.0);
                widgets::progress_bar(ui, torrent.fraction(), bar_width, 4.0, color);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        format::percent(torrent.fraction()),
                        format::bytes(if torrent.checked_bytes.is_some() {
                            torrent.full_total_bytes
                        } else {
                            torrent.total_bytes
                        })
                    ))
                    .font(theme::body(9.5))
                    .color(theme::text_faint()),
                );
            });
        });
    });
}

/// Convierte la fecha RFC 2822 de Torznab en algo legible. Si no se puede
/// parsear, devuelve el texto original.
fn relative_date(raw: &str) -> String {
    use time::format_description::well_known::Rfc2822;
    let Ok(date) = time::OffsetDateTime::parse(raw.trim(), &Rfc2822) else {
        return raw.to_owned();
    };
    let secs = (time::OffsetDateTime::now_utc() - date).whole_seconds();
    if secs < 0 {
        return raw.to_owned();
    }
    let days = secs / 86_400;
    if days == 0 {
        "hoy".to_owned()
    } else if days == 1 {
        "ayer".to_owned()
    } else if days < 30 {
        format!("hace {days} días")
    } else if days < 365 {
        format!("hace {} meses", days / 30)
    } else {
        format!("hace {} años", days / 365)
    }
}

/// Extensiones que se pueden abrir con el visor o reproductor del sistema.
/// Nunca ejecutables, scripts ni SVG (puede traer contenido activo).
fn is_previewable(path: &str) -> bool {
    let ext = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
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
            | "mka"
            | "aiff"
            | "aif"
            | "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "avif"
    )
}

fn state_style(
    torrent: &TorrentView,
    rechecking: bool,
) -> (&'static str, Color32, &'static str) {
    match torrent.state {
        UiTorrentState::Error => ("Error", theme::error(), ph::WARNING_CIRCLE),
        UiTorrentState::Paused => {
            if torrent.is_complete() {
                ("Completado", theme::success(), ph::CHECK_CIRCLE)
            } else {
                ("En pausa", theme::text_dim(), ph::PAUSE)
            }
        }
        UiTorrentState::Initializing { paused } => {
            if paused && !rechecking {
                ("En pausa", theme::text_dim(), ph::PAUSE)
            } else {
                ("Verificando", theme::warning(), ph::CIRCLES_FOUR)
            }
        }
        UiTorrentState::Live => {
            if torrent.is_complete() {
                ("Sembrando", theme::success(), ph::UPLOAD_SIMPLE)
            } else {
                ("Descargando", theme::secondary(), ph::DOWNLOAD_SIMPLE)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_previewable;

    #[test]
    fn preview_whitelist_blocks_executables_and_svg() {
        assert!(is_previewable("video/pelicula.mp4"));
        assert!(is_previewable("tema.MP3"));
        assert!(is_previewable("foto.jpeg"));
        assert!(is_previewable("sub/audio.flac"));
        assert!(!is_previewable("instalador.exe"));
        assert!(!is_previewable("script.sh"));
        assert!(!is_previewable("icono.svg"));
        assert!(!is_previewable("sin_extension"));
        assert!(!is_previewable("archivo.mp4.exe"));
    }
}
