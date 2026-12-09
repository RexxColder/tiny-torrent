# Changelog

## 1.0.0 — 2026-12-09

Primera versión publicada.

- Interfaz con acento Claude y tres paletas (Crema por defecto, Oscura y Blanca),
  tipografía Inter e iconos Phosphor.
- Animaciones suaves en barras de progreso, botones, filtros, pestañas, diálogos y avisos.
- Icono propio en SVG y PNG de 16 a 512 px, además de la versión escalable.
- Instalación de la entrada de menú y los iconos con `tiny-torrent --install-desktop`.
- Cierre de la ventana a la bandeja del sistema, con opción de seguir en segundo plano.
- Arranque oculto con `--minimized` y autostart opcional.
- Agregado de torrents por magnet, archivo `.torrent`, arrastre o argumentos.
- Selección de archivos antes de empezar, con total recalculado.
- Carpeta de descarga elegible al agregar cada torrent (por defecto, la de Ajustes).
- Filtros, búsqueda, panel de detalles con archivos, pares y trackers.
- Pausa/reanudación individual y masiva, borrado opcional de archivos.
- Persistencia de sesión y ajustes, fastresume, DHT, UPnP, límites y puerto.
- Instancia única con paso de pedidos por socket Unix.
- Tests de sesión, IPC, formateo, layout e instalación de escritorio.
