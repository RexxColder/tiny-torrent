use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Label, Layout, Rect, Response,
    RichText, Sense, Stroke, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::{analyze, format, theme};

// ---------------------------------------------------------------------------
// Botones
// ---------------------------------------------------------------------------

pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    icon_button_sized(ui, icon, tooltip, 34.0, 17.0)
}

pub fn icon_button_sized(
    ui: &mut Ui,
    icon: &str,
    tooltip: &str,
    size: f32,
    icon_size: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        paint_icon_button(ui, rect, &response, icon, icon_size, theme::text_dim());
    }
    response
        .on_hover_text(tooltip)
        .on_hover_cursor(CursorIcon::PointingHand)
}

fn paint_icon_button(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    icon: &str,
    icon_size: f32,
    color: Color32,
) {
    let hover = ui
        .ctx()
        .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let bg = if response.is_pointer_button_down_on() {
        theme::surface_3()
    } else {
        Color32::TRANSPARENT.lerp_to_gamma(theme::surface_2(), hover)
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(9), bg);
    let color = color.lerp_to_gamma(theme::text(), hover);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::body(icon_size),
        color,
    );
}

/// A filled, rounded button with hover feedback.
pub fn filled_button(
    ui: &mut Ui,
    label: &str,
    fill: Color32,
    text_color: Color32,
) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), text_color);
    let size = Vec2::new(galley.size().x + 28.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
        let fill_now = if response.is_pointer_button_down_on() {
            fill.gamma_multiply(0.85)
        } else {
            fill.lerp_to_gamma(fill.gamma_multiply(1.12), hover)
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(10), fill_now);
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            text_color,
        );
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    filled_button(ui, label, theme::primary(), theme::on_primary())
}

pub fn tonal_button(ui: &mut Ui, label: &str) -> Response {
    filled_button(ui, label, theme::alpha(theme::primary(), 32), theme::primary())
}

pub fn outline_button(ui: &mut Ui, label: &str) -> Response {
    let text_color = theme::text();
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), text_color);
    let size = Vec2::new(galley.size().x + 28.0, 34.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
        let fill = if response.is_pointer_button_down_on() {
            theme::surface_3()
        } else {
            Color32::TRANSPARENT.lerp_to_gamma(theme::surface_2(), hover)
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(10), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(
                1.0,
                theme::outline().lerp_to_gamma(theme::primary_strong(), hover * 0.7),
            ),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            text_color,
        );
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn tab_button(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let color = if selected {
        theme::primary()
    } else {
        theme::text_dim()
    };
    let font = if selected {
        theme::semibold(12.5)
    } else {
        theme::medium(12.5)
    };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let size = Vec2::new(galley.size().x + 20.0, 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    if ui.is_rect_visible(rect) {
        let selected_t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("selected"), selected, 0.16);
        let hover_t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
        let hover_alpha = (hover_t * (1.0 - selected_t) * 255.0) as u8;
        if hover_alpha > 0 {
            ui.painter().rect_filled(
                rect.shrink2(Vec2::new(0.0, 4.0)),
                CornerRadius::same(8),
                theme::alpha(theme::surface_2(), hover_alpha),
            );
        }
        ui.painter().galley(
            rect.center() - galley.size() / 2.0 - Vec2::new(0.0, 1.0),
            galley,
            color,
        );
        if selected_t > 0.01 {
            let y = rect.bottom() - 1.0;
            let half = (rect.width() * 0.5 - 6.0) * selected_t;
            let cx = rect.center().x;
            ui.painter().line_segment(
                [egui::pos2(cx - half, y), egui::pos2(cx + half, y)],
                Stroke::new(2.0, theme::alpha(theme::primary(), (selected_t * 255.0) as u8)),
            );
        }
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

// ---------------------------------------------------------------------------
// Filtros
// ---------------------------------------------------------------------------

pub fn filter_row(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    count: usize,
    selected: bool,
) -> Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let selected_t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("selected"), selected, 0.16);
        let hover_t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);

        if selected_t > 0.0 {
            let bg = theme::alpha(theme::primary(), (30.0 * selected_t).round() as u8);
            ui.painter()
                .rect_filled(rect, CornerRadius::same(9), bg);
        }
        let hover_alpha = (255.0 * hover_t * (1.0 - selected_t)) as u8;
        if hover_alpha > 0 {
            let bg = theme::alpha(theme::surface_2(), hover_alpha);
            ui.painter()
                .rect_filled(rect, CornerRadius::same(9), bg);
        }

        let color = theme::text_dim().lerp_to_gamma(theme::primary(), selected_t);
        ui.painter().text(
            egui::pos2(rect.left() + 12.0, rect.center().y),
            Align2::LEFT_CENTER,
            icon,
            theme::body(15.0),
            color,
        );
        ui.painter().text(
            egui::pos2(rect.left() + 38.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            theme::medium(12.8),
            color,
        );
        ui.painter().text(
            egui::pos2(rect.right() - 12.0, rect.center().y),
            Align2::RIGHT_CENTER,
            count.to_string(),
            theme::body(11.0),
            theme::text_faint().lerp_to_gamma(theme::primary(), selected_t),
        );
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

// ---------------------------------------------------------------------------
// Pastillas / etiquetas
// ---------------------------------------------------------------------------

pub fn status_pill(ui: &mut Ui, label: &str, color: Color32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(10.5), color);
    let size = Vec2::new(galley.size().x + 26.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());

    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(10),
            theme::alpha(color, 30),
        );
        let dot = egui::pos2(rect.left() + 10.0, rect.center().y);
        ui.painter().circle_filled(dot, 3.0, color);
        ui.painter().galley(
            egui::pos2(dot.x + 7.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
    }

    response
}

pub fn pill(ui: &mut Ui, label: &str, color: Color32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::body(10.5), color);
    let size = Vec2::new(galley.size().x + 16.0, 19.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());

    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(9),
            theme::alpha(color, 26),
        );
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            color,
        );
    }

    response
}

/// Chip clickeable para filtros de categorías y fuentes.
pub fn chip(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::medium(11.0),
        if selected {
            theme::primary()
        } else {
            theme::text_dim()
        },
    );
    let size = Vec2::new(galley.size().x + 22.0, 27.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());

    if ui.is_rect_visible(rect) {
        let hover = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
        let fill = if selected {
            theme::alpha(theme::primary(), 30)
        } else {
            theme::surface_2().lerp_to_gamma(theme::surface_3(), hover)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
        let color = if selected {
            theme::primary()
        } else {
            theme::text_dim().lerp_to_gamma(theme::text(), hover)
        };
        ui.painter().galley(
            rect.center() - galley.size() / 2.0,
            galley,
            color,
        );
    }

    response.on_hover_cursor(CursorIcon::PointingHand)
}

// ---------------------------------------------------------------------------
// Análisis de riesgo
// ---------------------------------------------------------------------------

/// Resumen del analizador de metadata para el diálogo de agregar.
///
/// Devuelve `true` si el usuario apretó el botón manual de desmarcar
/// ejecutables. Nunca desmarca nada por su cuenta.
pub fn risk_summary(
    ui: &mut Ui,
    report: &analyze::RiskReport,
    ack: &mut bool,
    warn_executables: bool,
) -> bool {
    use crate::analyze::RiskLevel;

    let (color, icon) = match report.level {
        RiskLevel::Low => (theme::success(), ph::CHECK_CIRCLE),
        RiskLevel::Medium => (theme::warning(), ph::WARNING),
        RiskLevel::High => (theme::error(), ph::WARNING_OCTAGON),
        RiskLevel::Unknown => (theme::text_faint(), ph::QUESTION),
    };
    // Banner ámbar para revisar, rojo tenue para alto; bajo y no verificable
    // quedan sobre la superficie normal para no gritar de más.
    let fill = match report.level {
        RiskLevel::Medium | RiskLevel::High => theme::alpha(color, 18),
        _ => theme::surface_2(),
    };

    let mut clear_executables = false;
    Frame::NONE
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon).font(theme::body(14.0)).color(color));
                ui.label(
                    RichText::new(report.level.label())
                        .font(theme::semibold(11.5))
                        .color(color),
                );
                ui.label(
                    RichText::new(format!(
                        "Puntaje {} · {} archivo(s) · {}",
                        report.score,
                        report.total_files,
                        format::bytes(report.total_bytes)
                    ))
                    .font(theme::body(9.5))
                    .color(theme::text_faint()),
                );
            });

            if !matches!(report.level, RiskLevel::Low) {
                ui.label(
                    RichText::new(report.level.description())
                        .font(theme::body(10.0))
                        .color(theme::text_dim()),
                );
            }

            if report.level != RiskLevel::High
                && (report.executables > 0 || report.archives > 0)
            {
                let mut parts = Vec::new();
                if report.executables > 0 {
                    parts.push(format!("{} ejecutable(s)/script(s)", report.executables));
                }
                if report.archives > 0 {
                    parts.push(format!("{} comprimido(s)", report.archives));
                }
                ui.label(
                    RichText::new(parts.join(" · "))
                        .font(theme::body(9.5))
                        .color(theme::text_faint()),
                );
            }

            for finding in report.findings.iter().take(5) {
                let dot = match finding.severity {
                    analyze::Severity::Critical | analyze::Severity::High => theme::error(),
                    analyze::Severity::Medium => theme::warning(),
                    analyze::Severity::Low => theme::text_faint(),
                };
                let mut text = format!("{}: {}", finding.severity.label(), finding.message);
                if let Some(file) = &finding.file {
                    text.push_str("  ");
                    text.push_str(&short_path(file));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("•").font(theme::body(10.0)).color(dot));
                    ui.add(
                        Label::new(
                            RichText::new(text)
                                .font(theme::body(10.0))
                                .color(theme::text_dim()),
                        )
                        .wrap(),
                    );
                });
            }

            let rest = report.findings.len().saturating_sub(5);
            if rest > 0 {
                ui.label(
                    RichText::new(format!("y {rest} hallazgo(s) más"))
                        .font(theme::body(9.5))
                        .color(theme::text_faint()),
                );
            }

            if report.needs_ack() {
                ui.add_space(4.0);
                ui.checkbox(
                    ack,
                    RichText::new("Entiendo el riesgo y quiero continuar")
                        .font(theme::body(11.0))
                        .color(theme::text()),
                );
            }

            if warn_executables && report.executables > 0 {
                ui.add_space(2.0);
                let response = ui.small_button(format!(
                    "No seleccionar ejecutables ({})",
                    report.executables
                ));
                if response
                    .on_hover_text(
                        "Es opcional y manual: algunas apps y juegos legítimos traen ejecutables.",
                    )
                    .clicked()
                {
                    clear_executables = true;
                }
            }

            ui.label(
                RichText::new(
                    "Análisis heurístico de nombres, rutas y tamaños; no mira el contenido.",
                )
                .font(theme::body(9.0))
                .color(theme::text_faint()),
            );
        });

    clear_executables
}

fn short_path(path: &str) -> String {
    let clean = analyze::safe_display(path);
    let mut chars = clean.chars();
    let short: String = chars.by_ref().take(72).collect();
    if chars.next().is_some() {
        format!("{short}…")
    } else {
        short
    }
}

// ---------------------------------------------------------------------------
// Temas
// ---------------------------------------------------------------------------

/// Tarjeta con una vista previa de la paleta, para elegir el tema en Ajustes.
pub fn theme_card(ui: &mut Ui, choice: theme::ThemeChoice, selected: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(128.0, 68.0), Sense::click());

    if ui.is_rect_visible(rect) {
        let p = choice.palette();
        let hover = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);

        ui.painter()
            .rect_filled(rect, CornerRadius::same(10), p.surface);
        let border = if selected {
            Stroke::new(2.0, p.primary)
        } else {
            Stroke::new(1.0, p.outline.lerp_to_gamma(p.primary, hover * 0.55))
        };
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            border,
            egui::StrokeKind::Inside,
        );

        // Mini vista: fondo, superficie y acento.
        let preview = Rect::from_min_size(
            rect.min + Vec2::new(9.0, 9.0),
            Vec2::new(rect.width() - 18.0, 27.0),
        );
        ui.painter()
            .rect_filled(preview, CornerRadius::same(6), p.bg);
        ui.painter().rect_stroke(
            preview,
            CornerRadius::same(6),
            Stroke::new(1.0, p.outline_soft),
            egui::StrokeKind::Inside,
        );
        for (i, color) in [p.surface_2, p.primary, p.text].into_iter().enumerate() {
            ui.painter().circle_filled(
                egui::pos2(preview.left() + 13.0 + i as f32 * 15.0, preview.center().y),
                4.0,
                color,
            );
        }

        ui.painter().text(
            egui::pos2(rect.left() + 10.0, rect.bottom() - 15.0),
            Align2::LEFT_CENTER,
            choice.label(),
            theme::medium(11.5),
            p.text,
        );
        if selected {
            ui.painter().text(
                egui::pos2(rect.right() - 10.0, rect.bottom() - 15.0),
                Align2::RIGHT_CENTER,
                ph::CHECK,
                theme::body(12.0),
                p.primary,
            );
        }
    }

    response
        .on_hover_text(choice.description())
        .on_hover_cursor(CursorIcon::PointingHand)
}

// ---------------------------------------------------------------------------
// Progreso
// ---------------------------------------------------------------------------

pub fn progress_bar(
    ui: &mut Ui,
    fraction: f32,
    width: f32,
    height: f32,
    color: Color32,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width.max(height), height), Sense::hover());
    let radius = CornerRadius::same((height / 2.0).round() as u8);
    let fraction = fraction.clamp(0.0, 1.0);
    let fraction = ui
        .ctx()
        .animate_value_with_time(response.id.with("fill"), fraction, 0.3);
    let painter = ui.painter();

    painter.rect_filled(rect, radius, theme::surface_3());
    if fraction > 0.001 {
        let fill_width = (rect.width() * fraction).max(height);
        let fill = Rect::from_min_size(rect.min, Vec2::new(fill_width, rect.height()));
        painter.rect_filled(fill, radius, color);
    }

    response
}

// ---------------------------------------------------------------------------
// Texto / tarjetas
// ---------------------------------------------------------------------------

pub fn section_label(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .font(theme::medium(10.0))
            .color(theme::text_faint()),
    );
}

pub fn kv_row(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(key)
                .font(theme::body(11.5))
                .color(theme::text_faint()),
        );
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                Label::new(
                    RichText::new(value)
                        .font(theme::body(11.8))
                        .color(theme::text()),
                )
                .truncate(),
            );
        });
    });
}

pub fn mono_kv_row(ui: &mut Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(key)
                .font(theme::body(11.5))
                .color(theme::text_faint()),
        );
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(
                Label::new(
                    RichText::new(value)
                        .font(theme::mono(11.0))
                        .color(theme::text_dim()),
                )
                .truncate(),
            );
        });
    });
}

pub fn stat_card(ui: &mut Ui, icon: &str, label: &str, value: &str, accent: Color32) {
    Frame::NONE
        .fill(theme::surface_2())
        .corner_radius(CornerRadius::same(theme::ROUND_LG))
        .inner_margin(egui::Margin::same(11))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_min_width(width);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(9),
                    theme::alpha(accent, 30),
                );
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    icon,
                    theme::body(15.0),
                    accent,
                );
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(
                        RichText::new(label)
                            .font(theme::body(10.0))
                            .color(theme::text_faint()),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(value)
                                .font(theme::semibold(12.5))
                                .color(theme::text()),
                        )
                        .truncate(),
                    );
                });
            });
        });
}

pub fn icon_badge(ui: &mut Ui, icon: &str, color: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().circle_filled(
        rect.center(),
        size / 2.0,
        theme::alpha(color, 30),
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::body(size * 0.45),
        color,
    );
}
