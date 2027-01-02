//! Logic shared by the command line and the UI: where files live, planning a weekend,
//! applying a finished race to the career.

use crate::career::{self, CareerData, Save};
use crate::content;
use crate::ini::Ini;
use crate::results;
use crate::weather;
use crate::weekend;
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_DATA: &str = include_str!("../data/career.json");

#[derive(Debug, Clone)]
pub struct Paths {
    /// Assetto Corsa install folder.
    pub ac: PathBuf,
    /// Documents\Assetto Corsa
    pub docs: PathBuf,
    pub save: PathBuf,
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// career_data.json next to the exe overrides the built-in series data.
pub fn load_data() -> Result<CareerData> {
    let custom = exe_dir().join("career_data.json");
    let mut data = if custom.exists() {
        let text = fs::read_to_string(&custom)?;
        CareerData::from_json(&text).with_context(|| format!("in {}", custom.display()))?
    } else {
        CareerData::from_json(DEFAULT_DATA)?
    };
    // the player's own track and car choices (series editor) go on top
    crate::custom::apply(&mut data, &crate::custom::load());
    Ok(data)
}

/// The series' own team names, without the player's changes on top.
pub fn load_builtin_team_names(series: &str, class: &str) -> Result<Vec<String>> {
    let file = exe_dir().join("career_data.json");
    let data = if file.exists() { CareerData::from_json(&fs::read_to_string(&file)?)? } else { CareerData::from_json(DEFAULT_DATA)? };
    Ok(data.series(series)?.group(class)?.team_names.clone())
}

pub fn read_save(path: &Path) -> Result<Save> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("no career yet ({})", path.display()))?;
    let mut save: Save = serde_json::from_str(&text)?;
    career::migrate(&mut save);
    Ok(save)
}

pub fn write_save(path: &Path, s: &Save) -> Result<()> {
    // keep the previous save as a backup in case a result was applied by mistake
    if path.exists() {
        let _ = fs::copy(path, path.with_extension("json.bak"));
    }
    fs::write(path, serde_json::to_string_pretty(s)?).with_context(|| format!("writing {}", path.display()))
}

/// Estimated lap time (seconds) of a car on a track layout.
pub fn estimate_lap_time(root: &Path, car_id: &str, track_id: &str, layout: &str) -> Option<f64> {
    let car = content::load_car(root, car_id).ok()?;
    let track = content::load_track(root, track_id, Some(layout)).ok()?;
    Some(weekend::estimate_lap_seconds(track.length_m?, car.kg_per_hp()?))
}

pub fn estimate_laps(root: &Path, car_id: &str, track_id: &str, layout: &str, len: &weekend::RaceLen) -> Option<u32> {
    estimate_lap_time(root, car_id, track_id, layout).map(|t| weekend::race_laps(t, len))
}

pub fn race_out_path(paths: &Paths) -> PathBuf {
    paths.docs.join("out/race_out.json")
}

pub fn load_template(docs: &Path, explicit: Option<&Path>) -> Result<Ini> {
    let path = match explicit {
        Some(p) => p.to_path_buf(),
        None => docs.join("cfg/race.ini"),
    };
    let text = fs::read_to_string(&path).with_context(|| {
        format!(
            "no race.ini at {} - start any quick race from Content Manager once so a valid one exists",
            path.display()
        )
    })?;
    Ok(Ini::parse(&text))
}

/// Copy the user's race.ini aside once, before the career overwrites it.
pub fn backup_race_ini(docs: &Path) {
    let cfg = docs.join("cfg/race.ini");
    let bak = docs.join("cfg/race.ini.before_career");
    if cfg.exists() && !bak.exists() {
        let _ = fs::copy(&cfg, &bak);
    }
}

#[derive(Debug, Clone)]
pub struct PlayOpts {
    pub practice: u32,
    pub quali: u32,
    pub laps: Option<u32>,
}

impl Default for PlayOpts {
    fn default() -> Self {
        PlayOpts { practice: 10, quali: 10, laps: None }
    }
}

pub struct Plan {
    pub planned: career::Planned,
    pub spec: weekend::WeekendSpec,
    pub ini: Ini,
    pub laps: u32,
    pub weather: Option<weather::Conditions>,
}

/// Everything needed to start the next weekend. `None` when the season is over.
pub fn plan_weekend(
    paths: &Paths,
    data: &CareerData,
    save: &Save,
    opts: &PlayOpts,
    template: Option<&Path>,
) -> Result<Option<Plan>> {
    let skins_of = |id: &str| content::skins(&paths.ac, id);
    let Some(planned) = career::next_event(save, data, &skins_of)? else {
        return Ok(None);
    };
    let laps = opts
        .laps
        .or_else(|| estimate_laps(&paths.ac, &planned.player.car, &planned.track, &planned.layout, &data.race))
        .unwrap_or(data.race.max_laps);
    let series = data.series(&save.series)?;
    let spec = weekend::WeekendSpec {
        track: planned.track.clone(),
        layout: planned.layout.clone(),
        player_car: planned.player.car.clone(),
        player_skin: planned.player.skin.clone(),
        player_name: save.player.clone(),
        player_ballast: planned.player.ballast,
        ai: planned
            .ai
            .iter()
            .map(|e| weekend::AiEntry {
                model: e.car.clone(),
                skin: e.skin.clone(),
                name: e.name.clone(),
                nationality: e.nation.clone(),
                ballast: e.ballast,
                restrictor: 0,
                level: career::ai_level_for(data, series, e),
                aggression: None,
            })
            .collect(),
        ai_level: series.ai_level,
        ai_aggression: series.ai_aggression,
        practice_min: opts.practice,
        quali_min: opts.quali,
        race_laps: laps,
    };
    let tpl = load_template(&paths.docs, template)?;
    let mut ini = weekend::build_race_ini(&tpl, &spec);
    let cond = weather::for_event(data, series, save.year, planned.event);
    if let Some(c) = &cond {
        weather::apply(&mut ini, c);
    }
    Ok(Some(Plan { planned, spec, ini, laps, weather: cond }))
}

pub struct Applied {
    pub outcome: career::RaceOutcome,
    /// Present when this race ended the season.
    pub report: Option<career::Report>,
}

/// Read race_out.json and score the race. Does NOT write the save; the caller does.
pub fn apply_race_out(paths: &Paths, data: &CareerData, save: &mut Save, file: Option<&Path>) -> Result<Applied> {
    let path = file.map(|p| p.to_path_buf()).unwrap_or_else(|| race_out_path(paths));
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let v = content::parse_lenient(&text)?;
    let summaries = results::summarize(&v, &|_| "-".to_string());
    let race = summaries
        .iter()
        .find(|s| s.kind == 3)
        .ok_or_else(|| anyhow!("no race session in the results file"))?;
    let quali = summaries.iter().find(|s| s.kind == 2);
    let track = v.get("track").and_then(|t| t.as_str()).unwrap_or("");
    let outcome = career::apply_result(save, data, track, quali, race)?;
    let report = if outcome.season_complete { Some(career::close_season(save, data)?) } else { None };
    // Keep a copy of every scored result (the game overwrites its own file after each race).
    let _ = archive_result(&path, save.year, &save.series, outcome.event);
    Ok(Applied { outcome, report })
}

fn archive_result(src: &Path, year: u32, series: &str, event: usize) -> std::io::Result<()> {
    let dir = exe_dir().join("results");
    fs::create_dir_all(&dir)?;
    fs::copy(src, dir.join(format!("{year}_{series}_r{:02}.json", event + 1)))?;
    Ok(())
}

/// Guard against scoring an old file: race_out.json must have been written after the game started.
pub fn results_are_fresh(paths: &Paths, since: std::time::SystemTime) -> Result<()> {
    let out = race_out_path(paths);
    let Ok(modified) = fs::metadata(&out).and_then(|m| m.modified()) else {
        bail!("the game did not write a results file ({})", out.display());
    };
    // allow a little clock slack
    if modified + std::time::Duration::from_secs(2) < since {
        bail!("no new result was written - the race was probably not finished before the game was closed");
    }
    Ok(())
}

fn default_true() -> bool {
    true
}

fn default_garage_sort() -> String {
    "name_asc".to_string()
}

fn default_strip_rows() -> u8 {
    1
}

/// Settings chosen in the UI, kept next to the exe (career_config.json).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub ac: Option<String>,
    pub docs: Option<String>,
    #[serde(default)]
    pub lang: Option<String>,
    #[serde(default)]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub favorite_tracks: Vec<String>,
    #[serde(default)]
    pub car_ratings: BTreeMap<String, u8>,
    #[serde(default)]
    pub primary_skins: BTreeMap<String, String>,
    #[serde(default)]
    pub last_track_layouts: BTreeMap<String, String>,
    #[serde(default)]
    pub brand_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub brand_icons: BTreeMap<String, String>,
    #[serde(default)]
    pub force_2d_cars: Vec<String>,
    #[serde(default)]
    pub force_3d_cars: Vec<String>,
    #[serde(default)]
    pub hidden_cars: Vec<String>,
    #[serde(default)]
    pub unhidden_cars: Vec<String>,
    #[serde(default)]
    pub nation_popular_add: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub nation_popular_remove: BTreeMap<String, Vec<String>>,
    #[serde(default = "default_true")]
    pub showroom_3d: bool,
    #[serde(default = "default_garage_sort")]
    pub garage_sort: String,
    #[serde(default)]
    pub garage_mode: Option<String>,
    #[serde(default = "default_strip_rows")]
    pub garage_strip_rows: u8,
    #[serde(default)]
    pub start_on_quick_race: bool,
    #[serde(default)]
    pub quick_race: Option<serde_json::Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ac: None,
            docs: None,
            lang: None,
            favorites: Vec::new(),
            favorite_tracks: Vec::new(),
            car_ratings: BTreeMap::new(),
            primary_skins: BTreeMap::new(),
            last_track_layouts: BTreeMap::new(),
            brand_overrides: BTreeMap::new(),
            brand_icons: BTreeMap::new(),
            force_2d_cars: Vec::new(),
            force_3d_cars: Vec::new(),
            hidden_cars: Vec::new(),
            unhidden_cars: Vec::new(),
            nation_popular_add: BTreeMap::new(),
            nation_popular_remove: BTreeMap::new(),
            showroom_3d: true,
            garage_sort: default_garage_sort(),
            garage_mode: None,
            garage_strip_rows: 1,
            start_on_quick_race: false,
            quick_race: None,
        }
    }
}

pub fn load_config() -> Config {
    fs::read_to_string(exe_dir().join("career_config.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_config(c: &Config) -> Result<()> {
    fs::write(exe_dir().join("career_config.json"), serde_json::to_string_pretty(c)?).map_err(Into::into)
}

// ------------------------------------------------------------------ content check

#[derive(Debug, Clone, Serialize)]
pub struct Problem {
    pub series: String,
    /// "car" | "skins" | "cars" | "track" | "layout" | "weather"
    pub kind: String,
    pub id: String,
    pub message: String,
}

/// Everything in the series data that this installation cannot provide.
pub fn validate(ac: &Path, data: &CareerData) -> Vec<Problem> {
    let (catalog, _) = content::scan_cars(ac).unwrap_or_default();
    let mut out = Vec::new();
    let mut add = |series: &str, kind: &str, id: &str, message: String| {
        out.push(Problem { series: series.into(), kind: kind.into(), id: id.into(), message });
    };
    for s in &data.series {
        for g in &s.groups {
            let pool = career::resolve_cars(g, &catalog);
            if pool.is_empty() {
                add(&s.id, "cars", &g.name, format!("{} / {}: no installed cars match", s.name, g.name));
            }
            let mut ids = pool.clone();
            ids.extend(g.variants.values().cloned());
            for id in ids {
                if content::load_car(ac, &id).is_err() {
                    add(&s.id, "car", &id, format!("{} / {}: car '{id}' is not installed", s.name, g.name));
                } else if content::skins(ac, &id).is_empty() {
                    add(&s.id, "skins", &id, format!("{} / {}: car '{id}' has no skins", s.name, g.name));
                }
            }
        }
        for (i, ev) in s.calendar.iter().enumerate() {
            let (has_root, layouts) = content::track_layouts(ac, &ev.track);
            let round = i + 1;
            if !has_root && layouts.is_empty() {
                add(&s.id, "track", &ev.track, format!("{} round {round}: track '{}' is not installed", s.name, ev.track));
            } else if ev.layout.is_empty() && !has_root {
                add(&s.id, "layout", &ev.track, format!("{} round {round}: '{}' needs a layout ({})", s.name, ev.track, layouts.join(", ")));
            } else if !ev.layout.is_empty() && !layouts.contains(&ev.layout) {
                add(&s.id, "layout", &ev.track, format!("{} round {round}: '{}' has no layout '{}' ({})", s.name, ev.track, ev.layout, layouts.join(", ")));
            }
        }
    }
    let mut names: Vec<&str> = data.weather.dry.iter().chain(data.weather.wet.iter()).map(|t| t.name.as_str()).collect();
    names.sort();
    names.dedup();
    for n in names {
        if !ac.join("content/weather").join(n).is_dir() {
            add("", "weather", n, format!("weather '{n}' is not in content/weather (edit the weather block in career_data.json)"));
        }
    }
    out
}

// ------------------------------------------------------------------ finding the installation

/// Library folders listed in Steam's libraryfolders.vdf.
pub fn parse_vdf_paths(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.trim_start().starts_with("\"path\""))
        .filter_map(|l| {
            let mut quoted = l.split('"').skip(1).step_by(2); // text between quotes
            quoted.next()?; // "path"
            quoted.next().map(|p| p.replace("\\\\", "\\"))
        })
        .collect()
}

/// Installs of Assetto Corsa that can be found automatically (default Steam folder and every Steam library).
/// What the player chose about their driver when starting the career.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub struct Driver {
    #[serde(default)]
    pub nationality: String,
    #[serde(default)]
    pub number: u32,
}

pub fn driver() -> Driver {
    fs::read_to_string(exe_dir().join("driver.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save_driver(d: &Driver) -> Result<()> {
    fs::write(exe_dir().join("driver.json"), serde_json::to_string_pretty(d)?)?;
    Ok(())
}

pub fn detect_ac() -> Vec<PathBuf> {
    // Where Steam says it is (any drive) first, then the usual folders.
    let mut roots = steam_from_registry();
    roots.extend([r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"].map(PathBuf::from));
    let mut libs: Vec<PathBuf> = Vec::new();
    for root in roots {
        libs.push(root.clone());
        for vdf in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            if let Ok(t) = fs::read_to_string(root.join(vdf)) {
                libs.extend(parse_vdf_paths(&t).into_iter().map(PathBuf::from));
            }
        }
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for l in libs {
        let c = l.join("steamapps").join("common").join("assettocorsa");
        // Windows paths ignore case, and the registry writes them in lower case.
        let same = |f: &PathBuf| f.to_string_lossy().eq_ignore_ascii_case(&c.to_string_lossy());
        if c.join("content/cars").is_dir() && !found.iter().any(same) {
            found.push(c);
        }
    }
    found
}

#[cfg(windows)]
fn steam_from_registry() -> Vec<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;
    [
        (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
    ]
    .into_iter()
    .filter_map(|(hive, key, value)| RegKey::predef(hive).open_subkey(key).ok()?.get_value::<String, _>(value).ok())
    .map(|p| PathBuf::from(p.replace('/', "\\")))
    .collect()
}

#[cfg(not(windows))]
fn steam_from_registry() -> Vec<PathBuf> {
    Vec::new()
}

#[derive(Debug, Clone, Serialize)]
pub struct PathsCheck {
    pub ac_ok: bool,
    pub cars: usize,
    pub tracks: usize,
    pub docs_ok: bool,
    pub race_ini: bool,
}

pub fn check_paths(ac: &Path, docs: &Path) -> PathsCheck {
    let count = |p: PathBuf| fs::read_dir(p).map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).count()).unwrap_or(0);
    PathsCheck {
        ac_ok: ac.join("content/cars").is_dir() && ac.join("content/tracks").is_dir(),
        cars: count(ac.join("content/cars")),
        tracks: count(ac.join("content/tracks")),
        docs_ok: docs.is_dir(),
        race_ini: docs.join("cfg/race.ini").is_file(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_library_paths_are_read_from_the_vdf() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"E:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(parse_vdf_paths(vdf), vec![r"C:\Program Files (x86)\Steam", r"E:\SteamLibrary"]);
        assert!(parse_vdf_paths("nothing here").is_empty());
    }

    #[test]
    fn the_shipped_series_data_validates_against_an_empty_install_with_clear_problems() {
        let data = CareerData::from_json(DEFAULT_DATA).unwrap();
        let tmp = std::env::temp_dir().join(format!("corsa_val_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("content/cars")).unwrap();
        fs::create_dir_all(tmp.join("content/tracks")).unwrap();
        let problems = validate(&tmp, &data);
        assert!(problems.iter().any(|p| p.kind == "track" && p.id == "spa"));
        assert!(problems.iter().any(|p| p.kind == "car" && p.id == "ks_abarth500_assetto_corse"));
        assert!(problems.iter().any(|p| p.kind == "cars" && p.series == "gt3"), "tag pool with no cars");
        assert!(problems.iter().any(|p| p.kind == "weather"));
        assert!(problems.iter().all(|p| !p.message.is_empty()));
        let c = check_paths(&tmp, &tmp);
        assert!(c.ac_ok && !c.race_ini && c.cars == 0);
        assert!(!check_paths(Path::new("/nonexistent"), &tmp).ac_ok);
    }
}
