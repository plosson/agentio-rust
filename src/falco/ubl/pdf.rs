//! A4 pages using the standard PDF Helvetica fonts and WinAnsi encoding.
use std::fmt::Write;

pub const INK: &str = "0.12 0.12 0.12";
pub const MUTED: &str = "0.45 0.45 0.45";
pub const ACCENT: &str = "0.1 0.35 0.6";
const TOP: f32 = 793.89;

mod metrics;
struct Metrics {
    widths: &'static [u16; 256],
    rows: &'static [u16; 256],
    columns: &'static [u8; 256],
    kern: &'static [i16],
}
fn font(bold: bool) -> &'static Metrics {
    if bold {
        &metrics::BOLD
    } else {
        &metrics::REGULAR
    }
}
impl Metrics {
    // Pair adjustments and advances are in thousandths of an em.
    fn advance(&self, prev: u8, next: u8) -> u64 {
        let adjustment = if prev == 0 {
            0
        } else {
            self.kern[self.rows[prev as usize] as usize + self.columns[next as usize] as usize]
        };
        (i32::from(self.widths[next as usize]) + i32::from(adjustment)) as u64
    }
    fn measure(&self, s: &str) -> u64 {
        let mut prev = 0;
        glyphs(s)
            .map(|next| {
                let step = self.advance(prev, next);
                prev = next;
                step
            })
            .sum()
    }
}
fn winansi(c: char) -> u8 {
    match c {
        ' '..='~' | '\u{a0}'..='ÿ' => c as u8,
        _ => "€?‚ƒ„…†‡ˆ‰Š‹Œ?Ž??‘’“”•–—˜™š›œ?žŸ"
            .chars()
            .position(|v| v == c)
            .map_or(b'?', |i| 128 + i as u8),
    }
}
fn glyphs(s: &str) -> impl Iterator<Item = u8> + '_ {
    s.chars().filter(|c| !c.is_control()).map(winansi)
}
fn hex(s: &str) -> String {
    let mut out = String::new();
    for b in glyphs(s) {
        write!(out, "{b:02X}").unwrap();
    }
    out
}
fn metadata(s: &str) -> String {
    let mut out = String::from("FEFF");
    for unit in s.encode_utf16() {
        write!(out, "{unit:04X}").unwrap();
    }
    out
}

pub(super) fn truncate(s: &str, size: f32, bold: bool, points: f64) -> String {
    let font = font(bold);
    let max = (points * 1000. / size as f64) as u64;
    let mut prev = 0;
    let mut used = 0;
    let mut end = 0;
    for (i, c) in s.char_indices().filter(|(_, c)| !c.is_control()) {
        let next = winansi(c);
        used += font.advance(prev, next);
        if used > max {
            return format!("{}…", &s[..end]);
        }
        if used + font.advance(next, winansi('…')) <= max {
            end = i + c.len_utf8();
        }
        prev = next;
    }
    s.to_owned()
}
pub fn wrap(s: &str, points: f64) -> Vec<String> {
    let max = (points * 1000. / 9.) as u64;
    let font = font(false);
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    let mut prev = 0;
    for word in s.split(crate::cli::js_space).filter(|w| !w.is_empty()) {
        if !line.is_empty() {
            let space = font.advance(prev, b' ');
            let mut last = b' ';
            let fits = glyphs(word).try_fold(used + space, |total, next| {
                let width = total + font.advance(last, next);
                last = next;
                (width <= max).then_some(width)
            });
            if let Some(width) = fits {
                used = width;
                prev = last;
                line.push(' ');
                line.push_str(word);
                continue;
            }
            lines.push(std::mem::take(&mut line));
            used = 0;
            prev = 0;
        }
        for c in word.chars().filter(|c| !c.is_control()) {
            let next = winansi(c);
            if used + font.advance(prev, next) > max && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                used = 0;
                prev = 0;
            }
            line.push(c);
            used += font.advance(prev, next);
            prev = next;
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
            -x - font(bold).measure(s) as f32 * size / 1000.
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
        let author = if author.is_empty() {
            String::new()
        } else {
            format!("/Author <{}>", metadata(author))
        };
        let mut objects=vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),String::new(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".into(),
            format!("<< /Title <{}> {author} /Creator (agentio) /Producer (agentio) >>",metadata(title)),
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
