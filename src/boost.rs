//! Boost experimental: una macro explícita, no un botón mágico.
//!
//! Librqbit 9.1.0 no tiene prioridad por torrent ni límites por torrent en
//! caliente. Lo único real es: quitar los límites globales de la sesión y
//! pausar las otras descargas. No crea ancho de banda; solo libera recursos
//! locales (sockets, colas, cupo de subida). Por eso el texto nunca promete
//! más velocidad.

use std::num::NonZeroU32;

use crate::engine::{TorrentId, TorrentView};

/// Texto único del tooltip, para no repetirlo en el menú y en la píldora.
pub const TOOLTIP: &str =
    "Pausa las otras descargas y quita los límites de velocidad mientras esté activo. \
     No garantiza más velocidad.";

/// Estado temporal del boost. Vive solo en memoria: si la app se cierra de
/// golpe, los torrents pausados quedan pausados (librqbit persiste `is_paused`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoostState {
    /// Torrent al que se le está dando el boost.
    pub id: TorrentId,
    /// Límite de bajada que tenía la sesión antes de activar el boost.
    pub saved_download: Option<NonZeroU32>,
    /// Límite de subida que tenía la sesión antes de activar el boost.
    pub saved_upload: Option<NonZeroU32>,
    /// Torrents que pausó el boost. Al apagarlo se reanudan solo los que sigan
    /// pausados, para no pisar una pausa manual del usuario.
    pub paused: Vec<TorrentId>,
}

impl BoostState {
    pub fn new(
        id: TorrentId,
        saved_download: Option<NonZeroU32>,
        saved_upload: Option<NonZeroU32>,
        paused: Vec<TorrentId>,
    ) -> Self {
        Self {
            id,
            saved_download,
            saved_upload,
            paused,
        }
    }

    pub fn boosts(&self, id: TorrentId) -> bool {
        self.id == id
    }

    pub fn paused_count(&self) -> usize {
        self.paused.len()
    }
}

/// Torrents que hay que pausar al activar el boost: los que están descargando
/// (`Live` y sin completar), excluyendo al elegido. No toca `Initializing`
/// (pausar aborta el chequeo) ni `Error` (no está descargando).
pub fn candidates(torrents: &[TorrentView], boosted: TorrentId) -> Vec<TorrentId> {
    torrents
        .iter()
        .filter(|torrent| torrent.id != boosted && torrent.is_active())
        .map(|torrent| torrent.id)
        .collect()
}

/// El boost solo tiene sentido si hay otra descarga que pausar o límites que
/// quitar. Si no, el ítem se muestra deshabilitado con “No hay nada que liberar”.
pub fn can_activate(
    torrent: &TorrentView,
    active_others: usize,
    limits_configured: bool,
) -> bool {
    torrent.is_active() && (active_others > 0 || limits_configured)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::engine::UiTorrentState;

    fn view(
        id: TorrentId,
        state: UiTorrentState,
        progress: u64,
        total: u64,
        finished: bool,
        checked: Option<u64>,
    ) -> TorrentView {
        TorrentView {
            id,
            name: format!("torrent-{id}"),
            info_hash: format!("hash-{id}"),
            state,
            progress_bytes: progress,
            total_bytes: total,
            full_total_bytes: total,
            checked_bytes: checked,
            uploaded_bytes: 0,
            down_speed: 0,
            up_speed: 0,
            eta: None,
            finished,
            peers_live: 0,
            peers_seen: 0,
            error: None,
            output_folder: PathBuf::new(),
            trackers: Vec::new(),
            single_file: None,
            has_metadata: true,
        }
    }

    fn downloading(id: TorrentId) -> TorrentView {
        view(id, UiTorrentState::Live, 10, 100, false, None)
    }

    fn seeding(id: TorrentId) -> TorrentView {
        view(id, UiTorrentState::Live, 100, 100, true, None)
    }

    fn paused(id: TorrentId) -> TorrentView {
        view(id, UiTorrentState::Paused, 10, 100, false, None)
    }

    fn initializing(id: TorrentId) -> TorrentView {
        view(id, UiTorrentState::Initializing { paused: false }, 90, 100, false, Some(90))
    }

    fn errored(id: TorrentId) -> TorrentView {
        view(id, UiTorrentState::Error, 10, 100, false, None)
    }

    #[test]
    fn candidates_pause_only_live_incomplete_others() {
        let torrents = vec![
            downloading(1),
            downloading(2),
            seeding(3),
            paused(4),
            initializing(5),
            errored(6),
        ];

        assert_eq!(candidates(&torrents, 1), vec![2]);
        assert_eq!(
            candidates(&torrents, 99),
            vec![1, 2],
            "solo descargas vivas e incompletas"
        );
    }

    #[test]
    fn candidates_skip_initializing_even_if_it_reports_progress() {
        let torrents = vec![initializing(7)];
        assert!(candidates(&torrents, 0).is_empty());
    }

    #[test]
    fn boost_needs_something_to_free() {
        let one = downloading(1);
        assert!(!can_activate(&one, 0, false), "nada que liberar");
        assert!(can_activate(&one, 0, true), "hay límites configurados");
        assert!(can_activate(&one, 1, false), "hay otra descarga");
    }

    #[test]
    fn boost_is_only_for_active_torrents() {
        let paused_torrent = paused(1);
        assert!(!can_activate(&paused_torrent, 3, true));
        let seeding_torrent = seeding(2);
        assert!(!can_activate(&seeding_torrent, 3, true));
        let error_torrent = errored(3);
        assert!(!can_activate(&error_torrent, 3, true));
    }

    #[test]
    fn state_keeps_saved_limits_and_paused_ids() {
        let state = BoostState::new(
            5,
            NonZeroU32::new(1_000),
            NonZeroU32::new(2_000),
            vec![1, 2],
        );
        assert!(state.boosts(5));
        assert!(!state.boosts(1));
        assert_eq!(state.paused_count(), 2);
        assert_eq!(state.saved_download.map(NonZeroU32::get), Some(1_000));
        assert_eq!(state.saved_upload.map(NonZeroU32::get), Some(2_000));
    }
}
