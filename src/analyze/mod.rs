//! Analizador local de metadata y riesgo para el diálogo de agregar.
//!
//! Es **heurístico**: mira únicamente el nombre del torrent, las rutas y los
//! tamaños que vienen en el info-dictionary (BEP 3). No descarga nada, no mira
//! bytes, no abre archivos comprimidos y no detecta malware. Un reporte "bajo"
//! solo significa que no encontramos señales en los nombres: no es una
//! garantía ni reemplaza un análisis de malware. Un `.torrent` no trae el contenido,
//! así que la ausencia de hallazgos no prueba que el contenido sea confiable.
//!
//! El puntaje es una ayuda de interfaz, no una verdad. Un hallazgo crítico
//! (path traversal o ruta absoluta) fuerza `RiskLevel::High` sin importar el
//! total. `RiskLevel::Unknown` se reserva para torrents sin lista de archivos
//! (metadata incompleta), no para "no encontramos nada".

/// Nivel de riesgo que se muestra en la interfaz.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Unknown,
}

impl RiskLevel {
    /// Texto corto para el badge.
    pub fn label(self) -> &'static str {
        match self {
            RiskLevel::Low => "Riesgo bajo",
            RiskLevel::Medium => "Revisar",
            RiskLevel::High => "Riesgo alto",
            RiskLevel::Unknown => "No verificable",
        }
    }

    /// Explicación honesta de qué significa el nivel.
    pub fn description(self) -> &'static str {
        match self {
            RiskLevel::Low => {
                "Miramos nombres, rutas y tamaños; no el contenido. Sin señales en la metadata."
            }
            RiskLevel::Medium => {
                "Hay señales que conviene revisar antes de descargar. Puede ser legítimo."
            }
            RiskLevel::High => {
                "Encontramos señales fuertes de riesgo. Revisá los archivos antes de continuar."
            }
            RiskLevel::Unknown => {
                "No hay una lista de archivos para analizar. El contenido no se puede revisar antes de descargar."
            }
        }
    }

    pub fn is_high(self) -> bool {
        matches!(self, RiskLevel::High)
    }
}

/// Gravedad de un hallazgo individual (independiente del nivel final).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Low => "Bajo",
            Severity::Medium => "Medio",
            Severity::High => "Alto",
            Severity::Critical => "Crítico",
        }
    }
}

/// Un hallazgo concreto. `file` es `None` cuando aplica a todo el torrent
/// (por ejemplo, un nombre que no coincide con las rutas).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub code: &'static str,
    pub severity: Severity,
    pub file: Option<String>,
    pub message: String,
}

/// Resultado del análisis de metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskReport {
    pub level: RiskLevel,
    pub score: u32,
    pub findings: Vec<Finding>,
    pub total_files: usize,
    pub total_bytes: u64,
    pub executables: usize,
    pub archives: usize,
}

impl Default for RiskReport {
    fn default() -> Self {
        Self {
            level: RiskLevel::Unknown,
            score: 0,
            findings: Vec::new(),
            total_files: 0,
            total_bytes: 0,
            executables: 0,
            archives: 0,
        }
    }
}

impl RiskReport {
    /// `true` si el diálogo debe pedir una confirmación extra.
    pub fn needs_ack(&self) -> bool {
        self.level.is_high()
    }
}

/// Un archivo tal como viene en el `.torrent`: solo ruta y tamaño.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub len: u64,
}

impl FileEntry {
    pub fn new(path: impl Into<String>, len: u64) -> Self {
        Self {
            path: path.into(),
            len,
        }
    }
}

/// Extremos del puntaje (el detalle está en `ENTREGA.md`).
const HIGH_SCORE: u32 = 60;
const MEDIUM_SCORE: u32 = 25;
/// Umbral de "muchos archivos" (datasets, backups y repacks lo superan).
const MANY_FILES: usize = 10_000;

/// Extensiones que ejecutan código o abren un intérprete. Incluye scripts y
/// paquetes instalables: la metadata no alcanza para distinguir una app
/// legítima de malware, por eso el hallazgo es de severidad media.
pub const EXECUTABLE_EXTS: &[&str] = &[
    "exe", "msi", "msix", "appx", "com", "scr", "pif", "bat", "cmd", "ps1", "psm1", "psd1",
    "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "cpl", "msc", "jar", "apk", "dex", "elf",
    "sh", "bash", "zsh", "fish", "csh", "ksh", "py", "pyw", "pl", "rb", "run", "appimage",
    "deb", "rpm", "pkg", "dmg", "lnk", "dll", "reg",
];

/// Extensiones "inocentes" que se usan para detectar el disfraz típico
/// `foto.jpg.exe` o `documento.pdf.lnk`.
const INNOCUOUS_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "svg", "heic", "avif", "raw",
    "pdf", "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "odt", "ods",
    "odp", "txt", "md", "rtf", "csv", "epub", "mobi", "azw3", "cbz", "cbr", "mp3", "flac",
    "ogg", "opus", "m4a", "aac", "wav", "wma", "mp4", "mkv", "avi", "mov", "webm", "m4v",
    "wmv", "mpg", "mpeg", "m2ts", "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst",
    "iso", "img", "json", "xml", "html", "htm", "log", "nfo",
];

/// Documentos que pueden traer macros.
const MACRO_EXTS: &[&str] = &[
    "docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppam", "sldm",
];

/// Archivos comprimidos (incluye los compuestos tipo `.tar.gz` porque la
/// extensión final es `gz`). No incluye `.iso`: puede ser un juego o un
/// instalador de sistema, no necesariamente un comprimido.
const ARCHIVE_EXTS: &[&str] = &[
    "zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "lz4", "cab",
];

/// Analiza la metadata de un torrent. Función pura: no toca disco ni red.
pub fn analyze_torrent(name: &str, files: &[FileEntry]) -> RiskReport {
    let total_files = files.len();
    let total_bytes = files
        .iter()
        .fold(0u64, |acc, file| acc.saturating_add(file.len));

    if files.is_empty() {
        return RiskReport {
            total_files,
            total_bytes,
            ..RiskReport::default()
        };
    }

    let mut hits = Hits::default();
    let mut executables = 0usize;
    let mut archives = 0usize;

    if has_control_or_bidi(name) {
        hits.add("control_chars", Severity::High, 40, None);
    }

    for file in files {
        let path = file.path.as_str();

        if has_traversal(path) {
            hits.add("traversal", Severity::Critical, 50, Some(path));
        }
        if is_absolute_path(path) {
            hits.add("absolute_path", Severity::Critical, 50, Some(path));
        }
        if has_control_or_bidi(path) {
            hits.add("control_chars", Severity::High, 40, Some(path));
        }
        if has_double_extension(path) {
            hits.add("double_extension", Severity::High, 40, Some(path));
        }
        if is_executable_path(path) {
            executables += 1;
            hits.add("executable", Severity::Medium, 25, Some(path));
        }
        if is_macro_document(path) {
            hits.add("macro_document", Severity::Medium, 25, Some(path));
        }
        if is_archive(path) {
            archives += 1;
            hits.add("archive", Severity::Low, 8, Some(path));
        }
        if is_hidden_path(path) {
            hits.add("hidden_file", Severity::Low, 5, Some(path));
        }
        if file.len == 0 {
            hits.add("zero_byte", Severity::Low, 2, Some(path));
        }
        // Las rutas absolutas ya tienen su propio hallazgo crítico.
        if path.contains('\\') && !is_absolute_path(path) {
            hits.add("backslash_path", Severity::Medium, 10, Some(path));
        }
    }

    if files.len() == 1 && is_executable_path(&files[0].path) {
        hits.add(
            "single_executable",
            Severity::High,
            35,
            Some(&files[0].path),
        );
    }

    if files.len() > MANY_FILES {
        hits.add("many_files", Severity::Low, 5, None);
    }

    if !name_matches_paths(name, files) {
        hits.add("name_mismatch", Severity::Low, 8, None);
    }

    hits.sort();

    let mut score = 0u32;
    let mut findings = Vec::with_capacity(hits.items.len());
    for hit in hits.items {
        score = score.saturating_add(hit.points);
        findings.push(Finding {
            code: hit.code,
            severity: hit.severity,
            file: hit.files.first().cloned(),
            message: finding_message(hit.code, hit.files.len(), name),
        });
    }

    let critical = findings
        .iter()
        .any(|finding| finding.severity == Severity::Critical);
    let level = if critical || score >= HIGH_SCORE {
        RiskLevel::High
    } else if score >= MEDIUM_SCORE {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    };

    RiskReport {
        level,
        score,
        findings,
        total_files,
        total_bytes,
        executables,
        archives,
    }
}

/// Reemplaza caracteres de control y de dirección para poder mostrarlos sin
/// que desordenen el texto de la interfaz.
pub fn safe_display(text: &str) -> String {
    text.chars()
        .map(|c| if is_control_or_bidi(c) { '\u{FFFD}' } else { c })
        .collect()
}

/// `true` si la extensión final es de ejecutable o script.
pub fn is_executable_path(path: &str) -> bool {
    extension(path)
        .map(|ext| EXECUTABLE_EXTS.contains(&ext.as_str()))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Reglas internas
// ---------------------------------------------------------------------------

struct Hit {
    code: &'static str,
    severity: Severity,
    points: u32,
    files: Vec<String>,
}

#[derive(Default)]
struct Hits {
    items: Vec<Hit>,
}

impl Hits {
    /// Agrega un hallazgo. El puntaje y la severidad se cuentan una sola vez
    /// por código; las rutas se acumulan como muestra y para el conteo.
    fn add(
        &mut self,
        code: &'static str,
        severity: Severity,
        points: u32,
        file: Option<&str>,
    ) {
        if let Some(hit) = self.items.iter_mut().find(|hit| hit.code == code) {
            if let Some(file) = file {
                hit.files.push(file.to_owned());
            }
            return;
        }
        self.items.push(Hit {
            code,
            severity,
            points,
            files: file.map(str::to_owned).into_iter().collect(),
        });
    }

    fn sort(&mut self) {
        self.items.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then_with(|| b.points.cmp(&a.points))
                .then_with(|| a.code.cmp(b.code))
        });
    }
}

fn finding_message(code: &str, count: usize, torrent_name: &str) -> String {
    let extra = if count > 1 {
        format!(" ({count} archivos)")
    } else {
        String::new()
    };
    match code {
        "traversal" => format!(
            "Ruta con «..» o componentes que podrían salir de la carpeta de descarga{extra}."
        ),
        "absolute_path" => format!(
            "Ruta absoluta: el torrent intentaría escribir fuera de la carpeta elegida{extra}."
        ),
        "control_chars" => {
            "El nombre tiene caracteres de control o de dirección (RTL) que pueden ocultar la \
             extensión real."
                .to_owned()
        }
        "double_extension" => format!(
            "Doble extensión: un archivo parece un documento o video pero termina en ejecutable{extra}."
        ),
        "executable" => format!("Incluye ejecutables o scripts{extra}."),
        "single_executable" => {
            "El torrent es un único ejecutable: no hay otros archivos que lo acompañen.".to_owned()
        }
        "macro_document" => format!("Incluye documentos con macros habilitadas{extra}."),
        "archive" => format!(
            "Incluye archivos comprimidos; no se puede ver qué contienen sin descargar{extra}."
        ),
        "hidden_file" => {
            format!("Incluye archivos ocultos (componentes que empiezan con punto){extra}.")
        }
        "many_files" => "El torrent tiene más de 10.000 archivos.".to_owned(),
        "name_mismatch" => format!(
            "El nombre «{}» no coincide con las rutas de los archivos.",
            safe_display(torrent_name)
        ),
        "zero_byte" => format!("Hay archivos de 0 bytes{extra}."),
        "backslash_path" => format!(
            "Usa barras invertidas o separadores mezclados en las rutas{extra}."
        ),
        _ => "Hallazgo de riesgo.".to_owned(),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn extension(path: &str) -> Option<String> {
    let name = file_name(path);
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        // `.env` es un archivo oculto, no un archivo con extensión.
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

fn has_double_extension(path: &str) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if !EXECUTABLE_EXTS.contains(&ext) {
        return false;
    }
    let Some((_, previous)) = stem.rsplit_once('.') else {
        return false;
    };
    INNOCUOUS_EXTS.contains(&previous)
}

fn is_macro_document(path: &str) -> bool {
    extension(path)
        .map(|ext| MACRO_EXTS.contains(&ext.as_str()))
        .unwrap_or(false)
}

fn is_archive(path: &str) -> bool {
    extension(path)
        .map(|ext| ARCHIVE_EXTS.contains(&ext.as_str()))
        .unwrap_or(false)
}

fn has_traversal(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|component| component == ".." || component == ".")
}

fn is_absolute_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
}

fn is_hidden_path(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|component| component.len() > 1 && component.starts_with('.') && component != "..")
}

fn is_control_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{0000}'..='\u{001F}'
            | '\u{007F}'..='\u{009F}'
            | '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

fn has_control_or_bidi(text: &str) -> bool {
    text.chars().any(is_control_or_bidi)
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Tokens distintivos del nombre: alfanuméricos, de 4 caracteres o más y con
/// al menos una letra. Evita que "2024", "1080p" o "the" hagan coincidir
/// cualquier cosa con cualquier cosa.
fn name_tokens(name: &str) -> Vec<String> {
    name.split(|c: char| !c.is_alphanumeric())
        .map(|token| token.to_lowercase())
        .filter(|token| {
            token.chars().count() >= 4 && token.chars().any(|c| c.is_alphabetic())
        })
        .collect()
}

fn name_matches_paths(name: &str, files: &[FileEntry]) -> bool {
    let target = normalize(name);
    if target.chars().count() < 3 {
        // Sin un nombre útil no podemos afirmar que no coincida.
        return true;
    }
    let tokens = name_tokens(name);

    files.iter().any(|file| {
        let full = normalize(&file.path);
        if full.contains(&target) {
            return true;
        }
        if let Some(root) = file.path.split(['/', '\\']).next() {
            let root = normalize(root);
            if !root.is_empty() && (root == target || root.contains(&target) || target.contains(&root)) {
                return true;
            }
        }
        tokens.iter().any(|token| full.contains(token))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(paths: &[(&str, u64)]) -> Vec<FileEntry> {
        paths
            .iter()
            .map(|(path, len)| FileEntry::new(*path, *len))
            .collect()
    }

    fn has(report: &RiskReport, code: &str) -> bool {
        report.findings.iter().any(|finding| finding.code == code)
    }

    #[test]
    fn detects_path_traversal_as_critical() {
        let report = analyze_torrent(
            "paquete",
            &entries(&[("paquete/../../.ssh/authorized_keys", 120)]),
        );
        assert!(has(&report, "traversal"));
        assert_eq!(report.level, RiskLevel::High);
        assert!(report.score >= 50);
    }

    #[test]
    fn detects_absolute_paths() {
        for path in ["/etc/passwd", "C:\\Windows\\System32\\evil.exe", "\\\\servidor\\share\\x"] {
            let report = analyze_torrent("x", &entries(&[(path, 10)]));
            assert!(
                has(&report, "absolute_path"),
                "no detectó la ruta absoluta {path}"
            );
            assert_eq!(report.level, RiskLevel::High);
        }
    }

    #[test]
    fn detects_double_extension_but_not_tar_gz() {
        let report = analyze_torrent(
            "fotos",
            &entries(&[("fotos/vacaciones.jpg.exe", 10), ("fotos/doc.pdf.lnk", 10)]),
        );
        assert!(has(&report, "double_extension"));
        assert_eq!(report.level, RiskLevel::High);

        let compressed = analyze_torrent(
            "backup",
            &entries(&[("backup/backup.tar.gz", 10), ("backup/fotos.tar.gz", 10)]),
        );
        assert!(!has(&compressed, "double_extension"));
        assert!(has(&compressed, "archive"));
        assert_eq!(compressed.level, RiskLevel::Low);
    }

    #[test]
    fn detects_rtl_override() {
        let report = analyze_torrent(
            "factura",
            &entries(&[("factura/factura\u{202E}exe.pdf", 100)]),
        );
        assert!(has(&report, "control_chars"));
        assert_eq!(report.score, 40);
        assert_eq!(report.level, RiskLevel::Medium);
        assert!(safe_display("a\u{202E}b").contains('\u{FFFD}'));
    }

    #[test]
    fn single_executable_is_high() {
        let report = analyze_torrent("instalador", &entries(&[("instalador/setup.exe", 1024)]));
        assert!(has(&report, "single_executable"));
        assert!(has(&report, "executable"));
        assert_eq!(report.executables, 1);
        assert_eq!(report.score, 60);
        assert_eq!(report.level, RiskLevel::High);
        assert!(report.needs_ack());
    }

    #[test]
    fn many_text_files_and_one_video_is_low() {
        let mut files = Vec::new();
        for i in 0..200 {
            files.push(FileEntry::new(format!("Pelicula/notas/nota-{i:03}.txt"), 120));
        }
        files.push(FileEntry::new("Pelicula/pelicula.mkv", 8 * 1024 * 1024 * 1024));

        let report = analyze_torrent("Pelicula", &files);
        assert_eq!(report.total_files, 201);
        assert_eq!(report.score, 0, "hallazgos: {:?}", report.findings);
        assert_eq!(report.level, RiskLevel::Low);
        assert!(!report.needs_ack());
    }

    #[test]
    fn clean_torrent_is_low() {
        let report = analyze_torrent(
            "Vacaciones",
            &entries(&[
                ("Vacaciones/playa.jpg", 3_000_000),
                ("Vacaciones/montana.png", 4_000_000),
                ("Vacaciones/notas.txt", 800),
            ]),
        );
        assert_eq!(report.level, RiskLevel::Low);
        assert_eq!(report.score, 0);
        assert!(report.findings.is_empty());
        assert_eq!(report.total_bytes, 7_000_800);
    }

    #[test]
    fn empty_torrent_is_unknown() {
        let report = analyze_torrent("sin-archivos", &[]);
        assert_eq!(report.level, RiskLevel::Unknown);
        assert_eq!(report.total_files, 0);
        assert_eq!(report.score, 0);
    }

    #[test]
    fn hidden_zero_byte_and_many_files() {
        let mut files = vec![FileEntry::new("serie/.oculto.txt", 0)];
        for i in 0..10_001 {
            files.push(FileEntry::new(format!("serie/capitulo-{i}.txt"), 1));
        }
        let report = analyze_torrent("serie", &files);
        assert!(has(&report, "hidden_file"));
        assert!(has(&report, "zero_byte"));
        assert!(has(&report, "many_files"));
        assert_eq!(report.level, RiskLevel::Low);
    }
}
