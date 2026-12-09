use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context;
use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};

use crate::theme::ThemeChoice;

/// User-facing configuration, persisted as JSON in the XDG config dir.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: PathBuf,
    /// Paleta de colores. El tema Crema es el predeterminado.
    #[serde(default)]
    pub theme: ThemeChoice,
    /// 0 means "pick a random free port at startup".
    pub listen_port: u16,
    pub dht_enabled: bool,
    /// KiB per second. 0 means unlimited.
    pub download_limit_kib: u32,
    pub upload_limit_kib: u32,
    /// Tamaño de la ventana en puntos lógicos (ancho, alto).
    #[serde(default = "default_window_size")]
    pub window_size: [f32; 2],
    /// Crear una entrada de autostart al iniciar sesión (desactivado por defecto).
    #[serde(default)]
    pub autostart: bool,
    /// Al cerrar la ventana, seguir descargando en segundo plano (activado por defecto).
    #[serde(default = "default_true")]
    pub background_on_close: bool,
}

fn default_true() -> bool {
    true
}

fn default_window_size() -> [f32; 2] {
    [1240.0, 800.0]
}

impl Default for Settings {
    fn default() -> Self {
        let user_dirs = UserDirs::new();
        let download_dir = user_dirs
            .as_ref()
            .and_then(|u| u.download_dir().map(Path::to_path_buf))
            .or_else(|| user_dirs.as_ref().map(|u| u.home_dir().join("Descargas")))
            .unwrap_or_else(|| PathBuf::from("."));

        Self {
            download_dir,
            theme: ThemeChoice::Cream,
            listen_port: 0,
            dht_enabled: true,
            download_limit_kib: 0,
            upload_limit_kib: 0,
            window_size: default_window_size(),
            autostart: false,
            background_on_close: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(settings) => settings,
                Err(err) => {
                    tracing::warn!(
                        "no se pudo leer {}: {err}; se usan los valores por defecto",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                tracing::warn!(
                    "no se pudo abrir {}: {err}; se usan los valores por defecto",
                    path.display()
                );
                Self::default()
            }
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("no se pudo crear {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)
            .with_context(|| format!("no se pudo escribir {}", tmp.display()))?;
        fs::rename(&tmp, path)
            .with_context(|| format!("no se pudo mover {} a {}", tmp.display(), path.display()))?;
        Ok(())
    }
}

/// All the on-disk locations the app needs.
#[derive(Clone, Debug)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub session_dir: PathBuf,
    pub settings_file: PathBuf,
}

impl AppPaths {
    pub fn discover() -> anyhow::Result<Self> {
        let project = ProjectDirs::from("io", "tiny-torrent", "tiny-torrent")
            .context("no se pudo determinar el directorio de configuración")?;
        let config_dir = project.config_dir().to_path_buf();
        let data_dir = project.data_dir().to_path_buf();
        let session_dir = data_dir.join("session");

        fs::create_dir_all(&config_dir)
            .with_context(|| format!("no se pudo crear {}", config_dir.display()))?;
        fs::create_dir_all(&session_dir)
            .with_context(|| format!("no se pudo crear {}", session_dir.display()))?;

        Ok(Self {
            settings_file: config_dir.join("settings.json"),
            data_dir,
            session_dir,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_theme_is_cream() {
        assert_eq!(Settings::default().theme, ThemeChoice::Cream);
    }

    #[test]
    fn old_settings_without_theme_use_cream() {
        let settings: Settings = serde_json::from_str("{}").expect("JSON vacío válido");
        assert_eq!(settings.theme, ThemeChoice::Cream);

        let settings: Settings =
            serde_json::from_str(r#"{"theme":"white"}"#).expect("tema válido");
        assert_eq!(settings.theme, ThemeChoice::White);
    }

    #[test]
    fn expands_tilde_paths() {
        let home = directories::BaseDirs::new().expect("home").home_dir().to_path_buf();
        assert_eq!(expand_path("~"), home);
        assert_eq!(expand_path("~/Descargas"), home.join("Descargas"));
        assert_eq!(expand_path("/tmp/x"), PathBuf::from("/tmp/x"));
    }
}

/// Expande `~` y `~/...` y devuelve la ruta tal cual si no es un atajo.
pub fn expand_path(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        if let Some(dirs) = directories::BaseDirs::new() {
            return dirs.home_dir().to_path_buf();
        }
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(dirs) = directories::BaseDirs::new() {
            return dirs.home_dir().join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Ruta del `.desktop` de autostart del usuario (`~/.config/autostart/...`).
pub fn autostart_file() -> Option<PathBuf> {
    directories::BaseDirs::new()
        .map(|dirs| dirs.config_dir().join("autostart/tiny-torrent.desktop"))
}

/// Crea o elimina la entrada de autostart. Se llama al guardar los ajustes y al
/// arrancar, para que el `Exec` apunte siempre al binario actual.
pub fn apply_autostart(enabled: bool) -> anyhow::Result<()> {
    let path = autostart_file().context("no se pudo determinar ~/.config")?;

    if !enabled {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("no se pudo borrar {}", path.display()));
            }
        }
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("no se pudo crear {}", parent.display()))?;
    }
    let exe = std::env::current_exe().context("no se pudo determinar el binario actual")?;
    let exec = exe.to_string_lossy().replace('"', "\\\"");
    let contents = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Tiny Torrent\n\
         Comment=Cliente de torrents mínimo con interfaz Material\n\
         Exec=\"{exec}\" --minimized\n\
         Icon=tiny-torrent\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n\
         StartupNotify=false\n"
    );
    let tmp = path.with_extension("desktop.tmp");
    fs::write(&tmp, contents)
        .with_context(|| format!("no se pudo escribir {}", tmp.display()))?;
    fs::rename(&tmp, &path)
        .with_context(|| format!("no se pudo mover {} a {}", tmp.display(), path.display()))?;
    Ok(())
}
