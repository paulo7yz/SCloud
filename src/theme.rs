//! Themes (like Discord's): built-in presets, full custom palettes, custom background images,
//! portable `.scloud-theme` packages (JSON with embedded base64 images), compact sharing codes,
//! window transparency and smooth transitions between themes.

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Instant;

/// How many gradient points a palette stores (for drawing and smooth transitions).
pub const N: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// background gradient, evenly sampled at N points
    pub grad: [Color32; N],
    /// gradient angle in degrees, like CSS: 180 = top to bottom
    pub angle: f32,
    pub surface: Color32,
    pub hover: Color32,
    pub bar: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub wave: Color32,
    /// pop-up window background (opaque, for readability)
    pub window: Color32,
    pub field: Color32,
    /// 0.3..1, window opacity
    pub opacity: f32,
    /// window/card corner radius scale (0..24)
    pub rounding: f32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const fn flat(c: Color32) -> [Color32; N] {
    [c; N]
}

pub const DARK: Palette = Palette {
    grad: flat(rgb(18, 18, 18)),
    angle: 180.0,
    surface: rgb(28, 28, 31),
    hover: rgb(36, 36, 40),
    bar: rgb(12, 12, 12),
    text: rgb(245, 245, 245),
    muted: rgb(153, 153, 153),
    accent: rgb(255, 85, 0),
    wave: rgb(110, 76, 255),
    window: rgb(28, 28, 31),
    field: rgb(44, 44, 48),
    opacity: 1.0,
    rounding: 10.0,
};

pub const MIDNIGHT: Palette = Palette {
    grad: flat(rgb(0, 0, 0)),
    angle: 180.0,
    surface: rgb(16, 16, 18),
    hover: rgb(26, 26, 30),
    bar: rgb(0, 0, 0),
    text: rgb(240, 240, 240),
    muted: rgb(130, 130, 136),
    accent: rgb(255, 85, 0),
    wave: rgb(110, 76, 255),
    window: rgb(14, 14, 16),
    field: rgb(30, 30, 34),
    opacity: 1.0,
    rounding: 10.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub pos: f32,
    pub color: [u8; 3],
}

const fn stop(pos: f32, r: u8, g: u8, b: u8) -> Stop {
    Stop {
        pos,
        color: [r, g, b],
    }
}

/// GTA VI / Vice City sunset, like Discord's purple-orange theme.
pub const GTA6_STOPS: [Stop; 4] = [
    stop(0.0, 86, 34, 168),
    stop(0.42, 118, 32, 138),
    stop(0.78, 146, 50, 92),
    stop(1.0, 176, 92, 44),
];
pub const OCEAN_STOPS: [Stop; 3] = [
    stop(0.0, 8, 20, 52),
    stop(0.55, 10, 62, 104),
    stop(1.0, 12, 110, 120),
];
/// Verde, amarelo e azul (Brasil / Patriota).
pub const BRASIL_STOPS: [Stop; 4] = [
    stop(0.0, 0, 62, 28),
    stop(0.48, 10, 106, 44),
    stop(0.82, 12, 52, 112),
    stop(1.0, 6, 26, 66),
];

pub const PRESETS: [(&str, &str); 6] = [
    ("dark", "Тёмная"),
    ("midnight", "Полночь"),
    ("gta6", "GTA VI"),
    ("ocean", "Океан"),
    ("brasil", "Brasil"),
    ("custom", "Своя"),
];

pub const BG_FITS: [(&str, &str); 4] = [
    ("cover", "Preencher (cover)"),
    ("contain", "Conter (contain)"),
    ("stretch", "Esticar"),
    ("tile", "Repetir (tile)"),
];

fn default_angle() -> f32 {
    180.0
}
fn default_shade() -> f32 {
    0.35
}
fn default_opacity() -> f32 {
    1.0
}
fn default_rounding() -> f32 {
    10.0
}
fn default_bg_fit() -> String {
    "cover".into()
}
fn default_bg_opacity() -> f32 {
    0.85
}
fn default_bg_dim() -> f32 {
    0.38
}
fn default_bg_zoom() -> f32 {
    1.0
}
fn default_half() -> f32 {
    0.5
}

/// What gets saved in settings.json and inside `.scloud-theme` packages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub preset: String,
    /// Optional friendly name for the active custom theme.
    pub name: String,
    /// "Custom": gradient keys
    pub stops: Vec<Stop>,
    #[serde(default = "default_angle")]
    pub angle: f32,
    pub accent: [u8; 3],
    pub wave: [u8; 3],
    /// panel darkening over the gradient/image, 0..0.9
    #[serde(default = "default_shade")]
    pub shade: f32,
    /// window opacity, 0.3..1.0
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Optional full palette overrides for complete customization.
    pub text_color: Option<[u8; 3]>,
    pub muted_color: Option<[u8; 3]>,
    pub surface_color: Option<[u8; 3]>,
    pub bar_color: Option<[u8; 3]>,
    pub hover_color: Option<[u8; 3]>,
    pub window_color: Option<[u8; 3]>,
    pub field_color: Option<[u8; 3]>,
    /// Corner radius for windows/dialogs/cards (0..24)
    #[serde(default = "default_rounding")]
    pub rounding: f32,
    /// Local path to a custom background image (PNG or JPEG). Empty = none.
    pub bg_image: String,
    /// "cover" | "contain" | "stretch" | "tile"
    #[serde(default = "default_bg_fit")]
    pub bg_fit: String,
    /// Background image opacity (0..1)
    #[serde(default = "default_bg_opacity")]
    pub bg_opacity: f32,
    /// Scrim/dimming overlay on top of the background image (0..0.88)
    #[serde(default = "default_bg_dim")]
    pub bg_dim: f32,
    /// Scrim color (default black)
    pub bg_dim_color: [u8; 3],
    /// Image zoom (1.0..2.5)
    #[serde(default = "default_bg_zoom")]
    pub bg_zoom: f32,
    /// Focal point X (0..1)
    #[serde(default = "default_half")]
    pub bg_pos_x: f32,
    /// Focal point Y (0..1)
    #[serde(default = "default_half")]
    pub bg_pos_y: f32,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            preset: "dark".into(),
            name: String::new(),
            stops: GTA6_STOPS.to_vec(),
            angle: 180.0,
            accent: [255, 79, 163],
            wave: [41, 211, 255],
            shade: 0.35,
            opacity: 1.0,
            text_color: None,
            muted_color: None,
            surface_color: None,
            bar_color: None,
            hover_color: None,
            window_color: None,
            field_color: None,
            rounding: 10.0,
            bg_image: String::new(),
            bg_fit: "cover".into(),
            bg_opacity: 0.85,
            bg_dim: 0.38,
            bg_dim_color: [0, 0, 0],
            bg_zoom: 1.0,
            bg_pos_x: 0.5,
            bg_pos_y: 0.5,
        }
    }
}

/// Gradient color at point t (keys can come in any order).
pub fn sample(stops: &[Stop], t: f32) -> Color32 {
    let mut s: Vec<Stop> = stops.to_vec();
    s.sort_by(|a, b| a.pos.total_cmp(&b.pos));
    let c = |a: [u8; 3]| rgb(a[0], a[1], a[2]);
    match s.len() {
        0 => rgb(18, 18, 18),
        1 => c(s[0].color),
        _ => {
            if t <= s[0].pos {
                return c(s[0].color);
            }
            for w in s.windows(2) {
                if t <= w[1].pos {
                    let span = (w[1].pos - w[0].pos).max(1e-4);
                    return lerp(c(w[0].color), c(w[1].color), (t - w[0].pos) / span);
                }
            }
            c(s[s.len() - 1].color)
        }
    }
}

pub fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

/// Palette gradient color at point t (from the N stored points).
pub fn grad_at(g: &[Color32; N], t: f32) -> Color32 {
    let x = t.clamp(0.0, 1.0) * (N - 1) as f32;
    let i = (x.floor() as usize).min(N - 2);
    lerp(g[i], g[i + 1], x - i as f32)
}

fn gradient_palette(
    stops: &[Stop],
    angle: f32,
    accent: [u8; 3],
    wave: [u8; 3],
    shade: f32,
) -> Palette {
    let mut grad = [rgb(0, 0, 0); N];
    for (i, g) in grad.iter_mut().enumerate() {
        *g = sample(stops, i as f32 / (N - 1) as f32);
    }
    let avg = |k: usize| {
        (grad.iter().map(|c| [c.r(), c.g(), c.b()][k] as u32).sum::<u32>() / N as u32) as u8
    };
    let dark = |v: u8| (v as f32 * 0.42) as u8;
    let shade = shade.clamp(0.0, 0.9);
    Palette {
        grad,
        angle,
        surface: Color32::from_black_alpha((shade * 210.0) as u8),
        hover: Color32::from_white_alpha(18),
        bar: Color32::from_black_alpha((shade * 255.0 * 0.92 + 24.0).min(238.0) as u8),
        text: rgb(255, 250, 252),
        muted: rgb(220, 214, 224),
        accent: rgb(accent[0], accent[1], accent[2]),
        wave: rgb(wave[0], wave[1], wave[2]),
        window: rgb(dark(avg(0)), dark(avg(1)), dark(avg(2))),
        field: Color32::from_black_alpha(118),
        opacity: 1.0,
        rounding: 10.0,
    }
}

impl ThemeSettings {
    pub fn palette(&self) -> Palette {
        let mut p = match self.preset.as_str() {
            "midnight" => MIDNIGHT,
            "gta6" => gradient_palette(&GTA6_STOPS, 180.0, [255, 79, 163], [41, 211, 255], 0.3),
            "ocean" => gradient_palette(&OCEAN_STOPS, 160.0, [61, 224, 255], [140, 120, 255], 0.3),
            "brasil" => {
                let mut b =
                    gradient_palette(&BRASIL_STOPS, 145.0, [255, 223, 0], [34, 155, 255], 0.42);
                b.text = rgb(250, 252, 240);
                b.muted = rgb(202, 222, 194);
                b.window = rgb(4, 34, 18);
                b.surface = Color32::from_rgba_unmultiplied(4, 32, 16, 130);
                b.bar = Color32::from_rgba_unmultiplied(4, 22, 14, 210);
                b.hover = Color32::from_rgba_unmultiplied(255, 223, 0, 28);
                b.field = Color32::from_rgba_unmultiplied(0, 20, 10, 160);
                b
            }
            "custom" => {
                let mut c =
                    gradient_palette(&self.stops, self.angle, self.accent, self.wave, self.shade);
                if let Some(t) = self.text_color {
                    c.text = rgb(t[0], t[1], t[2]);
                }
                if let Some(m) = self.muted_color {
                    c.muted = rgb(m[0], m[1], m[2]);
                }
                if let Some(s) = self.surface_color {
                    let a = (self.shade.clamp(0.0, 0.95) * 230.0).max(20.0) as u8;
                    c.surface = Color32::from_rgba_unmultiplied(s[0], s[1], s[2], a);
                }
                if let Some(b) = self.bar_color {
                    let a = (self.shade.clamp(0.0, 0.95) * 245.0 + 30.0).min(245.0) as u8;
                    c.bar = Color32::from_rgba_unmultiplied(b[0], b[1], b[2], a);
                }
                if let Some(h) = self.hover_color {
                    c.hover = Color32::from_rgba_unmultiplied(h[0], h[1], h[2], 36);
                }
                if let Some(w) = self.window_color {
                    c.window = rgb(w[0], w[1], w[2]);
                }
                if let Some(f) = self.field_color {
                    c.field = Color32::from_rgba_unmultiplied(f[0], f[1], f[2], 185);
                }
                c
            }
            _ => DARK,
        };
        p.opacity = self.opacity.clamp(0.3, 1.0);
        p.rounding = self.rounding.clamp(0.0, 24.0);
        p
    }

    /// Keys of the current theme, so "Custom" starts from what is selected now.
    pub fn stops_of(preset: &str) -> Vec<Stop> {
        match preset {
            "gta6" => GTA6_STOPS.to_vec(),
            "ocean" => OCEAN_STOPS.to_vec(),
            "brasil" => BRASIL_STOPS.to_vec(),
            "midnight" => vec![stop(0.0, 0, 0, 0), stop(1.0, 20, 20, 24)],
            _ => vec![stop(0.0, 18, 18, 18), stop(1.0, 40, 40, 46)],
        }
    }

    /// Convert any preset into an editable "custom" theme preserving its colors.
    pub fn to_custom(&self) -> ThemeSettings {
        if self.preset == "custom" {
            return self.clone();
        }
        let p = self.palette();
        let to_rgb = |c: Color32| [c.r(), c.g(), c.b()];
        let is_brasil = self.preset == "brasil";
        ThemeSettings {
            preset: "custom".into(),
            name: if !self.name.is_empty() {
                self.name.clone()
            } else if is_brasil {
                "Brasil / Patriota".into()
            } else {
                self.preset.clone()
            },
            stops: ThemeSettings::stops_of(&self.preset),
            angle: p.angle,
            accent: to_rgb(p.accent),
            wave: to_rgb(p.wave),
            shade: if matches!(self.preset.as_str(), "dark" | "midnight") {
                0.6
            } else if is_brasil {
                0.42
            } else {
                0.35
            },
            opacity: self.opacity,
            text_color: if is_brasil {
                Some([250, 252, 240])
            } else {
                None
            },
            muted_color: if is_brasil {
                Some([202, 222, 194])
            } else {
                None
            },
            surface_color: if is_brasil { Some([4, 32, 16]) } else { None },
            bar_color: if is_brasil { Some([4, 22, 14]) } else { None },
            hover_color: if is_brasil {
                Some([255, 223, 0])
            } else {
                None
            },
            window_color: if is_brasil { Some([4, 34, 18]) } else { None },
            field_color: if is_brasil { Some([0, 20, 10]) } else { None },
            rounding: self.rounding,
            bg_image: self.bg_image.clone(),
            bg_fit: self.bg_fit.clone(),
            bg_opacity: self.bg_opacity,
            bg_dim: self.bg_dim,
            bg_dim_color: self.bg_dim_color,
            bg_zoom: self.bg_zoom,
            bg_pos_x: self.bg_pos_x,
            bg_pos_y: self.bg_pos_y,
        }
    }

    /// Preview for a theme card.
    pub fn preview(preset: &str, current: &ThemeSettings) -> Palette {
        ThemeSettings {
            preset: preset.into(),
            ..current.clone()
        }
        .palette()
    }
}

fn lerp_palette(a: &Palette, b: &Palette, t: f32) -> Palette {
    let mut grad = a.grad;
    for (i, g) in grad.iter_mut().enumerate() {
        *g = lerp(a.grad[i], b.grad[i], t);
    }
    let mut da = (b.angle - a.angle) % 360.0;
    if da > 180.0 {
        da -= 360.0;
    } else if da < -180.0 {
        da += 360.0;
    }
    Palette {
        grad,
        angle: a.angle + da * t,
        surface: lerp(a.surface, b.surface, t),
        hover: lerp(a.hover, b.hover, t),
        bar: lerp(a.bar, b.bar, t),
        text: lerp(a.text, b.text, t),
        muted: lerp(a.muted, b.muted, t),
        accent: lerp(a.accent, b.accent, t),
        wave: lerp(a.wave, b.wave, t),
        window: lerp(a.window, b.window, t),
        field: lerp(a.field, b.field, t),
        opacity: a.opacity + (b.opacity - a.opacity) * t,
        rounding: a.rounding + (b.rounding - a.rounding) * t,
    }
}

struct State {
    shown: Palette,
    from: Palette,
    to: Palette,
    start: Option<Instant>,
}

static STATE: RwLock<State> = RwLock::new(State {
    shown: DARK,
    from: DARK,
    to: DARK,
    start: None,
});

/// The current (possibly animating) palette.
pub fn pal() -> Palette {
    STATE.read().unwrap().shown
}

/// Immediately, without animation (at startup).
pub fn set(p: Palette) {
    let mut s = STATE.write().unwrap();
    *s = State {
        shown: p,
        from: p,
        to: p,
        start: None,
    };
}

/// Smoothly transition to a new palette.
pub fn transition_to(p: Palette, instant: bool) {
    let mut s = STATE.write().unwrap();
    if instant {
        *s = State {
            shown: p,
            from: p,
            to: p,
            start: None,
        };
    } else {
        s.from = s.shown;
        s.to = p;
        s.start = Some(Instant::now());
    }
}

/// Advance the animation. Returns true while the transition runs (needs repainting).
pub fn tick() -> bool {
    let mut s = STATE.write().unwrap();
    let Some(start) = s.start else { return false };
    let t = (start.elapsed().as_secs_f32() / 0.45).min(1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    s.shown = lerp_palette(&s.from, &s.to, e);
    if t >= 1.0 {
        s.shown = s.to;
        s.start = None;
    }
    true
}

// =====================================================================
// Background image loading (PNG/JPEG -> egui TextureHandle)
// =====================================================================

pub fn themes_dir() -> PathBuf {
    let d = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("scloud")
        .join("themes");
    let _ = std::fs::create_dir_all(d.join("assets"));
    d
}

pub fn load_bg_texture(ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
    let p = Path::new(path.trim());
    if path.trim().is_empty() || !p.is_file() {
        return None;
    }
    let img = image::open(p).ok()?;
    let (w, h) = (img.width(), img.height());
    // Downscale huge wallpapers so VRAM stays light on any GPU
    let img = if w > 2560 || h > 2560 {
        img.resize(2560, 2560, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let ci = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    Some(ctx.load_texture("theme-bg-image", ci, TextureOptions::LINEAR))
}

// =====================================================================
// Portable `.scloud-theme` packages (JSON with embedded base64 images)
// =====================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThemePackage {
    pub format: u32,
    pub name: String,
    #[serde(default)]
    pub author: String,
    pub theme: ThemeSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_image_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_image_ext: Option<String>,
}

const B64_ALPH: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPH[((n >> 18) & 63) as usize] as char);
        out.push(B64_ALPH[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPH[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPH[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn b64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn sanitize_filename(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('_').to_string();
    if s.is_empty() {
        "theme".into()
    } else {
        s.chars().take(48).collect()
    }
}

/// Export the current theme (with embedded background image if present) to a JSON string.
pub fn export_package(theme: &ThemeSettings, name: &str, author: &str) -> Result<String, String> {
    let mut t = theme.to_custom();
    t.name = name.trim().to_string();
    let mut bg_image_b64 = None;
    let mut bg_image_ext = None;
    if !t.bg_image.trim().is_empty() {
        let p = Path::new(t.bg_image.trim());
        if p.is_file() {
            let bytes = std::fs::read(p)
                .map_err(|e| format!("Não foi possível ler a imagem de fundo: {e}"))?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err("Imagem de fundo maior que 8 MB — use uma imagem menor para exportar".into());
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .filter(|s| s == "png" || s == "jpg" || s == "jpeg")
                .unwrap_or_else(|| "png".into());
            bg_image_b64 = Some(b64_encode(&bytes));
            bg_image_ext = Some(if ext == "jpeg" { "jpg".into() } else { ext });
        }
    }
    // Clear local absolute path inside portable package so recipients use the embedded image cleanly
    t.bg_image.clear();
    let pkg = ThemePackage {
        format: 1,
        name: if name.trim().is_empty() {
            "Tema SCloud".into()
        } else {
            name.trim().into()
        },
        author: author.trim().into(),
        theme: t,
        bg_image_b64,
        bg_image_ext,
    };
    serde_json::to_string_pretty(&pkg).map_err(|e| format!("Erro ao gerar JSON do tema: {e}"))
}

/// Import a `.scloud-theme` JSON package, extracting any embedded image into `~/.config/scloud/themes/assets/`.
pub fn import_package(json: &str) -> Result<(String, ThemeSettings), String> {
    let pkg: ThemePackage = serde_json::from_str(json)
        .map_err(|e| format!("Arquivo .scloud-theme inválido: {e}"))?;
    let mut theme = pkg.theme;
    theme.preset = "custom".into();
    if theme.name.is_empty() {
        theme.name = pkg.name.clone();
    }
    if let Some(b64) = pkg.bg_image_b64 {
        let bytes = b64_decode(&b64).ok_or_else(|| "Imagem embutida corrompida (base64)".to_string())?;
        let ext = pkg
            .bg_image_ext
            .as_deref()
            .filter(|e| *e == "png" || *e == "jpg" || *e == "jpeg")
            .unwrap_or("png");
        let hash = crc8(&bytes[..bytes.len().min(512)]);
        let dir = themes_dir().join("assets");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(format!("{}_{}_{:02x}.{}", sanitize_filename(&pkg.name), bytes.len(), hash, ext));
        std::fs::write(&file, &bytes)
            .map_err(|e| format!("Não foi possível salvar a imagem extraída: {e}"))?;
        theme.bg_image = file.to_string_lossy().to_string();
    }
    Ok((pkg.name, theme))
}

/// List saved `.scloud-theme` files inside `~/.config/scloud/themes/`.
pub fn list_package_files() -> Vec<(String, PathBuf)> {
    let dir = themes_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("scloud-theme") {
            let name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("tema")
                .to_string();
            out.push((name, p));
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

// =====================================================================
// Compact theme codes (Crockford Base32) — backward compatible with v1
// =====================================================================

const ALPH: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_VERSION: u8 = 1;

fn crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn b32_encode(bytes: &[u8]) -> String {
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPH[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPH[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn b32_decode(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0u32);
    for c in s.chars() {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let v = ALPH.iter().position(|&a| a as char == c)? as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

impl ThemeSettings {
    /// Theme code for sharing colors/gradient without images: groups of 5 characters.
    pub fn to_code(&self) -> String {
        let t = self.to_custom();
        let mut stops = t.stops.clone();
        stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        stops.truncate(12);
        let mut b = vec![CODE_VERSION, stops.len() as u8];
        for s in &stops {
            b.push((s.pos.clamp(0.0, 1.0) * 255.0).round() as u8);
            b.extend_from_slice(&s.color);
        }
        let angle = (t.angle.rem_euclid(360.0)).round() as u16;
        b.extend_from_slice(&angle.to_be_bytes());
        b.extend_from_slice(&t.accent);
        b.extend_from_slice(&t.wave);
        b.push((t.shade.clamp(0.0, 1.0) * 255.0).round() as u8);
        b.push((t.opacity.clamp(0.0, 1.0) * 255.0).round() as u8);
        b.push(crc8(&b));
        let raw = b32_encode(&b);
        raw.as_bytes()
            .chunks(5)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("-")
    }

    /// Parse a compact theme code. Error if damaged or has a typo.
    pub fn from_code(code: &str) -> Result<ThemeSettings, ()> {
        let clean: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let b = b32_decode(&clean).ok_or(())?;
        if b.len() < 3 || b[0] != CODE_VERSION {
            return Err(());
        }
        let n = b[1] as usize;
        let need = 2 + n * 4 + 2 + 3 + 3 + 1 + 1;
        if n < 1 || b.len() < need + 1 || crc8(&b[..need]) != b[need] {
            return Err(());
        }
        let mut i = 2;
        let mut stops = Vec::new();
        for _ in 0..n {
            stops.push(Stop {
                pos: b[i] as f32 / 255.0,
                color: [b[i + 1], b[i + 2], b[i + 3]],
            });
            i += 4;
        }
        let angle = u16::from_be_bytes([b[i], b[i + 1]]) as f32;
        i += 2;
        let accent = [b[i], b[i + 1], b[i + 2]];
        let wave = [b[i + 3], b[i + 4], b[i + 5]];
        let shade = b[i + 6] as f32 / 255.0;
        let opacity = (b[i + 7] as f32 / 255.0).clamp(0.3, 1.0);
        Ok(ThemeSettings {
            preset: "custom".into(),
            stops,
            angle,
            accent,
            wave,
            shade,
            opacity,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let t = ThemeSettings {
            preset: "brasil".into(),
            ..Default::default()
        };
        let code = t.to_code();
        let back = ThemeSettings::from_code(&code).unwrap();
        assert_eq!(back.stops.len(), BRASIL_STOPS.len());
        assert_eq!(back.to_code(), code);
    }

    #[test]
    fn b64_roundtrip() {
        let data = b"SCloud Brasil Theme PNG bytes 12345!";
        let enc = b64_encode(data);
        let dec = b64_decode(&enc).unwrap();
        assert_eq!(dec, data);
    }
}
