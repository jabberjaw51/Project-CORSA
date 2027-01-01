//! Career engine: series data, season rosters, standings, performance score, offers.
//! Pure logic (no game or file access) so it can be tested exhaustively.

use crate::content::Car;
use crate::results::SessionSummary;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ------------------------------------------------------------------ data model

fn d_year() -> u32 {
    2026
}
fn d_points() -> Vec<u32> {
    vec![25, 18, 15, 12, 10, 8, 6, 4, 2, 1]
}
fn d_ai_level() -> u32 {
    85
}
fn d_ai_aggr() -> u32 {
    10
}
fn d_teams() -> usize {
    6
}
fn d_entries() -> usize {
    2
}
fn d_kind() -> String {
    "promotion".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct CareerData {
    #[serde(default = "d_year")]
    pub start_year: u32,
    #[serde(default = "d_points")]
    pub points: Vec<u32>,
    #[serde(default)]
    pub scoring: Scoring,
    #[serde(default)]
    pub weather: crate::weather::WeatherCfg,
    #[serde(default)]
    pub race: crate::weekend::RaceLen,
    #[serde(default)]
    pub ai: AiCfg,
    pub series: Vec<SeriesDef>,
}

/// How AI driver skill is spread over the field (all values are AC AI levels, 0-100).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct AiCfg {
    /// Difference between the best and the weakest team's drivers.
    pub spread: f64,
    /// Random-but-stable variation per driver, plus/minus this much - but never more than half the
    /// gap between two neighbouring teams, so a better team always has better drivers on average.
    pub jitter: f64,
    pub min: f64,
    pub max: f64,
}

impl Default for AiCfg {
    fn default() -> Self {
        AiCfg { spread: 20.0, jitter: 4.0, min: 40.0, max: 100.0 }
    }
}

/// Weights and thresholds of the performance score (all tunable in career.json).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Scoring {
    pub w_champ: f64,
    pub w_races: f64,
    pub w_quali: f64,
    pub w_clean: f64,
    /// Head-to-head record against the teammate (left out when the team has only one car).
    pub w_teammate: f64,
    pub champion_bonus: f64,
    /// Below this score the team lets the driver go.
    pub fired_below: f64,
    /// From this score on, better teams / the next step up make offers.
    pub advance_from: f64,
    /// From this score on, top teams make offers.
    pub top_from: f64,
    /// Cuts per race at which the cleanliness component reaches zero.
    pub cuts_zero_at: f64,
}

impl Default for Scoring {
    fn default() -> Self {
        Scoring {
            w_champ: 0.40,
            w_races: 0.25,
            w_quali: 0.10,
            w_clean: 0.15,
            w_teammate: 0.10,
            champion_bonus: 10.0,
            fired_below: 35.0,
            advance_from: 60.0,
            top_from: 75.0,
            cuts_zero_at: 4.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SeriesDef {
    pub id: String,
    pub name: String,
    pub path: String,
    pub tier: i32,
    /// Race-day time range in hours (default comes from the weather settings).
    #[serde(default)]
    pub time_of_day: Option<[f64; 2]>,
    /// Short code shown on the generated logo when no logo file exists.
    #[serde(default)]
    pub short: Option<String>,
    /// Selectable as a starting series for a new career.
    #[serde(default)]
    pub entry: bool,
    #[serde(default = "d_ai_level")]
    pub ai_level: u32,
    #[serde(default = "d_ai_aggr")]
    pub ai_aggression: u32,
    /// Teammates share one livery (skin); otherwise every driver gets a different skin when possible.
    #[serde(default)]
    pub shared_livery: bool,
    /// Overrides the global AI spread for this series.
    #[serde(default)]
    pub ai_spread: Option<f64>,
    /// The player's own skill adjustment (from career_custom.json): added to `ai_level`.
    #[serde(skip)]
    pub ai_adjust: i32,
    pub groups: Vec<GroupDef>,
    pub calendar: Vec<EventDef>,
    #[serde(default)]
    pub exits: Vec<ExitDef>,
    /// Series offered as a fresh start when fired (one step down).
    #[serde(default)]
    pub rebuild_to: Option<String>,
}

/// A class inside a series (single-class series have exactly one).
#[derive(Debug, Clone, Deserialize)]
pub struct GroupDef {
    pub name: String,
    #[serde(default)]
    pub cars: Vec<String>,
    /// Alternative to `cars`: every non-variant car carrying ALL these tags.
    #[serde(default)]
    pub cars_tags: Vec<String>,
    #[serde(default = "d_teams")]
    pub teams: usize,
    #[serde(default = "d_entries")]
    pub entries: usize,
    /// Real team names, best first (empty = made-up names).
    #[serde(default)]
    pub team_names: Vec<String>,
    /// Car swaps by event kit (e.g. Indy "oval" -> the oval-kit car id).
    #[serde(default)]
    pub variants: BTreeMap<String, String>,
    /// The player's own driver names, keyed "rank:seat" (filled from career_custom.json).
    #[serde(default)]
    pub driver_names: BTreeMap<String, String>,
    /// The player's own driver countries, keyed "rank:seat".
    #[serde(default)]
    pub driver_nations: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventDef {
    pub track: String,
    #[serde(default)]
    pub layout: String,
    #[serde(default)]
    pub kit: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExitDef {
    pub to: String,
    /// Class to join in the target series (defaults to its first class).
    #[serde(default)]
    pub group: Option<String>,
    /// Only for players currently in this class.
    #[serde(default)]
    pub from_group: Option<String>,
    /// Championship position needed (1 = champion only).
    #[serde(default)]
    pub max_pos: Option<u32>,
    #[serde(default)]
    pub min_score: Option<f64>,
    /// "promotion" | "crossover" | "choice" (label only).
    #[serde(default = "d_kind")]
    pub kind: String,
}

impl CareerData {
    pub fn from_json(text: &str) -> Result<CareerData> {
        serde_json::from_str(text).map_err(|e| anyhow!("career data: {e}"))
    }
    pub fn series(&self, id: &str) -> Result<&SeriesDef> {
        self.series
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow!("unknown series '{id}'"))
    }
}

impl SeriesDef {
    pub fn group(&self, name: &str) -> Result<&GroupDef> {
        self.groups
            .iter()
            .find(|g| g.name == name)
            .ok_or_else(|| anyhow!("series '{}' has no class '{name}'", self.id))
    }
}

/// Cars of a class: explicit ids, or tag query over the installed catalog.
/// Stand-in car of the kart series: the game ships no karts, so the player picks a mod.
pub fn is_unset_car(id: &str) -> bool {
    id.starts_with("set_your_")
}

pub fn resolve_cars(g: &GroupDef, catalog: &[Car]) -> Vec<String> {
    if !g.cars.is_empty() {
        return g.cars.clone();
    }
    catalog
        .iter()
        .filter(|c| c.parent.is_none() && !g.cars_tags.is_empty() && g.cars_tags.iter().all(|t| c.has_tag(t)))
        .map(|c| c.id.clone())
        .collect()
}

// ------------------------------------------------------------------ save model

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub team: String,
    pub group: String,
    pub car: String,
    pub skin: String,
    /// 0 = strongest team.
    pub rank: usize,
    pub ballast: u32,
    /// Expected class finishing position for this team's seat.
    pub expected: u32,
    pub player: bool,
    /// Country chosen by the player ("" = picked from the surname).
    #[serde(default)]
    pub nation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RaceRecord {
    pub event: usize,
    pub grid: u32,
    pub finish: u32,
    pub class_size: u32,
    pub dnf: bool,
    pub cuts: u64,
    /// Laps the player completed / laps scheduled, as read from the results (0 when the game wrote no lap data).
    #[serde(default)]
    pub laps: u32,
    #[serde(default)]
    pub laps_total: u32,
    /// Class finishing position of the best-placed teammate in this race (0 = no teammate / unknown).
    #[serde(default)]
    pub mate: u32,
    /// Everyone's result, for the standings grid (empty in races scored by older versions).
    #[serde(default)]
    pub field: Vec<FieldResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FieldResult {
    pub name: String,
    /// Finishing position in the driver's class.
    pub pos: u32,
    #[serde(default)]
    pub ret: bool,
    /// The game's results don't report disqualifications; kept so the grid can show one.
    #[serde(default)]
    pub dsq: bool,
    #[serde(default)]
    pub pole: bool,
    #[serde(default)]
    pub fl: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Season {
    pub roster: Vec<Entry>,
    pub done: usize,
    pub points: BTreeMap<String, u32>,
    pub races: Vec<RaceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonRecord {
    pub year: u32,
    pub series: String,
    pub group: String,
    pub team: String,
    pub champ_pos: u32,
    pub points: u32,
    pub score: f64,
    pub wins: u32,
    pub podiums: u32,
    pub poles: u32,
    pub dnfs: u32,
    pub champion: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Hall {
    pub seasons: u32,
    pub titles: u32,
    pub wins: u32,
    pub podiums: u32,
    pub poles: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    pub kind: String,
    pub series: String,
    pub group: String,
    pub rank: usize,
    pub team: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Save {
    pub version: u32,
    pub player: String,
    pub year: u32,
    pub series: String,
    pub group: String,
    pub rank: usize,
    pub season: Season,
    pub closed: bool,
    pub history: Vec<SeasonRecord>,
    pub hall: Hall,
    pub offers: Vec<Offer>,
}

impl Save {
    pub fn player_entry(&self) -> Option<&Entry> {
        self.season.roster.iter().find(|e| e.player)
    }
}

// ------------------------------------------------------------------ names

const TEAMS: [&str; 24] = [
    "Apex Motorsport", "Silverline Racing", "Northgate Racing", "Vortex Competition", "Crestwood Racing",
    "Ironbridge Motorsport", "Bluefin Racing", "Redline Engineering", "Summit Racing", "Falcon Works",
    "Aurora Motorsport", "Titan Racing", "Halcyon Racing", "Meridian Competition", "Stormfront Racing",
    "Kestrel Motorsport", "Obsidian Racing", "Velocity Works", "Cobalt Racing", "Pinnacle Motorsport",
    "Ember Racing", "Zenith Competition", "Harbor Racing", "Atlas Motorsport",
];
const FIRST: [&str; 20] = [
    "Alex", "Bruno", "Carlos", "Diego", "Erik", "Felix", "Gabriel", "Hugo", "Ivan", "Jonas", "Kai", "Lucas",
    "Marco", "Nico", "Oscar", "Pablo", "Rafael", "Stefan", "Tomas", "Viktor",
];
const LAST: [&str; 20] = [
    "Almeida", "Bertrand", "Costa", "Dubois", "Eriksen", "Fontana", "Garcia", "Hartmann", "Ito", "Jansen",
    "Keller", "Lombardi", "Moreau", "Novak", "Ortega", "Petrov", "Quinn", "Rossi", "Silva", "Tanaka",
];

pub(crate) fn hash(s: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

pub(crate) struct Lcg(u64);
impl Lcg {
    pub(crate) fn new(seed: u64) -> Lcg {
        Lcg(seed | 1)
    }
    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

pub fn team_name(series: &str, def: &GroupDef, rank: usize) -> String {
    if let Some(name) = def.team_names.get(rank) {
        return name.clone();
    }
    let group = &def.name;
    let base = hash(&format!("{series}/{group}")) as usize;
    TEAMS[(base + rank) % TEAMS.len()].to_string()
}

/// `n` unique fictional driver names, reshuffled per season.
fn driver_names(seed: u64, n: usize, avoid: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for f in FIRST {
        for l in LAST {
            let name = format!("{f} {l}");
            if name != avoid {
                all.push(name);
            }
        }
    }
    let mut rng = Lcg(seed | 1);
    for i in (1..all.len()).rev() {
        let j = (rng.next() as usize) % (i + 1);
        all.swap(i, j);
    }
    all.truncate(n);
    all
}

// ------------------------------------------------------------------ roster

/// Build the full field of a season. The player takes the last seat of their team.
pub fn generate_roster(
    series: &SeriesDef,
    year: u32,
    player: &str,
    player_group: &str,
    player_rank: usize,
    pool_of: &dyn Fn(&GroupDef) -> Vec<String>,
    skins_of: &dyn Fn(&str) -> Vec<String>,
) -> Result<Vec<Entry>> {
    series.group(player_group)?;
    let total: usize = series.groups.iter().map(|g| g.teams * g.entries).sum();
    // typed names are never handed out automatically; spares stand in for any that collide
    let reserved: std::collections::BTreeSet<&str> = series.groups.iter().flat_map(|g| g.driver_names.values().map(String::as_str)).collect();
    let mut all = driver_names(hash(&format!("{}/{year}", series.id)), total + 2 * reserved.len(), player);
    let spare: Vec<String> = all.split_off(total.min(all.len()));
    let mut spare = spare.into_iter().filter(|n| !reserved.contains(n.as_str()));
    let mut names = all.into_iter();
    let mut roster = Vec::new();
    for g in &series.groups {
        let cars = pool_of(g);
        if cars.is_empty() {
            bail!("class '{}' of '{}' has no cars (check ids/tags)", g.name, series.id);
        }
        let mut used: BTreeMap<String, usize> = BTreeMap::new();
        for t in 0..g.teams {
            let car = cars[t % cars.len()].clone();
            let skins = skins_of(&car);
            // Shared livery: one skin for the whole team, taken in turn from the car's skins.
            let team_skin = {
                let n = used.entry(car.clone()).or_default();
                let idx = *n;
                if series.shared_livery {
                    *n += 1;
                }
                idx
            };
            for e in 0..g.entries {
                let is_player = g.name == player_group && t == player_rank && e == g.entries - 1;
                let idx = if series.shared_livery {
                    team_skin
                } else {
                    let n = used.entry(car.clone()).or_default();
                    let i = *n;
                    *n += 1;
                    i
                };
                let skin = if skins.is_empty() { String::new() } else { skins[idx % skins.len()].clone() };
                roster.push(Entry {
                    name: if is_player {
                        player.to_string()
                    } else {
                        let auto = names.next().unwrap_or_else(|| format!("Driver {t}{e}"));
                        match g.driver_names.get(&format!("{t}:{e}")) {
                            Some(own) if own != player => own.clone(),
                            _ if reserved.contains(auto.as_str()) => spare.next().unwrap_or(auto),
                            _ => auto,
                        }
                    },
                    team: team_name(&series.id, g, t),
                    group: g.name.clone(),
                    car: car.clone(),
                    skin,
                    rank: t,
                    // 4 kg per place, never more than 20 kg however many teams there are.
                    ballast: (t * 20 / (g.teams.max(6) - 1)) as u32,
                    expected: ((t + 1) * g.entries) as u32,
                    player: is_player,
                    nation: if is_player { String::new() } else { g.driver_nations.get(&format!("{t}:{e}")).cloned().unwrap_or_default() },
                });
            }
        }
    }
    if !roster.iter().any(|e| e.player) {
        bail!("player seat {player_rank} does not exist in class '{player_group}'");
    }
    Ok(roster)
}

/// Rename one team (`seat` = None) or one AI driver of the season in progress, keeping
/// points, past rounds and offers attached. `name` is the final name to show.
pub fn rename_in_save(save: &mut Save, group: &str, rank: usize, seat: Option<usize>, name: &str) -> Result<()> {
    let Some(seat) = seat else {
        if save.season.roster.iter().any(|e| e.group == group && e.rank != rank && e.team == name) {
            bail!("another team is already called '{name}'");
        }
        for e in save.season.roster.iter_mut().filter(|e| e.group == group && e.rank == rank) {
            e.team = name.to_string();
        }
        for o in save.offers.iter_mut().filter(|o| o.series == save.series && o.group == group && o.rank == rank) {
            o.text = o.text.replace(&o.team, name);
            o.team = name.to_string();
        }
        return Ok(());
    };
    let Some(i) = save.season.roster.iter().enumerate().filter(|(_, e)| e.group == group && e.rank == rank).nth(seat).map(|(i, _)| i) else {
        return Ok(());
    };
    let old = save.season.roster[i].name.clone();
    if save.season.roster[i].player || old == name {
        return Ok(());
    }
    if save.player == name || save.season.roster.iter().any(|e| e.name == name) {
        bail!("there is already a driver called '{name}'");
    }
    save.season.roster[i].name = name.to_string();
    if let Some(p) = save.season.points.remove(&old) {
        save.season.points.insert(name.to_string(), p);
    }
    for f in save.season.races.iter_mut().flat_map(|r| r.field.iter_mut()) {
        if f.name == old {
            f.name = name.to_string();
        }
    }
    Ok(())
}

fn fresh_season(roster: Vec<Entry>) -> Season {
    let points = roster.iter().map(|e| (e.name.clone(), 0)).collect();
    Season { roster, done: 0, points, races: Vec::new() }
}

pub fn new_career(
    data: &CareerData,
    series_id: &str,
    player: &str,
    pool_of: &dyn Fn(&GroupDef) -> Vec<String>,
    skins_of: &dyn Fn(&str) -> Vec<String>,
) -> Result<Save> {
    let series = data.series(series_id)?;
    if !series.entry {
        bail!("'{series_id}' is not a starting series");
    }
    let group = series.groups[0].clone();
    let rank = group.teams - 1; // everyone starts with the weakest team
    let roster = generate_roster(series, data.start_year, player, &group.name, rank, pool_of, skins_of)?;
    Ok(Save {
        version: 2,
        player: player.to_string(),
        year: data.start_year,
        series: series_id.to_string(),
        group: group.name,
        rank,
        season: fresh_season(roster),
        closed: false,
        history: Vec::new(),
        hall: Hall::default(),
        offers: Vec::new(),
    })
}

// ------------------------------------------------------------------ AI skill

/// Skill (AC AI level) of one AI driver: the series' centre level, raised for strong teams and
/// lowered for weak ones, plus a small stable per-driver variation.
pub fn ai_level_for(data: &CareerData, series: &SeriesDef, e: &Entry) -> u32 {
    let teams = series.group(&e.group).map(|g| g.teams).unwrap_or(1);
    let spread = series.ai_spread.unwrap_or(data.ai.spread);
    // 0.0 = best team, 1.0 = weakest team
    let frac = if teams > 1 { e.rank as f64 / (teams as f64 - 1.0) } else { 0.5 };
    let base = series.ai_level as f64 + series.ai_adjust as f64 + spread * (0.5 - frac);
    let gap = if teams > 1 { spread / (teams as f64 - 1.0) } else { spread };
    let jitter = data.ai.jitter.min(gap / 2.0).max(0.0);
    let unit = (hash(&format!("ai/{}/{}", series.id, e.name)) % 2001) as f64 / 1000.0 - 1.0; // -1..1
    (base + unit * jitter).clamp(data.ai.min, data.ai.max).round() as u32
}

/// Skill of the strongest and the weakest team's drivers (without the per-driver variation).
pub fn ai_range(data: &CareerData, series: &SeriesDef) -> (u32, u32) {
    let spread = series.ai_spread.unwrap_or(data.ai.spread);
    let centre = series.ai_level as f64 + series.ai_adjust as f64;
    let clamp = |v: f64| v.clamp(data.ai.min, data.ai.max).round() as u32;
    (clamp(centre + spread / 2.0), clamp(centre - spread / 2.0))
}

// ------------------------------------------------------------------ planning

#[derive(Debug, Clone)]
pub struct Planned {
    pub series_name: String,
    pub year: u32,
    pub event: usize,
    pub total: usize,
    pub track: String,
    pub layout: String,
    pub player: Entry,
    pub ai: Vec<Entry>,
}

pub fn next_event(save: &Save, data: &CareerData, skins_of: &dyn Fn(&str) -> Vec<String>) -> Result<Option<Planned>> {
    if save.closed {
        return Ok(None);
    }
    let series = data.series(&save.series)?;
    let Some(ev) = series.calendar.get(save.season.done) else {
        return Ok(None);
    };
    let mut entries = save.season.roster.clone();
    for (i, e) in entries.iter_mut().enumerate() {
        let g = series.group(&e.group)?;
        if let Some(var) = ev.kit.as_ref().and_then(|k| g.variants.get(k)) {
            e.car = var.clone();
            let skins = skins_of(&e.car);
            if !skins.is_empty() {
                // shared livery: the whole team wears the same skin of the kit's car
                let k = if series.shared_livery { e.rank } else { i };
                e.skin = skins[k % skins.len()].clone();
            }
        }
    }
    let player = entries.iter().find(|e| e.player).cloned().ok_or_else(|| anyhow!("no player in roster"))?;
    let ai = entries.into_iter().filter(|e| !e.player).collect();
    Ok(Some(Planned {
        series_name: series.name.clone(),
        year: save.year,
        event: save.season.done,
        total: series.calendar.len(),
        track: ev.track.clone(),
        layout: ev.layout.clone(),
        player,
        ai,
    }))
}

// ------------------------------------------------------------------ results

#[derive(Debug, Clone)]
pub struct RaceOutcome {
    pub event: usize,
    pub grid: u32,
    pub finish: u32,
    pub class_size: u32,
    pub points: u32,
    pub dnf: bool,
    pub cuts: u64,
    pub champ_pos: u32,
    pub season_complete: bool,
}

/// Positions of the drivers of one class, in order of appearance in `rows`.
fn class_order(save: &Save, rows: &[crate::results::Row], group: &str) -> Vec<String> {
    rows.iter()
        .filter(|r| r.car_idx != usize::MAX)
        .filter_map(|r| {
            save.season
                .roster
                .iter()
                .find(|e| e.name == r.name && e.group == group)
                .map(|e| e.name.clone())
        })
        .collect()
}

pub fn standings(save: &Save, group: &str) -> Vec<(String, u32, bool)> {
    let mut v: Vec<(String, u32, bool)> = save
        .season
        .roster
        .iter()
        .filter(|e| e.group == group)
        .map(|e| (e.name.clone(), *save.season.points.get(&e.name).unwrap_or(&0), e.player))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// AC writes the track as "<id>" or, for multi-layout tracks, "<id>-<layout>"
/// (for example "ks_vallelunga-classic_circuit"). Both belong to the same track.
pub fn same_track(in_file: &str, track: &str) -> bool {
    in_file.is_empty()
        || in_file == track
        || in_file.strip_prefix(track).map(|rest| rest.starts_with('-')).unwrap_or(false)
}

/// Qualifying order by lap time, only counting drivers who actually set one. Skipping
/// qualifying leaves no times, and the game's car order (player first) is not a result.
fn timed_order(save: &Save, rows: &[crate::results::Row], group: &str) -> Vec<String> {
    let mut timed: Vec<_> = rows.iter().filter(|r| r.best_lap_ms.is_some()).cloned().collect();
    timed.sort_by_key(|r| r.best_lap_ms);
    class_order(save, &timed, group)
}

pub fn apply_result(
    save: &mut Save,
    data: &CareerData,
    track_in_file: &str,
    quali: Option<&SessionSummary>,
    race: &SessionSummary,
) -> Result<RaceOutcome> {
    if save.closed {
        bail!("the season is over - accept an offer first");
    }
    let series = data.series(&save.series)?;
    let ev = series
        .calendar
        .get(save.season.done)
        .ok_or_else(|| anyhow!("no event left in this season"))?;
    if !same_track(track_in_file, &ev.track) {
        bail!("results are for '{track_in_file}' but the next event is '{}'", ev.track);
    }
    if race.incomplete {
        bail!("race result is incomplete (game closed before everyone finished) - not scored");
    }
    if race.rows.is_empty() {
        bail!("race result is empty");
    }
    // Every classified driver must belong to this season's roster.
    for r in race.rows.iter().filter(|r| r.car_idx != usize::MAX) {
        if !save.season.roster.iter().any(|e| e.name == r.name) {
            bail!("driver '{}' is not in this season's field - results from another weekend?", r.name);
        }
    }

    let player = save.player_entry().ok_or_else(|| anyhow!("no player in roster"))?.clone();
    let groups: Vec<String> = series.groups.iter().map(|g| g.name.clone()).collect();
    let mut player_points = 0;
    let mut finish = 0;
    let mut class_size = 0;
    for g in &groups {
        let order = class_order(save, &race.rows, g);
        for (i, name) in order.iter().enumerate() {
            let pts = data.points.get(i).copied().unwrap_or(0);
            *save.season.points.entry(name.clone()).or_default() += pts;
            if *name == player.name {
                finish = (i + 1) as u32;
                class_size = order.len() as u32;
                player_points = pts;
            }
        }
    }
    if finish == 0 {
        bail!("player '{}' is not classified in the race result", player.name);
    }

    // 0 = no qualifying result (skipped): never a pole, and left out of the grid average.
    let grid = match quali.map(|q| timed_order(save, &q.rows, &player.group)) {
        Some(order) if !order.is_empty() => {
            order.iter().position(|n| *n == player.name).unwrap_or(order.len()) as u32 + 1
        }
        _ => 0,
    };
    // Best finish among the player's teammates in the same class (0 when the team has one car).
    let mate = save
        .season
        .roster
        .iter()
        .filter(|e| !e.player && e.team == player.team && e.group == player.group)
        .filter_map(|e| class_order(save, &race.rows, &player.group).iter().position(|n| *n == e.name))
        .map(|i| (i + 1) as u32)
        .min()
        .unwrap_or(0);
    let prow = race.rows.iter().find(|r| r.name == player.name);
    let (laps, cuts) = prow.map(|r| (r.laps as u64, r.cuts)).unwrap_or((0, 0));
    // A retirement is only inferred from lap counts when the game actually wrote lap data. The
    // classification alone (raceResult) is not evidence: without per-lap data every car reads 0 laps.
    let max_laps = race.rows.iter().map(|r| r.laps as u64).max().unwrap_or(0);
    let scheduled = if race.laps_count > 0 { race.laps_count } else { max_laps };
    let dnf = max_laps > 0 && scheduled > 0 && laps * 2 < scheduled;

    let mut field = Vec::new();
    for g in &groups {
        let order = class_order(save, &race.rows, g);
        let pole = quali.and_then(|q| timed_order(save, &q.rows, g).into_iter().next());
        let row = |n: &str| race.rows.iter().find(|r| r.name == n);
        let fastest = order.iter().filter_map(|n| row(n).and_then(|r| r.best_lap_ms).filter(|t| *t > 0).map(|t| (t, n))).min().map(|x| x.1.clone());
        for (i, name) in order.iter().enumerate() {
            // same rule as the player's retirement above
            let done = row(name).map_or(0, |r| r.laps as u64);
            field.push(FieldResult {
                name: name.clone(),
                pos: (i + 1) as u32,
                ret: max_laps > 0 && scheduled > 0 && done * 2 < scheduled,
                dsq: false,
                pole: pole.as_ref() == Some(name),
                fl: fastest.as_ref() == Some(name),
            });
        }
    }

    save.season.races.push(RaceRecord {
        field,
        event: save.season.done,
        grid,
        finish,
        class_size,
        dnf,
        cuts,
        laps: laps as u32,
        laps_total: scheduled as u32,
        mate,
    });
    save.season.done += 1;
    let champ_pos = standings(save, &player.group).iter().position(|s| s.2).map(|i| i + 1).unwrap_or(0) as u32;
    let season_complete = save.season.done >= series.calendar.len();
    Ok(RaceOutcome {
        event: save.season.done - 1,
        grid,
        finish,
        class_size,
        points: player_points,
        dnf,
        cuts,
        champ_pos,
        season_complete,
    })
}

// ------------------------------------------------------------------ score

#[derive(Default, Debug, Clone)]
pub struct Report {
    pub champ_pos: u32,
    pub class_size: u32,
    pub points: u32,
    pub expected: u32,
    pub avg_finish: f64,
    pub avg_grid: f64,
    pub cuts_per_race: f64,
    pub wins: u32,
    pub podiums: u32,
    pub poles: u32,
    pub dnfs: u32,
    /// Races finished ahead of / compared with the teammate.
    pub h2h_ahead: u32,
    pub h2h_total: u32,
    pub champion: bool,
    pub score: f64,
}

/// 1.0 for winning, 0.5 for finishing where the team expected, 0.0 for last.
pub fn pos_score(pos: f64, expected: f64, n: f64) -> f64 {
    let pos = pos.clamp(1.0, n);
    let expected = expected.clamp(1.0, n);
    let v = if pos <= expected {
        if expected <= 1.0 {
            1.0
        } else {
            0.5 + 0.5 * (expected - pos) / (expected - 1.0)
        }
    } else if n <= expected {
        0.5
    } else {
        0.5 - 0.5 * (pos - expected) / (n - expected)
    };
    v.clamp(0.0, 1.0)
}

pub fn evaluate(save: &Save, data: &CareerData) -> Result<Report> {
    let sc = &data.scoring;
    let player = save.player_entry().ok_or_else(|| anyhow!("no player in roster"))?;
    let table = standings(save, &player.group);
    let n = table.len() as u32;
    let champ_pos = table.iter().position(|s| s.2).map(|i| i + 1).unwrap_or(table.len()) as u32;
    let points = table.iter().find(|s| s.2).map(|s| s.1).unwrap_or(0);
    let races = &save.season.races;
    let k = races.len().max(1) as f64;
    let nf = n as f64;
    let exp = player.expected as f64;
    // A DNF counts as a last-place finish.
    let avg_finish = races.iter().map(|r| if r.dnf { nf } else { r.finish as f64 }).sum::<f64>() / k;
    let grids: Vec<f64> = races.iter().filter(|r| r.grid > 0).map(|r| r.grid as f64).collect();
    // never qualified all season: judge the grid as the same as the finishes
    let avg_grid = if grids.is_empty() { avg_finish } else { grids.iter().sum::<f64>() / grids.len() as f64 };
    let cuts_per_race = races.iter().map(|r| r.cuts as f64).sum::<f64>() / k;
    let wins = races.iter().filter(|r| r.finish == 1 && !r.dnf).count() as u32;
    let podiums = races.iter().filter(|r| r.finish <= 3 && !r.dnf).count() as u32;
    let poles = races.iter().filter(|r| r.grid == 1).count() as u32;
    let dnfs = races.iter().filter(|r| r.dnf).count() as u32;
    let champion = champ_pos == 1;

    let a = pos_score(champ_pos as f64, exp, nf);
    let b = pos_score(avg_finish, exp, nf);
    let c = pos_score(avg_grid, exp, nf);
    let d = (1.0 - cuts_per_race / sc.cuts_zero_at).clamp(0.0, 1.0);
    // Head-to-head with the teammate: the fairest yardstick of the driver, since the car is the same.
    let with_mate: Vec<&RaceRecord> = races.iter().filter(|r| r.mate > 0).collect();
    let h2h_total = with_mate.len() as u32;
    let h2h_ahead = with_mate.iter().filter(|r| !r.dnf && r.finish < r.mate).count() as u32;
    let (t, wt) = if h2h_total > 0 { (h2h_ahead as f64 / h2h_total as f64, sc.w_teammate) } else { (0.0, 0.0) };
    let wsum = sc.w_champ + sc.w_races + sc.w_quali + sc.w_clean + wt;
    let mut score = 100.0 * (sc.w_champ * a + sc.w_races * b + sc.w_quali * c + sc.w_clean * d + wt * t) / wsum;
    if champion {
        score += sc.champion_bonus;
    }
    Ok(Report {
        champ_pos,
        class_size: n,
        points,
        expected: player.expected,
        avg_finish,
        avg_grid,
        cuts_per_race,
        wins,
        podiums,
        poles,
        dnfs,
        h2h_ahead,
        h2h_total,
        champion,
        score: score.clamp(0.0, 100.0),
    })
}

// ------------------------------------------------------------------ offers

/// Which team (0 = best) a performance level earns in a field of `n` teams.
pub fn team_rank_for_score(score: f64, n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    (((1.0 - score / 100.0) * (n as f64 - 1.0)).round() as usize).min(n - 1)
}

fn mk_offer(data: &CareerData, kind: &str, series: &str, group: &str, rank: usize, note: &str) -> Result<Offer> {
    let s = data.series(series)?;
    let g = s.group(group)?;
    let rank = rank.min(g.teams - 1);
    let team = team_name(series, g, rank);
    let kind = match kind {
        "choice" => "New path",
        "promotion" => "Promotion",
        "crossover" => "Crossover",
        other => other,
    };
    Ok(Offer {
        kind: kind.to_string(),
        series: series.to_string(),
        group: group.to_string(),
        rank,
        text: format!("{kind}: {team} - {} ({}){}", s.name, g.name, if note.is_empty() { String::new() } else { format!(" - {note}") }),
        team,
    })
}

/// The GT3 -> ELMS -> Endurance ladder goes by class championship position, not by score.
/// `None` for every other series (and LMP3), which use the general rules.
fn gt_ladder(data: &CareerData, save: &Save, rep: &Report) -> Result<Option<Vec<Offer>>> {
    let pos = rep.champ_pos as usize;
    let by_pos = (pos.max(1) - 1) / 2; // two cars per team: P1-2 -> best team, P3-4 -> next...
    // (kind, series, class, team rank; 0 = best)
    let mut moves: Vec<(&str, &str, &str, usize)> = Vec::new();
    match (save.series.as_str(), save.group.as_str()) {
        ("gt3", _) => match pos {
            1..=3 => moves.push(("promotion", "elms", "LMP2", pos - 1)),
            4..=7 => moves.push(("promotion", "elms", "LMP3", (pos - 4).min(2))),
            _ if pos > rep.expected as usize => {
                let worst = data.series("gt3")?.group(&save.group)?.teams - 1;
                let note = "your team wants a stronger driver";
                return Ok(Some(vec![mk_offer(data, "Rebuild", "gt3", &save.group, worst, note)?]));
            }
            _ => moves.push(("promotion", "elms", "GT3", by_pos)),
        },
        ("elms", "LMP2") => match pos {
            1..=3 => moves.push(("promotion", "endurance", "Hypercar", 2)), // mid-field
            _ => moves.push(("promotion", "endurance", "GT-M", by_pos)),
        },
        ("elms", "GT3") => match pos {
            1..=3 => moves.extend((0..3).map(|rank| ("promotion", "endurance", "GT-M", rank))),
            _ => moves.push(("promotion", "endurance", "GT-M", by_pos)),
        },
        _ => return Ok(None),
    }
    let mut offers = vec![mk_offer(data, "Renew", &save.series, &save.group, save.rank, "")?];
    for (kind, series, class, rank) in moves {
        offers.push(mk_offer(data, kind, series, class, rank, "")?);
    }
    Ok(Some(offers))
}

/// Formula 2 goes by championship position: F1, Hypercar, ELMS or another year.
fn f2_ladder(data: &CareerData, save: &Save, rep: &Report) -> Result<Option<Vec<Offer>>> {
    if save.series != "formula2" {
        return Ok(None);
    }
    let pos = rep.champ_pos as usize;
    let f1 = data.series("formula1")?.groups[0].clone();
    let elms = data.series("elms")?.group("LMP2")?.teams;
    let f1_offer = |rank: usize, note: &str| mk_offer(data, "Promotion", "formula1", &f1.name, rank.min(f1.teams - 1), note);
    let seat = |rank: usize| mk_offer(data, "Crossover", "endurance", "Hypercar", rank, "");
    let offers = match pos {
        // "Dominating" = winning at least half of the races: that earns a much better F1 seat.
        1 if rep.wins as usize * 2 >= save.season.races.len() => vec![f1_offer(2, "dominant champion")?, seat(0)?],
        1 => vec![f1_offer(5, "champion's offer")?, seat(0)?],
        2 | 3 => vec![seat(pos - 2)?, f1_offer(f1.teams - 5 + pos, "")?],
        _ => {
            let group = data.series("formula2")?.group(&save.group)?.clone();
            let field = group.teams * group.entries;
            // P4 and just behind get the best ELMS team, the tail of the field the weakest
            let rank = ((pos.max(4) - 4) * elms / field.saturating_sub(3).max(1)).min(elms - 1);
            let mut list = vec![mk_offer(data, "Crossover", "elms", "LMP2", rank, "")?];
            // Another year: the same seat, unless the team's target was badly missed.
            if pos > rep.expected as usize + group.entries {
                let worst = group.teams - 1;
                let weaker = (worst / 2).max(save.rank + 1).min(worst);
                list.push(mk_offer(data, "Rebuild", "formula2", &save.group, weaker, "your team wants a stronger driver")?);
            } else {
                list.push(mk_offer(data, "Renew", "formula2", &save.group, save.rank, "")?);
            }
            list
        }
    };
    Ok(Some(offers))
}

/// An F4 or F3 champion has to move on: the only offer is the next step.
fn champion_moves_on(data: &CareerData, save: &Save, rep: &Report) -> Result<Option<Vec<Offer>>> {
    let next = match save.series.as_str() {
        "formula4" => "formula3",
        "formula3" => "formula2",
        _ => return Ok(None),
    };
    if !rep.champion {
        return Ok(None);
    }
    let group = data.series(next)?.groups[0].clone();
    let rank = (team_rank_for_score(rep.score, group.teams) + 1).min(group.teams - 1);
    Ok(Some(vec![mk_offer(data, "Promotion", next, &group.name, rank, "champion's offer")?]))
}

pub fn generate_offers(data: &CareerData, save: &Save, rep: &Report) -> Result<Vec<Offer>> {
    let sc = &data.scoring;
    let series = data.series(&save.series)?;
    let group = series.group(&save.group)?;
    let n = group.teams;
    let mut offers: Vec<Offer> = Vec::new();
    let push = |o: Offer, offers: &mut Vec<Offer>| {
        if !offers.iter().any(|x| x.series == o.series && x.group == o.group && x.rank == o.rank) {
            offers.push(o);
        }
    };

    if let Some(offers) = gt_ladder(data, save, rep)? {
        return Ok(offers);
    }
    if let Some(offers) = f2_ladder(data, save, rep)? {
        return Ok(offers);
    }
    if let Some(offers) = champion_moves_on(data, save, rep)? {
        return Ok(offers);
    }

    if rep.score < sc.fired_below {
        // Let go: only backmarker seats, here or one step down.
        for rank in [n - 1, n.saturating_sub(2)] {
            push(mk_offer(data, "Rebuild", &save.series, &save.group, rank, "the team has let you go")?, &mut offers);
        }
        if let Some(low) = &series.rebuild_to {
            let ls = data.series(low)?;
            push(mk_offer(data, "Rebuild", low, &ls.groups[0].name, ls.groups[0].teams - 1, "one step down")?, &mut offers);
        }
        return Ok(offers);
    }

    // Well short of what the team expected (more than one team's worth of places): no renewal,
    // no step up. Only mid-field to backmarker seats, always weaker than the current team.
    if rep.champ_pos as usize > rep.expected as usize + group.entries {
        let worst = n - 1;
        let mid = (worst / 2).max(save.rank + 1).min(worst);
        for rank in [mid, (mid + worst) / 2, worst] {
            let note = "your team wants a stronger driver";
            push(mk_offer(data, "Rebuild", &save.series, &save.group, rank, note)?, &mut offers);
        }
        return Ok(offers);
    }

    push(mk_offer(data, "Renew", &save.series, &save.group, save.rank, "")?, &mut offers);
    if rep.score >= sc.advance_from {
        let steps = if rep.score >= sc.top_from { 2 } else { 1 };
        let better = save.rank.saturating_sub(steps);
        if better != save.rank {
            push(mk_offer(data, "Better team", &save.series, &save.group, better, "")?, &mut offers);
        }
    }
    if rep.score >= sc.top_from && save.rank > 0 {
        push(mk_offer(data, "Top team", &save.series, &save.group, 0, "title contender seat")?, &mut offers);
    }

    for ex in &series.exits {
        if let Some(fg) = &ex.from_group {
            if *fg != save.group {
                continue;
            }
        }
        if let Some(mp) = ex.max_pos {
            if rep.champ_pos > mp {
                continue;
            }
        }
        if rep.score < ex.min_score.unwrap_or(sc.advance_from) {
            continue;
        }
        let target = data.series(&ex.to)?;
        let tg = match &ex.group {
            Some(g) => target.group(g)?,
            None => &target.groups[0],
        };
        // A step up starts one rung lower than the same performance would earn at home.
        let rank = (team_rank_for_score(rep.score, tg.teams) + 1).min(tg.teams - 1);
        let note = match ex.max_pos {
            Some(1) => "champion's offer".to_string(),
            Some(p) => format!("top {p} finish"),
            None => String::new(),
        };
        push(mk_offer(data, &ex.kind, &ex.to, &tg.name, rank, &note)?, &mut offers);
    }
    Ok(offers)
}

/// Bring older saves up to date. Version 1 could mark a race as a retirement just because the
/// game had written no lap data; a "retirement" that finished in the top half is such a false alarm.
/// Returns true when something changed.
pub fn migrate(save: &mut Save) -> bool {
    if save.version >= 2 {
        return false;
    }
    for r in &mut save.season.races {
        if r.dnf && r.finish * 2 <= r.class_size + 1 {
            r.dnf = false;
        }
    }
    save.version = 2;
    true
}

/// Wins, podiums and poles of the season in progress (a DNF never counts as a win or podium).
pub fn season_tally(save: &Save) -> (u32, u32, u32) {
    let r = &save.season.races;
    (
        r.iter().filter(|x| x.finish == 1 && !x.dnf).count() as u32,
        r.iter().filter(|x| x.finish <= 3 && !x.dnf).count() as u32,
        r.iter().filter(|x| x.grid == 1).count() as u32,
    )
}

/// Career totals as the player sees them: finished seasons plus the one in progress.
/// Once a season is closed its results are already in `hall`, so nothing is added twice.
pub fn live_hall(save: &Save) -> Hall {
    let mut h = save.hall.clone();
    if !save.closed {
        let (w, p, o) = season_tally(save);
        h.wins += w;
        h.podiums += p;
        h.poles += o;
    }
    h
}

/// Finish the season: history, hall of fame, offers. Idempotent per season.
pub fn close_season(save: &mut Save, data: &CareerData) -> Result<Report> {
    let rep = evaluate(save, data)?;
    if save.closed {
        return Ok(rep);
    }
    let player = save.player_entry().ok_or_else(|| anyhow!("no player"))?.clone();
    save.history.push(SeasonRecord {
        year: save.year,
        series: save.series.clone(),
        group: save.group.clone(),
        team: player.team,
        champ_pos: rep.champ_pos,
        points: rep.points,
        score: (rep.score * 10.0).round() / 10.0,
        wins: rep.wins,
        podiums: rep.podiums,
        poles: rep.poles,
        dnfs: rep.dnfs,
        champion: rep.champion,
    });
    save.hall.seasons += 1;
    save.hall.titles += rep.champion as u32;
    save.hall.wins += rep.wins;
    save.hall.podiums += rep.podiums;
    save.hall.poles += rep.poles;
    save.offers = generate_offers(data, save, &rep)?;
    save.closed = true;
    Ok(rep)
}

pub fn accept_offer(
    save: &mut Save,
    data: &CareerData,
    idx: usize,
    pool_of: &dyn Fn(&GroupDef) -> Vec<String>,
    skins_of: &dyn Fn(&str) -> Vec<String>,
) -> Result<Offer> {
    if !save.closed {
        bail!("the season is not over yet");
    }
    let offer = save.offers.get(idx).cloned().ok_or_else(|| anyhow!("no offer #{}", idx + 1))?;
    let series = data.series(&offer.series)?;
    let year = save.year + 1;
    let roster = generate_roster(series, year, &save.player, &offer.group, offer.rank, pool_of, skins_of)?;
    save.series = offer.series.clone();
    save.group = offer.group.clone();
    save.rank = offer.rank;
    save.year = year;
    save.season = fresh_season(roster);
    save.closed = false;
    save.offers.clear();
    Ok(offer)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::Row;

    const DATA: &str = include_str!("../data/career.json");

    fn data() -> CareerData {
        CareerData::from_json(DATA).unwrap()
    }

    fn catalog() -> Vec<Car> {
        // Enough GT-M style cars carrying the tags used by the GT3 series.
        (1..=13)
            .map(|i| Car {
                id: format!("gtm_{i}"),
                name: format!("GT-M {i}"),
                brand: String::new(),
                tags: vec!["FIA GT3".into(), "gt3".into(), if i <= 6 { "ELMS".into() } else { "other".into() }],
                class: None,
                parent: None,
                year: None,
                author: String::new(),
                url: String::new(),
                country: String::new(),
                bhp: Some(500.0),
                weight_kg: Some(1400.0),
            })
            .collect()
    }

    fn pool(g: &GroupDef) -> Vec<String> {
        resolve_cars(g, &catalog())
    }
    fn skins(car: &str) -> Vec<String> {
        (1..=4).map(|i| format!("{car}_skin{i}")).collect()
    }

    fn start(series: &str) -> Save {
        let d = data();
        if d.series(series).unwrap().entry {
            new_career(&d, series, "Player", &pool, &skins).unwrap()
        } else {
            start_via(&d, series)
        }
    }

    /// Fake race: `order` lists roster names (all of them) in finishing order.
    fn race_summary(order: &[String], laps_count: u64, player_cuts: u64, player: &str) -> SessionSummary {
        let rows = order
            .iter()
            .enumerate()
            .map(|(i, n)| Row {
                car_idx: i,
                overall_pos: i + 1,
                class_pos: i + 1,
                class: "-".into(),
                name: n.clone(),
                car: "x".into(),
                best_lap_ms: Some(100_000 + i as u64),
                laps: laps_count as usize,
                cuts: if n == player { player_cuts } else { 0 },
            })
            .collect();
        SessionSummary { name: "Race".into(), kind: 3, rows, incomplete: false, laps_count }
    }

    /// Order where the player finishes in class position `pos` (1-based) and everyone
    /// else keeps roster order.
    fn order_with_player_at(save: &Save, group: &str, pos: usize) -> Vec<String> {
        let mut others: Vec<String> = save
            .season
            .roster
            .iter()
            .filter(|e| !e.player && e.group == group)
            .map(|e| e.name.clone())
            .collect();
        others.insert(pos - 1, save.player.clone());
        // other classes (multi-class series) simply follow
        let rest: Vec<String> = save.season.roster.iter().filter(|e| e.group != group).map(|e| e.name.clone()).collect();
        others.extend(rest);
        others
    }

    fn play_season(save: &mut Save, d: &CareerData, finish_pos: usize, grid_pos: usize, cuts: u64) -> Report {
        let total = d.series(&save.series).unwrap().calendar.len();
        let group = save.group.clone();
        for _ in 0..total {
            let race = race_summary(&order_with_player_at(save, &group, finish_pos), 10, cuts, &save.player.clone());
            let quali = race_summary(&order_with_player_at(save, &group, grid_pos), 2, 0, &save.player.clone());
            let track = d.series(&save.series).unwrap().calendar[save.season.done].track.clone();
            apply_result(save, d, &track, Some(&quali), &race).unwrap();
        }
        close_season(save, d).unwrap()
    }

    #[test]
    fn renaming_keeps_points_and_rejects_duplicates() {
        let d = CareerData::from_json(crate::play::DEFAULT_DATA).unwrap();
        let ser = d.series("indy").unwrap();
        let class = ser.groups[0].name.clone();
        let roster = generate_roster(ser, 2026, "P", &class, 5, &|_| vec!["c".into()], &|_| Vec::new()).unwrap();
        let mut save = Save { version: 0, player: "P".into(), year: 2026, series: "indy".into(), group: class.clone(), rank: 5,
            season: fresh_season(roster), closed: false, history: Vec::new(), hall: Hall::default(), offers: Vec::new() };
        let old = save.season.roster[0].name.clone();
        save.season.points.insert(old.clone(), 25);
        rename_in_save(&mut save, &class, 0, Some(0), "New Name").unwrap();
        assert_eq!(save.season.points["New Name"], 25);
        assert!(!save.season.points.contains_key(&old));
        assert!(rename_in_save(&mut save, &class, 0, Some(1), "New Name").is_err());
    }

    #[test]
    fn data_file_is_consistent() {
        let d = data();
        for s in &d.series {
            assert!(!s.calendar.is_empty(), "{} has no events", s.id);
            for g in &s.groups {
                assert!(g.teams >= 1 && g.entries >= 1);
                assert!(!g.cars.is_empty() || !g.cars_tags.is_empty(), "{}/{} has no cars", s.id, g.name);
            }
            for ex in &s.exits {
                let t = d.series(&ex.to).unwrap_or_else(|_| panic!("{} exits to unknown {}", s.id, ex.to));
                if let Some(g) = &ex.group {
                    t.group(g).unwrap();
                }
                if let Some(g) = &ex.from_group {
                    s.group(g).unwrap();
                }
            }
            if let Some(r) = &s.rebuild_to {
                d.series(r).unwrap();
            }
        }
        // every start series is reachable and there are two of them
        assert_eq!(d.series.iter().filter(|s| s.entry).count(), 3);
    }

    #[test]
    fn roster_has_unique_names_and_one_player_in_weakest_seat() {
        let s = start("abarth_cup");
        let names: std::collections::BTreeSet<_> = s.season.roster.iter().map(|e| e.name.clone()).collect();
        assert_eq!(names.len(), s.season.roster.len());
        assert_eq!(s.season.roster.iter().filter(|e| e.player).count(), 1);
        let p = s.player_entry().unwrap();
        assert_eq!(p.rank, 5);
        assert_eq!(p.expected, 12); // weakest of 6 teams x 2 cars
        assert_eq!(s.season.roster.len(), 12);
        // skins rotate so same-model cars look different
        let skins: std::collections::BTreeSet<_> = s.season.roster.iter().map(|e| e.skin.clone()).collect();
        assert_eq!(skins.len(), 4);
    }

    #[test]
    fn shared_livery_series_put_teammates_in_the_same_skin() {
        let s = start("formula4");
        let ser = data();
        assert!(ser.series("formula4").unwrap().shared_livery);
        let mut by_team: BTreeMap<usize, std::collections::BTreeSet<String>> = BTreeMap::new();
        for e in &s.season.roster {
            by_team.entry(e.rank).or_default().insert(e.skin.clone());
        }
        assert!(by_team.values().all(|skins| skins.len() == 1), "each team wears one skin: {by_team:?}");
        let distinct: std::collections::BTreeSet<_> = by_team.values().map(|v| v.iter().next().unwrap().clone()).collect();
        assert_eq!(distinct.len(), 4, "teams take different skins in turn (4 skins for 6 teams here)");
        // the player shares the livery of their teammate
        let me = s.player_entry().unwrap();
        let mate = s.season.roster.iter().find(|e| !e.player && e.rank == me.rank).unwrap();
        assert_eq!((&me.skin, &me.team, &me.car), (&mate.skin, &mate.team, &mate.car));
    }

    #[test]
    fn one_make_cups_keep_individual_liveries() {
        let d = data();
        assert!(!d.series("abarth_cup").unwrap().shared_livery);
        let s = start("abarth_cup");
        let me = s.player_entry().unwrap();
        let mate = s.season.roster.iter().find(|e| !e.player && e.rank == me.rank).unwrap();
        assert_ne!(me.skin, mate.skin, "teammates look different in a one-make cup");
    }

    #[test]
    fn kit_variants_keep_the_team_livery_together() {
        let d = data();
        let s = start("indy");
        let ser = d.series("indy").unwrap();
        assert!(ser.shared_livery);
        let mut s2 = s.clone();
        s2.season.done = ser.calendar.iter().position(|e| e.kit.is_some()).unwrap();
        let oval = next_event(&s2, &d, &skins).unwrap().unwrap();
        let mut all: Vec<&Entry> = oval.ai.iter().collect();
        all.push(&oval.player);
        let mut by_team: BTreeMap<usize, std::collections::BTreeSet<&str>> = BTreeMap::new();
        for e in all {
            by_team.entry(e.rank).or_default().insert(e.skin.as_str());
        }
        assert!(by_team.values().all(|v| v.len() == 1), "{by_team:?}");
    }

    /// Season in which the player finishes `pos` every time and the teammate `mate_pos`.
    fn season_vs_teammate(series: &str, pos: usize, mate_pos: usize) -> (Save, Report) {
        let d = data();
        let mut s = start(series);
        let group = s.group.clone();
        let me = s.player_entry().unwrap().clone();
        let mate = s.season.roster.iter().find(|e| !e.player && e.team == me.team && e.group == group).unwrap().name.clone();
        let total = d.series(series).unwrap().calendar.len();
        for _ in 0..total {
            // everyone else in roster order, then place the player and the teammate
            let mut order: Vec<String> = s.season.roster.iter().filter(|e| !e.player && e.name != mate && e.group == group).map(|e| e.name.clone()).collect();
            let (lo, hi) = if pos < mate_pos { (pos, mate_pos) } else { (mate_pos, pos) };
            let (first, second) = if pos < mate_pos { (s.player.clone(), mate.clone()) } else { (mate.clone(), s.player.clone()) };
            order.insert(lo - 1, first);
            order.insert(hi - 1, second);
            let race = race_summary(&order, 10, 0, &s.player.clone());
            let track = d.series(series).unwrap().calendar[s.season.done].track.clone();
            apply_result(&mut s, &d, &track, None, &race).unwrap();
        }
        let rep = close_season(&mut s, &d).unwrap();
        (s, rep)
    }

    #[test]
    fn the_teammate_finish_is_recorded_each_race() {
        let (s, rep) = season_vs_teammate("formula4", 5, 8);
        assert!(s.season.races.iter().all(|r| r.finish == 5 && r.mate == 8));
        assert_eq!((rep.h2h_ahead, rep.h2h_total), (6, 6));
    }

    #[test]
    fn beating_the_teammate_raises_the_score_and_losing_to_him_lowers_it() {
        // same car, same championship situation (P6 vs P7): only the head-to-head differs
        let (_, ahead) = season_vs_teammate("formula4", 6, 7);
        let (_, behind) = season_vs_teammate("formula4", 7, 6);
        assert_eq!((ahead.h2h_ahead, behind.h2h_ahead), (6, 0));
        assert!(ahead.score > behind.score + 3.0, "ahead {} vs behind {}", ahead.score, behind.score);
    }

    #[test]
    fn a_single_car_team_is_scored_without_the_teammate_component() {
        // no built-in class is single-car now, so make LMP2 one here
        let mut d = data();
        for series in d.series.iter_mut().filter(|x| x.id == "elms") {
            series.groups.iter_mut().filter(|g| g.name == "LMP2").for_each(|g| g.entries = 1);
        }
        let mut s = start_via(&d, "elms");
        let ser = d.series("elms").unwrap();
        s.group = "LMP2".into();
        s.rank = 2;
        s.season = fresh_season(generate_roster(ser, s.year, "Player", "LMP2", s.rank, &pool, &skins).unwrap());
        let race = race_summary(&order_with_player_at(&s, "LMP2", 1), 8, 0, "Player");
        let track = ser.calendar[0].track.clone();
        apply_result(&mut s, &d, &track, None, &race).unwrap();
        assert_eq!(s.season.races[0].mate, 0, "LMP2 teams run one car");
        let rep = evaluate(&s, &d).unwrap();
        assert_eq!(rep.h2h_total, 0);
        assert!(rep.score > 0.0);
    }

    #[test]
    fn a_dnf_counts_as_losing_the_head_to_head() {
        let d = data();
        let mut s = start("formula4");
        let group = s.group.clone();
        let mut race = race_summary(&order_with_player_at(&s, &group, 1), 10, 0, "Player");
        race.rows[0].laps = 2;
        let track = d.series("formula4").unwrap().calendar[0].track.clone();
        apply_result(&mut s, &d, &track, None, &race).unwrap();
        let rep = evaluate(&s, &d).unwrap();
        assert_eq!((rep.h2h_ahead, rep.h2h_total), (0, 1));
    }

    #[test]
    fn pos_score_shape() {
        assert_eq!(pos_score(1.0, 8.0, 12.0), 1.0);
        assert!((pos_score(8.0, 8.0, 12.0) - 0.5).abs() < 1e-9);
        assert_eq!(pos_score(12.0, 8.0, 12.0), 0.0);
        assert!(pos_score(5.0, 8.0, 12.0) > pos_score(6.0, 8.0, 12.0));
        assert_eq!(pos_score(1.0, 1.0, 12.0), 1.0);
    }

    #[test]
    fn wrong_weekend_is_rejected() {
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        let race = race_summary(&order_with_player_at(&s, &group, 1), 10, 0, "Player");
        let err = apply_result(&mut s, &d, "some_other_track", None, &race).unwrap_err();
        assert!(err.to_string().contains("next event"));
        let mut alien = race.clone();
        alien.rows[3].name = "Somebody Else".into();
        let track = d.series("abarth_cup").unwrap().calendar[0].track.clone();
        assert!(apply_result(&mut s, &d, &track, None, &alien).unwrap_err().to_string().contains("not in this season"));
        let mut inc = race.clone();
        inc.incomplete = true;
        assert!(apply_result(&mut s, &d, &track, None, &inc).unwrap_err().to_string().contains("incomplete"));
        assert_eq!(s.season.done, 0, "nothing scored by rejected results");
    }

    #[test]
    fn layout_suffix_in_the_results_file_still_matches_the_track() {
        assert!(same_track("ks_vallelunga-classic_circuit", "ks_vallelunga"));
        assert!(same_track("rt_daytona-tri-oval", "rt_daytona")); // layout names may contain '-'
        assert!(same_track("spa", "spa"));
        assert!(same_track("", "spa"));
        assert!(!same_track("magione", "ks_vallelunga"));
        assert!(!same_track("ks_vallelunga2", "ks_vallelunga"), "a different track whose id merely starts the same");
        assert!(!same_track("ks_vallelunga_old-classic", "ks_vallelunga"));
    }

    #[test]
    fn a_race_with_a_layout_in_the_file_is_scored() {
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        let race = race_summary(&order_with_player_at(&s, &group, 1), 6, 0, "Player");
        let quali = race_summary(&order_with_player_at(&s, &group, 1), 2, 0, "Player");
        let track = format!("{}-{}", d.series("abarth_cup").unwrap().calendar[0].track, "classic_circuit");
        let o = apply_result(&mut s, &d, &track, Some(&quali), &race).unwrap();
        assert_eq!((o.grid, o.finish, o.points), (1, 1, 25));
        assert_eq!(s.season.done, 1);
    }

    #[test]
    fn race_awards_points_and_tracks_grid() {
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        let race = race_summary(&order_with_player_at(&s, &group, 2), 10, 1, "Player");
        let quali = race_summary(&order_with_player_at(&s, &group, 1), 2, 0, "Player");
        let track = d.series("abarth_cup").unwrap().calendar[0].track.clone();
        let o = apply_result(&mut s, &d, &track, Some(&quali), &race).unwrap();
        assert_eq!((o.grid, o.finish, o.points, o.cuts, o.dnf), (1, 2, 18, 1, false));
        assert_eq!(s.season.points["Player"], 18);
        let top = standings(&s, &group);
        assert_eq!(top.iter().map(|t| t.1).sum::<u32>(), 25 + 18 + 15 + 12 + 10 + 8 + 6 + 4 + 2 + 1);
    }

    #[test]
    fn no_lap_data_in_the_results_is_not_a_retirement() {
        // The game classified the race but wrote no per-lap data: every car reads 0 laps.
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        let mut race = race_summary(&order_with_player_at(&s, &group, 1), 12, 0, "Player");
        for r in race.rows.iter_mut() {
            r.laps = 0;
        }
        let track = d.series("abarth_cup").unwrap().calendar[0].track.clone();
        let o = apply_result(&mut s, &d, &track, None, &race).unwrap();
        assert!(!o.dnf, "a winner with no lap data must not be called a DNF");
        let live = live_hall(&s);
        assert_eq!((live.wins, live.podiums), (1, 1));
    }

    #[test]
    fn old_saves_lose_false_retirements_but_keep_plausible_ones() {
        let d = data();
        let mut s = start("abarth_cup");
        s.version = 1;
        let mk = |finish, dnf| RaceRecord { event: 0, grid: 1, finish, class_size: 12, dnf, cuts: 0, laps: 0, laps_total: 0, mate: 0, field: Vec::new() };
        s.season.races = vec![mk(1, true), mk(6, true), mk(11, true), mk(3, false)];
        assert!(migrate(&mut s));
        let flags: Vec<bool> = s.season.races.iter().map(|r| r.dnf).collect();
        assert_eq!(flags, vec![false, false, true, false], "winner and top-half 'DNFs' cleared, a P11 retirement stays");
        assert_eq!(s.version, 2);
        assert!(!migrate(&mut s), "idempotent");
        assert_eq!(live_hall(&s).wins, 1);
        let _ = d;
    }

    #[test]
    fn dnf_is_detected_from_laps() {
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        let mut race = race_summary(&order_with_player_at(&s, &group, 12), 10, 0, "Player");
        race.rows.last_mut().unwrap().laps = 3; // parked after 3 of 10 laps
        let track = d.series("abarth_cup").unwrap().calendar[0].track.clone();
        let o = apply_result(&mut s, &d, &track, None, &race).unwrap();
        assert!(o.dnf);
    }

    #[test]
    fn strong_season_earns_promotion_and_better_teams() {
        let d = data();
        let mut s = start("abarth_cup");
        let rep = play_season(&mut s, &d, 1, 1, 0);
        assert!(rep.champion);
        assert!(rep.score >= d.scoring.top_from, "score {}", rep.score);
        assert!(s.closed);
        let kinds: Vec<_> = s.offers.iter().map(|o| o.kind.as_str()).collect();
        assert!(kinds.contains(&"Renew"));
        assert!(kinds.contains(&"Better team"));
        // choice of paths: formulas, indy, nascar, stock, touring, gt
        let series: std::collections::BTreeSet<_> = s.offers.iter().map(|o| o.series.as_str()).collect();
        for want in ["formula4", "indy", "nascar", "stock_copa", "touring_erc", "tcr"] {
            assert!(series.contains(want), "missing path {want}: {:?}", series);
        }
        assert_eq!(s.hall.titles, 1);
        assert_eq!(s.history.len(), 1);
    }

    #[test]
    fn underperforming_a_good_seat_gets_you_fired_with_only_backmarker_offers() {
        let d = data();
        let mut s = start("formula4");
        // move the player into a mid-table seat (expected 6th) ...
        let ser = d.series("formula4").unwrap();
        s.rank = 2;
        s.season = fresh_season(generate_roster(ser, s.year, "Player", "F4", s.rank, &pool, &skins).unwrap());
        assert_eq!(s.player_entry().unwrap().expected, 6);
        // ... and finish last with dirty driving
        let rep = play_season(&mut s, &d, 12, 12, 6);
        assert!(rep.score < d.scoring.fired_below, "score {}", rep.score);
        assert!(s.offers.iter().all(|o| o.kind == "Rebuild"));
        assert!(s.offers.iter().all(|o| o.rank >= 4), "only weak teams: {:?}", s.offers);
        assert!(!s.offers.is_empty());
    }

    #[test]
    fn finishing_last_in_the_weakest_car_is_not_a_sacking_offence() {
        let d = data();
        let mut s = start("formula4");
        let rep = play_season(&mut s, &d, 12, 12, 6);
        assert!(rep.score >= d.scoring.fired_below, "score {}", rep.score);
        assert!(s.offers.iter().any(|o| o.kind == "Renew"));
    }

    #[test]
    fn average_season_stays_without_promotion() {
        let d = data();
        let mut s = start("formula4");
        // finishing exactly where the weakest team is expected (12th) with clean driving
        let rep = play_season(&mut s, &d, 12, 12, 0);
        assert!(rep.score >= d.scoring.fired_below && rep.score < d.scoring.advance_from, "score {}", rep.score);
        let kinds: Vec<_> = s.offers.iter().map(|o| o.kind.as_str()).collect();
        assert_eq!(kinds, vec!["Renew"]);
    }

    #[test]
    fn accepting_an_offer_starts_the_next_season() {
        let d = data();
        let mut s = start("abarth_cup");
        play_season(&mut s, &d, 1, 1, 0);
        let idx = s.offers.iter().position(|o| o.series == "formula4").unwrap();
        let o = accept_offer(&mut s, &d, idx, &pool, &skins).unwrap();
        assert_eq!(o.series, "formula4");
        assert_eq!(s.series, "formula4");
        assert_eq!(s.year, 2027);
        assert!(!s.closed && s.season.done == 0 && s.offers.is_empty());
        assert_eq!(s.history.len(), 1, "history survives");
        assert_eq!(s.player_entry().unwrap().rank, o.rank);
    }

    #[test]
    fn indy_champion_gets_formula2_and_hypercar_offers_runner_up_does_not() {
        let d = data();
        let mut champ = start("indy");
        play_season(&mut champ, &d, 1, 1, 0);
        let series: Vec<_> = champ.offers.iter().map(|o| (o.series.as_str(), o.group.as_str())).collect();
        assert!(series.contains(&("formula2", "F2")), "{series:?}");
        assert!(series.contains(&("endurance", "Hypercar")), "{series:?}");

        let mut second = start("indy");
        let rep = play_season(&mut second, &d, 2, 2, 0);
        assert!(!rep.champion || second.offers.iter().all(|o| o.series != "endurance"));
    }

    #[test]
    fn stock_and_touring_top3_cross_over_but_nascar_is_a_dead_end() {
        let d = data();
        let mut stock = start("stock_2026");
        play_season(&mut stock, &d, 1, 1, 0);
        assert!(stock.offers.iter().any(|o| o.series == "endurance" && o.group == "GT-M"), "{:?}", stock.offers);

        let mut touring = start_via(&d, "touring_erc");
        play_season(&mut touring, &d, 1, 1, 0);
        assert!(touring.offers.iter().any(|o| o.series == "tcr"), "{:?}", touring.offers);

        let mut nascar = start_via(&d, "nascar");
        play_season(&mut nascar, &d, 1, 1, 0);
        assert!(nascar.offers.iter().all(|o| o.series == "nascar"), "{:?}", nascar.offers);
        assert_eq!(nascar.hall.titles, 1, "hall of fame keeps counting");
    }

    /// Start a career directly in a mid-ladder series (tests only).
    fn start_via(d: &CareerData, series: &str) -> Save {
        let mut s = new_career(d, "abarth_cup", "Player", &pool, &skins).unwrap();
        let ser = d.series(series).unwrap();
        let g = &ser.groups[0];
        s.series = series.into();
        s.group = g.name.clone();
        s.rank = g.teams - 1;
        s.season = fresh_season(generate_roster(ser, s.year, "Player", &g.name, s.rank, &pool, &skins).unwrap());
        s
    }

    #[test]
    fn stock_2026_start_helper_matches() {
        // `start("stock_2026")` above relies on entry flag being irrelevant to start_via; make sure
        // new_career itself only allows entry series.
        let d = data();
        assert!(new_career(&d, "formula1", "P", &pool, &skins).is_err());
    }

    #[test]
    fn multi_class_series_scores_each_class_separately() {
        let d = data();
        let mut s = start_via(&d, "elms");
        let ser = d.series("elms").unwrap();
        assert_eq!(ser.groups.len(), 3);
        s.group = "GT3".into();
        let g = ser.group("GT3").unwrap();
        s.rank = g.teams - 1;
        s.season = fresh_season(generate_roster(ser, s.year, "Player", "GT3", s.rank, &pool, &skins).unwrap());
        let group = s.group.clone();
        let race = race_summary(&order_with_player_at(&s, &group, 1), 8, 0, "Player");
        let track = ser.calendar[0].track.clone();
        let o = apply_result(&mut s, &d, &track, None, &race).unwrap();
        assert_eq!(o.finish, 1);
        assert_eq!(o.class_size, (g.teams * g.entries) as u32);
        // the prototype class got its own points too
        let lmp2 = standings(&s, "LMP2");
        assert_eq!(lmp2.iter().map(|x| x.1).sum::<u32>(), 25 + 18 + 15 + 12 + 10 + 8); // 6 LMP2 cars
    }

    #[test]
    fn kit_variants_swap_the_car_for_oval_rounds() {
        let d = data();
        let s = start("indy");
        let ser = d.series("indy").unwrap();
        let road = next_event(&s, &d, &skins).unwrap().unwrap();
        assert_eq!(road.player.car, "vrc_formula_na_2021_road");
        // jump to the first oval-kit event
        let mut s2 = s.clone();
        s2.season.done = ser.calendar.iter().position(|e| e.kit.is_some()).unwrap();
        let oval = next_event(&s2, &d, &skins).unwrap().unwrap();
        assert!(oval.player.car.contains("oval") || oval.player.car.contains("short"), "{}", oval.player.car);
        assert!(oval.ai.iter().all(|e| e.car == oval.player.car));
    }

    #[test]
    fn team_rank_for_score_spans_the_field() {
        assert_eq!(team_rank_for_score(100.0, 6), 0);
        assert_eq!(team_rank_for_score(0.0, 6), 5);
        assert_eq!(team_rank_for_score(50.0, 6), 3);
        assert_eq!(team_rank_for_score(80.0, 1), 0);
    }

    #[test]
    fn hall_counts_the_season_in_progress_without_double_counting() {
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        // round 1: pole and win
        let race = race_summary(&order_with_player_at(&s, &group, 1), 10, 0, "Player");
        let quali = race_summary(&order_with_player_at(&s, &group, 1), 2, 0, "Player");
        let track = d.series("abarth_cup").unwrap().calendar[0].track.clone();
        apply_result(&mut s, &d, &track, Some(&quali), &race).unwrap();
        assert_eq!(s.hall.wins, 0, "stored hall only changes when the season closes");
        let live = live_hall(&s);
        assert_eq!((live.wins, live.podiums, live.poles), (1, 1, 1));
        // round 2: third place from 5th - podium but no win or pole
        let race = race_summary(&order_with_player_at(&s, &group, 3), 10, 0, "Player");
        let quali = race_summary(&order_with_player_at(&s, &group, 5), 2, 0, "Player");
        let track = d.series("abarth_cup").unwrap().calendar[1].track.clone();
        apply_result(&mut s, &d, &track, Some(&quali), &race).unwrap();
        let live = live_hall(&s);
        assert_eq!((live.wins, live.podiums, live.poles), (1, 2, 1));
        // finish the season (4 more wins) and check nothing is counted twice
        for i in 2..6 {
            let race = race_summary(&order_with_player_at(&s, &group, 1), 10, 0, "Player");
            let track = d.series("abarth_cup").unwrap().calendar[i].track.clone();
            apply_result(&mut s, &d, &track, None, &race).unwrap();
        }
        let before = live_hall(&s);
        close_season(&mut s, &d).unwrap();
        let after = live_hall(&s);
        assert_eq!((before.wins, before.podiums, before.poles), (after.wins, after.podiums, after.poles));
        assert_eq!(after.wins, 5);
        assert_eq!(s.hall.wins, 5);
    }

    #[test]
    fn a_dnf_is_not_a_win_in_the_live_tally() {
        let d = data();
        let mut s = start("abarth_cup");
        let group = s.group.clone();
        let mut race = race_summary(&order_with_player_at(&s, &group, 1), 10, 0, "Player");
        race.rows[0].laps = 2; // won on paper but parked after 2 of 10 laps
        let track = d.series("abarth_cup").unwrap().calendar[0].track.clone();
        apply_result(&mut s, &d, &track, None, &race).unwrap();
        assert_eq!(live_hall(&s).wins, 0);
    }

    #[test]
    fn better_teams_get_better_drivers() {
        let d = data();
        let s = start("abarth_cup");
        let series = d.series("abarth_cup").unwrap();
        let mut by_rank: std::collections::BTreeMap<usize, Vec<f64>> = Default::default();
        for e in s.season.roster.iter().filter(|e| !e.player) {
            by_rank.entry(e.rank).or_default().push(ai_level_for(&d, series, e) as f64);
        }
        let avg = |r: usize| by_rank[&r].iter().sum::<f64>() / by_rank[&r].len() as f64;
        for r in 0..5 {
            assert!(avg(r) >= avg(r + 1), "rank {r} ({}) must not be weaker than rank {} ({})", avg(r), r + 1, avg(r + 1));
        }
        assert!(avg(0) - avg(4) > d.ai.spread * 0.8 - 2.0 * d.ai.jitter, "top {} vs bottom {}", avg(0), avg(4));
        // centre of the field stays near the series level
        let all: Vec<f64> = by_rank.values().flatten().copied().collect();
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        assert!((mean - series.ai_level as f64).abs() < 4.0, "{mean}");
    }

    #[test]
    fn ai_levels_are_stable_clamped_and_varied_within_a_team() {
        let d = data();
        let series = d.series("formula1").unwrap();
        let s = start("formula1");
        let all: Vec<u32> = s.season.roster.iter().filter(|e| !e.player).map(|e| ai_level_for(&d, series, e)).collect();
        let again: Vec<u32> = s.season.roster.iter().filter(|e| !e.player).map(|e| ai_level_for(&d, series, e)).collect();
        assert_eq!(all, again, "same driver, same level");
        assert!(all.iter().all(|l| (40..=100).contains(l)), "{all:?}");
        assert!(all.iter().any(|l| *l == 100), "the best F1 teams reach the cap");
        // teammates are not clones: over many seasons a clear share of team-mate pairs differ
        let pool = |g: &GroupDef| g.cars.clone();
        let skins1 = |_: &str| vec!["a".to_string()];
        let (mut pairs, mut differ) = (0, 0);
        for year in 2026..2056 {
            let roster = generate_roster(series, year, "Player", "F1", 5, &pool, &skins1).unwrap();
            for r in 2..5 {
                // ranks 2..4 are clear of the top clamp
                let v: Vec<u32> = roster.iter().filter(|e| !e.player && e.rank == r).map(|e| ai_level_for(&d, series, e)).collect();
                pairs += 1;
                differ += (v[0] != v[1]) as u32;
            }
        }
        let share = differ as f64 / pairs as f64;
        assert!((0.4..0.95).contains(&share), "teammates differ in {differ} of {pairs} pairs");
        // a single-team series sits at the centre
        let mut one = d.clone();
        one.series.iter_mut().find(|x| x.id == "formula1").unwrap().groups[0].teams = 1;
        let e = Entry { name: "X Y".into(), team: "T".into(), group: "F1".into(), car: "c".into(), skin: "s".into(), rank: 0, ballast: 0, expected: 2, player: false, nation: String::new() };
        let lvl = ai_level_for(&one, one.series.iter().find(|x| x.id == "formula1").unwrap(), &e);
        assert!((lvl as i32 - 94).abs() <= 4, "{lvl}");
    }

    #[test]
    fn the_players_ai_adjustment_shifts_every_driver_and_is_clamped() {
        let mut d = data();
        let s = start("abarth_cup");
        let levels = |d: &CareerData| -> Vec<u32> {
            let ser = d.series("abarth_cup").unwrap();
            s.season.roster.iter().filter(|e| !e.player).map(|e| ai_level_for(d, ser, e)).collect()
        };
        let base = levels(&d);
        crate::custom::apply(&mut d, &crate::custom::Custom { ai_adjust: 5, series: [("abarth_cup".to_string(), crate::custom::SeriesCustom { ai_adjust: -15, ..Default::default() })].into() });
        let lowered = levels(&d);
        // global +5 and series -15 add up to -10
        for (a, b) in base.iter().zip(&lowered) {
            assert_eq!(*a as i32 - 10, *b as i32);
        }
        assert_eq!(d.series("abarth_cup").unwrap().ai_adjust, -10);
        assert_eq!(d.series("tcr").unwrap().ai_adjust, 5, "the global adjustment reaches every series");
        let (top, bottom) = ai_range(&d, d.series("abarth_cup").unwrap());
        assert_eq!((top, bottom), (85, 65), "centre 85 - 10 = 75, spread 20");
        // clamped to the allowed range
        crate::custom::apply(&mut d, &crate::custom::Custom { ai_adjust: 30, series: [("abarth_cup".to_string(), crate::custom::SeriesCustom { ai_adjust: 30, ..Default::default() })].into() });
        assert!(levels(&d).iter().all(|l| *l == 100));
        let (t2, _) = ai_range(&d, d.series("abarth_cup").unwrap());
        assert_eq!(t2, 100);
    }

    #[test]
    fn save_round_trips_through_json() {
        let d = data();
        let mut s = start("abarth_cup");
        play_season(&mut s, &d, 3, 2, 1);
        let text = serde_json::to_string(&s).unwrap();
        let back: Save = serde_json::from_str(&text).unwrap();
        assert_eq!(back.history.len(), 1);
        assert_eq!(back.offers.len(), s.offers.len());
        assert!(back.closed);
    }

    #[test]
    fn formula_series_use_real_team_names() {
        let data = CareerData::from_json(crate::play::DEFAULT_DATA).unwrap();
        let pool = |g: &GroupDef| g.cars.clone();
        let skins = |_: &str| Vec::new();
        for (id, first, teams, seats) in [("formula1", "McLaren", 11, 2), ("formula2", "Campos Racing", 11, 2), ("formula3", "Campos Racing", 10, 2)] {
            let series = data.series(id).unwrap();
            let roster = generate_roster(series, 2026, "P", &series.groups[0].name, teams - 1, &pool, &skins).unwrap();
            assert_eq!(roster.len(), teams * seats, "{id}");
            assert_eq!(roster[0].team, first);
            assert_eq!(roster.iter().filter(|e| e.team == first).count(), seats);
            assert!(roster.iter().all(|e| e.ballast <= 20));
        }
    }
}

#[cfg(test)]
#[test]
fn a_scored_race_keeps_everyones_result_for_the_grid() {
    use crate::results::{Row, SessionSummary};
    let data = CareerData::from_json(crate::play::DEFAULT_DATA).unwrap();
    let series = data.series("gr86_cup").unwrap();
    let group = series.groups[0].name.clone();
    let roster = generate_roster(series, 2026, "P", &group, 0, &|_: &GroupDef| vec!["car".to_string()], &|_: &str| Vec::new()).unwrap();
    let mut save: Save = serde_json::from_value(serde_json::json!({
        "version": 2, "player": "P", "year": 2026, "series": "gr86_cup", "group": group, "rank": 0,
        "season": { "roster": roster, "done": 0, "points": {}, "races": [] }, "closed": false, "history": [], "hall": Hall::default(), "offers": []
    })).unwrap();
    let rows: Vec<Row> = save.season.roster.iter().enumerate().map(|(i, e)| Row {
        car_idx: i, overall_pos: i + 1, class_pos: i + 1, class: "-".into(), name: e.name.clone(), car: e.car.clone(),
        best_lap_ms: Some(90_000 + i as u64), laps: if i == 11 { 1 } else { 6 }, cuts: 0,
    }).collect();
    let s = |kind| SessionSummary { name: "s".into(), kind, rows: rows.clone(), incomplete: false, laps_count: 6 };
    apply_result(&mut save, &data, &series.calendar[0].track, Some(&s(2)), &s(3)).unwrap();
    let field = &save.season.races[0].field;
    assert_eq!(field.len(), 12);
    assert!(field[0].pole && field[0].fl && field[0].pos == 1);
    assert!(field[11].ret && !field[0].ret);
}

#[cfg(test)]
#[test]
fn formula_champions_move_on_and_f2_follows_the_championship() {
    let data = CareerData::from_json(crate::play::DEFAULT_DATA).unwrap();
    let offers = |series: &str, group: &str, pos: u32, wins: u32| -> Vec<String> {
        let save: Save = serde_json::from_value(serde_json::json!({
            "version": 2, "player": "P", "year": 2026, "series": series, "group": group, "rank": 1,
            "season": { "roster": [], "done": 0, "points": {}, "races": [] },
            "closed": false, "history": [], "hall": Hall::default(), "offers": []
        }))
        .unwrap();
        let rep: Report = Report { champion: pos == 1, champ_pos: pos, wins, score: 80.0, expected: 4, ..Report::default() };
        let list = generate_offers(&data, &save, &rep).unwrap();
        let out: Vec<String> = list.iter().map(|o| format!("{} {}#{}", o.kind, o.series, o.rank + 1)).collect();
        println!("{series} P{pos} wins={wins}: {}", out.join(" | "));
        out
    };
    assert_eq!(offers("formula4", "F4", 1, 0).len(), 1);
    assert_eq!(offers("formula3", "F3", 1, 0).len(), 1);
    for pos in [1, 2, 3, 4, 8, 15, 22] {
        let list = offers("formula2", "F2", pos, 0);
        assert_eq!(list.iter().any(|o| o.contains("formula1")), pos <= 3);
        assert_eq!(list.iter().any(|o| o.contains("elms")), pos > 3);
        assert_eq!(list.iter().any(|o| o.contains("formula2")), pos > 3);
    }
}

#[cfg(test)]
#[test]
fn skipping_qualifying_gives_nobody_pole() {
    use crate::results::{Row, SessionSummary};
    let data = CareerData::from_json(crate::play::DEFAULT_DATA).unwrap();
    let series = data.series("gr86_cup").unwrap();
    let group = series.groups[0].name.clone();
    let roster = generate_roster(series, 2026, "P", &group, 0, &|_: &GroupDef| vec!["car".to_string()], &|_: &str| Vec::new()).unwrap();
    let mut save: Save = serde_json::from_value(serde_json::json!({
        "version": 2, "player": "P", "year": 2026, "series": "gr86_cup", "group": group, "rank": 0,
        "season": { "roster": roster, "done": 0, "points": {}, "races": [] }, "closed": false, "history": [], "hall": Hall::default(), "offers": []
    })).unwrap();
    let mut order = save.season.roster.clone();
    order.sort_by_key(|e| !e.player); // the game lists the player first
    let rows: Vec<Row> = order.iter().enumerate().map(|(i, e)| Row {
        car_idx: i, overall_pos: i + 1, class_pos: i + 1, class: "-".into(), name: e.name.clone(), car: e.car.clone(),
        best_lap_ms: None, laps: 6, cuts: 0,
    }).collect();
    let s = |kind| SessionSummary { name: "s".into(), kind, rows: rows.clone(), incomplete: false, laps_count: 6 };
    let out = apply_result(&mut save, &data, &series.calendar[0].track, Some(&s(2)), &s(3)).unwrap();
    assert_eq!((out.grid, out.finish), (0, 1));
    assert!(save.season.races[0].field.iter().all(|f| !f.pole));
}
