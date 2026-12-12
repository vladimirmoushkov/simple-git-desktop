//! The toolbar's icons, drawn from the same Lucide path data as the C# app (`Theme/Icons.axaml`): a tiny SVG
//! path reader (M, L, H, V, A, Z in absolute and relative form) feeding GPUI's path builder, so no asset source is
//! needed.

use gpui::{Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Styled, Window, canvas, point, px};

pub const UNIFIED: &str = "M5,3 H19 A2,2 0 0 1 21,5 V19 A2,2 0 0 1 19,21 H5 A2,2 0 0 1 3,19 V5 A2,2 0 0 1 5,3 Z";
pub const SPLIT: &str =
    "M5,3 H19 A2,2 0 0 1 21,5 V19 A2,2 0 0 1 19,21 H5 A2,2 0 0 1 3,19 V5 A2,2 0 0 1 5,3 Z M12 3 v18";
pub const STACKED: &str =
    "M5,3 H19 A2,2 0 0 1 21,5 V19 A2,2 0 0 1 19,21 H5 A2,2 0 0 1 3,19 V5 A2,2 0 0 1 5,3 Z M3 12 h18";
pub const WHITESPACE: &str = "M13 4 v16 M17 4 v16 M19 4 H9.5 a4.5 4.5 0 0 0 0 9 H13";
pub const FULL_CONTEXT: &str =
    "M10 12 H8 M12 16 v6 M12 2 v6 M16 12 h-2 M22 12 h-2 M4 12 H2 M9 19 l3 3 l3 -3 M9 5 l3 -3 l3 3";
pub const ARROW_UP: &str = "M5 12 l7 -7 l7 7 M12 19 V5";
pub const ARROW_DOWN: &str = "M12 5 v14 M19 12 l-7 7 l-7 -7";
/// History's selection bar: squash (`IconSquash`) and cherry-pick (`IconCommit`).
pub const SQUASH: &str =
    "M10 12 H8 M12 22 v-6 M12 8 V2 M15 19 l-3 -3 l-3 3 M15 5 l-3 3 l-3 -3 M16 12 h-2 M22 12 h-2 M4 12 H2";
pub const COMMIT: &str = "M9,12 A3,3 0 1 0 15,12 A3,3 0 1 0 9,12 Z M3,12 L9,12 M15,12 L21,12";
/// Three dots (drawn as filled circles, not as path data).
pub const MORE: &str = "more";

enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Arc(f32, f32, f32, bool, bool, f32, f32),
    Close,
}

fn numbers(text: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'-' || c == b'.' || c.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            out.push(text[start..i].parse().unwrap_or(0.0));
        } else {
            i += 1;
        }
    }
    out
}

fn parse(data: &str) -> Vec<Seg> {
    let mut segs = Vec::new();
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let mut start = (0.0f32, 0.0f32);
    // Split into commands: a letter followed by its numbers.
    let mut commands: Vec<(char, String)> = Vec::new();
    for c in data.chars() {
        if c.is_ascii_alphabetic() {
            commands.push((c, String::new()));
        } else if let Some(last) = commands.last_mut() {
            last.1.push(c);
        }
    }
    for (command, args) in commands {
        let n = numbers(&args);
        let relative = command.is_ascii_lowercase();
        match command.to_ascii_uppercase() {
            letter @ ('M' | 'L') => {
                for (index, pair) in n.chunks(2).enumerate() {
                    let (x, y) = if relative { (cx + pair[0], cy + pair[1]) } else { (pair[0], pair[1]) };
                    let is_move = letter == 'M' && index == 0;
                    segs.push(if is_move { Seg::Move(x, y) } else { Seg::Line(x, y) });
                    (cx, cy) = (x, y);
                    if is_move {
                        start = (x, y);
                    }
                }
            }
            'H' => {
                for &v in &n {
                    cx = if relative { cx + v } else { v };
                    segs.push(Seg::Line(cx, cy));
                }
            }
            'V' => {
                for &v in &n {
                    cy = if relative { cy + v } else { v };
                    segs.push(Seg::Line(cx, cy));
                }
            }
            'A' => {
                for a in n.chunks(7) {
                    if a.len() < 7 {
                        break;
                    }
                    let (x, y) = if relative { (cx + a[5], cy + a[6]) } else { (a[5], a[6]) };
                    segs.push(Seg::Arc(a[0], a[1], a[2], a[3] != 0.0, a[4] != 0.0, x, y));
                    (cx, cy) = (x, y);
                }
            }
            'Z' => {
                segs.push(Seg::Close);
                (cx, cy) = start;
            }
            _ => {}
        }
    }
    segs
}

/// Strokes the path data of a 24 x 24 icon into `bounds`.
pub fn paint_icon(data: &str, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let size = f32::from(bounds.size.width.min(bounds.size.height));
    let scale = size / 24.0;
    let origin = bounds.origin;
    let map = |x: f32, y: f32| -> Point<Pixels> { point(origin.x + px(x * scale), origin.y + px(y * scale)) };
    if data == MORE {
        for x in [5.0f32, 12.0, 19.0] {
            let dot = 2.4;
            let rect = Bounds::new(map(x, 12.0) - point(px(dot / 2.0), px(dot / 2.0)), gpui::size(px(dot), px(dot)));
            window.paint_quad(gpui::quad(
                rect,
                px(dot / 2.0),
                color,
                0.0,
                Hsla::transparent_black(),
                gpui::BorderStyle::default(),
            ));
        }
        return;
    }
    let mut builder = PathBuilder::stroke(px((1.9 * scale).max(1.2)));
    for seg in parse(data) {
        match seg {
            Seg::Move(x, y) => builder.move_to(map(x, y)),
            Seg::Line(x, y) => builder.line_to(map(x, y)),
            Seg::Arc(rx, ry, rot, large, sweep, x, y) => {
                builder.arc_to(point(px(rx * scale), px(ry * scale)), px(rot), large, sweep, map(x, y))
            }
            Seg::Close => builder.close(),
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// An icon element of `size` logical pixels.
pub fn icon(data: &'static str, color: Hsla, size: f32) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, _, window, _| paint_icon(data, bounds, color, window)).w(px(size)).h(px(size))
}
