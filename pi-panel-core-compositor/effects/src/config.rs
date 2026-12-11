//! The effect settings, as SetEffects carries them.
//!
//! The compositor hands the call's parameters over as JSON (minus
//! `skip_slots`, which it keeps itself).  Each top-level member that is
//! present replaces that part of the settings whole; absent ones keep their
//! value.  A bad member is reported by its name, which the compositor returns
//! as org.varlink.service.InvalidParameter.
//!
//! The limits and names follow DeckScapes' main.py normalisers.

use serde_json::{json, Map, Value};

pub const INTENSITY_MIN: i64 = 10;
pub const INTENSITY_MAX: i64 = 100;
pub const BANK_HEIGHT_MIN: i64 = 1;
pub const BANK_HEIGHT_MAX: i64 = 25;
pub const FPS_MAX: i64 = 240;
pub const FLAKES_MAX: i64 = 1000;
/// snow.size, in percent of the original's flake sizes.
pub const SNOW_SIZE_MIN: i64 = 50;
pub const SNOW_SIZE_MAX: i64 = 300;
pub const SNOW_SIZE_DEFAULT: u32 = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Snow {
    pub enabled: bool,
    /// 10-100.  Above 50 the wind gusts and the snow turns to a storm.
    pub intensity: u32,
    /// DeckScapes' flakes, or plain round dots.
    pub shape: Shape,
    /// Every flake's size, in percent (50-300).  They still vary as before.
    pub size: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frost {
    pub enabled: bool,
    pub intensity: u32,
}

macro_rules! names {
    ($ty:ident { $($variant:ident = $name:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $ty { $($variant),+ }
        impl $ty {
            pub const ALL: &'static [$ty] = &[$($ty::$variant),+];
            pub fn name(self) -> &'static str {
                match self { $($ty::$variant => $name),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($name => Some($ty::$variant),)+ _ => None }
            }
        }
    };
}

names!(Shape { Flakes = "flakes", Dots = "dots" });
names!(Bulb { Incandescent = "incandescent", C9 = "c9", Led = "led", Fairy = "fairy" });
names!(Style { Scalloped = "scalloped", Roof = "roof", Natural = "natural" });
names!(Palette { Multi = "multi", Warm = "warm", RedGreen = "redgreen", Ice = "ice" });
names!(Sequence {
    Steady = "steady", Alternating = "alternating", Fade = "fade",
    Chase = "chase", Breathing = "breathing", Twinkle = "twinkle",
});
names!(Speed { Normal = "normal", Fast = "fast" });

#[derive(Clone, Debug, PartialEq)]
pub struct Lights {
    pub enabled: bool,
    pub bulb: Bulb,
    pub style: Style,
    pub palette: Palette,
    pub sequence: Sequence,
    pub speed: Speed,
    /// 10-100, scales the glow.
    pub brightness: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bank {
    pub enabled: bool,
    /// The deepest the bank grows, in percent of the output height.
    pub max_height: u32,
    /// A snow plough clears it when full, and when it is switched off.
    pub plough: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub snow: Snow,
    pub frost: Frost,
    pub lights: Lights,
    pub bank: Bank,
    /// Updates per second; 0 = auto (the display rate, half that when the
    /// renderer is pixman).
    pub max_fps: u32,
    /// Most flakes on screen; 0 = auto.
    pub max_flakes: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            snow: Snow { enabled: false, intensity: 50, shape: Shape::Flakes, size: SNOW_SIZE_DEFAULT },
            frost: Frost { enabled: false, intensity: 40 },
            lights: Lights {
                enabled: false,
                bulb: Bulb::Incandescent,
                style: Style::Scalloped,
                palette: Palette::Multi,
                sequence: Sequence::Steady,
                speed: Speed::Normal,
                brightness: 100,
            },
            bank: Bank { enabled: false, max_height: 6, plough: false },
            max_fps: 0,
            max_flakes: 0,
        }
    }
}

type Obj = Map<String, Value>;

fn object<'a>(v: &'a Value) -> Option<&'a Obj> {
    v.as_object()
}

fn get_bool(o: &Obj, key: &str) -> Option<bool> {
    o.get(key)?.as_bool()
}

/// An integer in [lo, hi].  JSON numbers like 50.0 count; 50.5 does not.
fn get_int(o: &Obj, key: &str, lo: i64, hi: i64) -> Option<u32> {
    let v = o.get(key)?;
    let n = match v.as_i64() {
        Some(n) => n,
        None => {
            let f = v.as_f64()?;
            if f.fract() != 0.0 {
                return None;
            }
            f as i64
        }
    };
    (lo..=hi).contains(&n).then_some(n as u32)
}

fn get_name<T>(o: &Obj, key: &str, parse: fn(&str) -> Option<T>) -> Option<T> {
    parse(o.get(key)?.as_str()?)
}

/// Only the listed members, all of them present.
fn exact_keys(o: &Obj, keys: &[&str]) -> bool {
    o.len() == keys.len() && keys.iter().all(|k| o.contains_key(*k))
}

fn parse_snow(v: &Value) -> Option<Snow> {
    let o = object(v)?;
    // shape and size came later: callers that leave them out get flakes at
    // their original size.
    let given = |key: &str| !matches!(o.get(key), None | Some(Value::Null));
    let shape = if given("shape") { get_name(o, "shape", Shape::parse)? } else { Shape::Flakes };
    let size = if given("size") {
        get_int(o, "size", SNOW_SIZE_MIN, SNOW_SIZE_MAX)?
    } else {
        SNOW_SIZE_DEFAULT
    };
    let mut keys = vec!["enabled", "intensity"];
    keys.extend(["shape", "size"].into_iter().filter(|k| o.contains_key(*k)));
    exact_keys(o, &keys).then_some(())?;
    Some(Snow {
        enabled: get_bool(o, "enabled")?,
        intensity: get_int(o, "intensity", INTENSITY_MIN, INTENSITY_MAX)?,
        shape,
        size,
    })
}

fn parse_frost(v: &Value) -> Option<Frost> {
    let o = object(v)?;
    exact_keys(o, &["enabled", "intensity"]).then_some(())?;
    Some(Frost {
        enabled: get_bool(o, "enabled")?,
        intensity: get_int(o, "intensity", INTENSITY_MIN, INTENSITY_MAX)?,
    })
}

fn parse_lights(v: &Value) -> Option<Lights> {
    let o = object(v)?;
    exact_keys(o, &["enabled", "bulb", "style", "palette", "sequence", "speed", "brightness"])
        .then_some(())?;
    Some(Lights {
        enabled: get_bool(o, "enabled")?,
        bulb: get_name(o, "bulb", Bulb::parse)?,
        style: get_name(o, "style", Style::parse)?,
        palette: get_name(o, "palette", Palette::parse)?,
        sequence: get_name(o, "sequence", Sequence::parse)?,
        speed: get_name(o, "speed", Speed::parse)?,
        brightness: get_int(o, "brightness", INTENSITY_MIN, INTENSITY_MAX)?,
    })
}

fn parse_bank(v: &Value) -> Option<Bank> {
    let o = object(v)?;
    // plough came later: callers that leave it out get none.
    let plough = match o.get("plough") {
        None | Some(Value::Null) => false,
        Some(_) => get_bool(o, "plough")?,
    };
    let keys = if o.contains_key("plough") { &["enabled", "max_height", "plough"][..] } else { &["enabled", "max_height"][..] };
    exact_keys(o, keys).then_some(())?;
    Some(Bank {
        enabled: get_bool(o, "enabled")?,
        max_height: get_int(o, "max_height", BANK_HEIGHT_MIN, BANK_HEIGHT_MAX)?,
        plough,
    })
}

impl Config {
    /// Apply a SetEffects call to a copy of these settings.  Err names the
    /// offending parameter.  A null member counts as absent.
    pub fn merged(&self, params: &Value) -> Result<Config, String> {
        let o = params.as_object().ok_or_else(|| "parameters".to_string())?;
        let mut next = self.clone();
        for (key, v) in o {
            if v.is_null() {
                continue;
            }
            let ok = match key.as_str() {
                "snow" => parse_snow(v).map(|s| next.snow = s),
                "frost" => parse_frost(v).map(|f| next.frost = f),
                "lights" => parse_lights(v).map(|l| next.lights = l),
                "bank" => parse_bank(v).map(|b| next.bank = b),
                "max_fps" => get_int(o, "max_fps", 0, FPS_MAX).map(|n| next.max_fps = n),
                "max_flakes" => {
                    get_int(o, "max_flakes", 0, FLAKES_MAX).map(|n| next.max_flakes = n)
                }
                _ => None,
            };
            if ok.is_none() {
                return Err(key.clone());
            }
        }
        Ok(next)
    }

    pub fn to_json(&self) -> Value {
        let l = &self.lights;
        json!({
            "snow": {
                "enabled": self.snow.enabled,
                "intensity": self.snow.intensity,
                "shape": self.snow.shape.name(),
                "size": self.snow.size,
            },
            "frost": { "enabled": self.frost.enabled, "intensity": self.frost.intensity },
            "lights": {
                "enabled": l.enabled,
                "bulb": l.bulb.name(),
                "style": l.style.name(),
                "palette": l.palette.name(),
                "sequence": l.sequence.name(),
                "speed": l.speed.name(),
                "brightness": l.brightness,
            },
            "bank": {
                "enabled": self.bank.enabled,
                "max_height": self.bank.max_height,
                "plough": self.bank.plough,
            },
            "max_fps": self.max_fps,
            "max_flakes": self.max_flakes,
        })
    }

    pub fn any_enabled(&self) -> bool {
        self.snow.enabled || self.frost.enabled || self.lights.enabled || self.bank.enabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let c = Config::default();
        assert_eq!(c.merged(&c.to_json()).unwrap(), c);
    }

    #[test]
    fn partial_update_keeps_the_rest() {
        let c = Config::default();
        let n = c.merged(&json!({"snow": {"enabled": true, "intensity": 80}})).unwrap();
        assert!(n.snow.enabled);
        assert_eq!(n.snow.intensity, 80);
        assert_eq!(n.frost, c.frost);
        let n = n.merged(&json!({"snow": null, "max_fps": 30})).unwrap();
        assert!(n.snow.enabled);
        assert_eq!(n.max_fps, 30);
    }

    #[test]
    fn rejects_by_name() {
        let c = Config::default();
        let bad = |v: Value| c.merged(&v).unwrap_err();
        assert_eq!(bad(json!({"snow": {"enabled": true, "intensity": 5}})), "snow");
        assert_eq!(bad(json!({"snow": {"enabled": true}})), "snow");
        assert_eq!(bad(json!({"snow": {"enabled": true, "intensity": 50, "x": 1}})), "snow");
        assert_eq!(bad(json!({"snow": {"enabled": true, "intensity": 50, "shape": "stars"}})), "snow");
        assert_eq!(bad(json!({"frost": {"enabled": 1, "intensity": 50}})), "frost");
        assert_eq!(bad(json!({"max_fps": 50.5})), "max_fps");
        assert_eq!(bad(json!({"max_flakes": -1})), "max_flakes");
        assert_eq!(bad(json!({"bogus": 1})), "bogus");
        let mut l = c.to_json()["lights"].clone();
        l["bulb"] = json!("neon");
        assert_eq!(bad(json!({ "lights": l })), "lights");
        // Nothing changes on an error.
        assert_eq!(c, Config::default());
    }

    #[test]
    fn shape_defaults_to_flakes() {
        let c = Config::default();
        let n = c.merged(&json!({"snow": {"enabled": true, "intensity": 50}})).unwrap();
        assert_eq!(n.snow.shape, Shape::Flakes);
        let n = c.merged(&json!({"snow": {"enabled": true, "intensity": 50, "shape": "dots"}})).unwrap();
        assert_eq!(n.snow.shape, Shape::Dots);
    }

    #[test]
    fn size_defaults_and_limits() {
        let c = Config::default();
        let snow = |v: Value| c.merged(&json!({ "snow": v }));
        let n = snow(json!({"enabled": true, "intensity": 50})).unwrap();
        assert_eq!(n.snow.size, 100);
        let n = snow(json!({"enabled": true, "intensity": 50, "size": 150})).unwrap();
        assert_eq!(n.snow.size, 150);
        assert_eq!(n.merged(&n.to_json()).unwrap(), n);
        let n = snow(json!({"enabled": true, "intensity": 50, "shape": "dots", "size": null})).unwrap();
        assert_eq!((n.snow.shape, n.snow.size), (Shape::Dots, 100));
        for bad in [json!(49), json!(301), json!(150.5), json!("big")] {
            assert_eq!(snow(json!({"enabled": true, "intensity": 50, "size": bad})).unwrap_err(), "snow");
        }
    }

    #[test]
    fn plough_is_optional() {
        let c = Config::default();
        let bank = |v: Value| c.merged(&json!({ "bank": v }));
        assert!(!bank(json!({"enabled": true, "max_height": 8})).unwrap().bank.plough);
        let n = bank(json!({"enabled": true, "max_height": 8, "plough": true})).unwrap();
        assert!(n.bank.plough);
        assert_eq!(n.merged(&n.to_json()).unwrap(), n);
        assert_eq!(bank(json!({"enabled": true, "max_height": 8, "plough": "yes"})).unwrap_err(), "bank");
    }

    #[test]
    fn whole_numbers_as_floats() {
        let c = Config::default();
        let n = c.merged(&json!({"frost": {"enabled": true, "intensity": 60.0}})).unwrap();
        assert_eq!(n.frost.intensity, 60);
    }
}
