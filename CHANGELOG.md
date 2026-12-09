# Changelog

## Sin publicar

- Corregido el estado de verificación: ya no se muestra como descarga ni como completado;
  usa los bytes chequeados y el total real del torrent.
- Menú contextual ampliado: pausa/reanudar primero, detalles, copiar nombre, abrir archivo
  (si el torrent tiene uno solo) y submenú Copiar.
- Vista previa liviana: botón **▶** en la pestaña Archivos y **Abrir lo descargado** en el
  menú para audio, video e imágenes ya descargados, con aviso si están incompletos.
- Buscador opcional de fuentes Torznab (Jackett, Prowlarr o Bitmagnet local), apagado por
  defecto, con filtros por tipo y sin índice ni crawler propios.
- `settings.json` se guarda con permisos `0600` porque puede contener API keys de búsqueda.
- Analizador local de metadata antes de descargar: path traversal, rutas absolutas,
  doble extensión, ejecutables/scripts, documentos con macros, comprimidos, archivos
  ocultos, tamaños anómalos y nombre que no coincide. Badge y hallazgos en el diálogo;
  confirmación obligatoria para riesgo alto y botón manual para no bajar ejecutables.
- **Descargar en orden** (opt-in) para torrents de audio/video: grupos por nombre de
  archivo, ventana de 2 grupos y respeto de la selección base. Es orden por archivo.
- **Boost** experimental (apagado por defecto): quita límites globales y pausa las otras
  descargas; no promete más velocidad.
- **Verificar contenido** experimental (apagado por defecto): workaround de quitar y
  volver a agregar el torrent sin borrar archivos, con confirmación y aviso de riesgos.
- Tests nuevos para la verificación, la lista blanca de vista previa, el parser Torznab,
  los defaults de búsqueda, el analizador de riesgo, la descarga en orden, el boost y el
  recheck.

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
