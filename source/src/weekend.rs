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
    pub nationality: String,
    /// Team-strength handicap in kg (top teams 0, backmarkers more).
    pub ballast: u32,
    pub restrictor: u32,
    /// AC AI level (skill) of this driver.
    pub level: u32,
    pub aggression: Option<u32>,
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
                ("NATIONALITY", if ai.nationality.is_empty() { home_country(&ai.name).0.into() } else { ai.nationality.clone() }),
                ("NATION_CODE", if ai.nationality.is_empty() { home_country(&ai.name).1.into() } else { crate::catalog::iso_nation_code(&ai.nationality) }),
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
    Weekend,
    Drift,
    Drag,
    TimeAttack,
}

#[derive(Debug, Clone)]
pub struct QuickRaceSpec {
    pub mode: QuickMode,
    pub custom_mode: Option<String>,
    pub custom_spawn_set: Option<String>,
    pub drag_matches: u32,
    pub track: String,
    pub layout: String,
    pub player_car: String,
    pub player_skin: String,
    pub player_name: String,
    pub player_ballast: u32,
    pub player_restrictor: u32,
    pub ai: Vec<AiEntry>,
    pub ai_level: u32,
    pub ai_aggression: u32,
    pub practice_min: u32,
    pub quali_min: u32,
    pub race_laps: u32,
    pub starting_position: Option<u32>,
    pub penalties: bool,
    pub jump_start_penalty: u32,
    pub track_grip: Option<u32>,
    pub wind_min: Option<u32>,
    pub wind_max: Option<u32>,
    pub wind_dir: Option<u32>,
    pub extended_physics: Option<bool>,
}

/// Build race.ini for a standalone Quick Race / Practice / Hotlap / Track Day session.
pub fn build_quick_race_ini(template: &Ini, spec: &QuickRaceSpec) -> Ini {
    let mut ini = template.clone();
    ini.remove_sections_where(|s| s.starts_with("SESSION_") || s.starts_with("CAR_"));

    let ai_list: &[AiEntry] = match spec.mode {
        QuickMode::Practice | QuickMode::Hotlap | QuickMode::Drift | QuickMode::TimeAttack => &[],
        QuickMode::Drag => &spec.ai[..spec.ai.len().min(1)],
        QuickMode::TrackDay | QuickMode::Race | QuickMode::Weekend => &spec.ai,
    };

    if ini.get("HEADER", "VERSION").is_none() {
        ini.set("HEADER", "VERSION", 1);
    }
    if spec.custom_mode.is_some() || spec.extended_physics == Some(true) {
        ini.set("HEADER", "VERSION", 2);
        ini.set("HEADER", "__CM_FEATURE_SET", 2);
    }
    if let Some(ext) = spec.extended_physics {
        ini.set("RACE", "__CM_EXTENDED_PHYSICS", if ext { 1 } else { 0 });
    }
    if let Some(cm_id) = &spec.custom_mode {
        ini.set("RACE", "__CM_CUSTOM_MODE", cm_id);
    } else {
        ini.set("RACE", "__CM_CUSTOM_MODE", "");
    }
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
    ini.set("RACE", "PENALTIES", if spec.penalties { 1 } else { 0 });
    ini.set("RACE", "JUMP_START_PENALTY", spec.jump_start_penalty.min(2));
    ini.set("RACE", "DRIFT_MODE", if spec.mode == QuickMode::Drift { 1 } else { 0 });
    ini.set("RACE", "RACE_LAPS", if matches!(spec.mode, QuickMode::Race | QuickMode::Weekend) { spec.race_laps.max(1) } else { 0 });
    if let Some(grip) = spec.track_grip {
        ini.set("DYNAMIC_TRACK", "SESSION_START", grip.clamp(80, 100));
    }
    if let (Some(wmin), Some(wmax)) = (spec.wind_min, spec.wind_max) {
        let lo = wmin.min(wmax).min(60);
        let hi = wmax.max(wmin).min(60);
        ini.set("WIND", "SPEED_KMH_MIN", lo);
        ini.set("WIND", "SPEED_KMH_MAX", hi);
    }
    if let Some(wd) = spec.wind_dir {
        ini.set("WIND", "DIRECTION_DEG", wd % 360);
    }

    let chosen = Some(crate::play::driver().nationality).filter(|n| !n.is_empty());
    let player_nat = template
        .get("CAR_0", "NATIONALITY")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Brazil")
        .to_string();
    let player_nat = chosen.clone().unwrap_or(player_nat);
    let player_ncode = template
        .get("CAR_0", "NATION_CODE")
        .map(|s| s.trim())
        .filter(|s| s.len() == 3 && s.chars().all(|ch| ch.is_ascii_alphabetic()))
        .map(|s| s.to_ascii_uppercase())
        .filter(|_| chosen.is_none())
        .unwrap_or_else(|| crate::catalog::iso_nation_code(&player_nat));
    ini.replace_section(
        "CAR_0",
        vec![
            ("SETUP", String::new()),
            ("SKIN", spec.player_skin.clone()),
            ("MODEL", "-".into()),
            ("MODEL_CONFIG", String::new()),
            ("BALLAST", spec.player_ballast.min(500).to_string()),
            ("RESTRICTOR", spec.player_restrictor.min(100).to_string()),
            ("DRIVER_NAME", spec.player_name.clone()),
            ("NATIONALITY", player_nat),
            ("NATION_CODE", player_ncode),
        ],
    );
    for (i, ai) in ai_list.iter().enumerate() {
        let nat = if ai.nationality.trim().is_empty() {
            home_country(&ai.name).0.to_string()
        } else {
            ai.nationality.trim().to_string()
        };
        let ncode = crate::catalog::iso_nation_code(&nat);
        ini.replace_section(
            &format!("CAR_{}", i + 1),
            vec![
                ("SETUP", String::new()),
                ("SKIN", ai.skin.clone()),
                ("MODEL", ai.model.clone()),
                ("MODEL_CONFIG", String::new()),
                ("BALLAST", ai.ballast.min(500).to_string()),
                ("RESTRICTOR", ai.restrictor.min(100).to_string()),
                ("DRIVER_NAME", ai.name.clone()),
                ("NATIONALITY", nat),
                ("NATION_CODE", ncode),
                ("AI_LEVEL", ai.level.to_string()),
                ("AI_AGGRESSION", ai.aggression.unwrap_or(spec.ai_aggression).to_string()),
            ],
        );
    }

    let spawn = |def: &str| spec.custom_spawn_set.clone().unwrap_or_else(|| def.to_string());
    match spec.mode {
        QuickMode::Practice | QuickMode::TrackDay => {
            ini.replace_section(
                "SESSION_0",
                vec![
                    ("NAME", if spec.mode == QuickMode::TrackDay { "Track Day".into() } else { "Practice".into() }),
                    ("TYPE", "1".into()),
                    ("SPAWN_SET", spawn("PIT")),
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
                    ("SPAWN_SET", spawn("HOTLAP_START")),
                    ("DURATION_MINUTES", "0".into()),
                ],
            );
        }
        QuickMode::Drift => {
            ini.replace_section(
                "SESSION_0",
                vec![
                    ("NAME", "Drift".into()),
                    ("TYPE", "6".into()),
                    ("SPAWN_SET", spawn("START")),
                    ("DURATION_MINUTES", "0".into()),
                ],
            );
        }
        QuickMode::TimeAttack => {
            ini.replace_section(
                "SESSION_0",
                vec![
                    ("NAME", "Time Attack".into()),
                    ("TYPE", "5".into()),
                    ("SPAWN_SET", spawn("START")),
                    ("DURATION_MINUTES", "0".into()),
                ],
            );
        }
        QuickMode::Drag => {
            ini.replace_section(
                "SESSION_0",
                vec![
                    ("NAME", "Drag Race".into()),
                    ("TYPE", "7".into()),
                    ("SPAWN_SET", spawn("START")),
                    ("MATCHES", spec.drag_matches.clamp(1, 20).to_string()),
                ],
            );
        }
        QuickMode::Race => {
            // Direct race from the starting grid (never prepend Practice/Qualify even if
            // leftover practice_min / quali_min values were saved from Weekend mode).
            let total_cars = (1 + ai_list.len()) as u32;
            let mut race_kv = vec![
                ("NAME", "Quick Race".into()),
                ("TYPE", "3".into()),
                ("SPAWN_SET", spawn("START")),
                ("LAPS", spec.race_laps.max(1).to_string()),
                ("DURATION_MINUTES", "0".into()),
            ];
            if let Some(pos) = spec.starting_position {
                race_kv.push(("STARTING_POSITION", pos.clamp(1, total_cars).to_string()));
            }
            ini.replace_section("SESSION_0", race_kv);
        }
        QuickMode::Weekend => {
            let mut n = 0;
            let prac = if spec.practice_min == 0 && spec.quali_min == 0 { 15 } else { spec.practice_min };
            let qual = if spec.practice_min == 0 && spec.quali_min == 0 { 15 } else { spec.quali_min };
            if prac > 0 {
                ini.replace_section(
                    &format!("SESSION_{n}"),
                    vec![
                        ("NAME", "Practice".into()),
                        ("TYPE", "1".into()),
                        ("SPAWN_SET", "PIT".into()),
                        ("DURATION_MINUTES", prac.to_string()),
                    ],
                );
                n += 1;
            }
            if qual > 0 {
                ini.replace_section(
                    &format!("SESSION_{n}"),
                    vec![
                        ("NAME", "Qualify".into()),
                        ("TYPE", "2".into()),
                        ("SPAWN_SET", "PIT".into()),
                        ("DURATION_MINUTES", qual.to_string()),
                    ],
                );
                n += 1;
            }
            let race_kv = vec![
                ("NAME", "Race".into()),
                ("TYPE", "3".into()),
                ("SPAWN_SET", spawn("START")),
                ("LAPS", spec.race_laps.max(1).to_string()),
                ("DURATION_MINUTES", "0".into()),
            ];
            ini.replace_section(&format!("SESSION_{n}"), race_kv);
        }
    }
    ini
}

/// (country, AC flag code) for each surname the career hands out, so a driver keeps
/// the same flag every weekend and season. Other names get one picked from the name.
const HOMES: [(&str, &str, &str); 20] = [
    ("Almeida", "Brazil", "BRA"), ("Bertrand", "France", "FRA"), ("Costa", "Portugal", "PRT"),
    ("Dubois", "Belgium", "BEL"), ("Eriksen", "Denmark", "DNK"), ("Fontana", "Switzerland", "CHE"),
    ("Garcia", "Spain", "ESP"), ("Hartmann", "Germany", "DEU"), ("Ito", "Japan", "JPN"),
    ("Jansen", "Netherlands", "NLD"), ("Keller", "Austria", "AUT"), ("Lombardi", "Italy", "ITA"),
    ("Moreau", "France", "FRA"), ("Novak", "Czech Republic", "CZE"), ("Ortega", "Mexico", "MEX"),
    ("Petrov", "Bulgaria", "BGR"), ("Quinn", "Ireland", "IRL"), ("Rossi", "Italy", "ITA"),
    ("Silva", "Brazil", "BRA"), ("Tanaka", "Japan", "JPN"),
];

pub(crate) fn home_country(name: &str) -> (&'static str, &'static str) {
    let last = name.split_whitespace().last().unwrap_or("");
    let found = HOMES.iter().find(|h| h.0 == last);
    let h = found.unwrap_or_else(|| &HOMES[(crate::career::hash(name) % HOMES.len() as u64) as usize]);
    (h.1, h.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nation_list_has_spain_with_its_code() {
        assert!(crate::catalog::nation_names().contains(&"Spain"));
        assert_eq!(crate::catalog::iso_nation_code("Spain"), "ESP");
    }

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
                AiEntry { model: "ks_abarth500_assetto_corse".into(), skin: "blue".into(), name: "A".into(), nationality: String::new(), ballast: 0, restrictor: 0, level: 91, aggression: None },
                AiEntry { model: "ks_abarth500_assetto_corse".into(), skin: "white".into(), name: "B".into(), nationality: String::new(), ballast: 12, restrictor: 0, level: 77, aggression: None },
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
            AiEntry { model: "car_a".into(), skin: "s1".into(), name: "AI 1".into(), nationality: String::new(), ballast: 0, restrictor: 0, level: 92, aggression: None },
            AiEntry { model: "car_b".into(), skin: "s2".into(), name: "AI 2".into(), nationality: String::new(), ballast: 0, restrictor: 0, level: 90, aggression: None },
        ];
        let base = QuickRaceSpec {
            mode: QuickMode::Race,
            custom_mode: None,
            custom_spawn_set: None,
            drag_matches: 3,
            track: "spa".into(),
            layout: String::new(),
            player_car: "car_p".into(),
            player_skin: "red".into(),
            player_name: "Gabriel".into(),
            player_ballast: 0,
            player_restrictor: 0,
            ai,
            ai_level: 92,
            ai_aggression: 25,
            practice_min: 0,
            quali_min: 0,
            race_laps: 5,
            starting_position: Some(2),
            penalties: true,
            jump_start_penalty: 1,
            track_grip: Some(98),
            wind_min: Some(6),
            wind_max: Some(18),
            wind_dir: Some(180),
            extended_physics: Some(true),
        };
        let r = build_quick_race_ini(&tpl, &base);
        assert_eq!(r.get("RACE", "CARS"), Some("3"));
        assert_eq!(r.get("SESSION_0", "TYPE"), Some("3"));
        assert_eq!(r.get("SESSION_0", "LAPS"), Some("5"));
        assert_eq!(r.get("SESSION_0", "STARTING_POSITION"), Some("2"));
        assert_eq!(r.get("RACE", "JUMP_START_PENALTY"), Some("1"));
        assert_eq!(r.get("DYNAMIC_TRACK", "SESSION_START"), Some("98"));
        assert_eq!(r.get("WIND", "SPEED_KMH_MIN"), Some("6"));
        assert_eq!(r.get("WIND", "SPEED_KMH_MAX"), Some("18"));
        assert_eq!(r.get("RACE", "__CM_EXTENDED_PHYSICS"), Some("1"));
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

        // Direct Race must ignore leftover practice_min / quali_min from Weekend mode and
        // always launch SESSION_0 on the starting grid (SPAWN_SET=START).
        let mut race_with_stale_wk = base.clone();
        race_with_stale_wk.mode = QuickMode::Race;
        race_with_stale_wk.practice_min = 15;
        race_with_stale_wk.quali_min = 15;
        let rw = build_quick_race_ini(&tpl, &race_with_stale_wk);
        assert_eq!(rw.get("SESSION_0", "TYPE"), Some("3"));
        assert_eq!(rw.get("SESSION_0", "SPAWN_SET"), Some("START"));
        assert_eq!(rw.get("SESSION_0", "STARTING_POSITION"), Some("2"));
        assert!(!rw.has_section("SESSION_1"));
        assert!(!rw.has_section("SESSION_2"));

        // Weekend mode must include Practice + Qualify + Race.
        let mut wk = base.clone();
        wk.mode = QuickMode::Weekend;
        wk.practice_min = 10;
        wk.quali_min = 12;
        let w = build_quick_race_ini(&tpl, &wk);
        assert_eq!(w.get("SESSION_0", "TYPE"), Some("1"));
        assert_eq!(w.get("SESSION_0", "SPAWN_SET"), Some("PIT"));
        assert_eq!(w.get("SESSION_0", "DURATION_MINUTES"), Some("10"));
        assert_eq!(w.get("SESSION_1", "TYPE"), Some("2"));
        assert_eq!(w.get("SESSION_1", "DURATION_MINUTES"), Some("12"));
        assert_eq!(w.get("SESSION_2", "TYPE"), Some("3"));
        assert_eq!(w.get("SESSION_2", "SPAWN_SET"), Some("START"));
    }
}

#[cfg(test)]
#[test]
fn career_drivers_get_their_own_flags() {
    assert_eq!(home_country("Lucas Silva"), ("Brazil", "BRA"));
    assert_eq!(home_country("Kai Keller"), ("Austria", "AUT"));
    // the flag code worked out from the country name must match the table
    for (_, country, code) in HOMES {
        assert_eq!(crate::catalog::iso_nation_code(country), code, "{country}");
    }
}
