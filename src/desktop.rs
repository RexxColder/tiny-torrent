//! Integración con el menú de aplicaciones (XDG .desktop + iconos hicolor).
//!
//! La app no depende de un script externo: con `tiny-torrent --install-desktop`
//! escribe la entrada del menú apuntando al binario actual y copia los iconos
//! embebidos a `~/.local/share/icons/hicolor`.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::{Context, Result};
use directories::BaseDirs;

const DESKTOP_FILE: &str = "tiny-torrent.desktop";
pub const ICON_NAME: &str = "tiny-torrent-app";

/// Iconos embebidos (tamaño en px, bytes PNG).
const ICONS: &[(u32, &[u8])] = &[
    (16, include_bytes!("../assets/icons/tiny-torrent-16.png")),
    (24, include_bytes!("../assets/icons/tiny-torrent-24.png")),
    (32, include_bytes!("../assets/icons/tiny-torrent-32.png")),
    (48, include_bytes!("../assets/icons/tiny-torrent-48.png")),
    (64, include_bytes!("../assets/icons/tiny-torrent-64.png")),
    (128, include_bytes!("../assets/icons/tiny-torrent-128.png")),
    (256, include_bytes!("../assets/icons/tiny-torrent-256.png")),
    (512, include_bytes!("../assets/icons/tiny-torrent-512.png")),
];

const ICON_SVG: &[u8] = include_bytes!("../assets/icons/tiny-torrent.svg");

pub struct Installed {
    pub desktop_file: PathBuf,
    pub icons_dir: PathBuf,
}

/// Ruta del ejecutable que debe usarse al lanzar la app desde el menú/autostart.
///
/// Dentro de un AppImage, `current_exe()` apunta al montaje temporal; en ese caso
/// usamos `$APPIMAGE`, que es la ruta real del archivo AppImage.
pub fn launch_path() -> Result<PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE") {
        let path = PathBuf::from(&appimage);
        if !appimage.is_empty() {
            return Ok(path);
        }
    }
    std::env::current_exe().context("no se pudo determinar el binario actual")
}

/// Instala (o actualiza) la entrada del menú y los iconos para el usuario actual.
pub fn install() -> Result<Installed> {
    let dirs = BaseDirs::new().context("no se pudo determinar el home del usuario")?;
    let data_dir = dirs.data_dir();
    let apps_dir = data_dir.join("applications");
    let icons_dir = data_dir.join("icons/hicolor");

    fs::create_dir_all(&apps_dir)
        .with_context(|| format!("no se pudo crear {}", apps_dir.display()))?;

    let mut changed = false;

    for &(size, bytes) in ICONS {
        let dir = icons_dir.join(format!("{size}x{size}/apps"));
        fs::create_dir_all(&dir)
            .with_context(|| format!("no se pudo crear {}", dir.display()))?;
        changed |= write_if_changed(&dir.join(format!("{ICON_NAME}.png")), bytes)?;
    }

    let scalable = icons_dir.join("scalable/apps");
    fs::create_dir_all(&scalable)
        .with_context(|| format!("no se pudo crear {}", scalable.display()))?;
    changed |= write_if_changed(&scalable.join(format!("{ICON_NAME}.svg")), ICON_SVG)?;

    let exe = launch_path()?;
    let desktop = desktop_entry(&exe);
    let desktop_file = apps_dir.join(DESKTOP_FILE);
    changed |= write_if_changed(&desktop_file, desktop.as_bytes())?;

    if changed {
        refresh_caches(&apps_dir, &icons_dir);
    }

    Ok(Installed {
        desktop_file,
        icons_dir,
    })
}

/// Genera el contenido del `.desktop`. Separado para poder testearlo sin tocar
/// el home del usuario.
///
/// `application/x-bittorrent` es el tipo MIME de facto de los archivos
/// `.torrent`: se mantiene para que el gestor de archivos los abra con la app.
fn desktop_entry(exe: &Path) -> String {
    let exec = quote_exec(exe);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Tiny Torrent\n\
         Name[es]=Tiny Torrent\n\
         GenericName=Torrent Client\n\
         GenericName[es]=Cliente de torrents\n\
         Comment=A tiny, hackable torrent client with a Material UI and three color themes\n\
         Comment[es]=Cliente de torrents mínimo con interfaz Material y tres temas\n\
         Exec={exec} %U\n\
         Icon={ICON_NAME}\n\
         Terminal=false\n\
         Categories=Network;FileTransfer;P2P;\n\
         Keywords=torrent;magnet;p2p;\n\
         Keywords[es]=torrent;magnet;p2p;\n\
         MimeType=x-scheme-handler/magnet;application/x-bittorrent;\n\
         StartupNotify=true\n\
         StartupWMClass=tiny-torrent\n\
         SingleMainWindow=true\n"
    )
}

/// Cita la ruta para la clave `Exec` según la spec Desktop Entry.
fn quote_exec(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let escaped = raw
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<bool> {
    if let Ok(existing) = fs::read(path) {
        if existing == bytes {
            return Ok(false);
        }
    }

    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, bytes).with_context(|| format!("no se pudo escribir {}", tmp.display()))?;
    fs::rename(&tmp, path)
        .with_context(|| format!("no se pudo mover {} a {}", tmp.display(), path.display()))?;
    Ok(true)
}

/// Refresca las cachés que usan KDE, GNOME y GTK. Si una herramienta no está,
/// seguimos: la entrada y los iconos ya quedaron en disco.
fn refresh_caches(apps_dir: &Path, icons_dir: &Path) {
    run("update-desktop-database", [apps_dir.as_os_str()]);
    run(
        "gtk-update-icon-cache",
        [
            OsStr::new("-f"),
            OsStr::new("-t"),
            icons_dir.as_os_str(),
        ],
    );
    run("kbuildsycoca6", [OsStr::new("--noincremental")]);
}

fn run<I, S>(program: &str, args: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let _ = std::process::Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_path_prefers_appimage_env() {
        let key = "APPIMAGE";
        let old = std::env::var_os(key);
        unsafe {
            // Seguro en este test de un solo hilo lógico: solo toca esta variable.
            std::env::set_var(key, "/tmp/Tiny Torrent.AppImage");
        }
        let path = launch_path().expect("ruta");
        unsafe {
            match old {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        assert_eq!(path, PathBuf::from("/tmp/Tiny Torrent.AppImage"));
    }

    #[test]
    fn desktop_entry_has_name_icon_and_mime_types() {
        let entry = desktop_entry(Path::new("/usr/local/bin/tiny-torrent"));
        assert!(entry.contains("Name=Tiny Torrent"));
        assert!(entry.contains("Icon=tiny-torrent-app"));
        assert!(entry.contains("StartupWMClass=tiny-torrent"));
        assert!(entry.contains("MimeType=x-scheme-handler/magnet;application/x-bittorrent;"));
        assert!(entry.contains("Exec=\"/usr/local/bin/tiny-torrent\" %U"));
    }

    #[test]
    fn desktop_entry_quotes_paths_with_spaces() {
        let entry = desktop_entry(Path::new("/home/una persona/bin/tiny-torrent"));
        assert!(entry.contains("Exec=\"/home/una persona/bin/tiny-torrent\" %U"));
    }

    #[test]
    fn embedded_pngs_match_their_sizes() {
        for &(size, bytes) in ICONS {
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "no es PNG");
            let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
            assert_eq!((width, height), (size, size));
        }
        assert!(ICON_SVG.starts_with(b"<svg"));
    }
}
