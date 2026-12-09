# Tiny Torrent

<p align="center">
  <img src="docs/screenshots/hero.png" alt="Tiny Torrent: cliente de torrents minimalista para Linux" width="100%">
</p>

Cliente de torrents mínimo para Linux, escrito en Rust. Interfaz con acento Claude y tres
paletas (Crema por defecto, Oscura y Blanca), [egui](https://github.com/emilk/egui) y motor
[librqbit](https://github.com/ikatson/rqbit).

![versión](https://img.shields.io/badge/versi%C3%B3n-1.0.0-D97757)
![licencia](https://img.shields.io/badge/licencia-MIT-81C784)
![plataforma](https://img.shields.io/badge/plataforma-Linux-9AA3B1)

## Capturas

<p align="center">
  <img src="docs/screenshots/main.png" alt="Ventana principal con tres torrents" width="49%">
  <img src="docs/screenshots/add-files.png" alt="Diálogo para elegir archivos y carpeta de descarga" width="49%">
</p>
<p align="center">
  <img src="docs/screenshots/settings-themes.png" alt="Ajustes con los tres temas: Crema, Oscuro y Blanco" width="62%">
</p>

Capturas tomadas con torrents de demostración.

## Características

- Agregar torrents por enlace magnet, archivo `.torrent` o arrastrando el archivo a la ventana.
- Antes de empezar, muestra la lista de archivos del torrent para elegir cuáles descargar
  (todos marcados por defecto) y permite elegir la carpeta de descarga de ese torrent
  (por defecto, la configurada en Ajustes). El total se recalcula según la selección.
- Tres paletas con el mismo acento Claude: **Crema** (predeterminada), **Oscura** y
  **Blanca**. Se cambian desde Ajustes y la vista previa es inmediata.
- Abrir `magnet:` y `.torrent` desde el navegador o el gestor de archivos (integración XDG).
- Icono en la bandeja del sistema: mostrar la ventana o salir sin cortar las descargas.
- Al cerrar la ventana sigue en segundo plano (configurable); autostart opcional.
- Lista de torrents con progreso, velocidades, ETA, estado y cantidad de pares.
- Filtros laterales: todos, descargando, completados, en pausa y con errores.
- Búsqueda por nombre o info hash.
- Panel de detalles con cuatro pestañas:
  - **Resumen**: progreso, velocidades, ratio, estado, ruta de guardado.
  - **Archivos**: selección de archivos a descargar (aplicable en caliente).
  - **Pares**: conexiones activas con cliente, estado y tráfico.
  - **Trackers**: lista de trackers del torrent.
- Pausar y reanudar individual o masivamente.
- Quitar torrents, opcionalmente borrando los archivos descargados.
- Copiar enlace magnet o info hash al portapapeles.
- Abrir la carpeta de descarga desde la UI.
- Bandeja de avisos (snackbar) para confirmar acciones y mostrar errores.
- Animaciones suaves en barras de progreso, botones, diálogos y avisos.
- Persistencia de la sesión y de los ajustes entre reinicios (JSON + fastresume).
- DHT, UPnP, límites de subida/bajada y puerto de escucha configurables.
- Instancia única: no se pueden abrir dos ventanas sobre la misma sesión; los pedidos
  nuevos se pasan a la ventana abierta, que intenta traerse al frente.
- La app recuerda el tamaño de la ventana al cerrar.

### Segundo plano y autostart

- **Seguir en segundo plano al cerrar** (activado por defecto): la X de la ventana la
  oculta; las descargas continúan y el icono queda en la bandeja. Se vuelve con clic en el
  icono o con *Mostrar Tiny Torrent*.
- **Iniciar con el sistema** (desactivado por defecto): crea
  `~/.config/autostart/tiny-torrent.desktop` con `--minimized`, así arranca oculto en la
  bandeja. Al desactivarlo se borra esa entrada.
- Si no hay bandeja disponible, la app muestra la ventana al arrancar y cerrar termina el
  proceso, para no quedar inaccesible.
- `tiny-torrent --minimized` (o `--tray`) arranca directamente oculto.

#### Wayland

Winit no puede desmapear una ventana en Wayland (`set_visible(false)` es un no-op), así que
en una sesión Wayland con XWayland disponible la app arranca sobre X11 para que cerrar la
oculte de verdad. El icono de bandeja sigue siendo StatusNotifierItem por D-Bus.

Si preferís Wayland nativo, arrancá con `TINY_TORRENT_NATIVE_WAYLAND=1`: en ese modo cerrar
solo minimiza la ventana y se restaura desde la barra de tareas (el protocolo no permite
desminimizar ni ocultar desde la app).

## Compilar y ejecutar

Requisitos: Rust estable (probado con 1.100), dependencias de sistema para egui/glow
en Linux (X11 o Wayland + OpenGL). En Arch:

```bash
sudo pacman -S --needed base-devel cmake
```

Luego:

```bash
cd ~/Proyectos/tiny-torrent
source "$HOME/.cargo/env"
cargo build --release
./target/release/tiny-torrent
```

Para desarrollo:

```bash
cargo run
```

Si bajaste un release empaquetado (Linux x86_64), no hace falta compilar.

**AppImage (recomendada, portable):**

```bash
chmod +x Tiny-Torrent-1.0.0-x86_64.AppImage
./Tiny-Torrent-1.0.0-x86_64.AppImage
```

La AppImage incluye las bibliotecas que suelen variar entre distros (OpenSSL, brotli,
zstd) y fue compilada contra glibc 2.35, así que funciona en más sistemas que el tarball.

**Tarball:**

```bash
tar -xzf tiny-torrent-1.0.0-x86_64-linux.tar.gz
cd tiny-torrent-1.0.0-x86_64-linux
./install.sh
```

El script copia el binario a `~/.local/bin` y ejecuta `--install-desktop`.

También se pueden pasar torrents como argumentos:

```bash
tiny-torrent 'magnet:?xt=urn:btih:...'
tiny-torrent ~/Descargas/algo.torrent
```

Si ya hay una instancia abierta, el pedido se le pasa por un socket Unix y el segundo
proceso termina enseguida.

### Integración con el escritorio

La app instala su propia entrada de menú, el nombre **Tiny Torrent** y los iconos en todos
los tamaños (16–512 px + escalable):

```bash
./target/release/tiny-torrent --install-desktop
```

El comando escribe `~/.local/share/applications/tiny-torrent.desktop`, copia los iconos a
`~/.local/share/icons/hicolor/`, refresca las cachés y registra los handlers de `magnet:` y
`.torrent`. Volvé a correrlo si movés el binario, porque `Exec` guarda la ruta absoluta.

Los iconos fuente están en `assets/icons/` (SVG + PNG multi-tamaño).

Si ejecutás la AppImage y querés que aparezca en el menú, usá `--install-desktop`
desde la propia AppImage (la entrada va a apuntar al archivo `.AppImage`, no a un
montaje temporal).

## Dónde guarda los datos

Sigue la especificación XDG:

| Ruta | Contenido |
| --- | --- |
| `~/.config/tiny-torrent/settings.json` | Ajustes de la app |
| `~/.local/share/tiny-torrent/session/` | Persistencia de torrents y fastresume |
| `~/.local/share/tiny-torrent/instance.lock` | Lock de instancia única |
| `~/.local/share/tiny-torrent/instance.sock` | Socket para pasar pedidos entre instancias |
| `~/Descargas` (por defecto) | Archivos descargados |

La carpeta de descarga se puede cambiar en Ajustes. Los cambios de puerto, DHT y límites
se aplican al reiniciar la app; la carpeta de descarga se usa para los torrents nuevos.

## Atajos y gestos

- **Doble clic** en una fila: abre los detalles del torrent.
- **Clic derecho** en una fila: menú contextual (carpeta, magnet, hash, pausa, quitar).
- **Arrastrar** un `.torrent` a la ventana: abre el diálogo de agregar con el archivo elegido.

## Arquitectura

```
src/
├── main.rs      Arranque: tracing, paths, lock, runtime tokio, sesión, ventana eframe
├── app.rs       Estado de la UI, acciones, layout, paneles, diálogos y animaciones
├── engine.rs    Puente con librqbit: opciones, snapshots, archivos, pares y avisos
├── desktop.rs   Instalación de iconos y entrada .desktop (--install-desktop)
├── settings.rs  Settings y rutas XDG con guardado atómico
├── theme.rs     Paletas Crema/Oscura/Blanca con acento Claude, fuentes Inter/Phosphor y estilos
├── tray.rs      Icono StatusNotifierItem y menú Mostrar/Salir
├── format.rs    Formato de bytes, velocidades, porcentajes, ratio y uptime
└── ui/
    └── widgets.rs  Botones, píldoras, barras de progreso y tarjetas dibujadas a mano
```

- El runtime de tokio y la `Session` de librqbit viven en `main`.
- La UI consulta la sesión con métodos síncronos (`with_torrents`, `stats`, `with_metadata`)
  en un sondeo cada ~500 ms y lanza acciones asíncronas con `runtime.spawn`.
- Los avisos de las tareas asíncronas llegan a la UI por un `Arc<Mutex<Vec<Toast>>>`.
- `App::logic` corre también con la ventana oculta: atiende la bandeja, los pedidos del
  socket y las resoluciones de metadatos; la UI solo se dibuja cuando está visible.

## Estado y limitaciones

- Versión 1.0.0. Tiene tests de humo de la sesión y del IPC (sin ventana ni red externa),
  tests del formateo y regresiones de layout; no hay suite de integración de la UI.
- No incluye notificaciones nativas, RSS ni búsqueda de torrents (a diferencia de
  PicoTorrent).
- No reanuda la ventana en la posición anterior (solo el tamaño).
- La UI se probó visualmente en KDE Wayland/XWayland con una sesión sintética. No se
  probaron descargas reales completas, DHT/UPnP en una red doméstica, los diálogos nativos
  de archivos ni el icono de bandeja en otros escritorios.

## Licencia y créditos

- Código bajo licencia MIT.
- Fuente [Inter](https://rsms.me/inter/) de Rasmus Andersson, SIL Open Font License 1.1
  (ver `assets/Inter-OFL.txt`).
- Iconos [Phosphor](https://phosphoricons.com/).
- Inspirado en [PicoTorrent](https://picotorrent.org/) (MIT).
