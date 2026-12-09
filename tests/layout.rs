//! Regresiones de layout: las filas largas de Archivos y Trackers no deben
//! empujar el ancho del panel de detalles.
use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, ScrollArea, Sense,
    Vec2,
};

fn frame(left: i8, right: i8, top: i8, bottom: i8) -> Frame {
    Frame::NONE
        .fill(Color32::from_rgb(22, 25, 31))
        .inner_margin(Margin {
            left,
            right,
            top,
            bottom,
        })
}

fn run_case(name: &str, rows: usize, trackers: bool) {
    let ctx = egui::Context::default();
    let mut input = egui::RawInput::default();
    input.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0)));

    for pass in 0..4 {
        let mut panel_rect = Rect::NOTHING;
        let mut output = ctx.run_ui(input.clone(), |ui| {
            egui::Panel::top("top")
                .frame(frame(16, 16, 10, 10))
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.label("tiny torrent");
                });
            egui::Panel::bottom("status")
                .frame(frame(16, 16, 6, 6))
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.label("Inactivo");
                });
            egui::Panel::left("sidebar")
                .frame(frame(12, 12, 14, 12))
                .exact_size(224.0)
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.label("FILTROS");
                });

            let details = egui::Panel::right("details")
                .frame(frame(16, 16, 14, 12))
                .default_size(392.0)
                .size_range(egui::Rangef::new(336.0, 560.0))
                .resizable(true)
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new("Autobahn Police Simulator 4 [FitGirl Repack]")
                                .truncate(),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        for label in ["Resumen", "Archivos", "Pares", "Trackers"] {
                            ui.label(label);
                        }
                    });
                    ui.separator();
                    ui.add_space(8.0);

                    if trackers {
                        ScrollArea::vertical()
                            .id_salt("trackers_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for i in 0..rows {
                                    Frame::NONE
                                        .fill(Color32::from_rgb(28, 32, 40))
                                        .corner_radius(CornerRadius::same(9))
                                        .inner_margin(Margin::symmetric(9, 8))
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.label("🌐");
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        let _ = ui.button("Copiar");
                                                        ui.add(
                                                            egui::Label::new(format!(
                                                                "https://tracker.example.com/announce?passkey=very-long-{i:03}"
                                                            ))
                                                            .truncate(),
                                                        );
                                                    },
                                                );
                                            });
                                        });
                                    ui.add_space(3.0);
                                }
                            });
                    } else {
                        ScrollArea::vertical()
                            .id_salt("files_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for i in 0..rows {
                                    Frame::NONE
                                        .fill(Color32::from_rgb(28, 32, 40))
                                        .corner_radius(CornerRadius::same(9))
                                        .inner_margin(Margin::symmetric(9, 7))
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                let mut checked = true;
                                                ui.checkbox(&mut checked, "");
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        ui.label("1,2 GiB");
                                                        ui.vertical(|ui| {
                                                            ui.set_width(ui.available_width());
                                                            ui.add(
                                                                egui::Label::new(format!(
                                                                    "data/file-{i:02}-con-un-nombre-largo.bin"
                                                                ))
                                                                .truncate(),
                                                            );
                                                            let width = (ui.available_width()
                                                                - 6.0)
                                                                .max(40.0);
                                                            let (rect, _) = ui.allocate_exact_size(
                                                                Vec2::new(width, 3.0),
                                                                Sense::hover(),
                                                            );
                                                            ui.painter().rect_filled(
                                                                rect,
                                                                CornerRadius::same(2),
                                                                Color32::from_rgb(187, 134, 252),
                                                            );
                                                        });
                                                    },
                                                );
                                            });
                                        });
                                    ui.add_space(3.0);
                                }
                            });
                    }
                });

            panel_rect = details.response.rect;

            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(Color32::from_rgb(15, 17, 21)))
                .show(ui, |ui| {
                    ui.label("CENTRAL");
                });
        });
        output.textures_delta.clear();

        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0));
        assert!(
            screen.contains_rect(panel_rect),
            "{name} pass {pass}: el panel se fue de pantalla: {panel_rect:?}"
        );
        assert!(
            panel_rect.width() <= 560.0 + 0.5,
            "{name} pass {pass}: panel demasiado ancho: {panel_rect:?}"
        );
    }
}

#[test]
fn files_rows_do_not_push_the_panel() {
    run_case("archivos", 12, false);
}

#[test]
fn tracker_rows_do_not_push_the_panel() {
    run_case("trackers", 12, true);
}
