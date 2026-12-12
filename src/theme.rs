//! GitHub-like light/dark palettes.

use eframe::egui::{Color32, Context, Margin, Vec2, Visuals};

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
            bg: rgb(255, 255, 255),
            panel_bg: rgb(246, 248, 250),
            border: rgb(208, 215, 222),
            text: rgb(31, 35, 40),
            muted: rgb(101, 109, 118),
            added_bg: rgb(230, 255, 237),
            added_gutter: rgb(204, 255, 216),
            removed_bg: rgb(255, 235, 233),
            removed_gutter: rgb(255, 215, 213),
            hunk_bg: rgb(221, 244, 255),
            hunk_fg: rgb(84, 174, 255),
            gutter_fg: rgb(110, 119, 129),
            code_bg: rgb(239, 241, 243),
            code_fg: rgb(31, 35, 40),
            link: rgb(9, 105, 218),
            accent: rgb(31, 136, 61),
            error_bg: rgb(255, 235, 233),
            error_fg: rgb(207, 34, 46),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(13, 17, 23),
            panel_bg: rgb(22, 27, 34),
            border: rgb(48, 54, 61),
            text: rgb(230, 237, 243),
            muted: rgb(139, 148, 158),
            added_bg: rgb(18, 46, 31),
            added_gutter: rgb(23, 69, 43),
            removed_bg: rgb(63, 29, 32),
            removed_gutter: rgb(93, 35, 40),
            hunk_bg: rgb(18, 35, 55),
            hunk_fg: rgb(121, 192, 255),
            gutter_fg: rgb(110, 118, 129),
            code_bg: rgb(52, 58, 66),
            code_fg: rgb(230, 237, 243),
            link: rgb(47, 129, 247),
            accent: rgb(63, 185, 80),
            error_bg: rgb(63, 29, 32),
            error_fg: rgb(255, 123, 114),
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
        v.widgets.inactive.fg_stroke.color = self.text;
        v.widgets.hovered.bg_fill = self.border;
        v.widgets.active.bg_fill = self.accent;
        v.selection.bg_fill = self.link;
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
            spacing.item_spacing = Vec2::new(8.0, 6.0);
            spacing.button_padding = Vec2::new(10.0, 5.0);
            spacing.interact_size = Vec2::new(40.0, 28.0);
            spacing.window_margin = Margin::same(10);
            spacing.menu_margin = Margin::same(8);
            spacing.icon_spacing = 6.0;
        });
    }
}
