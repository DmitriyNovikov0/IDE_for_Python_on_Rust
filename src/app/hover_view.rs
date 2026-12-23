//! The info popup under a word the pointer rests on: type, signature and
//! documentation from the language server, as in PhpStorm's Quick
//! Documentation on hover.
//!
//! Servers answer in markdown. Code blocks are shown in the editor font;
//! headings, emphasis and links are shown as plain text; `---` draws a line.

use egui::{Color32, Pos2, RichText};

const WIDTH: f32 = 560.0;
const MAX_HEIGHT: f32 = 320.0;
const CODE: Color32 = Color32::from_rgb(214, 216, 222);
const TEXT: Color32 = Color32::from_rgb(190, 192, 200);

/// One piece of the markdown, in order.
#[derive(Debug, PartialEq, Eq)]
pub enum Block {
    Code(String),
    Text(String),
    Rule,
}

/// Splits markdown into code blocks, text paragraphs and rules.
pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut code: Option<String> = None;
    let flush = |text: &mut String, out: &mut Vec<Block>| {
        let paragraph = text.trim();
        if !paragraph.is_empty() {
            out.push(Block::Text(plain(paragraph)));
        }
        text.clear();
    };
    for line in markdown.lines() {
        let fence = line.trim_start().starts_with("```");
        match (&mut code, fence) {
            (Some(body), true) => {
                let body = std::mem::take(body);
                code = None;
                if !body.trim().is_empty() {
                    out.push(Block::Code(body.trim_end().to_string()));
                }
            }
            (Some(body), false) => {
                body.push_str(line);
                body.push('\n');
            }
            (None, true) => {
                flush(&mut text, &mut out);
                code = Some(String::new());
            }
            (None, false) if is_rule(line) => {
                flush(&mut text, &mut out);
                if !matches!(out.last(), None | Some(Block::Rule)) {
                    out.push(Block::Rule);
                }
            }
            (None, false) => {
                text.push_str(line);
                text.push('\n');
            }
        }
    }
    if let Some(body) = code {
        if !body.trim().is_empty() {
            out.push(Block::Code(body.trim_end().to_string()));
        }
    }
    flush(&mut text, &mut out);
    while matches!(out.last(), Some(Block::Rule)) {
        out.pop();
    }
    out
}

fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3 && (line.chars().all(|ch| ch == '-') || line.chars().all(|ch| ch == '*'))
}

/// Markdown marks removed: `**a**` → `a`, `[text](url)` → `text`,
/// `# Title` → `Title`, `\_` → `_`.
fn plain(markdown: &str) -> String {
    let mut lines = Vec::new();
    for line in markdown.lines() {
        let line = line.trim_start_matches('#').trim_start();
        let mut out = String::with_capacity(line.len());
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    if let Some(next) = chars.next() {
                        out.push(next);
                    }
                }
                '*' | '`' => {}
                '[' => {
                    let label: String = chars.by_ref().take_while(|&c| c != ']').collect();
                    out.push_str(&label);
                    if chars.peek() == Some(&'(') {
                        for c in chars.by_ref() {
                            if c == ')' {
                                break;
                            }
                        }
                    }
                }
                _ => out.push(ch),
            }
        }
        lines.push(out);
    }
    lines.join("\n")
}

/// Draws the popup with its top-left corner near `anchor`.
pub fn show_hover(ctx: &egui::Context, parts: &[Block], anchor: Pos2) {
    let screen = ctx.screen_rect();
    let mut pos = anchor;
    pos.x = pos.x.min(screen.right() - WIDTH - 8.0).max(screen.left());
    if pos.y + MAX_HEIGHT > screen.bottom() {
        // Not enough room below: above the word instead.
        pos.y = (anchor.y - 28.0 - MAX_HEIGHT).max(screen.top());
    }
    egui::Area::new(egui::Id::new("hover-popup"))
        .order(egui::Order::Tooltip)
        .fixed_pos(pos)
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.set_max_width(WIDTH);
                    egui::ScrollArea::vertical()
                        .max_height(MAX_HEIGHT)
                        .show(ui, |ui| {
                            for part in parts {
                                match part {
                                    Block::Code(code) => {
                                        ui.label(RichText::new(code).monospace().color(CODE));
                                    }
                                    Block::Text(text) => {
                                        ui.label(RichText::new(text).color(TEXT));
                                    }
                                    Block::Rule => {
                                        ui.separator();
                                    }
                                }
                            }
                        });
                });
        });
}

#[cfg(test)]
mod tests {
    use super::{blocks, Block};

    #[test]
    fn markdown_splits_into_code_text_and_rules() {
        let markdown = "```php\nfunction greet(): string\n```\n---\n**Says** hi to [the user](http://x).\n\n# Since\n2.0";
        assert_eq!(
            blocks(markdown),
            [
                Block::Code("function greet(): string".into()),
                Block::Rule,
                Block::Text("Says hi to the user.\n\nSince\n2.0".into()),
            ]
        );
    }

    #[test]
    fn empty_and_rule_only_answers_have_no_blocks() {
        assert!(blocks("").is_empty());
        assert!(blocks("---\n\n---").is_empty());
    }
}
