use std::{
    collections::HashSet,
    future::Future,
    path::PathBuf,
    sync::{mpsc::Receiver, Arc},
    time::{Duration, Instant},
};

use eframe::egui;
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Label, Layout, Margin, Modal, RichText, Sense,
    Stroke, TextEdit, Ui, Vec2,
};
use egui_phosphor::regular as ph;
use librqbit::{api::TorrentIdOrHash, Session};

use crate::{
    engine::{
        self, PeerRow, SessionSnapshot, Toast, ToastKind, ToastSink, TorrentId, TorrentView,
        UiTorrentState,
    },
    format,
    incoming::{Incoming, IncomingQueue},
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
            opened: Instant::now(),
            content_at: Instant::now(),
        }
    }
}

type ResolveSlot = Arc<std::sync::Mutex<Option<(u64, Result<engine::ResolvedTorrent, String>)>>>;

struct SettingsDialog {
    draft: Settings,
    dir_text: String,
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

enum RowAction {
    Select(TorrentId),
    ShowDetails(TorrentId),
    TogglePause(TorrentId),
    OpenFolder(PathBuf),
    CopyMagnet(String),
    CopyHash(String),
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
    selected: Option<TorrentId>,
    details_visible: bool,
    details_tab: DetailsTab,
    details_fade_at: Instant,

    add_dialog: Option<AddDialog>,
    resolve_slot: ResolveSlot,
    resolve_token: u64,
    settings_dialog: Option<SettingsDialog>,
    delete_dialog: Option<DeleteDialog>,

    files: Vec<engine::FileRow>,
    files_for: Option<TorrentId>,
    files_dirty: bool,
    last_files_poll: Instant,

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

        Self {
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
            selected: None,
            details_visible: true,
            details_tab: DetailsTab::Overview,
            details_fade_at: Instant::now(),
            add_dialog: None,
            resolve_slot: Arc::new(std::sync::Mutex::new(None)),
            resolve_token: 0,
            settings_dialog: None,
            delete_dialog: None,
            files: Vec::new(),
            files_for: None,
            files_dirty: false,
            last_files_poll: Instant::now(),
            peers: Vec::new(),
            peers_for: None,
            last_peers_poll: Instant::now(),
            toast_sink: engine::new_toast_sink(),
            toasts: Vec::new(),
        }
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
            draft: self.settings.clone(),
            original_theme: self.settings.theme,
            applied_theme: self.settings.theme,
            opened: Instant::now(),
        });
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

    fn apply_resolved(&mut self, result: Result<engine::ResolvedTorrent, String>) {
        match result {
            Ok(torrent) => {
                if let Some(dialog) = &mut self.add_dialog {
                    if matches!(dialog.stage, AddStage::Resolving) {
                        dialog.error = None;
                        dialog.stage = AddStage::SelectFiles(torrent);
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
        let ids: Vec<TorrentId> = self
            .snapshot
            .torrents
            .iter()
            .filter(|t| {
                if pause {
                    !t.is_paused() && !t.is_error()
                } else {
                    t.is_paused() && !t.is_error()
                }
            })
            .map(|t| t.id)
            .collect();

        if ids.is_empty() {
            return;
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
                engine::push_toast(&sink, ToastKind::Info, "Todos los torrents en pausa.");
            } else {
                engine::push_toast(&sink, ToastKind::Info, "Torrents reanudados.");
            }
            ctx.request_repaint();
        });
    }

    fn delete_torrent(&mut self, id: TorrentId, delete_files: bool) {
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

    fn open_path(&mut self, path: &std::path::Path) {
        if let Err(err) = open::that(path) {
            self.toast(
                ToastKind::Error,
                format!("No se pudo abrir {}: {err}", path.display()),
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

    fn poll(&mut self) {
        if self.last_poll.elapsed() >= Duration::from_millis(500) {
            self.snapshot = engine::collect_snapshot(&self.session);
            self.last_poll = Instant::now();

            if let Some(id) = self.selected {
                if self.snapshot.get(id).is_none() {
                    self.selected = None;
                    self.files.clear();
                    self.files_for = None;
                    self.peers.clear();
                    self.peers_for = None;
                }
            }

            // Al abrir con torrents guardados mostramos los detalles del primero.
            if self.selected.is_none() {
                if let Some(first) = self.snapshot.torrents.first() {
                    self.select(first.id);
                }
            }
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
                    if widgets::filter_row(ui, filter.icon(), filter.label(), count, self.filter == filter)
                        .clicked()
                    {
                        self.filter = filter;
                    }
                    ui.add_space(2.0);
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(10.0);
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
        let snapshot = &self.snapshot;
        let selected = self.selected;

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

                    row.col(|ui| {
                        torrent_name_cell(ui, torrent);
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
                            let (label, color, _) = state_style(torrent);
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
                    let paused = torrent.is_paused();

                    response.context_menu(|ui| {
                        if ui
                            .button(format!("{}   Abrir carpeta", ph::FOLDER_OPEN))
                            .clicked()
                        {
                            actions.push(RowAction::OpenFolder(folder.clone()));
                            ui.close();
                        }
                        if ui
                            .button(format!("{}   Copiar enlace magnet", ph::MAGNET))
                            .clicked()
                        {
                            actions.push(RowAction::CopyMagnet(magnet.clone()));
                            ui.close();
                        }
                        if ui
                            .button(format!("{}   Copiar info hash", ph::COPY))
                            .clicked()
                        {
                            actions.push(RowAction::CopyHash(hash.clone()));
                            ui.close();
                        }
                        ui.separator();
                        if ui
                            .button(if paused { "Reanudar" } else { "Pausar" })
                            .clicked()
                        {
                            actions.push(RowAction::TogglePause(id));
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
            RowAction::OpenFolder(path) => self.open_path(&path),
            RowAction::CopyMagnet(magnet) => self.copy_text(magnet, "Enlace magnet"),
            RowAction::CopyHash(hash) => self.copy_text(hash, "Info hash"),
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
        if !self.details_visible {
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
                    let (label, color, _) = state_style(&torrent);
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
        let complete = torrent.is_complete();
        let accent = if complete { theme::success() } else { theme::primary() };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format::percent(fraction))
                    .font(theme::semibold(30.0))
                    .color(accent),
            );
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(if complete { "completado" } else { "completado" })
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
                format::bytes(torrent.progress_bytes),
                format::bytes(torrent.total_bytes)
            ))
            .font(theme::body(11.5))
            .color(theme::text_dim()),
        );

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
            if widgets::tonal_button(ui, &label).clicked() {
                self.toggle_pause(torrent.id, !torrent.is_paused());
            }
            if widgets::outline_button(ui, &format!("{}  Abrir carpeta", ph::FOLDER_OPEN)).clicked()
            {
                self.open_path(&torrent.output_folder);
            }
        });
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
                let (label, _, _) = state_style(torrent);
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
            });
        });

        ui.horizontal(|ui| {
            if ui.small_button("Todos").clicked() {
                for file in &mut self.files {
                    file.selected = true;
                }
                self.files_dirty = true;
            }
            if ui.small_button("Ninguno").clicked() {
                for file in &mut self.files {
                    file.selected = false;
                }
                self.files_dirty = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("Los desmarcados no se descargan")
                        .font(theme::body(9.5))
                        .color(theme::text_faint()),
                );
            });
        });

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
                                egui::ScrollArea::vertical()
                                    .id_salt("add_files_scroll")
                                    .max_height(300.0)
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

                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add_enabled_ui(selected_count > 0, |ui| {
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

                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "El tema se aplica al instante. La red y los límites, al reiniciar la app. La carpeta de descarga se usa para los próximos torrents.",
                    )
                    .font(theme::body(10.0))
                    .color(theme::text_faint()),
                );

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
            match dialog.draft.save(&self.paths.settings_file) {
                Ok(()) => {
                    self.settings = dialog.draft;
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

fn torrent_name_cell(ui: &mut Ui, torrent: &TorrentView) {
    ui.horizontal(|ui| {
        let (_, color, icon) = state_style(torrent);
        widgets::icon_badge(ui, icon, color, 34.0);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add(
                Label::new(
                    RichText::new(&torrent.name)
                        .font(theme::body(13.0))
                        .color(theme::text()),
                )
                .truncate(),
            )
            .on_hover_text(&torrent.name);
            ui.horizontal(|ui| {
                let bar_width = (ui.available_width() - 118.0).max(50.0);
                widgets::progress_bar(ui, torrent.fraction(), bar_width, 4.0, color);
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        format::percent(torrent.fraction()),
                        format::bytes(torrent.total_bytes)
                    ))
                    .font(theme::body(9.5))
                    .color(theme::text_faint()),
                );
            });
        });
    });
}

fn state_style(torrent: &TorrentView) -> (&'static str, Color32, &'static str) {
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
            if paused {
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
