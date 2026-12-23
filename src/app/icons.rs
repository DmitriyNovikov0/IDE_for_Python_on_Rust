//! Small vector icons for the file tree, in the spirit of PhpStorm.
//!
//! Everything is painted with shapes, not font glyphs: the UI font has no
//! arrows or folder symbols, and those used to show up as empty boxes.

use egui::{Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2};

/// Side of the square every icon is drawn into.
pub const ICON_SIZE: f32 = 16.0;

const FOLDER: Color32 = Color32::from_rgb(200, 164, 98);
const FOLDER_TAB: Color32 = Color32::from_rgb(170, 136, 76);
/// PhpStorm shows excluded folders (vendor, node_modules) in orange-brown.
const EXCLUDED: Color32 = Color32::from_rgb(196, 118, 72);
const EXCLUDED_TAB: Color32 = Color32::from_rgb(160, 92, 54);

/// Disclosure chevron: `>` when closed, `v` when open.
pub fn chevron(painter: &Painter, rect: Rect, open: bool, color: Color32) {
    let c = rect.center();
    let s = 3.0;
    let points = if open {
        vec![
            Pos2::new(c.x - s, c.y - s * 0.5),
            Pos2::new(c.x, c.y + s * 0.5),
            Pos2::new(c.x + s, c.y - s * 0.5),
        ]
    } else {
        vec![
            Pos2::new(c.x - s * 0.5, c.y - s),
            Pos2::new(c.x + s * 0.5, c.y),
            Pos2::new(c.x - s * 0.5, c.y + s),
        ]
    };
    painter.add(Shape::line(points, Stroke::new(1.4_f32, color)));
}

/// A folder: a tab on top of a rounded body. `open` adds a lighter front flap.
pub fn folder(painter: &Painter, rect: Rect, open: bool, excluded: bool) {
    let (body, tab) = if excluded {
        (EXCLUDED, EXCLUDED_TAB)
    } else {
        (FOLDER, FOLDER_TAB)
    };
    let o = rect.min;
    painter.rect_filled(
        Rect::from_min_max(o + Vec2::new(1.5, 2.5), o + Vec2::new(7.5, 5.5)),
        1.0,
        tab,
    );
    painter.rect_filled(
        Rect::from_min_max(o + Vec2::new(1.5, 4.0), o + Vec2::new(14.5, 13.5)),
        1.5,
        if open { tab } else { body },
    );
    if open {
        // Front flap leaning forward, like an opened folder.
        let flap = vec![
            o + Vec2::new(3.5, 7.0),
            o + Vec2::new(15.5, 7.0),
            o + Vec2::new(13.5, 13.5),
            o + Vec2::new(1.5, 13.5),
        ];
        painter.add(Shape::convex_polygon(flap, body, Stroke::NONE));
    }
}

/// A database table: a grid with a header row.
pub fn table(painter: &Painter, rect: Rect) {
    let color = Color32::from_rgb(110, 160, 220);
    let r = Rect::from_center_size(rect.center(), Vec2::new(13.0, 11.0));
    painter.rect_filled(
        Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + 3.5)),
        1.5,
        color,
    );
    painter.rect_stroke(r, 1.5, Stroke::new(1.2_f32, color));
    let stroke = Stroke::new(1.0_f32, color);
    let y = r.min.y + 7.0;
    painter.line_segment([egui::pos2(r.min.x, y), egui::pos2(r.max.x, y)], stroke);
    let x = r.center().x;
    painter.line_segment([egui::pos2(x, r.min.y), egui::pos2(x, r.max.y)], stroke);
}

/// Icon for a file, chosen by name.
pub fn file(painter: &Painter, rect: Rect, name: &str) {
    match file_kind(name) {
        Some((label, color)) => badge(painter, rect, label, color),
        None => page(painter, rect),
    }
}

/// `(label, color)` for known file types. `None` draws a plain page.
fn file_kind(name: &str) -> Option<(&'static str, Color32)> {
    let lower = name.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") {
        return Some(("E", Color32::from_rgb(150, 170, 80)));
    }
    let ext = lower.rsplit_once('.').map(|(_, ext)| ext)?;
    Some(match ext {
        "js" | "mjs" | "cjs" | "jsx" => ("JS", Color32::from_rgb(214, 186, 50)),
        "ts" | "tsx" | "mts" | "cts" => ("TS", Color32::from_rgb(52, 120, 198)),
        "py" | "pyi" | "pyw" => ("Py", Color32::from_rgb(60, 120, 180)),
        "ipynb" => ("Nb", Color32::from_rgb(230, 120, 40)),
        "rs" => ("R", Color32::from_rgb(200, 110, 70)),
        "go" => ("Go", Color32::from_rgb(0, 160, 200)),
        "java" => ("J", Color32::from_rgb(200, 80, 60)),
        "c" | "h" => ("C", Color32::from_rgb(90, 110, 180)),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => ("C+", Color32::from_rgb(70, 100, 190)),
        "vue" => ("V", Color32::from_rgb(65, 170, 120)),
        "json" | "lock" => ("{}", Color32::from_rgb(200, 130, 60)),
        "css" | "scss" | "sass" | "less" => ("#", Color32::from_rgb(70, 140, 210)),
        "html" | "htm" => ("<>", Color32::from_rgb(220, 110, 60)),
        "xml" | "svg" => ("<>", Color32::from_rgb(150, 120, 190)),
        "md" | "markdown" | "mdx" => ("M", Color32::from_rgb(110, 140, 170)),
        "yml" | "yaml" | "toml" | "ini" => ("Y", Color32::from_rgb(170, 110, 150)),
        "sh" | "bash" | "zsh" | "bat" | "ps1" => (">", Color32::from_rgb(90, 150, 110)),
        "sql" => ("Q", Color32::from_rgb(190, 150, 70)),
        _ => return None,
    })
}

/// Rounded square in `color` with a short white label.
fn badge(painter: &Painter, rect: Rect, label: &str, color: Color32) {
    let square = Rect::from_center_size(rect.center(), Vec2::splat(ICON_SIZE - 2.0));
    painter.rect_filled(square, 3.0, color);
    let size = match label.chars().count() {
        1 => 10.0,
        2 => 8.5,
        _ => 7.0,
    };
    painter.text(
        square.center() + Vec2::new(0.0, 0.5),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::monospace(size),
        Color32::WHITE,
    );
}

/// Plain document with a folded corner, for unknown file types.
fn page(painter: &Painter, rect: Rect) {
    let o = rect.min;
    let color = Color32::from_rgb(150, 154, 166);
    let outline = vec![
        o + Vec2::new(3.5, 1.5),
        o + Vec2::new(9.5, 1.5),
        o + Vec2::new(13.0, 5.0),
        o + Vec2::new(13.0, 14.5),
        o + Vec2::new(3.5, 14.5),
    ];
    painter.add(Shape::closed_line(outline, Stroke::new(1.2_f32, color)));
    painter.add(Shape::line(
        vec![
            o + Vec2::new(9.5, 1.5),
            o + Vec2::new(9.5, 5.0),
            o + Vec2::new(13.0, 5.0),
        ],
        Stroke::new(1.2_f32, color),
    ));
}

#[cfg(test)]
mod tests {
    use super::file_kind;

    #[test]
    fn known_kinds_get_badges_and_unknown_is_a_page() {
        assert_eq!(file_kind("package.json").map(|k| k.0), Some("{}"));
        assert_eq!(file_kind(".env.example").map(|k| k.0), Some("E"));
        assert_eq!(file_kind("main.py").map(|k| k.0), Some("Py"));
        assert_eq!(file_kind("analysis.ipynb").map(|k| k.0), Some("Nb"));
        assert_eq!(file_kind("User.php"), None);
        assert_eq!(file_kind("lib.rs").map(|k| k.0), Some("R"));
        assert_eq!(file_kind("LICENSE"), None);
        assert_eq!(file_kind("notes.txt"), None);
    }
}
