//! Pedidos externos: argumentos de la línea de comandos e instancias adicionales.
//!
//! La primera instancia se queda con el lock y escucha en un socket Unix. Las
//! siguientes le mandan los magnet, URLs o rutas que recibieron y se cierran.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Un pedido de agregar un torrent, o de traer la ventana al frente.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incoming {
    Url(String),
    File(PathBuf),
    Focus,
}

pub type IncomingQueue = Arc<Mutex<Vec<Incoming>>>;

pub fn new_queue() -> IncomingQueue {
    Arc::new(Mutex::new(Vec::new()))
}

pub fn push(queue: &IncomingQueue, items: impl IntoIterator<Item = Incoming>) {
    if let Ok(mut queue) = queue.lock() {
        queue.extend(items);
    }
}

/// Convierte los argumentos del proceso en pedidos entendibles.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Vec<Incoming> {
    args.into_iter().filter_map(|arg| classify(&arg)).collect()
}

pub(crate) fn classify(raw: &str) -> Option<Incoming> {
    let arg = raw.trim();
    if arg.is_empty() {
        return None;
    }

    let lower = arg.to_ascii_lowercase();
    if lower == "#focus" {
        return Some(Incoming::Focus);
    }
    if lower.starts_with("magnet:")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
    {
        return Some(Incoming::Url(arg.to_owned()));
    }
    if let Some(rest) = arg.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        return Some(Incoming::File(absolute(PathBuf::from(percent_decode(rest)))));
    }
    if lower.ends_with(".torrent") || Path::new(arg).exists() {
        return Some(Incoming::File(absolute(PathBuf::from(arg))));
    }
    None
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&path))
            .unwrap_or(path)
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Prende el servidor de instancia única. Reemplaza cualquier socket viejo.
pub fn serve(socket: &Path, queue: IncomingQueue) -> std::io::Result<()> {
    // Con el lock exclusivo tomado, un socket existente es basura de un cierre
    // anterior. Se borra para poder enlazar de nuevo.
    let _ = fs::remove_file(socket);

    let listener = UnixListener::bind(socket)?;
    std::thread::Builder::new()
        .name("tiny-torrent-ipc".to_owned())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut items = Vec::new();
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if let Some(item) = classify(&line) {
                        items.push(item);
                    }
                }
                if !items.is_empty() {
                    push(&queue, items);
                }
            }
        })?;

    Ok(())
}

/// Le manda pedidos a la instancia que ya está corriendo.
pub fn send_to_existing(socket: &Path, items: &[Incoming]) -> std::io::Result<()> {
    let mut last_error = None;

    // La otra instancia pudo haber tomado el lock pero todavía no abrió el socket.
    for _ in 0..10 {
        match UnixStream::connect(socket) {
            Ok(mut stream) => {
                for item in items {
                    let line = match item {
                        Incoming::Url(url) => url.clone(),
                        Incoming::File(path) => path.to_string_lossy().into_owned(),
                        Incoming::Focus => "#focus".to_owned(),
                    };
                    writeln!(stream, "{line}")?;
                }
                stream.flush()?;
                return Ok(());
            }
            Err(err) => {
                last_error = Some(err);
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    Err(last_error.unwrap_or_else(|| std::io::Error::other("no se pudo conectar al socket")))
}

/// Borra el socket al cerrar la app.
pub struct SocketGuard {
    path: PathBuf,
}

impl SocketGuard {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_urls_files_and_bad_input() {
        let items = parse_args(vec![
            "magnet:?xt=urn:btih:abc".into(),
            "https://example.com/a.torrent".into(),
            "file:///tmp/carpeta%20con%20espacios/a.torrent".into(),
            "no-es-nada".into(),
            "   ".into(),
            "#focus".into(),
        ]);

        assert_eq!(items.len(), 4);
        assert_eq!(items[0], Incoming::Url("magnet:?xt=urn:btih:abc".into()));
        assert_eq!(
            items[1],
            Incoming::Url("https://example.com/a.torrent".into())
        );
        assert_eq!(
            items[2],
            Incoming::File(PathBuf::from("/tmp/carpeta con espacios/a.torrent"))
        );
        assert_eq!(items[3], Incoming::Focus);
    }

    #[test]
    fn demo_prefix_is_decoded() {
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn ipc_roundtrip() {
        let root = std::env::temp_dir().join(format!(
            "tiny-torrent-ipc-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&root).unwrap();
        let socket = root.join("instance.sock");

        let queue = new_queue();
        serve(&socket, queue.clone()).unwrap();

        let items = vec![
            Incoming::Focus,
            Incoming::Url("magnet:?xt=urn:btih:def".into()),
            Incoming::File(PathBuf::from("/tmp/archivo.torrent")),
        ];
        send_to_existing(&socket, &items).unwrap();

        let mut received = Vec::new();
        for _ in 0..100 {
            received = queue.lock().unwrap().clone();
            if !received.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        assert_eq!(received, items);
        let _ = fs::remove_dir_all(&root);
    }
}
