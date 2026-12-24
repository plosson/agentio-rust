//! A4 pages using the standard PDF Helvetica fonts and WinAnsi encoding.
use std::fmt::Write;

pub const INK: &str = "0.12 0.12 0.12";
pub const MUTED: &str = "0.45 0.45 0.45";
pub const ACCENT: &str = "0.1 0.35 0.6";
const TOP: f32 = 793.89;

fn hex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().filter(|c| !c.is_control()) {
        let b = match c {
            ' '..='~' | '\u{a0}'..='ÿ' => c as u8,
            _ => "€?‚ƒ„…†‡ˆ‰Š‹Œ?Ž??‘’“”•–—˜™š›œ?žŸ"
                .chars()
                .position(|v| v == c)
                .map_or(b'?', |i| 128 + i as u8),
        };
        write!(out, "{b:02X}").unwrap();
    }
    out
}

// Widths in thousandths of an em, used for the numeric columns and wrapping.
pub(super) fn width(c: char, bold: bool) -> u32 {
    match c {
        ' ' | '.' | ',' | ':' | ';' | '/' => 278,
        'i' | 'j' | 'l' | 'I' => {
            if bold {
                278
            } else {
                222
            }
        }
        'f' | 't' => {
            if bold {
                333
            } else {
                278
            }
        }
        'r' | '(' | ')' | '-' => 333,
        'm' => 833,
        'w' => 722,
        'W' => 944,
        'M' => 833,
        'A' | 'B' | 'E' | 'K' | 'P' | 'S' | 'V' | 'X' | 'Y' => 667,
        'C' | 'D' | 'H' | 'N' | 'R' | 'U' => 722,
        'O' | 'G' | 'Q' => 778,
        'F' | 'T' | 'Z' => 611,
        's' | 'v' | 'x' | 'y' | 'z' | 'c' | 'k' | 'J' => 500,
        '%' => 889,
        '—' | '…' => 1000,
        _ => 556,
    }
}
pub fn wrap(s: &str, points: u32) -> Vec<String> {
    let max = points * 1000 / 9;
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for word in s.split_whitespace() {
        let len = word
            .chars()
            .map(|c| width(c, false))
            .fold(0u32, u32::saturating_add);
        if !line.is_empty() {
            if len.saturating_add(used + 278) > max {
                lines.push(std::mem::take(&mut line));
                used = 0;
            } else {
                line.push(' ');
                used += 278;
            }
        }
        for c in word.chars() {
            let w = width(c, false);
            if used + w > max {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += w;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

pub struct Layout {
    pages: Vec<String>,
    pub y: f32,
}
impl Layout {
    pub fn new() -> Self {
        Self {
            pages: vec![String::new()],
            y: TOP,
        }
    }
    pub fn space(&mut self, needed: f32) {
        if self.y - needed < 48. {
            self.pages.push(String::new());
            self.y = TOP;
        }
    }
    fn stream(&mut self) -> &mut String {
        self.pages.last_mut().unwrap()
    }
    pub fn rule(&mut self) {
        let y = self.y;
        writeln!(
            self.stream(),
            "0.85 0.85 0.85 RG 0.5 w 40 {y:.2} m 555.28 {y:.2} l S"
        )
        .unwrap();
    }
    pub fn band(&mut self) {
        let y = self.y - 14.;
        writeln!(self.stream(), "0.95 0.96 0.98 rg 40 {y:.2} 524 18 re f").unwrap();
    }
    // A negative x marks the right edge of a right-aligned cell.
    pub fn put(&mut self, x: f32, s: &str, size: f32, bold: bool, color: &str) {
        let x = if x < 0. {
            -x - s.chars().map(|c| width(c, bold) as f32).sum::<f32>() * size / 1000.
        } else {
            x
        };
        let font = if bold { "B" } else { "R" };
        let y = self.y;
        let encoded = hex(s);
        if !encoded.is_empty() {
            writeln!(
                self.stream(),
                "BT /{font} {size} Tf {color} rg {x:.2} {y:.2} Td <{encoded}> Tj ET"
            )
            .unwrap();
        }
    }
    pub fn finish(self, title: &str, author: &str) -> Vec<u8> {
        let mut objects=vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),String::new(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".into(),
            format!("<< /Title <{}> /Author <{}> /Creator (agentio) /Producer (agentio) >>",hex(title),hex(author)),
        ];
        let mut kids = vec![];
        for stream in self.pages {
            let id = objects.len() + 1;
            kids.push(format!("{id} 0 R"));
            objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595.28 841.89] /Resources << /Font << /R 3 0 R /B 4 0 R >> >> /Contents {} 0 R >>",id+1));
            objects.push(format!(
                "<< /Length {} >>\nstream\n{stream}endstream",
                stream.len()
            ));
        }
        objects[1] = format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>",
            kids.len(),
            kids.join(" ")
        );
        let mut out = "%PDF-1.4\n".to_string();
        let size = objects.len() + 1;
        let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for (i, obj) in objects.into_iter().enumerate() {
            writeln!(xref, "{:010} 00000 n ", out.len()).unwrap();
            writeln!(out, "{} 0 obj\n{obj}\nendobj", i + 1).unwrap();
        }
        let offset = out.len();
        writeln!(
            out,
            "{xref}trailer\n<< /Size {size} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{offset}\n%%EOF"
        )
        .unwrap();
        out.into_bytes()
    }
}
