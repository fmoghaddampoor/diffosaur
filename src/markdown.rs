//! A lightweight Markdown renderer drawn with egui primitives only
//! (so it is GPU-rendered like everything else). Supports headings,
//! bold/italic/code spans, links (shown as text), lists, blockquotes,
//! horizontal rules and fenced code blocks. It is intentionally small:
//! no tables, images or HTML in v1.

use eframe::egui::{self, Color32, FontId, RichText};

use crate::theme::Palette;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub link: bool,
}

impl Span {
    fn plain(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            bold: false,
            italic: false,
            code: false,
            link: false,
        }
    }
}

/// Parse inline Markdown: `**bold**`, `*italic*` / `_italic_`, `` `code` ``
/// and `[text](url)` (rendered as `text (url)`).
pub fn parse_inline(input: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut rest = input;
    while !rest.is_empty() {
        // Find the earliest special marker.
        let mut best: Option<(usize, &str)> = None;
        for marker in ["**", "`", "[", "*", "_"] {
            if let Some(idx) = rest.find(marker) {
                if best.is_none_or(|(b, _)| idx < b) {
                    best = Some((idx, marker));
                }
            }
        }
        let Some((idx, marker)) = best else {
            spans.push(Span::plain(rest));
            break;
        };
        if idx > 0 {
            spans.push(Span::plain(&rest[..idx]));
            rest = &rest[idx..];
            continue;
        }
        // `rest` starts with `marker`.
        let after = &rest[marker.len()..];
        let parsed: Option<(Span, usize)> = match marker {
            "**" => after.find("**").map(|end| {
                (
                    Span {
                        bold: true,
                        ..Span::plain(&after[..end])
                    },
                    2 + end + 2,
                )
            }),
            "`" => after.find('`').map(|end| {
                (
                    Span {
                        code: true,
                        ..Span::plain(&after[..end])
                    },
                    1 + end + 1,
                )
            }),
            "*" | "_" => after.find(marker).and_then(|end| {
                (end > 0).then(|| {
                    (
                        Span {
                            italic: true,
                            ..Span::plain(&after[..end])
                        },
                        1 + end + 1,
                    )
                })
            }),
            "[" => (|| {
                let close = after.find("](")?;
                let url_start = close + 2;
                let url_end = after[url_start..].find(')')? + url_start;
                let text = &after[..close];
                let url = &after[url_start..url_end];
                Some((
                    Span {
                        link: true,
                        ..Span::plain(&format!("{text} ({url})"))
                    },
                    1 + url_end + 1,
                ))
            })(),
            _ => None,
        };
        match parsed {
            Some((span, consumed)) => {
                spans.push(span);
                rest = &rest[consumed..];
            }
            None => {
                // Unmatched marker: emit it literally and move on.
                spans.push(Span::plain(marker));
                rest = after;
            }
        }
    }
    spans.into_iter().filter(|s| !s.text.is_empty()).collect()
}

fn render_inline(ui: &mut egui::Ui, text: &str, base_size: f32, palette: &Palette) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for span in parse_inline(text) {
            let mut rich = RichText::new(&span.text).size(base_size);
            if span.bold {
                rich = rich.strong();
            }
            if span.italic {
                rich = rich.italics();
            }
            if span.code {
                rich = rich
                    .font(FontId::monospace(base_size - 1.0))
                    .background_color(palette.code_bg)
                    .color(palette.code_fg);
            }
            if span.link {
                rich = rich.color(palette.link).underline();
            }
            ui.label(rich);
        }
    });
}

/// Render a Markdown document into `ui`.
pub fn render_markdown(ui: &mut egui::Ui, source: &str, palette: &Palette) {
    let mut in_code_block = false;
    let mut code_lines: Vec<String> = Vec::new();

    let flush_code = |ui: &mut egui::Ui, lines: &mut Vec<String>| {
        if lines.is_empty() {
            return;
        }
        egui::Frame::new()
            .fill(palette.code_bg)
            .inner_margin(8)
            .corner_radius(6)
            .show(ui, |ui| {
                for line in lines.iter() {
                    ui.label(
                        RichText::new(if line.is_empty() { " " } else { line })
                            .font(FontId::monospace(13.0))
                            .color(palette.code_fg),
                    );
                }
            });
        lines.clear();
        ui.add_space(6.0);
    };

    for raw in source.lines() {
        let line = raw.trim_end();
        if line.trim_start().starts_with("```") {
            if in_code_block {
                flush_code(ui, &mut code_lines);
            }
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block {
            code_lines.push(raw.to_owned());
            continue;
        }
        if line.trim().is_empty() {
            ui.add_space(4.0);
            continue;
        }
        if matches!(line.trim(), "---" | "***" | "___") {
            ui.separator();
            continue;
        }
        // Headings
        let hashes = line.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
            let size = [26.0, 22.0, 19.0, 17.0, 15.0, 14.0][hashes - 1];
            ui.add_space(if hashes <= 2 { 8.0 } else { 4.0 });
            render_inline(ui, line[hashes..].trim(), size, palette);
            if hashes <= 2 {
                ui.separator();
            }
            continue;
        }
        // Blockquote
        if let Some(rest) = line.trim_start().strip_prefix("> ") {
            ui.horizontal(|ui| {
                ui.colored_label(palette.muted, "│");
                render_inline(ui, rest, 14.0, palette);
            });
            continue;
        }
        // Unordered list (with simple indentation)
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            // Task-list checkbox, shown as text.
            let rest = rest
                .strip_prefix("[ ] ")
                .map(|r| format!("☐ {r}"))
                .or_else(|| rest.strip_prefix("[x] ").map(|r| format!("☑ {r}")))
                .unwrap_or_else(|| rest.to_owned());
            ui.horizontal(|ui| {
                ui.add_space(12.0 + indent as f32 * 6.0);
                ui.label("•");
                render_inline(ui, &rest, 14.0, palette);
            });
            continue;
        }
        // Ordered list: `1. text`
        let digits: usize = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && trimmed[digits..].starts_with(". ") {
            ui.horizontal(|ui| {
                ui.add_space(12.0 + indent as f32 * 6.0);
                ui.label(format!("{}.", &trimmed[..digits]));
                render_inline(ui, trimmed[digits + 2..].trim(), 14.0, palette);
            });
            continue;
        }
        render_inline(ui, line, 14.0, palette);
    }
    if in_code_block {
        flush_code(ui, &mut code_lines);
    }
}

/// Colors used only by the Markdown renderer are part of [`Palette`];
/// this helper exists so `Color32` stays referenced in docs builds.
#[allow(dead_code)]
fn _color_type(_: Color32) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_bold_code_link() {
        let spans = parse_inline("a **bold** and `code` and [site](https://example.com) end");
        assert_eq!(spans.len(), 7);
        assert!(spans[1].bold && spans[1].text == "bold");
        assert!(spans[3].code && spans[3].text == "code");
        assert!(spans[5].link && spans[5].text == "site (https://example.com)");
    }

    #[test]
    fn inline_italic_and_unmatched_marker() {
        let spans = parse_inline("*hi* there **oops");
        assert!(spans[0].italic);
        assert!(spans.iter().any(|s| s.text.contains("**")));
    }
}
