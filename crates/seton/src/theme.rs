//! Seton's design tokens: a warm paper/ink palette, a three-voice type system
//! (serif prose for writing, humanist sans for chrome, mono for metadata), and
//! a sync step that pushes the palette into `gpui-component`'s own theme so the
//! inputs, scrollbars and caret all match.

use gpui::{App, Global, Hsla, Pixels, SharedString, Window, WindowAppearance, px, rgb, rgba};
use gpui_component::Theme;

#[derive(Clone, Debug)]
pub struct SetonTheme {
    // Surfaces
    pub bg: Hsla,
    pub sidebar: Hsla,
    pub raised: Hsla,
    pub hover: Hsla,
    pub scrim: Hsla,

    // Ink
    pub fg: Hsla,
    pub ink_soft: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,

    // Lines
    pub hairline: Hsla,
    pub rule: Hsla,

    // Accents
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_fg: Hsla,
    pub mark: Hsla,
    pub mark_fg: Hsla,
    pub selection: Hsla,
    pub danger: Hsla,
    /// Low-alpha danger wash for armed (about-to-delete) states.
    pub danger_soft: Hsla,
    pub ok: Hsla,

    // Type
    pub prose_font: SharedString,
    pub ui_font: SharedString,
    pub mono_font: SharedString,
    pub prose_size: Pixels,
    pub ui_size: Pixels,
    pub small_size: Pixels,
    pub meta_size: Pixels,

    // Shape
    pub radius: Pixels,
    pub radius_sm: Pixels,
    pub measure: Pixels,
    pub sidebar_width: Pixels,
}

impl Global for SetonTheme {}

const PROSE_FONTS: &[&str] = &[
    "Iowan Old Style",
    "Charter",
    "Literata",
    "Source Serif 4",
    "Source Serif Pro",
    "C059",
    "Georgia",
    "Noto Serif",
    "DejaVu Serif",
];

const UI_FONTS: &[&str] = &[
    "Atkinson Hyperlegible Next",
    "Atkinson Hyperlegible",
    "SF Pro Text",
    "Segoe UI Variable Text",
    "Segoe UI",
    "Adwaita Sans",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
];

const MONO_FONTS: &[&str] = &[
    "Departure Mono",
    "Atkinson Hyperlegible Mono",
    "JetBrains Mono",
    "SF Mono",
    "Menlo",
    "Cascadia Mono",
    "Consolas",
    "DejaVu Sans Mono",
];

fn pick_font(available: &[String], preferred: &[&'static str], fallback: &str) -> SharedString {
    preferred
        .iter()
        .find(|name| available.iter().any(|a| a == *name))
        .map(|name| SharedString::from(*name))
        .unwrap_or_else(|| SharedString::from(fallback.to_string()))
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn hexa(value: u32) -> Hsla {
    rgba(value).into()
}

impl SetonTheme {
    fn palette(dark: bool, prose: SharedString, ui: SharedString, mono: SharedString) -> Self {
        if dark {
            Self {
                bg: hex(0x1b1916),
                sidebar: hex(0x161412),
                raised: hex(0x23211d),
                hover: hexa(0xe9e3d80d),
                scrim: hexa(0x0000008c),
                fg: hex(0xe8e2d6),
                ink_soft: hex(0xb4ab9c),
                muted: hex(0x857c6e),
                faint: hex(0x5a544b),
                hairline: hex(0x2b2824),
                rule: hex(0x3a3630),
                accent: hex(0xe2795c),
                accent_soft: hexa(0xe2795c24),
                accent_fg: hex(0x1b1916),
                mark: hexa(0xd9b44a3d),
                mark_fg: hex(0xf5e7b8),
                selection: hexa(0xe2795c3d),
                danger: hex(0xe8664f),
                danger_soft: hexa(0xe8664f29),
                ok: hex(0x8fb48a),
                prose_font: prose,
                ui_font: ui,
                mono_font: mono,
                ..Self::shared_metrics()
            }
        } else {
            Self {
                bg: hex(0xf6f2ea),
                sidebar: hex(0xefe9de),
                raised: hex(0xfbf8f2),
                hover: hexa(0x231f1a0b),
                scrim: hexa(0x231f1a38),
                fg: hex(0x231f1a),
                ink_soft: hex(0x5d554a),
                muted: hex(0x938978),
                faint: hex(0xbdb3a2),
                hairline: hex(0xe4dccd),
                rule: hex(0xd5cab6),
                accent: hex(0xb4452b),
                accent_soft: hexa(0xb4452b17),
                accent_fg: hex(0xfbf8f2),
                mark: hexa(0xf0d77a99),
                mark_fg: hex(0x231f1a),
                selection: hexa(0xb4452b2e),
                danger: hex(0xa3301f),
                danger_soft: hexa(0xa3301f1a),
                ok: hex(0x4f7a4a),
                prose_font: prose,
                ui_font: ui,
                mono_font: mono,
                ..Self::shared_metrics()
            }
        }
    }

    fn shared_metrics() -> Self {
        Self {
            bg: Hsla::default(),
            sidebar: Hsla::default(),
            raised: Hsla::default(),
            hover: Hsla::default(),
            scrim: Hsla::default(),
            fg: Hsla::default(),
            ink_soft: Hsla::default(),
            muted: Hsla::default(),
            faint: Hsla::default(),
            hairline: Hsla::default(),
            rule: Hsla::default(),
            accent: Hsla::default(),
            accent_soft: Hsla::default(),
            accent_fg: Hsla::default(),
            mark: Hsla::default(),
            mark_fg: Hsla::default(),
            selection: Hsla::default(),
            danger: Hsla::default(),
            danger_soft: Hsla::default(),
            ok: Hsla::default(),
            prose_font: SharedString::default(),
            ui_font: SharedString::default(),
            mono_font: SharedString::default(),
            prose_size: px(18.0),
            ui_size: px(14.0),
            small_size: px(13.0),
            meta_size: px(11.5),
            radius: px(8.0),
            radius_sm: px(5.0),
            measure: px(680.0),
            sidebar_width: px(304.0),
        }
    }

    /// Resolves fonts against what's installed, picks a palette that matches the
    /// window's appearance (with Linux desktop dark-mode fallback), and installs
    /// both Seton's and gpui-component's theme.
    pub fn install(window: &Window, cx: &mut App) {
        let dark = detect_dark_mode(window.appearance());
        let available = cx.text_system().all_font_names();
        let prose = pick_font(&available, PROSE_FONTS, "serif");
        let ui = pick_font(&available, UI_FONTS, ".SystemUIFont");
        let mono = pick_font(&available, MONO_FONTS, "monospace");

        let theme = Self::palette(dark, prose, ui, mono);
        theme.sync_component_theme(cx);
        cx.set_global(theme);
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    fn sync_component_theme(&self, cx: &mut App) {
        let t = Theme::global_mut(cx);
        t.font_family = self.ui_font.clone();
        t.font_size = self.ui_size;
        t.mono_font_family = self.mono_font.clone();
        t.mono_font_size = self.small_size;
        t.radius = self.radius_sm;
        t.radius_lg = self.radius;
        t.shadow = false;

        let c = &mut t.colors;
        c.background = self.bg;
        c.foreground = self.fg;
        c.border = self.hairline;
        c.input = self.rule;
        c.ring = self.accent;
        c.caret = self.accent;
        c.selection = self.selection;
        c.muted = self.sidebar;
        c.muted_foreground = self.muted;
        c.accent = self.accent_soft;
        c.accent_foreground = self.fg;
        c.primary = self.accent;
        c.primary_hover = self.accent;
        c.primary_active = self.accent;
        c.primary_foreground = self.accent_fg;
        c.secondary = self.hover;
        c.secondary_foreground = self.fg;
        c.popover = self.raised;
        c.popover_foreground = self.fg;
        c.danger = self.danger;
        c.overlay = self.scrim;
        c.scrollbar = gpui::transparent_black();
        c.scrollbar_thumb = self.rule;
        c.scrollbar_thumb_hover = self.muted;
        c.list_hover = self.hover;
        c.list_active = self.accent_soft;
        c.list_active_border = self.accent;
        c.link = self.accent;
        c.link_hover = self.fg;
        c.blue = self.accent;
    }
}

fn detect_dark_mode(appearance: WindowAppearance) -> bool {
    if matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    ) {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        linux_prefers_dark()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
fn linux_prefers_dark() -> bool {
    use std::sync::OnceLock;

    static PREFERS_DARK: OnceLock<bool> = OnceLock::new();
    *PREFERS_DARK.get_or_init(|| {
        if let Ok(gtk_theme) = std::env::var("GTK_THEME")
            && gtk_theme.to_ascii_lowercase().contains("dark")
        {
            return true;
        }

        if let Ok(output) = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output()
            && output.status.success()
        {
            let stdout = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
            if stdout.contains("prefer-dark") {
                return true;
            }
            if stdout.contains("prefer-light") {
                return false;
            }
        }

        if let Some(config_dir) = dirs::config_dir() {
            for rel in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
                if let Ok(contents) = std::fs::read_to_string(config_dir.join(rel)) {
                    for line in contents.lines() {
                        let trimmed = line.trim();
                        if let Some((key, val)) = trimmed.split_once('=')
                            && key.trim() == "gtk-application-prefer-dark-theme"
                        {
                            let v = val.trim().to_ascii_lowercase();
                            if v == "1" || v == "true" {
                                return true;
                            }
                        }
                    }
                }
            }
        }

        false
    })
}
