//! Color filters for the whole screen, through the feature Windows has for color blindness and magnifying.
//! No game is touched. Windows removes the filter by itself if Nexora stops.
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Magnification::*;

/// every value goes from -1 to 1, or 0 to 1 for vintage, fade and less. all 0 changes nothing
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub bright: f32,
    pub contrast: f32,
    pub vivid: f32,
    pub warm: f32,
    pub tint: f32,
    pub vintage: f32,
    pub hue: f32,
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    /// washes out the dark parts
    pub fade: f32,
    /// takes away from all the rest together. 0 is full strength
    pub less: f32,
    pub invert: bool,
}

const fn f(bright: f32, contrast: f32, vivid: f32, warm: f32, tint: f32, vintage: f32) -> Filter {
    Filter { bright, contrast, vivid, warm, tint, vintage, hue: 0.0, red: 0.0, green: 0.0, blue: 0.0, fade: 0.0, less: 0.0, invert: false }
}

pub const PRESETS: [(&str, Filter); 13] = [
    ("Vivid", f(0.0, 0.2, 0.5, 0.0, 0.0, 0.0)),
    ("Extra vivid", f(0.0, 0.3, 1.0, 0.0, 0.0, 0.0)),
    ("Brighter", f(0.3, 0.1, 0.1, 0.0, 0.0, 0.0)),
    ("Warm", f(0.0, 0.1, 0.1, 0.5, 0.0, 0.0)),
    ("Cool", f(0.0, 0.1, 0.1, -0.5, 0.0, 0.0)),
    ("Pink sky", f(0.1, 0.0, 0.3, 0.2, 0.5, 0.0)),
    ("Black and white", f(0.0, 0.2, -1.0, 0.0, 0.0, 0.0)),
    ("Old film", f(0.0, 0.1, -0.2, 0.2, 0.0, 0.8)),
    ("Night", f(-0.3, 0.0, -0.1, 0.7, 0.0, 0.0)),
    ("Movie", Filter { red: 0.1, blue: 0.1, green: -0.1, fade: 0.15, ..f(-0.05, 0.3, -0.1, 0.15, 0.0, 0.0) }),
    ("Faded", Filter { fade: 0.6, ..f(0.05, 0.0, -0.3, 0.1, 0.0, 0.0) }),
    ("Neon", Filter { hue: 0.1, blue: 0.3, ..f(0.0, 0.4, 0.9, -0.1, 0.4, 0.0) }),
    ("Inverted", Filter { invert: true, ..f(0.0, 0.0, 0.0, 0.0, 0.0, 0.0) }),
];

impl Filter {
    pub fn name(&self) -> &'static str {
        let full = Self { less: 0.0, ..*self };
        PRESETS.iter().find(|(_, p)| *p == full).map_or(if full == Self::default() { "None" } else { "My own" }, |(n, _)| n)
    }

    pub fn step(&self, by: i32) -> Self {
        let n = PRESETS.len() as i32;
        let full = Self { less: 0.0, ..*self };
        let to = match PRESETS.iter().position(|(_, p)| *p == full) {
            Some(i) => PRESETS[(i as i32 + by).rem_euclid(n) as usize].1,
            None => PRESETS[if by > 0 { 0 } else { n as usize - 1 }].1,
        };
        // the strength stays as it was chosen
        Self { less: self.less, ..to }
    }

    /// how much of each color goes into each color, and what's added at the end. [from][to]
    fn matrix(&self) -> ([[f32; 3]; 3], [f32; 3]) {
        const GREY: [f32; 3] = [0.2126, 0.7152, 0.0722];
        const SEPIA: [[f32; 3]; 3] = [[0.393, 0.349, 0.272], [0.769, 0.686, 0.534], [0.189, 0.168, 0.131]];
        let sat = 1.0 + self.vivid;
        let gain = [
            (1.0 + 0.22 * self.warm + 0.10 * self.tint) * (1.0 + 0.35 * self.red),
            (1.0 + 0.04 * self.warm - 0.14 * self.tint) * (1.0 + 0.35 * self.green),
            (1.0 - 0.32 * self.warm + 0.10 * self.tint) * (1.0 + 0.35 * self.blue),
        ];
        // turns the colors around grey, which stays as it is
        let (sin, cos) = (self.hue * std::f32::consts::PI).sin_cos();
        let turned = |from: usize, to: usize| {
            const S: [[f32; 3]; 3] = [[-0.2126, 0.143, -0.7874], [-0.7152, 0.140, 0.7152], [0.9278, -0.283, 0.0722]];
            let same = if from == to { 1.0 } else { 0.0 };
            GREY[from] + cos * (same - GREY[from]) + sin * S[from][to]
        };
        // never so dark that the way back can't be seen
        let con = 1.0 + 0.5 * self.contrast;
        let lum = 1.0 + 0.45 * self.bright;
        let mut m = [[0.0; 3]; 3];
        for from in 0..3 {
            let s: [f32; 3] = std::array::from_fn(|to| GREY[from] * (1.0 - sat) + if from == to { sat } else { 0.0 });
            let s: [f32; 3] = std::array::from_fn(|to| (0..3).map(|k| s[k] * turned(k, to)).sum());
            for to in 0..3 {
                let old: f32 = (0..3).map(|k| s[k] * SEPIA[k][to]).sum();
                m[from][to] = (s[to] + (old - s[to]) * self.vintage) * gain[to] * con * lum;
            }
        }
        // lifts black, and keeps white where it is
        let (keep, lift) = (1.0 - 0.25 * self.fade, 0.25 * self.fade);
        let (sign, start) = if self.invert { (-1.0, 1.0) } else { (1.0, 0.0) };
        let much = 1.0 - self.less;
        let mut add = [0.0; 3];
        for to in 0..3 {
            add[to] = (start + sign * (0.5 * (1.0 - con) * lum * keep + lift)) * much;
            for from in 0..3 {
                m[from][to] = m[from][to] * keep * sign * much + if from == to { self.less } else { 0.0 };
            }
        }
        (m, add)
    }

    #[cfg(test)]
    fn color(&self, c: [f32; 3]) -> [f32; 3] {
        let (m, add) = self.matrix();
        std::array::from_fn(|to| ((0..3).map(|k| c[k] * m[k][to]).sum::<f32>() + add[to]).clamp(0.0, 1.0))
    }
}

/// None takes it off
pub fn show(f: Option<Filter>) -> bool {
    static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::Relaxed;
    // tests must never recolor the real screen
    if std::env::var_os("NEXORA_TEST").is_some() || (f.is_none() && !ON.load(Relaxed)) {
        return true;
    }
    let (m, add) = f.unwrap_or_default().matrix();
    let mut e = MAGCOLOREFFECT { transform: [0.0; 25] };
    for from in 0..3 {
        for to in 0..3 {
            e.transform[from * 5 + to] = m[from][to];
        }
        e.transform[20 + from] = add[from];
    }
    e.transform[18] = 1.0;
    e.transform[24] = 1.0;
    unsafe {
        if !ON.load(Relaxed) && !MagInitialize().as_bool() {
            return false;
        }
        ON.store(true, Relaxed);
        let ok = MagSetFullscreenColorEffect(&e).as_bool();
        if f.is_none() {
            let _ = MagUninitialize();
            ON.store(false, Relaxed);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
    }
    #[test]
    fn filters_do_what_they_say() {
        let c = [0.8, 0.4, 0.2];
        assert!(near(Filter::default().color(c), c));
        let bw = f(0.0, 0.0, -1.0, 0.0, 0.0, 0.0).color(c);
        assert!((bw[0] - bw[1]).abs() < 0.01 && (bw[1] - bw[2]).abs() < 0.01);
        let warm = f(0.0, 0.0, 0.0, 1.0, 0.0, 0.0).color([0.5; 3]);
        assert!(warm[0] > 0.5 && warm[2] < 0.5);
        let v = f(0.0, 0.0, 1.0, 0.0, 0.0, 0.0).color(c);
        assert!(v[0] - v[2] > c[0] - c[2]);
        let z = Filter::default();
        assert!(near(Filter { less: 1.0, ..PRESETS[1].1 }.color(c), c), "no strength is no filter");
        assert!(near(Filter { invert: true, ..z }.color(c), [0.2, 0.6, 0.8]));
        assert!(near(Filter { hue: 0.7, ..z }.color([0.5; 3]), [0.5; 3]), "grey has no color to turn");
        let h = Filter { hue: 0.6, ..z }.color(c);
        assert!(h[0] < h[2], "red has turned blue-ish: {h:?}");
        assert!(near(Filter { fade: 1.0, ..z }.color([0.0; 3]), [0.25; 3]) && near(Filter { fade: 1.0, ..z }.color([1.0; 3]), [1.0; 3]));
    }
    #[test]
    fn white_stays_readable_whatever_is_chosen() {
        for i in 0..1 << 12 {
            let s = |b: i32| if i >> b & 1 == 1 { 1.0 } else { -1.0 };
            let x = Filter {
                hue: s(6) / 2.0, red: s(7), green: s(8), blue: s(9), fade: (s(10) + 1.0) / 2.0, invert: s(11) > 0.0,
                ..f(s(0), s(1), s(2), s(3), s(4), (s(5) + 1.0) / 2.0)
            };
            let (w, b) = (x.color([1.0; 3]), x.color([0.0; 3]));
            let apart = (0..3).map(|k| (w[k] - b[k]).abs()).fold(0.0, f32::max);
            assert!(apart > 0.15, "{x:?} {w:?} {b:?}");
        }
    }
    #[test]
    fn presets_go_round() {
        let first = Filter::default().step(1);
        assert_eq!((first.name(), first.step(-1).name(), Filter::default().name()), ("Vivid", "Inverted", "None"));
        let half = Filter { less: 0.5, ..first };
        assert_eq!((half.name(), half.step(1).less), ("Vivid", 0.5));
    }
}
