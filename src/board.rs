//! How the statistics look on the screen: a list, a row, or spread over the whole width.
use crate::gfx::{Align, Col, Painter};
use crate::panel::{ACCENTS, Theme};
use crate::settings::Settings;
use crate::stats::Line;

/// sizes at 100%
const TEXT: f32 = 15.0;
const NAME: f32 = 13.0;
const LINE_H: f32 = 22.0;
const PAD: (f32, f32) = (12.0, 7.0);
/// between a name and its number, and between two pairs in a row
const GAP: f32 = 7.0;
const BETWEEN: f32 = 20.0;
/// weaker backdrops than this get outlined text
const FAINT: u32 = 50;

/// about how wide text is, a little on the safe side. digits are all equally wide in this font
fn wide(s: &str, size: f32) -> f32 {
    let em = |c: char| match c {
        '0'..='9' | '<' | '-' => 0.59,
        ' ' => 0.29,
        '.' | ':' | 'i' | 'l' | '\'' => 0.30,
        '/' | 'r' | 't' | 'f' | '°' => 0.43,
        'm' | 'w' | '%' | 'M' | 'W' => 0.93,
        'A'..='Z' => 0.71,
        _ => 0.59,
    };
    s.chars().map(em).sum::<f32>() * size + 2.0
}

/// a name, and room for the longest number it can have
fn cell(l: &Line, k: f32) -> (f32, f32) {
    let v = wide(l.stat.widest(), TEXT * k).max(wide(&l.value, TEXT * k));
    (wide(l.name, NAME * k), v)
}

fn full(l: &Line, k: f32) -> f32 {
    let (n, v) = cell(l, k);
    n + GAP * k + v
}

/// how many go on each line so nothing sticks out
fn rows(lines: &[Line], k: f32, room: f32) -> Vec<usize> {
    let mut out: Vec<usize> = vec![];
    let mut x = f32::MAX;
    for l in lines {
        let w = full(l, k) + BETWEEN * k;
        if x + w > room - 2.0 * PAD.0 * k + BETWEEN * k {
            out.push(0);
            x = 0.0;
        }
        *out.last_mut().unwrap() += 1;
        x += w;
    }
    // evenly filled lines look better than one stray at the end
    let n = out.len();
    if n > 1 {
        let each = lines.len().div_ceil(n);
        let even: Vec<usize> = (0..n).map(|i| each.min(lines.len().saturating_sub(each * i))).filter(|c| *c > 0).collect();
        let mut at = 0;
        let fits = even.iter().all(|c| {
            let w: f32 = lines[at..at + c].iter().map(|l| full(l, k) + BETWEEN * k).sum();
            at += c;
            w <= room - 2.0 * PAD.0 * k + BETWEEN * k
        });
        if fits {
            return even;
        }
    }
    out
}

/// room: the most width there is, in the same units as everything painted
pub fn size(lines: &[Line], s: &Settings, room: f32) -> (f32, f32) {
    if lines.is_empty() {
        return (0.0, 0.0);
    }
    let k = s.stats_size as f32 / 100.0;
    let (w, n) = if s.stats_layout == 0 {
        let (a, b) = lines.iter().map(|l| cell(l, k)).fold((0.0f32, 0.0f32), |m, c| (m.0.max(c.0), m.1.max(c.1)));
        (a + 2.0 * GAP * k + b + 2.0 * PAD.0 * k, lines.len())
    } else {
        let r = rows(lines, k, room);
        let mut at = 0;
        let w = r.iter().map(|c| {
            at += c;
            lines[at - c..at].iter().map(|l| full(l, k)).sum::<f32>() + BETWEEN * k * (*c as f32 - 1.0)
        });
        let w = w.fold(0.0f32, f32::max) + 2.0 * PAD.0 * k;
        (if s.stats_layout == 2 { room } else { w }, r.len())
    };
    (w.min(room).ceil(), (n as f32 * LINE_H * k + 2.0 * PAD.1 * k).ceil())
}

fn bright(c: Col) -> f32 {
    0.3 * c.0 + 0.59 * c.1 + 0.11 * c.2
}

/// 0 is the menu's own color. on a white backdrop they're darkened until they can be read
fn color(i: usize, th: &Theme, back: u32) -> Col {
    let c = if i == 0 { th.accent } else { Col::hex(ACCENTS[(i - 1) % ACCENTS.len()].1) };
    if !th.light || back < FAINT {
        return c;
    }
    if bright(c) > 0.95 { Col::hex(0x202020) } else { c.mix(Col(0.0, 0.0, 0.0, 1.0), 0.35) }
}

/// text that can be read on anything, once there's nothing behind it
fn say(p: &mut Painter, t: &str, b: (f32, f32, f32, f32), size: f32, weight: i32, al: Align, c: Col, back: u32) {
    if back < FAINT {
        let dark = bright(c) > 0.35;
        let edge = if dark { Col(0.0, 0.0, 0.0, 0.75) } else { Col::white(0.75) };
        let d = (size / 14.0).max(0.8);
        for (x, y) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d), (-d * 0.7, -d * 0.7), (d * 0.7, -d * 0.7), (-d * 0.7, d * 0.7), (d * 0.7, d * 0.7)] {
            p.text(t, (b.0 + x, b.1 + y, b.2, b.3), size, weight, al, edge);
        }
    }
    p.text(t, b, size, weight, al, c);
}

/// size: what size() said for the same lines
pub fn paint(p: &mut Painter, th: &Theme, s: &Settings, lines: &[Line], size: (f32, f32)) {
    let k = s.stats_size as f32 / 100.0;
    let back = s.stats_back;
    if back > 0 {
        let v = if th.light { 1.0 } else { 0.047 };
        p.round(0.0, 0.0, size.0, size.1, 6.0 * k, Col(v, v, v, back as f32 / 100.0));
    }
    let (names, values) = (color(s.stats_name_color, th, back), color(s.stats_color, th, back));
    // a little quieter than the numbers, as long as something is behind them
    let names = Col(names.0, names.1, names.2, if back < FAINT { 1.0 } else { 0.8 });
    let (px, py, h) = (PAD.0 * k, PAD.1 * k, LINE_H * k);
    if s.stats_layout == 0 {
        for (i, l) in lines.iter().enumerate() {
            let y = py + h * i as f32;
            let w = size.0 - 2.0 * px;
            say(p, l.name, (px, y, w, h), NAME * k, 600, Align::Left, names, back);
            say(p, &l.value, (px, y, w, h), TEXT * k, 700, Align::Right, values, back);
        }
        return;
    }
    let split = rows(lines, k, size.0.max(1.0) + 0.5);
    // with more than one line, everything goes in columns if that fits
    let mut cols = vec![(0.0f32, 0.0f32); split.iter().copied().max().unwrap_or(0)];
    let mut at = 0;
    for n in &split {
        for (c, l) in cols.iter_mut().zip(&lines[at..at + n]) {
            let w = cell(l, k);
            *c = (c.0.max(w.0), c.1.max(w.1));
        }
        at += n;
    }
    let used: f32 = cols.iter().map(|c| c.0 + GAP * k + c.1).sum();
    let least = if s.stats_layout == 2 { BETWEEN * k / 2.0 } else { BETWEEN * k };
    let spare = size.0 - 2.0 * px - used;
    let columns = split.len() > 1 && spare >= least * (cols.len() as f32 - 1.0);
    let mut at = 0;
    for (r, n) in split.into_iter().enumerate() {
        let part = &lines[at..at + n];
        at += n;
        let y = py + h * r as f32;
        let widths: Vec<_> = if columns { cols.clone() } else { part.iter().map(|l| cell(l, k)).collect() };
        let used: f32 = widths.iter().map(|c| c.0 + GAP * k + c.1).sum();
        let (spare, n) = (size.0 - 2.0 * px - used, widths.len());
        // spread out, what's left over goes around each. otherwise only the usual gap goes between
        let (first, gap) = if s.stats_layout == 2 { (spare / n as f32 / 2.0, spare / n as f32) } else { (0.0, BETWEEN * k) };
        let mut x = px + first;
        for (l, (nw, vw)) in part.iter().zip(widths) {
            say(p, l.name, (x, y, nw + GAP * k, h), NAME * k, 600, Align::Left, names, back);
            // from the left, so a short number stays by its name
            say(p, &l.value, (x + nw + GAP * k, y, vw + 4.0, h), TEXT * k, 700, Align::Left, values, back);
            x += nw + GAP * k + vw + gap;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::Stat;
    fn lines(short: bool) -> Vec<Line> {
        Stat::ALL.iter().map(|s| Line { stat: *s, name: s.name(), value: if short { "1".into() } else { s.widest().into() } }).collect()
    }
    #[test]
    fn stays_the_same_size_and_inside() {
        for layout in 0..3 {
            for (stats_size, room) in [(60, 1896.0), (100, 1896.0), (150, 1256.0), (250, 1896.0)] {
                let s = Settings { stats_layout: layout, stats_size, ..Default::default() };
                let a = size(&lines(false), &s, room);
                assert_eq!(a, size(&lines(true), &s, room), "jumps when numbers change");
                assert!(a.0 <= room, "{layout} {a:?}");
                assert!(layout != 2 || a.0 == room);
                let k = stats_size as f32 / 100.0;
                // painting works the lines out again from the size, and has to come to the same ones
                if layout > 0 {
                    assert_eq!(rows(&lines(false), k, room), rows(&lines(false), k, a.0 + 0.5));
                    assert_eq!(rows(&lines(false), k, room).iter().sum::<usize>(), Stat::ALL.len());
                }
            }
        }
        assert_eq!(size(&[], &Settings::default(), 1896.0), (0.0, 0.0));
    }
}
