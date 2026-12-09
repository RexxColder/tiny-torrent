mod analyze;
mod app;
mod boost;
mod desktop;
mod engine;
mod format;
mod incoming;
mod search;
mod settings;
mod theme;
mod tray;
mod ui;

use std::fs::OpenOptions;

use anyhow::Context;
use librqbit::Session;
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    init_tracing();
    let x11_backend = prepare_backend();

    // Acepta magnet, URLs http(s), rutas .torrent y URIs file://.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let launch_hidden = args
        .iter()
        .any(|arg| arg == "--minimized" || arg == "--tray");
    // Instala/actualiza la entrada del menú de aplicaciones y sale.
    if args.iter().any(|arg| arg == "--install-desktop") {
        return match desktop::install() {
            Ok(installed) => {
                println!("Entrada de menú: {}", installed.desktop_file.display());
                println!("Iconos: {}", installed.icons_dir.display());
                Ok(())
            }
            Err(err) => Err(err).context("no se pudo instalar la entrada de menú"),
        };
    }

    let launch_items = incoming::parse_args(args);

    let paths = settings::AppPaths::discover()?;
    let settings = settings::Settings::load(&paths.settings_file);

    if let Err(err) = std::fs::create_dir_all(&settings.download_dir) {
        tracing::warn!(
            "no se pudo crear la carpeta de descarga {}: {err}",
            settings.download_dir.display()
        );
    }

    // Una sola instancia: dos sesiones sobre la misma persistencia se pelean.
    let lock_path = paths.data_dir.join("instance.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("no se pudo abrir {}", lock_path.display()))?;
    let socket_path = paths.data_dir.join("instance.sock");

    if fs2::FileExt::try_lock_exclusive(&lock_file).is_err() {
        tracing::info!("ya hay una instancia abierta; le paso el pedido");
        let mut outgoing = Vec::with_capacity(launch_items.len() + 1);
        outgoing.push(incoming::Incoming::Focus);
        outgoing.extend(launch_items);

        return match incoming::send_to_existing(&socket_path, &outgoing) {
            Ok(()) => Ok(()),
            Err(err) => {
                tracing::warn!("no se pudo hablar con la otra instancia: {err}");
                let _ = rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Warning)
                    .set_title("tiny-torrent")
                    .set_description(
                        "Ya hay otra instancia de tiny-torrent abierta, pero no respondió.\n\
                         Cerrá esa ventana y volvé a intentar.",
                    )
                    .show();
                Ok(())
            }
        };
    }

    let incoming_queue = incoming::new_queue();
    incoming::serve(&socket_path, incoming_queue.clone())
        .with_context(|| format!("no se pudo abrir {}", socket_path.display()))?;
    let _socket_guard = incoming::SocketGuard::new(socket_path);
    incoming::push(&incoming_queue, launch_items);

    // Regenera el .desktop si la opción está activa, para que apunte al binario actual.
    if let Err(err) = settings::apply_autostart(settings.autostart) {
        tracing::warn!("no se pudo actualizar el autostart: {err:#}");
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("tiny-torrent")
        .enable_all()
        .build()
        .context("no se pudo crear el runtime de tokio")?;

    let session = runtime
        .block_on(async {
            let options = engine::session_options(&settings, &paths.session_dir);
            Session::new_with_opts(settings.download_dir.clone(), options).await
        })
        .context("no se pudo iniciar la sesión de torrents")?;

    let runtime_handle = runtime.handle().clone();

    let [window_width, window_height] = settings.window_size;
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Tiny Torrent")
            .with_app_id("tiny-torrent")
            .with_inner_size([
                window_width.clamp(940.0, 6000.0),
                window_height.clamp(600.0, 4000.0),
            ])
            .with_min_inner_size([940.0, 600.0])
            .with_icon(theme::app_icon()),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "tiny-torrent",
        native_options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx, settings.theme);
            Ok(Box::new(app::TinyTorrentApp::new(
                cc,
                session,
                runtime_handle,
                incoming_queue,
                paths,
                settings,
                launch_hidden,
                x11_backend,
            )))
        }),
    )
    .map_err(|err| anyhow::anyhow!("error de eframe: {err}"))?;

    // Mantener vivos el runtime y el lock hasta acá.
    drop(lock_file);
    drop(runtime);

    Ok(())
}

/// Wayland no permite ocultar una ventana (winit no puede desmapearla), así que
/// en una sesión Wayland usamos X11/XWayland, donde `Visible(false)` sí funciona.
/// `TINY_TORRENT_NATIVE_WAYLAND=1` mantiene Wayland nativo a cambio de que cerrar
/// solo minimice la ventana.
fn prepare_backend() -> bool {
    #[cfg(target_os = "linux")]
    {
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        let has_x11 = std::env::var_os("DISPLAY").is_some();
        let native_wayland = std::env::var_os("TINY_TORRENT_NATIVE_WAYLAND").is_some();

        if has_wayland && has_x11 && !native_wayland {
            // winit 0.30 elige Wayland si esta variable existe.
            std::env::remove_var("WAYLAND_DISPLAY");
            tracing::info!(
                "usando X11/XWayland: Wayland no permite ocultar la ventana a la bandeja"
            );
            return true;
        }

        has_x11 && !has_wayland
    }

    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn,tiny_torrent=info,librqbit=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .try_init();
}
