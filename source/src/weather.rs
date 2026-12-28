//! Per-round weather: deterministic (series + season + round), mostly dry, rain only where the
//! track's climate allows it. Everything tunable lives in the "weather" block of career.json.

use crate::career::{self, CareerData, SeriesDef};
use crate::ini::Ini;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize)]
pub struct WType {
    pub id: String,
    pub label: String,
    /// CSP weather type id written to `__CM_WEATHER_TYPE` (15 clear ... 19 overcast, 4 drizzle, 6 light rain, 7 rain).
    pub cm_type: u32,
    /// Base AC weather folder written to `[WEATHER] NAME`.
    pub name: String,
    pub weight: u32,
    #[serde(default)]
    pub temp_adj: i32,
    /// Road temperature relative to the air temperature.
    #[serde(default)]
    pub road_adj: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Climate {
    /// Typical race-day air temperature range, °C.
    pub temp: [i32; 2],
    /// Chance that a race weekend here is wet (0..1).
    pub rain: f64,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct WeatherCfg {
    pub allow_rain: bool,
    pub time_of_day: [f64; 2],
    pub dry: Vec<WType>,
    pub wet: Vec<WType>,
    pub default_climate: Option<Climate>,
    pub climate: BTreeMap<String, Climate>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conditions {
    pub id: String,
    pub label: String,
    pub name: String,
    pub cm_type: u32,
    pub rain: bool,
    pub ambient: i32,
    pub road: i32,
    /// Local time of day in hours (13.5 = 13:30).
    pub hour: f64,
    pub wind_dir: u32,
    pub wind_min: u32,
    pub wind_max: u32,
}

impl Conditions {
    pub fn time_text(&self) -> String {
        let h = self.hour.floor() as u32;
        let m = ((self.hour - self.hour.floor()) * 60.0).floor() as u32;
        format!("{h:02}:{m:02}")
    }
}

fn pick<'a>(list: &'a [WType], r: u64) -> &'a WType {
    let total: u64 = list.iter().map(|t| t.weight.max(1) as u64).sum();
    let mut x = r % total.max(1);
    for t in list {
        let w = t.weight.max(1) as u64;
        if x < w {
            return t;
        }
        x -= w;
    }
    &list[list.len() - 1]
}

/// Conditions for one round, or `None` when the data has no weather settings (the template's
/// own weather is then left alone).
pub fn for_event(data: &CareerData, series: &SeriesDef, year: u32, event: usize) -> Option<Conditions> {
    let cfg = &data.weather;
    if cfg.dry.is_empty() {
        return None;
    }
    let ev = series.calendar.get(event)?;
    let clim = cfg
        .climate
        .get(&ev.track)
        .or(cfg.default_climate.as_ref())
        .cloned()
        .unwrap_or(Climate { temp: [14, 26], rain: 0.1 });
    let mut rng = career::Lcg::new(career::hash(&format!("wx/{}/{year}/{event}", series.id)));
    let unit = |r: &mut career::Lcg| (r.next() % 10_000) as f64 / 10_000.0;

    let rain = cfg.allow_rain && !cfg.wet.is_empty() && unit(&mut rng) < clim.rain;
    let kind = if rain { pick(&cfg.wet, rng.next()) } else { pick(&cfg.dry, rng.next()) };
    let (lo, hi) = (clim.temp[0].min(clim.temp[1]), clim.temp[0].max(clim.temp[1]));
    let ambient = (lo as f64 + (hi - lo) as f64 * unit(&mut rng)).round() as i32 + kind.temp_adj;
    let ambient = ambient.clamp(-5, 45);
    let road = (ambient + kind.road_adj).clamp(-5, 65);
    let [t0, t1] = series.time_of_day.unwrap_or(cfg.time_of_day);
    let (t0, t1) = if t1 > t0 { (t0, t1) } else { (12.0, 16.0) };
    let hour = ((t0 + (t1 - t0) * unit(&mut rng)) * 60.0).round() / 60.0;
    let wind_dir = (rng.next() % 360) as u32;
    let wind_max = (4.0 + unit(&mut rng) * if rain { 18.0 } else { 12.0 }).round() as u32;
    Some(Conditions {
        id: kind.id.clone(),
        label: kind.label.clone(),
        name: kind.name.clone(),
        cm_type: kind.cm_type,
        rain,
        ambient,
        road,
        hour,
        wind_dir,
        wind_min: 1,
        wind_max,
    })
}

/// Write the conditions into a race.ini (sun angle follows AC's rule: 16 degrees per hour from 13:00).
pub fn apply(ini: &mut Ini, c: &Conditions) {
    ini.set("WEATHER", "NAME", &c.name);
    ini.set("LIGHTING", "SUN_ANGLE", format!("{:.2}", (c.hour - 13.0) * 16.0));
    // Only when Content Manager's Pure/CSP weather keys are present in the template.
    if ini.get("LIGHTING", "__CM_WEATHER_CONTROLLER").is_some() {
        ini.set("LIGHTING", "__CM_WEATHER_TYPE", c.cm_type);
    }
    ini.set("TEMPERATURE", "AMBIENT", c.ambient);
    ini.set("TEMPERATURE", "ROAD", c.road);
    ini.set("WIND", "DIRECTION_DEG", c.wind_dir);
    ini.set("WIND", "SPEED_KMH_MIN", c.wind_min);
    ini.set("WIND", "SPEED_KMH_MAX", c.wind_max);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> CareerData {
        CareerData::from_json(crate::play::DEFAULT_DATA).unwrap()
    }

    /// A one-track series for statistics: the same track, many seasons.
    fn stat_series(track: &str) -> SeriesDef {
        let d = data();
        let mut s = d.series("abarth_cup").unwrap().clone();
        s.calendar = vec![crate::career::EventDef { track: track.into(), layout: String::new(), kit: None }];
        s
    }

    fn rain_rate(track: &str) -> f64 {
        let d = data();
        let s = stat_series(track);
        let n = 4000;
        (2000..2000 + n).filter(|y| for_event(&d, &s, *y, 0).unwrap().rain).count() as f64 / n as f64
    }

    #[test]
    fn same_round_always_gets_the_same_weather() {
        let d = data();
        let s = d.series("gt3").unwrap();
        for e in 0..s.calendar.len() {
            assert_eq!(for_event(&d, s, 2026, e), for_event(&d, s, 2026, e));
        }
    }

    #[test]
    fn rounds_and_seasons_differ() {
        let d = data();
        let s = d.series("formula1").unwrap();
        let kinds: std::collections::BTreeSet<_> = (0..s.calendar.len()).map(|e| for_event(&d, s, 2026, e).unwrap().id).collect();
        assert!(kinds.len() >= 3, "a 12-round season should not look the same every week: {kinds:?}");
        let a: Vec<_> = (0..s.calendar.len()).map(|e| for_event(&d, s, 2026, e).unwrap()).collect();
        let b: Vec<_> = (0..s.calendar.len()).map(|e| for_event(&d, s, 2027, e).unwrap()).collect();
        assert_ne!(a, b, "next season rolls new weather");
    }

    #[test]
    fn rain_follows_the_track_climate() {
        assert_eq!(rain_rate("bahrain_2020"), 0.0, "never rains in Bahrain");
        let spa = rain_rate("spa");
        assert!((0.30..0.40).contains(&spa), "Spa should be wet about 35% of the time, got {spa}");
        let monza = rain_rate("monza");
        assert!((0.08..0.16).contains(&monza), "Monza about 12%, got {monza}");
        assert!(spa > monza * 2.0);
    }

    #[test]
    fn mostly_dry_overall_and_rain_can_be_switched_off() {
        let d = data();
        let mut wet = 0;
        let mut total = 0;
        for s in &d.series {
            for e in 0..s.calendar.len() {
                total += 1;
                wet += for_event(&d, s, 2026, e).unwrap().rain as u32;
            }
        }
        assert!((wet as f64) / (total as f64) < 0.30, "{wet} wet of {total}");
        let mut d2 = d.clone();
        d2.weather.allow_rain = false;
        let s = d2.series("gt3").unwrap();
        assert!((2000..2200).all(|y| !for_event(&d2, s, y, 0).unwrap().rain));
    }

    #[test]
    fn temperatures_times_and_wind_stay_in_range_and_rain_is_cooler() {
        let d = data();
        let s = stat_series("spa");
        let (lo, hi) = (10, 22);
        let mut dry_t = vec![];
        let mut wet_t = vec![];
        for y in 2000..4000 {
            let c = for_event(&d, &s, y, 0).unwrap();
            assert!(c.ambient >= lo - 4 && c.ambient <= hi + 1, "{}", c.ambient);
            assert!((12.0..=16.0).contains(&c.hour), "{}", c.hour);
            assert!(c.wind_max >= 4 && c.wind_max <= 22 && c.wind_dir < 360);
            if c.rain { assert!(c.road <= c.ambient, "wet roads are not hotter than the air"); wet_t.push(c.ambient as f64) } else { dry_t.push(c.ambient as f64) }
        }
        let avg = |v: &Vec<f64>| v.iter().sum::<f64>() / v.len() as f64;
        assert!(avg(&wet_t) + 1.5 < avg(&dry_t), "rain is cooler: wet {} dry {}", avg(&wet_t), avg(&dry_t));
        // endurance races start later in the day
        let e = d.series("endurance").unwrap();
        assert!((0..e.calendar.len()).all(|i| (14.0..=17.0).contains(&for_event(&d, e, 2026, i).unwrap().hour)));
    }

    #[test]
    fn apply_writes_sun_angle_like_ac_and_only_touches_pure_keys_when_present() {
        let c = Conditions { id: "scattered".into(), label: "Scattered clouds".into(), name: "5_light_clouds".into(), cm_type: 17, rain: false,
            ambient: 17, road: 18, hour: 12.0 + 29.5 / 60.0, wind_dir: 270, wind_min: 1, wind_max: 9 };
        // AC's own rule reproduces the value in a real CM-written race.ini (12:29 -> -8.11)
        let mut with_pure = Ini::parse("[LIGHTING]\nSUN_ANGLE=-8.11\n__CM_WEATHER_CONTROLLER=pureCtrl static\n__CM_WEATHER_TYPE=15\n[WEATHER]\nNAME=3_clear\n");
        apply(&mut with_pure, &c);
        assert_eq!(with_pure.get("LIGHTING", "SUN_ANGLE"), Some("-8.13")); // CM wrote -8.11 for 12:29
        assert_eq!(with_pure.get("LIGHTING", "__CM_WEATHER_TYPE"), Some("17"));
        assert_eq!(with_pure.get("WEATHER", "NAME"), Some("5_light_clouds"));
        assert_eq!(with_pure.get("TEMPERATURE", "AMBIENT"), Some("17"));
        assert_eq!(with_pure.get("WIND", "SPEED_KMH_MAX"), Some("9"));
        let mut plain = Ini::parse("[WEATHER]\nNAME=3_clear\n");
        apply(&mut plain, &c);
        assert_eq!(plain.get("LIGHTING", "__CM_WEATHER_TYPE"), None);
        assert_eq!(c.time_text(), "12:29");
    }

    #[test]
    fn data_without_a_weather_block_leaves_the_template_alone() {
        let mut d = data();
        d.weather = WeatherCfg::default();
        assert!(for_event(&d, d.series("gt3").unwrap(), 2026, 0).is_none());
    }

    #[test]
    fn every_calendar_track_has_a_climate_entry() {
        let d = data();
        let mut missing = vec![];
        for s in &d.series {
            for e in &s.calendar {
                if !d.weather.climate.contains_key(&e.track) {
                    missing.push(e.track.clone());
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "tracks falling back to the default climate: {missing:?}");
    }
}
