//! Lightweight, line-local highlighting for the visible rows of Rust, C and assembly.
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{TextStyle, Ui};

use crate::app::Palette;

pub(super) fn code(ui: &Ui, mut rest: &str, active: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    let font = TextStyle::Monospace.resolve(ui.style());
    let palette = Palette::of(ui);
    let plain = if active {
        ui.visuals().strong_text_color()
    } else {
        palette.pick(0xd4dbe5, 0x263448)
    };
    while !rest.is_empty() {
        let (len, color) = if rest.starts_with("//") || rest.starts_with("# ") {
            (rest.len(), palette.pick(0x89ad90, 0x407143))
        } else if let Some(after) = rest.strip_prefix('"') {
            let mut escaped = false;
            let end = after.find(|c| {
                let end = !escaped && c == '"';
                escaped = !escaped && c == '\\';
                end
            });
            (
                end.map_or(rest.len(), |n| n + 2),
                palette.pick(0xeabc8c, 0xa04618),
            )
        } else {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            if len == 0 {
                (rest.chars().next().unwrap().len_utf8(), plain)
            } else {
                let word = &rest[..len];
                let color = match word {
                    "as" | "break" | "const" | "continue" | "crate" | "else" | "enum"
                    | "extern" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
                    | "mod" | "mut" | "pub" | "ref" | "return" | "self" | "static" | "struct"
                    | "trait" | "type" | "unsafe" | "use" | "where" | "while" | "case"
                    | "switch" | "typedef" | "void" => palette.pick(0xdba3fc, 0x7c309e),
                    _ if matches!(word, "true" | "false")
                        || word.as_bytes()[0].is_ascii_digit() =>
                    {
                        palette.pick(0xf5bd77, 0x984809)
                    }
                    "usize" | "isize" | "u64" | "u32" | "u16" | "u8" | "int" | "bool" | "char" => {
                        palette.pick(0x67d6c5, 0x006a60)
                    }
                    _ if rest[len..].starts_with(['(', '!']) => palette.pick(0x8bc5ff, 0x145cb0),
                    _ if word.as_bytes()[0].is_ascii_uppercase() => {
                        palette.pick(0x67d6c5, 0x006a60)
                    }
                    _ => plain,
                };
                (len, color)
            }
        };
        let (token, next) = rest.split_at(len);
        job.append(token, 0.0, TextFormat::simple(font.clone(), color));
        rest = next;
    }
    job
}
