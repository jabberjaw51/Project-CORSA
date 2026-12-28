//! Race-length rule and race.ini generation for one career weekend.

use crate::ini::Ini;

use serde::Deserialize;

/// Career rule: as many laps as fit in `target_minutes`, between `min_laps` and `max_laps`.
/// Tunable in the "race" block of career.json.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(default)]
pub struct RaceLen {
    pub target_minutes: f64,
    pub max_laps: u32,
    pub min_laps: u32,
}

impl Default for RaceLen {
    fn default() -> Self {
        RaceLen { target_minutes: 18.0, max_laps: 6, min_laps: 2 }
    }
}

/// Rough average lap speed (km/h) from power-to-weight. Deliberately crude:
/// the prototype only needs a sane start value, practice data refines it later.
pub fn avg_speed_kmh(kg_per_hp: f64) -> f64 {
    (200.0 - 38.0 * (kg_per_hp / 0.76).ln()).clamp(90.0, 210.0)
}

pub fn estimate_lap_seconds(track_length_m: f64, kg_per_hp: f64) -> f64 {
    track_length_m / (avg_speed_kmh(kg_per_hp) / 3.6)
}

pub fn race_laps(lap_seconds: f64, len: &RaceLen) -> u32 {
    let fit = (len.target_minutes * 60.0 / lap_seconds).floor() as u32;
    fit.clamp(len.min_laps.min(len.max_laps), len.max_laps.max(1))
}

#[derive(Debug, Clone)]
pub struct AiEntry {
    pub model: String,
    pub skin: String,
    pub name: String,
    /// Team-strength handicap in kg (top teams 0, backmarkers more).
    pub ballast: u32,
    /// AC AI level (skill) of this driver.
    pub level: u32,
}

#[derive(Debug, Clone)]
pub struct WeekendSpec {
    pub track: String,
    pub layout: String,
    pub player_car: String,
    pub player_skin: String,
    pub player_name: String,
    pub player_ballast: u32,
    pub ai: Vec<AiEntry>,
    pub ai_level: u32,
    pub ai_aggression: u32,
    pub practice_min: u32,
    pub quali_min: u32,
    pub race_laps: u32,
}

/// Build a weekend (practice + qualifying + race in ONE launch) on top of an
/// existing, CM-written race.ini so all the keys we don't touch stay valid.
pub fn build_race_ini(template: &Ini, spec: &WeekendSpec) -> Ini {
    let mut ini = template.clone();
    ini.remove_sections_where(|s| s.starts_with("SESSION_") || s.starts_with("CAR_"));

    ini.set("HEADER", "VERSION", 1);
    // Drop leftovers from earlier online races/replays in the template.
    ini.replace_section("REMOTE", vec![("ACTIVE", "0".into())]);
    ini.replace_section("REPLAY", vec![("ACTIVE", "0".into()), ("FILENAME", String::new())]);
    ini.set("RACE", "TRACK", &spec.track);
    ini.set("RACE", "CONFIG_TRACK", &spec.layout);
    ini.set("RACE", "MODEL", &spec.player_car);
    ini.set("RACE", "MODEL_CONFIG", "");
    ini.set("RACE", "SKIN", &spec.player_skin);
    ini.set("RACE", "CARS", 1 + spec.ai.len());
    ini.set("RACE", "AI_LEVEL", spec.ai_level);
    ini.set("RACE", "FIXED_SETUP", 0);
    ini.set("RACE", "PENALTIES", 1);
    ini.set("RACE", "JUMP_START_PENALTY", 0);
    ini.set("RACE", "DRIFT_MODE", 0);
    // No pit stops needed: start on a full tank, normal consumption.
    ini.set("RACE", "RACE_LAPS", spec.race_laps);

    ini.replace_section(
        "CAR_0",
        vec![
            ("SETUP", String::new()),
            ("SKIN", spec.player_skin.clone()),
            ("MODEL", "-".into()),
            ("MODEL_CONFIG", String::new()),
            ("BALLAST", spec.player_ballast.to_string()),
            ("RESTRICTOR", "0".into()),
            ("DRIVER_NAME", spec.player_name.clone()),
            ("NATIONALITY", "Brazil".into()),
            ("NATION_CODE", "BRA".into()),
        ],
    );
    for (i, ai) in spec.ai.iter().enumerate() {
        ini.replace_section(
            &format!("CAR_{}", i + 1),
            vec![
                ("SETUP", String::new()),
                ("SKIN", ai.skin.clone()),
                ("MODEL", ai.model.clone()),
                ("MODEL_CONFIG", String::new()),
                ("BALLAST", ai.ballast.to_string()),
                ("RESTRICTOR", "0".into()),
                ("DRIVER_NAME", ai.name.clone()),
                ("NATIONALITY", "Italy".into()),
                ("NATION_CODE", "ITA".into()),
                ("AI_LEVEL", ai.level.to_string()),
                ("AI_AGGRESSION", spec.ai_aggression.to_string()),
            ],
        );
    }

    let mut n = 0;
    if spec.practice_min > 0 {
        ini.replace_section(
            &format!("SESSION_{n}"),
            vec![
                ("NAME", "Practice".into()),
                ("TYPE", "1".into()),
                ("SPAWN_SET", "PIT".into()),
                ("DURATION_MINUTES", spec.practice_min.to_string()),
            ],
        );
        n += 1;
    }
    if spec.quali_min > 0 {
        ini.replace_section(
            &format!("SESSION_{n}"),
            vec![
                ("NAME", "Qualify".into()),
                ("TYPE", "2".into()),
                ("SPAWN_SET", "PIT".into()),
                ("DURATION_MINUTES", spec.quali_min.to_string()),
            ],
        );
        n += 1;
    }
    ini.replace_section(
        &format!("SESSION_{n}"),
        vec![
            ("NAME", "Race".into()),
            ("TYPE", "3".into()),
            ("SPAWN_SET", "START".into()),
            ("LAPS", spec.race_laps.to_string()),
            ("DURATION_MINUTES", "0".into()),
        ],
    );
    ini
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickMode {
    Practice,
    Hotlap,
    TrackDay,
    Race,
}

#[derive(Debug, Clone)]
pub struct QuickRaceSpec {
    pub mode: QuickMode,
    pub track: String,
    pub layout: String,
    pub player_car: String,
    pub player_skin: String,
    pub player_name: String,
    pub ai: Vec<AiEntry>,
    pub ai_level: u32,
    pub ai_aggression: u32,
    pub practice_min: u32,
    pub quali_min: u32,
    pub race_laps: u32,
    pub starting_position: Option<u32>,
}

/// Build race.ini for a standalone Quick Race / Practice / Hotlap / Track Day session.
pub fn build_quick_race_ini(template: &Ini, spec: &QuickRaceSpec) -> Ini {
    let mut ini = template.clone();
    ini.remove_sections_where(|s| s.starts_with("SESSION_") || s.starts_with("CAR_"));

    let ai_list: &[AiEntry] = match spec.mode {
        QuickMode::Practice | QuickMode::Hotlap => &[],
        QuickMode::TrackDay | QuickMode::Race => &spec.ai,
    };

    ini.set("HEADER", "VERSION", 1);
    ini.replace_section("REMOTE", vec![("ACTIVE", "0".into())]);
    ini.replace_section("REPLAY", vec![("ACTIVE", "0".into()), ("FILENAME", String::new())]);
    ini.set("RACE", "TRACK", &spec.track);
    ini.set("RACE", "CONFIG_TRACK", &spec.layout);
    ini.set("RACE", "MODEL", &spec.player_car);
    ini.set("RACE", "MODEL_CONFIG", "");
    ini.set("RACE", "SKIN", &spec.player_skin);
    ini.set("RACE", "CARS", 1 + ai_list.len());
    ini.set("RACE", "AI_LEVEL", spec.ai_level);
    ini.set("RACE", "FIXED_SETUP", 0);
    ini.set("RACE", "PENALTIES", if spec.mode == QuickMode::Race { 1 } else { 0 });
    ini.set("RACE", "JUMP_START_PENALTY", 0);
    ini.set("RACE", "DRIFT_MODE", 0);
    ini.set("RACE", "RACE_LAPS", if spec.mode == QuickMode::Race { spec.race_laps.max(1) } else { 0 });

    ini.replace_section(
        "CAR_0",
        vec![
            ("SETUP", String::new()),
            ("SKIN", spec.player_skin.clone()),
            ("MODEL", "-".into()),
            ("MODEL_CONFIG", String::new()),
            ("BALLAST", "0".into()),
            ("RESTRICTOR", "0".into()),
            ("DRIVER_NAME", spec.player_name.clone()),
            ("NATIONALITY", "Brazil".into()),
            ("NATION_CODE", "BRA".into()),
        ],
    );
    for (i, ai) in ai_list.iter().enumerate() {
        ini.replace_section(
            &format!("CAR_{}", i + 1),
            vec![
                ("SETUP", String::new()),
                ("SKIN", ai.skin.clone()),
                ("MODEL", ai.model.clone()),
                ("MODEL_CONFIG", String::new()),
                ("BALLAST", ai.ballast.to_string()),
                ("RESTRICTOR", "0".into()),
                ("DRIVER_NAME", ai.name.clone()),
                ("NATIONALITY", "Italy".into()),
                ("NATION_CODE", "ITA".into()),
                ("AI_LEVEL", ai.level.to_string()),
                ("AI_AGGRESSION", spec.ai_aggression.to_string()),
            ],
        );
    }

    match spec.mode {
        QuickMode::Practice | QuickMode::TrackDay => {
            ini.replace_section(
                "SESSION_0",
                vec![
                    ("NAME", if spec.mode == QuickMode::TrackDay { "Track Day".into() } else { "Practice".into() }),
                    ("TYPE", "1".into()),
                    ("SPAWN_SET", "PIT".into()),
                    ("DURATION_MINUTES", "0".into()),
                ],
            );
        }
        QuickMode::Hotlap => {
            ini.replace_section(
                "SESSION_0",
                vec![
                    ("NAME", "Hotlap".into()),
                    ("TYPE", "4".into()),
                    ("SPAWN_SET", "HOTLAP_START".into()),
                    ("DURATION_MINUTES", "0".into()),
                ],
            );
        }
        QuickMode::Race => {
            let mut n = 0;
            if spec.practice_min > 0 {
                ini.replace_section(
                    &format!("SESSION_{n}"),
                    vec![
                        ("NAME", "Practice".into()),
                        ("TYPE", "1".into()),
                        ("SPAWN_SET", "PIT".into()),
                        ("DURATION_MINUTES", spec.practice_min.to_string()),
                    ],
                );
                n += 1;
            }
            if spec.quali_min > 0 {
                ini.replace_section(
                    &format!("SESSION_{n}"),
                    vec![
                        ("NAME", "Qualify".into()),
                        ("TYPE", "2".into()),
                        ("SPAWN_SET", "PIT".into()),
                        ("DURATION_MINUTES", spec.quali_min.to_string()),
                    ],
                );
                n += 1;
            }
            let total_cars = (1 + ai_list.len()) as u32;
            let mut race_kv = vec![
                ("NAME", "Quick Race".into()),
                ("TYPE", "3".into()),
                ("SPAWN_SET", "START".into()),
                ("LAPS", spec.race_laps.max(1).to_string()),
                ("DURATION_MINUTES", "0".into()),
            ];
            if let Some(pos) = spec.starting_position {
                race_kv.push(("STARTING_POSITION", pos.clamp(1, total_cars).to_string()));
            }
            ini.replace_section(&format!("SESSION_{n}"), race_kv);
        }
    }
    ini
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_is_monotonic_and_clamped() {
        assert!(avg_speed_kmh(0.76) > avg_speed_kmh(2.7));
        assert!(avg_speed_kmh(2.7) > avg_speed_kmh(4.6));
        assert_eq!(avg_speed_kmh(0.01), 210.0);
        assert_eq!(avg_speed_kmh(500.0), 90.0);
    }

    #[test]
    fn laps_follow_the_18_minute_cap_6_rule() {
        let len = RaceLen::default();
        assert_eq!((len.target_minutes, len.max_laps, len.min_laps), (18.0, 6, 2));
        assert_eq!(race_laps(60.0, &len), 6); // 18 laps would fit, capped at 6
        assert_eq!(race_laps(112.0, &len), 6); // a typical Abarth lap: 9 would fit, capped
        assert_eq!(race_laps(180.0, &len), 6); // 1080/180
        assert_eq!(race_laps(270.0, &len), 4); // 1080/270
        assert_eq!(race_laps(480.0, &len), 2); // Nordschleife-sized lap, floor
    }

    #[test]
    fn race_length_is_tunable() {
        let long = RaceLen { target_minutes: 18.0, max_laps: 15, min_laps: 2 };
        assert_eq!(race_laps(60.0, &long), 15);
        assert_eq!(race_laps(90.0, &long), 12);
        let short: RaceLen = serde_json::from_str(r#"{"max_laps": 4}"#).unwrap();
        assert_eq!((short.max_laps, short.min_laps, short.target_minutes), (4, 2, 18.0));
        assert_eq!(race_laps(60.0, &short), 4);
    }

    #[test]
    fn weekend_ini_has_three_sessions_and_all_cars() {
        let tpl = Ini::parse("[REMOTE]\nACTIVE=0\nSERVER_IP=1.2.3.4\n[RACE]\nTRACK=old\nCARS=9\n[SESSION_0]\nNAME=Old\n[CAR_5]\nMODEL=old\n[WEATHER]\nNAME=3_clear\n");
        let spec = WeekendSpec {
            track: "monza".into(),
            layout: String::new(),
            player_car: "ks_abarth500_assetto_corse".into(),
            player_skin: "red".into(),
            player_name: "Player".into(),
            player_ballast: 0,
            ai: vec![
                AiEntry { model: "ks_abarth500_assetto_corse".into(), skin: "blue".into(), name: "A".into(), ballast: 0, level: 91 },
                AiEntry { model: "ks_abarth500_assetto_corse".into(), skin: "white".into(), name: "B".into(), ballast: 12, level: 77 },
            ],
            ai_level: 90,
            ai_aggression: 10,
            practice_min: 10,
            quali_min: 10,
            race_laps: 12,
        };
        let out = build_race_ini(&tpl, &spec);
        assert_eq!(out.get("RACE", "TRACK"), Some("monza"));
        assert_eq!(out.get("RACE", "CARS"), Some("3"));
        assert_eq!(out.get("SESSION_2", "NAME"), Some("Race"));
        assert_eq!(out.get("SESSION_2", "LAPS"), Some("12"));
        assert_eq!(out.get("SESSION_1", "TYPE"), Some("2"));
        assert!(!out.has_section("CAR_5"));
        assert_eq!(out.get("CAR_2", "DRIVER_NAME"), Some("B"));
        assert_eq!(out.get("CAR_2", "BALLAST"), Some("12"));
        assert_eq!(out.get("CAR_1", "AI_LEVEL"), Some("91"), "each AI car carries its own skill");
        assert_eq!(out.get("CAR_2", "AI_LEVEL"), Some("77"));
        assert_eq!(out.get("WEATHER", "NAME"), Some("3_clear")); // untouched keys survive
        assert_eq!(out.get("REMOTE", "SERVER_IP"), None); // stale online state is cleared
        assert_eq!(out.get("REMOTE", "ACTIVE"), Some("0"));
    }

    #[test]
    fn quick_race_ini_handles_practice_hotlap_trackday_and_race() {
        let tpl = Ini::parse("[RACE]\nTRACK=old\nCARS=9\n[SESSION_0]\nNAME=Old\n");
        let ai = vec![
            AiEntry { model: "car_a".into(), skin: "s1".into(), name: "AI 1".into(), ballast: 0, level: 92 },
            AiEntry { model: "car_b".into(), skin: "s2".into(), name: "AI 2".into(), ballast: 0, level: 90 },
        ];
        let base = QuickRaceSpec {
            mode: QuickMode::Race,
            track: "spa".into(),
            layout: String::new(),
            player_car: "car_p".into(),
            player_skin: "red".into(),
            player_name: "Gabriel".into(),
            ai,
            ai_level: 92,
            ai_aggression: 25,
            practice_min: 0,
            quali_min: 0,
            race_laps: 5,
            starting_position: Some(2),
        };
        let r = build_quick_race_ini(&tpl, &base);
        assert_eq!(r.get("RACE", "CARS"), Some("3"));
        assert_eq!(r.get("SESSION_0", "TYPE"), Some("3"));
        assert_eq!(r.get("SESSION_0", "LAPS"), Some("5"));
        assert_eq!(r.get("SESSION_0", "STARTING_POSITION"), Some("2"));
        assert_eq!(r.get("CAR_1", "MODEL"), Some("car_a"));
        assert_eq!(r.get("CAR_2", "MODEL"), Some("car_b"));

        let mut hot = base.clone();
        hot.mode = QuickMode::Hotlap;
        let h = build_quick_race_ini(&tpl, &hot);
        assert_eq!(h.get("RACE", "CARS"), Some("1"));
        assert_eq!(h.get("SESSION_0", "TYPE"), Some("4"));
        assert_eq!(h.get("SESSION_0", "SPAWN_SET"), Some("HOTLAP_START"));
        assert!(!h.has_section("CAR_1"));

        let mut td = base.clone();
        td.mode = QuickMode::TrackDay;
        let t = build_quick_race_ini(&tpl, &td);
        assert_eq!(t.get("RACE", "CARS"), Some("3"));
        assert_eq!(t.get("SESSION_0", "TYPE"), Some("1"));
        assert_eq!(t.get("SESSION_0", "SPAWN_SET"), Some("PIT"));
    }
}
