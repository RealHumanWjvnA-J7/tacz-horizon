//! How a gun comes up to the eye: a curve for each axis of its way, for its turn, and for the two
//! fields of view (`AdsPath.java`, `AdsFov.java`, `AdsCurve.java`). Packs keep them in
//! `assets/<ns>/ads_presets/*.json`, which a gun's display names or overrides.

use serde::{Deserialize, Serialize};

fn one() -> f32 {
    1.0
}
fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Linear,
    Smoothstep,
    #[serde(alias = "easeInSine")]
    EaseInSine,
    #[serde(alias = "easeOutSine")]
    EaseOutSine,
    #[serde(alias = "easeInOutSine")]
    EaseInOutSine,
    #[serde(alias = "easeInQuad")]
    EaseInQuad,
    #[serde(alias = "easeOutQuad")]
    EaseOutQuad,
    #[serde(alias = "easeInOutQuad")]
    EaseInOutQuad,
    #[serde(alias = "easeInCubic")]
    EaseInCubic,
    #[serde(alias = "easeOutCubic")]
    EaseOutCubic,
    #[serde(alias = "easeInOutCubic")]
    EaseInOutCubic,
    #[serde(alias = "easeInQuart")]
    EaseInQuart,
    #[serde(alias = "easeOutQuart")]
    EaseOutQuart,
    #[serde(alias = "easeInOutQuart")]
    EaseInOutQuart,
    #[serde(alias = "easeInQuint")]
    EaseInQuint,
    #[serde(alias = "easeOutQuint")]
    EaseOutQuint,
    #[serde(alias = "easeInOutQuint")]
    EaseInOutQuint,
    #[serde(alias = "easeInExpo")]
    EaseInExpo,
    #[serde(alias = "easeOutExpo")]
    EaseOutExpo,
    #[serde(alias = "easeInOutExpo")]
    EaseInOutExpo,
    #[serde(alias = "easeInCirc")]
    EaseInCirc,
    #[serde(alias = "easeOutCirc")]
    EaseOutCirc,
    #[serde(alias = "easeInOutCirc")]
    EaseInOutCirc,
    #[serde(alias = "easeInBack")]
    EaseInBack,
    #[serde(alias = "easeOutBack")]
    EaseOutBack,
    #[serde(alias = "easeInOutBack")]
    EaseInOutBack,
}

impl Shape {
    /// The curve at `t`. Every family is one "in" curve; "out" is it from the other end, and
    /// "in out" one half of each.
    fn at(self, t: f32) -> f32 {
        use std::f32::consts::{FRAC_PI_2, PI};
        const BACK: f32 = 1.70158;
        let out = |ease: fn(f32) -> f32| 1.0 - ease(1.0 - t);
        let both = |ease: fn(f32) -> f32| {
            if t < 0.5 {
                ease(2.0 * t) / 2.0
            } else {
                1.0 - ease(2.0 - 2.0 * t) / 2.0
            }
        };
        let quad: fn(f32) -> f32 = |t| t * t;
        let cubic: fn(f32) -> f32 = |t| t * t * t;
        let quart: fn(f32) -> f32 = |t| t.powi(4);
        let quint: fn(f32) -> f32 = |t| t.powi(5);
        let expo: fn(f32) -> f32 = |t| match t {
            t if t <= 0.0 => 0.0,
            t if t >= 1.0 => 1.0,
            t => 2.0_f32.powf(10.0 * t - 10.0),
        };
        let circ: fn(f32) -> f32 = |t| 1.0 - (1.0 - t.clamp(0.0, 1.0).powi(2)).sqrt();
        let back: fn(f32) -> f32 = |t| (BACK + 1.0) * t * t * t - BACK * t * t;
        let back_both: fn(f32) -> f32 = |t| {
            let k = BACK * 1.525;
            (k + 1.0) * t * t * t - k * t * t
        };
        match self {
            Self::Linear => t,
            Self::Smoothstep => t * t * (3.0 - 2.0 * t),
            Self::EaseInSine => 1.0 - (t * FRAC_PI_2).cos(),
            Self::EaseOutSine => (t * FRAC_PI_2).sin(),
            Self::EaseInOutSine => (1.0 - (t * PI).cos()) / 2.0,
            Self::EaseInQuad => quad(t),
            Self::EaseOutQuad => out(quad),
            Self::EaseInOutQuad => both(quad),
            Self::EaseInCubic => cubic(t),
            Self::EaseOutCubic => out(cubic),
            Self::EaseInOutCubic => both(cubic),
            Self::EaseInQuart => quart(t),
            Self::EaseOutQuart => out(quart),
            Self::EaseInOutQuart => both(quart),
            Self::EaseInQuint => quint(t),
            Self::EaseOutQuint => out(quint),
            Self::EaseInOutQuint => both(quint),
            Self::EaseInExpo => expo(t),
            Self::EaseOutExpo => out(expo),
            Self::EaseInOutExpo => both(expo),
            Self::EaseInCirc => circ(t),
            Self::EaseOutCirc => out(circ),
            Self::EaseInOutCirc => both(circ),
            Self::EaseInBack => back(t),
            Self::EaseOutBack => out(back),
            Self::EaseInOutBack => both(back_both),
        }
    }
}

/// A part of the way up, from `start` to `end` of it, and how it is gone.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    #[serde(default)]
    pub start: f32,
    #[serde(default = "one")]
    pub end: f32,
    #[serde(default)]
    pub ease: Shape,
    /// Off, a linear curve goes on past its ends with a spring that overshoots.
    #[serde(default = "yes")]
    pub clamp: bool,
    /// For a field of view: whether it is smoothed on top.
    #[serde(default = "yes")]
    pub smooth: bool,
}
impl Default for Curve {
    fn default() -> Self {
        Self {
            start: 0.0,
            end: 1.0,
            ease: Shape::Linear,
            clamp: true,
            smooth: true,
        }
    }
}
impl Curve {
    fn valid(&self) -> bool {
        (0.0..1.0).contains(&self.start) && self.start < self.end && self.end <= 1.0
    }
    pub fn at(&self, progress: f32) -> f32 {
        let t = (progress - self.start) / (self.end - self.start);
        self.ease.at(if self.clamp { t.clamp(0.0, 1.0) } else { t })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Path {
    #[serde(default)]
    pub x: Curve,
    #[serde(default)]
    pub y: Curve,
    #[serde(default)]
    pub z: Curve,
    #[serde(default)]
    pub rotation: Curve,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fov {
    #[serde(default)]
    pub model: Option<Curve>,
    #[serde(default)]
    pub world: Option<Curve>,
}

/// A preset, or what a display says itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Style {
    #[serde(default)]
    pub ads_path: Option<Path>,
    #[serde(default)]
    pub ads_fov: Option<Fov>,
}

impl Style {
    /// This style, with what it lacks or says wrong taken from `other`.
    pub fn or(self, other: Self) -> Self {
        let sound = |p: &Path| [p.x, p.y, p.z, p.rotation].iter().all(Curve::valid);
        Self {
            ads_path: self.ads_path.or(other.ads_path).filter(sound),
            ads_fov: self.ads_fov.or(other.ads_fov),
        }
    }
    /// How far the gun is on each axis, and turned, at `progress` of the way.
    pub fn way(&self, progress: f32) -> ([f32; 3], f32) {
        match &self.ads_path {
            Some(p) => (
                [p.x.at(progress), p.y.at(progress), p.z.at(progress)],
                p.rotation.at(progress),
            ),
            None => ([progress; 3], progress),
        }
    }
    fn channel(curve: Option<Curve>, progress: f32) -> f32 {
        let own = curve.filter(Curve::valid);
        own.map_or_else(|| Shape::EaseInExpo.at(progress), |c| c.at(progress))
    }
    pub fn model_fov(&self, progress: f32) -> f32 {
        Self::channel(self.ads_fov.and_then(|f| f.model), progress)
    }
    pub fn world_fov(&self, progress: f32) -> f32 {
        Self::channel(self.ads_fov.and_then(|f| f.world), progress)
    }
    pub fn model_smooth(&self) -> bool {
        self.ads_fov.and_then(|f| f.model).is_none_or(|c| c.smooth)
    }
    pub fn world_smooth(&self) -> bool {
        self.ads_fov.and_then(|f| f.world).is_none_or(|c| c.smooth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gunpack::jsonc::from_jsonc_str;

    #[test]
    fn every_curve_starts_at_the_hip_and_ends_at_the_eye() {
        for name in ["in", "out", "in_out"] {
            for family in ["sine", "quad", "cubic", "quart", "quint", "expo", "circ", "back"] {
                let text = format!("\"ease_{name}_{family}\"");
                let shape: Shape = serde_json::from_str(&text).unwrap();
                assert!(shape.at(0.0).abs() < 1e-4, "{text} begins at {}", shape.at(0.0));
                assert!((shape.at(1.0) - 1.0).abs() < 1e-4, "{text} ends at {}", shape.at(1.0));
                if name == "in_out" {
                    assert!((shape.at(0.5) - 0.5).abs() < 1e-4, "{text}");
                }
            }
        }
        assert!(Shape::EaseOutCubic.at(0.5) > 0.8 && Shape::EaseInCubic.at(0.5) < 0.2);
        assert_eq!(serde_json::from_str::<Shape>("\"easeInOutBack\"").unwrap(), Shape::EaseInOutBack);
    }
    #[test]
    fn a_style_takes_each_axis_its_own_way() {
        let style: Style = from_jsonc_str(
            r#"{ "ads_path": { "x": { "ease": "ease_out_cubic" }, "z": { "start": 0.5 } },
                 "ads_fov": { "world": { "ease": "linear", "smooth": false } } }"#,
        )
        .unwrap();
        let ([x, y, z], turn) = style.way(0.5);
        assert!((x - 0.875).abs() < 1e-5 && y == 0.5 && z == 0.0 && turn == 0.5);
        assert_eq!((style.world_fov(0.5), style.world_smooth()), (0.5, false));
        // Without a curve of its own, the way it always was.
        assert!((style.model_fov(0.5) - 2.0_f32.powi(-5)).abs() < 1e-6);
        let wrong: Style = from_jsonc_str(r#"{ "ads_path": { "x": { "start": 1 } } }"#).unwrap();
        assert_eq!(wrong.or(Style::default()).ads_path, None);
    }
}
