//! Diffosaur cute light/dark palettes (soft green accent, rounder corners) (canvas/subtle/border/fg/
//! muted/accent/success/danger and diff add/delete colors).

use eframe::egui::{Color32, Context, Margin, Vec2, Visuals};

/// User's theme choice. `System` follows the OS/browser preference
/// (egui reports it via `Context::system_theme`); when the platform
/// does not report one, it resolves to dark (the app default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePref {
    #[default]
    Dark,
    Light,
    System,
}

impl ThemePref {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemePref::Dark => "dark",
            ThemePref::Light => "light",
            ThemePref::System => "system",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "dark" => Some(ThemePref::Dark),
            "light" => Some(ThemePref::Light),
            "system" => Some(ThemePref::System),
            _ => None,
        }
    }

    /// Resolve to "is dark". `system_dark` is the platform preference,
    /// if it reports one.
    pub fn resolve_dark(self, system_dark: Option<bool>) -> bool {
        match self {
            ThemePref::Dark => true,
            ThemePref::Light => false,
            ThemePref::System => system_dark.unwrap_or(true),
        }
    }

    /// The explicit opposite of the currently resolved theme (the
    /// `t` shortcut): toggling out of `System` lands on the explicit
    /// theme the user asked to see.
    pub fn toggled(self, system_dark: Option<bool>) -> Self {
        if self.resolve_dark(system_dark) {
            ThemePref::Light
        } else {
            ThemePref::Dark
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub panel_bg: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub added_bg: Color32,
    pub added_gutter: Color32,
    pub removed_bg: Color32,
    pub removed_gutter: Color32,
    pub hunk_bg: Color32,
    pub hunk_fg: Color32,
    pub gutter_fg: Color32,
    pub code_bg: Color32,
    pub code_fg: Color32,
    pub link: Color32,
    pub accent: Color32,
    /// Fill for primary / selected controls (white text on top):
    /// a shade darker than `accent` in dark mode so white labels
    /// keep enough contrast.
    pub primary_bg: Color32,
    pub primary_hover_bg: Color32,
    pub success: Color32,
    /// Amber for modified files / warnings (GitHub attention fg).
    pub warning: Color32,
    pub added_word_bg: Color32,
    pub removed_word_bg: Color32,
    /// Text-selection highlight (GitHub Primer selection colors).
    pub selection_bg: Color32,
    pub error_bg: Color32,
    pub error_fg: Color32,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

impl Palette {
    pub fn light() -> Self {
        Self {
            dark: false,
            bg: rgb(247, 250, 247),
            panel_bg: rgb(255, 255, 255),
            border: rgb(216, 228, 218),
            text: rgb(31, 35, 40),
            muted: rgb(101, 109, 118),
            added_bg: rgb(218, 251, 225),
            added_gutter: rgb(172, 238, 187),
            removed_bg: rgb(255, 235, 233),
            removed_gutter: rgb(255, 206, 203),
            hunk_bg: rgb(230, 246, 235),
            hunk_fg: rgb(20, 110, 55),
            gutter_fg: rgb(101, 109, 118),
            code_bg: rgb(239, 241, 243),
            code_fg: rgb(31, 35, 40),
            link: rgb(31, 136, 61),
            accent: rgb(31, 136, 61),
            primary_bg: rgb(31, 136, 61),
            primary_hover_bg: rgb(26, 117, 52),
            success: rgb(26, 127, 55),
            warning: rgb(154, 103, 0),
            added_word_bg: rgb(172, 238, 187),
            removed_word_bg: rgb(255, 206, 203),
            selection_bg: rgb(190, 235, 203),
            error_bg: rgb(255, 235, 233),
            error_fg: rgb(209, 36, 47),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(13, 17, 23),
            panel_bg: rgb(22, 27, 34),
            border: rgb(42, 50, 46),
            text: rgb(230, 237, 243),
            muted: rgb(132, 141, 151),
            added_bg: rgb(26, 58, 43),
            added_gutter: rgb(23, 69, 43),
            removed_bg: rgb(84, 35, 40),
            removed_gutter: rgb(93, 35, 40),
            hunk_bg: rgb(24, 43, 32),
            hunk_fg: rgb(126, 231, 162),
            gutter_fg: rgb(132, 141, 151),
            code_bg: rgb(52, 58, 66),
            code_fg: rgb(230, 237, 243),
            link: rgb(86, 211, 117),
            accent: rgb(63, 185, 80),
            primary_bg: rgb(35, 134, 54),
            primary_hover_bg: rgb(46, 160, 67),
            success: rgb(63, 185, 80),
            warning: rgb(210, 153, 34),
            added_word_bg: rgb(46, 106, 66),
            removed_word_bg: rgb(140, 58, 63),
            selection_bg: rgb(35, 94, 52),
            error_bg: rgb(63, 29, 32),
            error_fg: rgb(248, 81, 73),
        }
    }

    pub fn visuals(&self) -> Visuals {
        let mut v = if self.dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        v.panel_fill = self.panel_bg;
        v.window_fill = self.bg;
        v.extreme_bg_color = self.bg;
        v.faint_bg_color = self.panel_bg;
        v.override_text_color = Some(self.text);
        v.hyperlink_color = self.link;
        v.widgets.noninteractive.bg_stroke.color = self.border;
        v.widgets.inactive.bg_fill = self.panel_bg;
        v.widgets.inactive.bg_stroke.color = self.border;
        v.widgets.inactive.fg_stroke.color = self.text;
        v.widgets.hovered.bg_fill = self.border;
        v.widgets.hovered.bg_stroke.color = self.border;
        v.widgets.active.bg_fill = self.accent;
        v.selection.bg_fill = self.selection_bg;
        // Cute Diffosaur: soft 10px rounded controls everywhere.
        for widget in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            widget.corner_radius = eframe::egui::CornerRadius::same(10);
        }
        v.window_corner_radius = eframe::egui::CornerRadius::same(10);
        v.menu_corner_radius = eframe::egui::CornerRadius::same(10);
        v
    }
}

impl Palette {
    /// Apply this palette plus Diffosaur's shared spacing to the whole UI.
    ///
    /// egui's defaults (button padding 8x2, 20px-tall controls, 4px row
    /// spacing) made toolbar buttons look cramped and uneven next to text
    /// fields. These values give every control the same comfortable height
    /// and breathing room in both themes:
    /// - buttons/selectable labels: 10x5 padding, at least 28px tall
    /// - widgets: 8px apart horizontally, 6px between rows
    /// - windows/menus: 10px / 8px inner margins
    pub fn apply(&self, ctx: &Context) {
        ctx.set_visuals(self.visuals());
        ctx.all_styles_mut(|style| {
            let spacing = &mut style.spacing;
            spacing.item_spacing = Vec2::new(10.0, 8.0);
            spacing.button_padding = Vec2::new(14.0, 7.0);
            spacing.interact_size = Vec2::new(44.0, 32.0);
            spacing.window_margin = Margin::same(14);
            spacing.menu_margin = Margin::same(10);
            spacing.icon_spacing = 8.0;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_pref_parse_roundtrip_and_resolve() {
        for pref in [ThemePref::Dark, ThemePref::Light, ThemePref::System] {
            assert_eq!(ThemePref::parse(pref.as_str()), Some(pref));
        }
        assert_eq!(ThemePref::parse(" Dark "), Some(ThemePref::Dark));
        assert_eq!(ThemePref::parse("sepia"), None);
        assert!(ThemePref::Dark.resolve_dark(Some(false)));
        assert!(!ThemePref::Light.resolve_dark(Some(true)));
        assert!(ThemePref::System.resolve_dark(Some(true)));
        assert!(!ThemePref::System.resolve_dark(Some(false)));
        // No platform report: dark, the app default.
        assert!(ThemePref::System.resolve_dark(None));
        // `t` toggles to the explicit opposite of what is shown.
        assert_eq!(ThemePref::System.toggled(Some(true)), ThemePref::Light);
        assert_eq!(ThemePref::System.toggled(Some(false)), ThemePref::Dark);
        assert_eq!(ThemePref::Dark.toggled(None), ThemePref::Light);
        assert_eq!(ThemePref::Light.toggled(None), ThemePref::Dark);
    }
}
