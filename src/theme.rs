use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        RwLock,
    },
};

use egui::style::{Selection, WidgetVisuals, Widgets};
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke,
    TextStyle, Theme, ThemePreference, Vec2,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Paletas (3 temas)
// ---------------------------------------------------------------------------

/// Tema visual elegido por el usuario. Se guarda en `settings.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    Dark,
    /// Crema cálida con acento Claude. Es el tema predeterminado.
    #[default]
    Cream,
    White,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::Cream, ThemeChoice::Dark, ThemeChoice::White];

    pub const fn label(self) -> &'static str {
        match self {
            ThemeChoice::Dark => "Oscuro",
            ThemeChoice::Cream => "Crema",
            ThemeChoice::White => "Blanco",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            ThemeChoice::Dark => "Fondo oscuro con acento Claude",
            ThemeChoice::Cream => "Fondo crema cálido con acento Claude",
            ThemeChoice::White => "Fondo blanco limpio con acento Claude",
        }
    }

    pub const fn is_dark(self) -> bool {
        matches!(self, ThemeChoice::Dark)
    }

    pub const fn palette(self) -> Palette {
        match self {
            ThemeChoice::Dark => Palette::DARK,
            ThemeChoice::Cream => Palette::CREAM,
            ThemeChoice::White => Palette::WHITE,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub surface_3: Color32,
    pub outline: Color32,
    pub outline_soft: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub primary: Color32,
    pub primary_strong: Color32,
    pub on_primary: Color32,
    pub secondary: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub error: Color32,
    pub on_error: Color32,
}

impl Palette {
    pub const DARK: Palette = Palette {
        dark: true,
        bg: Color32::from_rgb(0x0F, 0x11, 0x15),
        surface: Color32::from_rgb(0x16, 0x19, 0x1F),
        surface_2: Color32::from_rgb(0x1C, 0x20, 0x28),
        surface_3: Color32::from_rgb(0x23, 0x28, 0x32),
        outline: Color32::from_rgb(0x2E, 0x34, 0x3E),
        outline_soft: Color32::from_rgb(0x26, 0x2B, 0x34),
        text: Color32::from_rgb(0xE8, 0xEA, 0xEF),
        text_dim: Color32::from_rgb(0x9A, 0xA3, 0xB1),
        text_faint: Color32::from_rgb(0x69, 0x72, 0x7F),
        primary: Color32::from_rgb(0xD9, 0x77, 0x57),
        primary_strong: Color32::from_rgb(0xC0, 0x5E, 0x3E),
        on_primary: Color32::from_rgb(0x1F, 0x12, 0x0C),
        secondary: Color32::from_rgb(0xD9, 0xB3, 0x82),
        success: Color32::from_rgb(0x81, 0xC7, 0x84),
        warning: Color32::from_rgb(0xFF, 0xB7, 0x4D),
        error: Color32::from_rgb(0xCF, 0x66, 0x79),
        on_error: Color32::from_rgb(0x2A, 0x12, 0x16),
    };

    pub const CREAM: Palette = Palette {
        dark: false,
        bg: Color32::from_rgb(0xF5, 0xF0, 0xE4),
        surface: Color32::from_rgb(0xFD, 0xFA, 0xF3),
        surface_2: Color32::from_rgb(0xED, 0xE6, 0xD7),
        surface_3: Color32::from_rgb(0xE3, 0xD9, 0xC6),
        outline: Color32::from_rgb(0xD8, 0xCC, 0xB5),
        outline_soft: Color32::from_rgb(0xE7, 0xDD, 0xCB),
        text: Color32::from_rgb(0x2B, 0x22, 0x18),
        text_dim: Color32::from_rgb(0x66, 0x57, 0x44),
        text_faint: Color32::from_rgb(0x8E, 0x7D, 0x65),
        primary: Color32::from_rgb(0xD9, 0x77, 0x57),
        primary_strong: Color32::from_rgb(0xC0, 0x5E, 0x3E),
        on_primary: Color32::from_rgb(0x21, 0x13, 0x0C),
        secondary: Color32::from_rgb(0xA9, 0x69, 0x3A),
        success: Color32::from_rgb(0x3F, 0x7F, 0x45),
        warning: Color32::from_rgb(0x9A, 0x6A, 0x12),
        error: Color32::from_rgb(0xB8, 0x43, 0x3D),
        on_error: Color32::from_rgb(0xFF, 0xF8, 0xF1),
    };

    pub const WHITE: Palette = Palette {
        dark: false,
        bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        surface: Color32::from_rgb(0xF8, 0xF9, 0xFA),
        surface_2: Color32::from_rgb(0xF0, 0xF2, 0xF4),
        surface_3: Color32::from_rgb(0xE6, 0xE9, 0xED),
        outline: Color32::from_rgb(0xD9, 0xDE, 0xE4),
        outline_soft: Color32::from_rgb(0xE6, 0xEA, 0xEE),
        text: Color32::from_rgb(0x1E, 0x23, 0x29),
        text_dim: Color32::from_rgb(0x59, 0x63, 0x6F),
        text_faint: Color32::from_rgb(0x83, 0x8D, 0x99),
        primary: Color32::from_rgb(0xD9, 0x77, 0x57),
        primary_strong: Color32::from_rgb(0xC0, 0x5E, 0x3E),
        on_primary: Color32::from_rgb(0x21, 0x13, 0x0C),
        secondary: Color32::from_rgb(0xA8, 0x64, 0x34),
        success: Color32::from_rgb(0x2E, 0x7D, 0x32),
        warning: Color32::from_rgb(0xA0, 0x60, 0x00),
        error: Color32::from_rgb(0xC0, 0x39, 0x2B),
        on_error: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    };
}

static ACTIVE: RwLock<Palette> = RwLock::new(Palette::CREAM);

pub fn palette() -> Palette {
    *ACTIVE.read().unwrap_or_else(|err| err.into_inner())
}

pub fn set_palette(choice: ThemeChoice) {
    *ACTIVE.write().unwrap_or_else(|err| err.into_inner()) = choice.palette();
}

pub fn bg() -> Color32 {
    palette().bg
}
pub fn surface() -> Color32 {
    palette().surface
}
pub fn surface_2() -> Color32 {
    palette().surface_2
}
pub fn surface_3() -> Color32 {
    palette().surface_3
}
pub fn outline() -> Color32 {
    palette().outline
}
pub fn text() -> Color32 {
    palette().text
}
pub fn text_dim() -> Color32 {
    palette().text_dim
}
pub fn text_faint() -> Color32 {
    palette().text_faint
}
pub fn primary() -> Color32 {
    palette().primary
}
pub fn primary_strong() -> Color32 {
    palette().primary_strong
}
pub fn on_primary() -> Color32 {
    palette().on_primary
}
pub fn secondary() -> Color32 {
    palette().secondary
}
pub fn success() -> Color32 {
    palette().success
}
pub fn warning() -> Color32 {
    palette().warning
}
pub fn error() -> Color32 {
    palette().error
}
pub fn on_error() -> Color32 {
    palette().on_error
}

/// Same color, given alpha (unmultiplied input).
pub const fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const(c.r(), c.g(), c.b(), a)
}

/// Oscurecido del fondo detrás de los diálogos, según el tema.
pub fn dialog_backdrop(opacity: f32) -> Color32 {
    let base = if palette().dark { 110.0 } else { 52.0 };
    Color32::from_black_alpha((base * opacity.clamp(0.0, 1.0)).round() as u8)
}

pub const ROUND: u8 = 8;
pub const ROUND_LG: u8 = 12;

// ---------------------------------------------------------------------------
// Tipografía
// ---------------------------------------------------------------------------

pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("inter-medium".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("inter-semibold".into()))
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

// ---------------------------------------------------------------------------
// Instalación del tema
// ---------------------------------------------------------------------------

static FONTS_READY: AtomicBool = AtomicBool::new(false);

pub fn apply(ctx: &egui::Context, choice: ThemeChoice) {
    install_fonts_once(ctx);
    set_palette(choice);

    let dark = choice.is_dark();
    ctx.set_theme(if dark {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    });

    let theme = if dark { Theme::Dark } else { Theme::Light };
    let mut style = (*ctx.style_of(theme)).clone();
    style.visuals = visuals(choice);
    style.spacing = spacing();
    style.text_styles = text_styles();
    style.animation_time = 0.16;
    ctx.set_style_of(theme, style);
}

fn install_fonts_once(ctx: &egui::Context) {
    if FONTS_READY.swap(true, Ordering::Relaxed) {
        return;
    }
    install_fonts(ctx);
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "inter-regular".into(),
        FontData::from_owned(include_bytes!("../assets/Inter-Regular.ttf").to_vec()).into(),
    );
    fonts.font_data.insert(
        "inter-medium".into(),
        FontData::from_owned(include_bytes!("../assets/Inter-Medium.ttf").to_vec()).into(),
    );
    fonts.font_data.insert(
        "inter-semibold".into(),
        FontData::from_owned(include_bytes!("../assets/Inter-SemiBold.ttf").to_vec()).into(),
    );

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "inter-regular".into());

    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);

    fonts.families.insert(
        FontFamily::Name("inter-medium".into()),
        vec![
            "inter-medium".into(),
            "inter-regular".into(),
            "phosphor".into(),
        ],
    );
    fonts.families.insert(
        FontFamily::Name("inter-semibold".into()),
        vec![
            "inter-semibold".into(),
            "inter-regular".into(),
            "phosphor".into(),
        ],
    );

    ctx.set_fonts(fonts);
}

fn text_styles() -> BTreeMap<TextStyle, FontId> {
    BTreeMap::from([
        (TextStyle::Small, body(11.0)),
        (TextStyle::Body, body(13.5)),
        (TextStyle::Button, medium(13.5)),
        (TextStyle::Heading, semibold(18.0)),
        (TextStyle::Monospace, mono(12.0)),
    ])
}

fn spacing() -> egui::style::Spacing {
    let mut spacing = egui::style::Spacing::default();
    spacing.item_spacing = Vec2::new(8.0, 7.0);
    spacing.button_padding = Vec2::new(12.0, 6.0);
    spacing.interact_size = Vec2::new(36.0, 30.0);
    spacing.menu_margin = Margin::same(6);
    spacing.window_margin = Margin::same(16);
    spacing.indent = 18.0;
    spacing
}

fn visuals(choice: ThemeChoice) -> egui::Visuals {
    let p = choice.palette();
    let mut v = if p.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.outline);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 140 } else { 70 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 150 } else { 80 }),
    };

    v.extreme_bg_color = p.surface_2;
    v.text_edit_bg_color = Some(p.surface_2);
    v.faint_bg_color = p.surface_2;
    v.hyperlink_color = p.primary;
    v.error_fg_color = p.error;
    v.warn_fg_color = p.warning;
    v.selection = Selection {
        bg_fill: alpha(p.primary, if p.dark { 46 } else { 60 }),
        stroke: Stroke::new(1.0, p.primary),
    };

    let radius = CornerRadius::same(ROUND);
    v.widgets = Widgets {
        noninteractive: WidgetVisuals {
            bg_fill: p.surface_2,
            weak_bg_fill: p.surface_2,
            bg_stroke: Stroke::new(1.0, p.outline),
            corner_radius: radius,
            fg_stroke: Stroke::new(1.0, p.text_dim),
            expansion: 0.0,
        },
        inactive: WidgetVisuals {
            bg_fill: p.surface_2,
            weak_bg_fill: p.surface_2,
            bg_stroke: Stroke::NONE,
            corner_radius: radius,
            fg_stroke: Stroke::new(1.0, p.text),
            expansion: 0.0,
        },
        hovered: WidgetVisuals {
            bg_fill: p.surface_3,
            weak_bg_fill: p.surface_3,
            bg_stroke: Stroke::new(1.0, p.outline),
            corner_radius: radius,
            fg_stroke: Stroke::new(1.0, p.text),
            expansion: 0.0,
        },
        active: WidgetVisuals {
            bg_fill: p.surface_3,
            weak_bg_fill: p.surface_3,
            bg_stroke: Stroke::new(1.0, p.primary_strong),
            corner_radius: radius,
            fg_stroke: Stroke::new(1.0, p.text),
            expansion: 0.0,
        },
        open: WidgetVisuals {
            bg_fill: p.surface_3,
            weak_bg_fill: p.surface_3,
            bg_stroke: Stroke::new(1.0, p.outline),
            corner_radius: radius,
            fg_stroke: Stroke::new(1.0, p.text),
            expansion: 0.0,
        },
    };

    // Tabla
    v.table.header_fill = Color32::TRANSPARENT;
    v.table.stripe_fill = Some(p.surface);
    v.table.hovered_row_fill = Some(if p.dark { p.surface } else { p.surface_2 });
    v.table.selected_row_fill = Some(alpha(p.primary, if p.dark { 26 } else { 40 }));
    v.table.outer_stroke = Stroke::NONE;
    v.table.header_stroke = Stroke::new(1.0, p.outline_soft);
    v.table.row_stroke = Stroke::new(1.0, p.outline_soft);
    v.table.corner_radius = CornerRadius::same(ROUND_LG);

    v
}

// ---------------------------------------------------------------------------
// Diálogos
// ---------------------------------------------------------------------------

pub fn dialog_frame(opacity: f32) -> egui::Frame {
    let p = palette();
    let opacity = opacity.clamp(0.0, 1.0);
    let a = |value: f32| (value * opacity).round() as u8;
    egui::Frame::NONE
        .fill(alpha(p.surface, a(255.0)))
        .corner_radius(CornerRadius::same(16))
        .stroke(Stroke::new(1.0, alpha(p.outline, a(255.0))))
        .inner_margin(Margin::same(20))
        .shadow(Shadow {
            offset: [0, 16],
            blur: 40,
            spread: 0,
            color: Color32::from_black_alpha(a(if p.dark { 160.0 } else { 70.0 })),
        })
}

// ---------------------------------------------------------------------------
// Icono de la ventana (dibujado a mano, sin dependencias)
// ---------------------------------------------------------------------------

pub fn app_icon() -> egui::IconData {
    // Supersampling 4x para bordes suaves.
    const OUT: usize = 64;
    const SS: usize = 4;
    const N: usize = OUT * SS;
    let mut big = vec![[0u8; 4]; N * N];

    let half = N as f32 / 2.0;
    let box_half = half - N as f32 * 0.06;
    let corner = N as f32 * 0.22;
    let accent_color = primary();
    let accent = [accent_color.r(), accent_color.g(), accent_color.b()];
    let cream = [0xFAu8, 0xF9, 0xF5];

    for y in 0..N {
        for x in 0..N {
            let fx = x as f32;
            let fy = y as f32;
            let inside = rounded_rect_inside(fx, fy, half, half, box_half, corner);
            if !inside {
                continue;
            }
            let mut c = accent;
            // Flecha hacia abajo, centrada.
            let stem = fx > half - N as f32 * 0.035
                && fx < half + N as f32 * 0.035
                && fy > N as f32 * 0.20
                && fy < N as f32 * 0.56;
            let head = fy >= N as f32 * 0.50
                && fy <= N as f32 * 0.78
                && (fx - half).abs() < (N as f32 * 0.78 - fy) * 0.82;
            if stem || head {
                c = cream;
            }
            big[y * N + x] = [c[0], c[1], c[2], 0xFF];
        }
    }

    let mut rgba = Vec::with_capacity(OUT * OUT * 4);
    for oy in 0..OUT {
        for ox in 0..OUT {
            let mut acc = [0u32; 4];
            for dy in 0..SS {
                for dx in 0..SS {
                    let p = big[(oy * SS + dy) * N + (ox * SS + dx)];
                    for (i, a) in acc.iter_mut().enumerate() {
                        *a += p[i] as u32;
                    }
                }
            }
            let n = (SS * SS) as u32;
            for a in acc {
                rgba.push((a / n) as u8);
            }
        }
    }

    egui::IconData {
        rgba,
        width: OUT as u32,
        height: OUT as u32,
    }
}

fn rounded_rect_inside(
    x: f32,
    y: f32,
    cx: f32,
    cy: f32,
    half: f32,
    radius: f32,
) -> bool {
    let dx = (x - cx).abs();
    let dy = (y - cy).abs();
    if dx > half || dy > half {
        return false;
    }
    let qx = (dx - (half - radius)).max(0.0);
    let qy = (dy - (half - radius)).max(0.0);
    qx * qx + qy * qy <= radius * radius
}
