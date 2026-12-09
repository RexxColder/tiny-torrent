//! Búsqueda de torrents en fuentes externas configuradas por el usuario.
//!
//! Tiny Torrent no incluye un índice ni un crawler: solo consulta endpoints
//! Torznab/Newznab (Jackett, Prowlarr, Bitmagnet local, etc.). Todo está
//! apagado por defecto y las consultas salen únicamente cuando el usuario
//! escribe una búsqueda.

pub mod torznab;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// Categoría de contenido que mostramos en los filtros de la vista Buscar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Category {
    Apps,
    Images,
    Videos,
    Music,
    Documents,
    Compressed,
    Games,
    Other,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Apps,
        Category::Images,
        Category::Videos,
        Category::Music,
        Category::Documents,
        Category::Compressed,
        Category::Games,
        Category::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Apps => "Apps",
            Category::Images => "Imágenes",
            Category::Videos => "Videos",
            Category::Music => "Música",
            Category::Documents => "Documentos",
            Category::Compressed => "Comprimidos",
            Category::Games => "Juegos",
            Category::Other => "Otros",
        }
    }

    /// Mapeo de los IDs estándar de Newznab/Torznab.
    pub fn from_torznab(id: u32) -> Self {
        match id {
            4050 => Category::Games,
            1000..=1999 => Category::Games,
            2000..=2999 => Category::Videos,
            3000..=3999 => Category::Music,
            4000..=4999 => Category::Apps,
            5000..=5999 => Category::Videos,
            7000..=7999 => Category::Documents,
            _ => Category::Other,
        }
    }

    pub fn from_category_text(text: &str) -> Self {
        let text = text.to_ascii_lowercase();
        if text.contains("movie")
            || text.contains("tv")
            || text.contains("video")
            || text.contains("anime")
            || text.contains("documentary")
        {
            Category::Videos
        } else if text.contains("audio") || text.contains("music") || text.contains("musica") {
            Category::Music
        } else if text.contains("console") || text.contains("game") || text.contains("juego") {
            Category::Games
        } else if text.contains("book")
            || text.contains("comic")
            || text.contains("magazine")
            || text.contains("libro")
        {
            Category::Documents
        } else if text.contains("pc")
            || text.contains("mac")
            || text.contains("android")
            || text.contains("ios")
            || text.contains("app")
        {
            Category::Apps
        } else {
            Category::Other
        }
    }

    /// Heurística por extensión o palabras del título. Es solo una ayuda:
    /// la categoría de la fuente, cuando existe, tiene prioridad.
    pub fn from_title(title: &str) -> Self {
        let lower = title.to_ascii_lowercase();
        let ext = lower
            .rsplit_once('.')
            .map(|(_, ext)| {
                ext.chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
            })
            .unwrap_or_default();
        match ext.as_str() {
            "mp4" | "mkv" | "avi" | "mov" | "webm" | "m4v" | "wmv" | "flv" | "mpg" | "mpeg"
            | "ts" | "m2ts" | "vob" | "ogv" | "3gp" => Category::Videos,
            "mp3" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wav" | "wma" | "ape" | "mka"
            | "aiff" | "aif" => Category::Music,
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "avif"
            | "heic" => Category::Images,
            "pdf" | "epub" | "mobi" | "azw3" | "djvu" | "doc" | "docx" | "xls" | "xlsx"
            | "ppt" | "pptx" | "odt" | "ods" | "odp" | "txt" | "md" | "rtf" | "cbz"
            | "cbr" => Category::Documents,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "lz4" | "cab" => {
                Category::Compressed
            }
            "exe" | "msi" | "msix" | "appx" | "deb" | "rpm" | "pkg" | "dmg" | "appimage"
            | "apk" | "flatpak" | "snap" => Category::Apps,
            "iso" | "bin" | "cue" | "nsp" | "xci" | "wbfs" | "rvz" | "gcm" | "wad" | "rom" => {
                Category::Games
            }
            _ => {
                if lower.contains("1080p")
                    || lower.contains("720p")
                    || lower.contains("2160p")
                    || lower.contains("4k")
                    || lower.contains("bluray")
                    || lower.contains("webrip")
                {
                    Category::Videos
                } else {
                    Category::Other
                }
            }
        }
    }
}

/// Un resultado de búsqueda. No implica que el torrent sea seguro ni legal.
#[derive(Clone, Debug)]
pub struct SearchResult {
    pub title: String,
    pub source: String,
    pub size_bytes: Option<u64>,
    pub published: Option<String>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub category: Category,
    pub category_hint: Option<String>,
    pub magnet: Option<String>,
    pub torrent_url: Option<String>,
    pub details_url: Option<String>,
    pub infohash: Option<String>,
    pub password: Option<bool>,
}

impl SearchResult {
    /// URL que se pasa al diálogo de agregar (magnet o .torrent).
    pub fn add_url(&self) -> Option<&str> {
        self.magnet.as_deref().or(self.torrent_url.as_deref())
    }

    pub fn dedupe_key(&self) -> String {
        if let Some(hash) = &self.infohash {
            return format!("hash:{}", hash.to_ascii_lowercase());
        }
        if let Some(hash) = self.magnet.as_deref().and_then(magnet_infohash) {
            return format!("hash:{hash}");
        }
        format!("title:{}", self.title.to_ascii_lowercase())
    }
}

/// Fuente Torznab/Newznab configurada por el usuario.
#[derive(Clone, Debug)]
pub struct SearchSource {
    pub name: String,
    pub url: String,
}

impl SearchSource {
    /// Acepta `Nombre | URL` o solamente la URL. Ignora vacías y comentarios.
    pub fn parse_line(line: &str) -> Option<Self> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (name, url) = match line.split_once('|') {
            Some((name, url)) => (name.trim(), url.trim()),
            None => ("", line),
        };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return None;
        }
        let name = if name.is_empty() {
            reqwest::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "Fuente".to_owned())
        } else {
            name.to_owned()
        };
        Some(Self {
            name,
            url: url.to_owned(),
        })
    }
}

#[derive(Debug)]
pub enum SearchError {
    InvalidUrl,
    Network(String),
    Http(u16),
    Parse(String),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchError::InvalidUrl => write!(f, "URL de fuente inválida"),
            SearchError::Network(err) => write!(f, "error de red: {err}"),
            SearchError::Http(code) => write!(f, "HTTP {code}"),
            SearchError::Parse(err) => write!(f, "respuesta inválida: {err}"),
        }
    }
}

#[derive(Default)]
pub struct SearchOutcome {
    pub results: Vec<SearchResult>,
    pub errors: Vec<String>,
}

/// Consulta todas las fuentes en serie, deduplica y filtra por categoría.
/// No usa concurrencia para mantener el MVP simple y no saturar fuentes.
pub async fn search_all(
    client: &reqwest::Client,
    sources: &[SearchSource],
    query: &str,
    limit: usize,
    category: Option<Category>,
) -> SearchOutcome {
    let mut outcome = SearchOutcome::default();
    for source in sources {
        match torznab::search(client, source, query, limit).await {
            Ok(results) => outcome.results.extend(results),
            Err(err) => outcome.errors.push(format!(
                "{} [{}]: {err}",
                source.name,
                redact_url(&source.url)
            )),
        }
    }

    let mut seen = HashSet::new();
    outcome.results.retain(|result| seen.insert(result.dedupe_key()));
    if let Some(category) = category {
        outcome.results.retain(|result| result.category == category);
    }
    outcome.results.sort_by(|a, b| {
        b.seeders
            .unwrap_or(0)
            .cmp(&a.seeders.unwrap_or(0))
            .then_with(|| a.title.cmp(&b.title))
    });
    outcome.results.truncate(limit);
    outcome
}

/// Si el texto es un magnet o un infohash, devuelve el magnet para agregarlo
/// directo sin consultar fuentes.
pub fn direct_magnet(query: &str) -> Option<String> {
    let query = query.trim();
    if query.starts_with("magnet:?") {
        return Some(query.to_owned());
    }
    if query.len() == 40 && query.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!(
            "magnet:?xt=urn:btih:{}",
            query.to_ascii_lowercase()
        ));
    }
    if query.len() == 64 && query.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!(
            "magnet:?xt=urn:btih:{}",
            query.to_ascii_lowercase()
        ));
    }
    if query.len() == 32
        && query
            .chars()
            .all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
    {
        return Some(format!("magnet:?xt=urn:btih:{query}"));
    }
    None
}

pub fn magnet_infohash(magnet: &str) -> Option<String> {
    let (_, rest) = magnet.split_once("btih:")?;
    let hash: String = rest
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    if hash.len() == 40 || hash.len() == 64 {
        Some(hash.to_ascii_lowercase())
    } else {
        None
    }
}

/// Oculta claves en URLs antes de mostrarlas en errores o logs.
pub fn redact_url(url: &str) -> String {
    let Ok(mut parsed) = reqwest::Url::parse(url) else {
        return url.to_owned();
    };
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    parsed.set_query(None);
    {
        let mut query = parsed.query_pairs_mut();
        for (key, value) in pairs {
            if matches!(
                key.to_ascii_lowercase().as_str(),
                "apikey" | "api_key" | "passkey" | "token"
            ) {
                query.append_pair(&key, "***");
            } else {
                query.append_pair(&key, &value);
            }
        }
    }
    parsed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_source_lines() {
        let source = SearchSource::parse_line(
            "Jackett | http://127.0.0.1:9117/api/v2.0/indexers/all/results/torznab/api?apikey=x",
        )
        .expect("fuente válida");
        assert_eq!(source.name, "Jackett");
        assert!(source.url.starts_with("http://127.0.0.1:9117"));

        let source = SearchSource::parse_line("https://ejemplo.test/torznab").expect("URL sola");
        assert_eq!(source.name, "ejemplo.test");
        assert!(SearchSource::parse_line("ftp://no").is_none());
        assert!(SearchSource::parse_line("# comentario").is_none());
    }

    #[test]
    fn maps_categories() {
        assert_eq!(Category::from_torznab(2000), Category::Videos);
        assert_eq!(Category::from_torznab(5000), Category::Videos);
        assert_eq!(Category::from_torznab(3000), Category::Music);
        assert_eq!(Category::from_torznab(4050), Category::Games);
        assert_eq!(Category::from_torznab(7000), Category::Documents);
        assert_eq!(Category::from_title("Pelicula.2024.1080p.mkv"), Category::Videos);
        assert_eq!(Category::from_title("Disco.flac"), Category::Music);
        assert_eq!(Category::from_title("Libro.epub"), Category::Documents);
    }

    #[test]
    fn detects_direct_magnets() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            direct_magnet(hash),
            Some(format!("magnet:?xt=urn:btih:{hash}"))
        );
        assert!(direct_magnet("magnet:?xt=urn:btih:abc").is_some());
        assert!(direct_magnet("ubuntu iso").is_none());
    }

    #[test]
    fn redacts_api_keys() {
        let redacted = redact_url("http://127.0.0.1:9117/api?apikey=secreto&t=search");
        assert!(!redacted.contains("secreto"));
        assert!(redacted.contains("apikey=***"));
        assert!(redacted.contains("t=search"));
    }
}
