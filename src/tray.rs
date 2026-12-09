//! Icono de bandeja (StatusNotifierItem) para KDE y otros escritorios compatibles.

use std::sync::mpsc::{Receiver, Sender};

use ksni::{
    menu::{MenuItem, StandardItem},
    Icon, TrayMethods,
};

use crate::theme;

#[derive(Clone, Copy, Debug)]
pub enum TrayCommand {
    Show,
    Quit,
}

pub struct TinyTray {
    tx: Sender<TrayCommand>,
    ctx: eframe::egui::Context,
    icon: Vec<Icon>,
}

impl TinyTray {
    fn send(&self, command: TrayCommand) {
        let _ = self.tx.send(command);
        self.ctx.request_repaint();
    }
}

impl ksni::Tray for TinyTray {
    fn id(&self) -> String {
        "tiny-torrent".to_owned()
    }

    fn title(&self) -> String {
        "Tiny Torrent".to_owned()
    }

    fn icon_name(&self) -> String {
        crate::desktop::ICON_NAME.to_owned()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayCommand::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: "Mostrar Tiny Torrent".to_owned(),
                icon_name: "view-restore".to_owned(),
                activate: Box::new(|this: &mut Self| this.send(TrayCommand::Show)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Salir".to_owned(),
                icon_name: "application-exit".to_owned(),
                activate: Box::new(|this: &mut Self| this.send(TrayCommand::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct Tray {
    pub rx: Receiver<TrayCommand>,
    pub handle: ksni::Handle<TinyTray>,
}

/// Registra el icono en la bandeja. El `Handle` tiene que quedar vivo mientras
/// dure la app; el `Receiver` lo consume la UI para mostrar o salir.
pub fn spawn(
    rt: &tokio::runtime::Handle,
    ctx: eframe::egui::Context,
) -> anyhow::Result<Tray> {
    let (tx, rx) = std::sync::mpsc::channel();
    let data = theme::app_icon();

    // StatusNotifierItem pide ARGB32 en orden de red (A, R, G, B).
    let mut argb = Vec::with_capacity(data.rgba.len());
    for pixel in data.rgba.chunks_exact(4) {
        argb.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
    }

    let tray = TinyTray {
        tx,
        ctx,
        icon: vec![Icon {
            width: data.width as i32,
            height: data.height as i32,
            data: argb,
        }],
    };

    let handle = rt.block_on(async { tray.spawn().await })?;
    Ok(Tray { rx, handle })
}
