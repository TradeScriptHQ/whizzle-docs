//! A host page that draws its own toolbars (Whizzle's Docs) asks for the pages alone, in its own
//! colours: no title bar, ribbon, screen bar or status bar, and the area round the pages in the
//! host's background. Set once before the first frame from the web shell's URL.

use std::sync::{Arc, Mutex};

use craft::theme::{ColorToken, Pins, Rgba, ThemeDef, ThemeId, builtins};

struct Embed {
    chromeless: bool,
    transparent: bool,
    theme: Option<Arc<ThemeDef>>,
}

static EMBED: Mutex<Option<Embed>> = Mutex::new(None);

/// `canvas` and `accent` are hex colours (`#1c1c1e` or `1c1c1e`); either may be absent. A `canvas` of
/// `transparent` leaves the area round the pages clear, so the host page shows through.
pub fn configure(chromeless: bool, canvas: Option<&str>, accent: Option<&str>) {
    let transparent = canvas.is_some_and(|c| c.trim().eq_ignore_ascii_case("transparent"));
    let theme = theme_for(canvas, accent).map(Arc::new);
    if let Ok(mut embed) = EMBED.lock() {
        *embed = Some(Embed { chromeless, transparent, theme });
    }
}

/// Whether the area round the pages is left clear for the host page.
pub fn transparent() -> bool {
    EMBED.lock().ok().and_then(|e| e.as_ref().map(|e| e.transparent)).unwrap_or(false)
}

/// Whether the host draws all the chrome.
pub fn chromeless() -> bool {
    EMBED.lock().ok().and_then(|e| e.as_ref().map(|e| e.chromeless)).unwrap_or(false)
}

/// The host's theme, when it sent colours.
pub fn theme() -> Option<Arc<ThemeDef>> {
    EMBED.lock().ok().and_then(|e| e.as_ref().and_then(|e| e.theme.clone()))
}

fn hex(value: Option<&str>) -> Option<Rgba> {
    let value = value?.trim();
    if value.eq_ignore_ascii_case("transparent") {
        return Some(Rgba([0, 0, 0, 0]));
    }
    Rgba::from_hex(value).or_else(|| Rgba::from_hex(&format!("#{value}")))
}

fn pin_canvas(pins: &mut Pins, color: Rgba) {
    // Clear: everything that can fill behind the paper, so the host page shows through.
    let tokens: &[ColorToken] = if color.0[3] == 0 {
        &[ColorToken::SurfaceCanvas, ColorToken::SurfaceCanvasPattern, ColorToken::SurfaceBackground, ColorToken::SurfacePage, ColorToken::SurfaceChrome]
    } else {
        // The rulers' band and corner, and the panel behind them, sit on the desk too.
        &[ColorToken::SurfaceCanvas, ColorToken::SurfaceChrome, ColorToken::SurfaceBackground, ColorToken::SurfacePanel]
    };
    for token in tokens {
        pins.refs.remove(token);
        pins.colors.insert(*token, color);
    }
    // The paper lies flat on the desk: no drop shadow.
    pins.refs.remove(&ColorToken::SurfaceShadow);
    pins.colors.insert(ColorToken::SurfaceShadow, Rgba([0, 0, 0, 0]));
}

fn theme_for(canvas: Option<&str>, accent: Option<&str>) -> Option<ThemeDef> {
    let (canvas, accent) = (hex(canvas), hex(accent));
    if canvas.is_none() && accent.is_none() {
        return None;
    }
    let base = builtins().iter().find(|t| t.id == ThemeId::suite_default())?;
    let mut theme = match accent {
        Some(seed) => base.with_accent(seed),
        None => base.clone(),
    };
    theme.id = ThemeId::parse("whizzle.embed").ok()?;
    theme.name = "Whizzle".into();
    if let Some(color) = canvas {
        pin_canvas(&mut theme.pins.light, color);
        pin_canvas(&mut theme.pins.dark, color);
        for app in theme.apps.values_mut() {
            pin_canvas(&mut app.pins.light, color);
            pin_canvas(&mut app.pins.dark, color);
        }
    }
    Some(theme)
}
