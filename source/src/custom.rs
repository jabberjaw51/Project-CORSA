//! The player's own choices of tracks and cars. Stored separately from the built-in series data
//! (career_custom.json next to the exe) so updating the app never loses them, and so the file can
//! be shared with a friend who has the same content.

use crate::career::{CareerData, EventDef, GroupDef, Save, SeriesDef};
use crate::catalog::{CarInfo, LayoutInfo, TrackInfo};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SeriesCustom {
    /// The player's own name for the series.
    #[serde(default)]
    pub name: Option<String>,
    /// Replaces the whole calendar of the series.
    #[serde(default)]
    pub calendar: Option<Vec<EventDef>>,
    /// Replaces the car list of a class (by class name).
    #[serde(default)]
    pub cars: BTreeMap<String, Vec<String>>,
    /// The car used by a kit (class name -> kit -> car id), e.g. Indy "oval".
    #[serde(default)]
    pub variants: BTreeMap<String, BTreeMap<String, String>>,
    /// Own team names: class -> team rank -> name.
    #[serde(default)]
    pub team_names: BTreeMap<String, BTreeMap<usize, String>>,
    /// Own driver names: class -> "rank:seat" -> name.
    #[serde(default)]
    pub driver_names: BTreeMap<String, BTreeMap<String, String>>,
    /// Own driver countries: class -> "rank:seat" -> country.
    #[serde(default)]
    pub driver_nations: BTreeMap<String, BTreeMap<String, String>>,
    /// Makes this series' AI stronger (+) or weaker (-), in AI-level points.
    #[serde(default)]
    pub ai_adjust: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Custom {
    #[serde(default)]
    pub series: BTreeMap<String, SeriesCustom>,
    /// Added to every series' AI level.
    #[serde(default)]
    pub ai_adjust: i32,
}

pub const AI_ADJUST_MAX: i32 = 30;

pub fn path() -> PathBuf {
    crate::play::exe_dir().join("career_custom.json")
}

pub fn load() -> Custom {
    fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(c: &Custom) -> Result<()> {
    let p = path();
    fs::write(&p, serde_json::to_string_pretty(c)?).with_context(|| format!("writing {}", p.display()))
}

/// Lay the player's choices over the series data.
pub fn apply(data: &mut CareerData, c: &Custom) {
    for s in data.series.iter_mut() {
        let own = c.series.get(&s.id).map(|x| x.ai_adjust).unwrap_or(0);
        s.ai_adjust = (c.ai_adjust + own).clamp(-2 * AI_ADJUST_MAX, 2 * AI_ADJUST_MAX);
    }
    for (sid, sc) in &c.series {
        let Some(series) = data.series.iter_mut().find(|s| s.id == *sid) else { continue };
        if let Some(name) = sc.name.as_ref().filter(|n| !n.trim().is_empty()) {
            series.name = name.clone();
        }
        if let Some(cal) = &sc.calendar {
            if !cal.is_empty() {
                series.calendar = cal.clone();
            }
        }
        for (class, kits) in &sc.variants {
            if let Some(g) = series.groups.iter_mut().find(|g| g.name == *class) {
                for (kit, car) in kits {
                    // only kits the series really has
                    if let Some(v) = g.variants.get_mut(kit) {
                        *v = car.clone();
                    }
                }
            }
        }
        for g in series.groups.iter_mut() {
            if let Some(own) = sc.team_names.get(&g.name) {
                let mut all: Vec<String> = (0..g.teams).map(|r| crate::career::team_name(sid, g, r)).collect();
                for (rank, name) in own {
                    if let Some(t) = all.get_mut(*rank) {
                        *t = name.clone();
                    }
                }
                g.team_names = all;
            }
            if let Some(own) = sc.driver_names.get(&g.name) {
                g.driver_names = own.clone();
            }
            if let Some(own) = sc.driver_nations.get(&g.name) {
                g.driver_nations = own.clone();
            }
        }
        for (class, cars) in &sc.cars {
            if cars.is_empty() {
                continue;
            }
            if let Some(g) = series.groups.iter_mut().find(|g| g.name == *class) {
                g.cars = cars.clone();
                g.cars_tags.clear();
            }
        }
    }
}

pub const MAX_ROUNDS: usize = 20;

/// A calendar edit must leave the rounds already driven this season untouched.
pub fn check_calendar(save: Option<&Save>, series_id: &str, current: &[EventDef], new: &[EventDef]) -> Result<()> {
    if new.is_empty() {
        bail!("a series needs at least one round");
    }
    if new.len() > MAX_ROUNDS {
        bail!("at most {MAX_ROUNDS} rounds per season");
    }
    if let Some(s) = save {
        if s.series == series_id && !s.closed {
            let done = s.season.done;
            if new.len() < done || (0..done).any(|i| new[i] != current[i]) {
                bail!("the {done} round(s) already driven this season can't be changed (changes apply from the next season, or to the rounds still to come)");
            }
        }
    }
    Ok(())
}

pub fn calendar_of<'a>(data: &'a CareerData, series_id: &str) -> Result<&'a [EventDef]> {
    Ok(&data.series(series_id).map_err(|e| anyhow!("{e}"))?.calendar)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AdaptReport {
    pub series_touched: usize,
    pub tracks_fixed: usize,
    pub layouts_fixed: usize,
    pub cars_fixed: usize,
}

fn best_layout(layouts: &[LayoutInfo]) -> String {
    if layouts.is_empty() {
        return String::new();
    }
    let score = |l: &LayoutInfo| -> i32 {
        let id = l.id.to_lowercase();
        let name = l.name.to_lowercase();
        let mut s = 0;
        if id == "gp" || id == "layout_gp" || name.ends_with(" gp") || name.contains("grand prix") {
            s += 100;
        }
        if id.contains("f1") || id.contains("international") || id.contains("full") {
            s += 70;
        }
        if id.is_empty() {
            s += 50;
        }
        if id.contains("short") || id.contains("club") || id.contains("drift") || id.contains("drag") || id.contains("reverse") || id.contains("2way") {
            s -= 60;
        }
        if let Some(m) = l.length_m {
            if (2200.0..=7500.0).contains(&m) {
                s += 30;
            }
        }
        s
    };
    layouts
        .iter()
        .max_by(|a, b| score(a).cmp(&score(b)).then_with(|| a.id.cmp(&b.id)))
        .map(|l| l.id.clone())
        .unwrap_or_default()
}

fn track_tokens(id: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "ks", "rt", "vhe", "mdd", "acu", "rj", "jr", "chq", "lilski", "fw", "gp", "gp21",
        "f1", "track", "circuit", "park", "speedway", "raceway", "international", "2017",
        "2019", "2020", "2021", "2022", "2023", "2024", "2025", "2026", "1992",
    ];
    id.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3 && !STOP.contains(w) && !w.chars().all(|c| c.is_ascii_digit()))
        .map(String::from)
        .collect()
}

fn is_circuit_track(t: &TrackInfo) -> bool {
    let hay = format!("{} {} {}", t.id, t.name, t.tags.join(" ")).to_lowercase();
    if ["drift", "drag", "kart", "freeroam", "traffic", "shutoko", "touge", "rally", "hillclimb", "parking", "skidpad"]
        .iter()
        .any(|bad| hay.contains(bad))
    {
        return false;
    }
    t.layouts.iter().any(|l| l.length_m.map(|m| (1500.0..=10000.0).contains(&m)).unwrap_or(true))
}

fn pick_replacement_track(wanted_id: &str, tracks: &[TrackInfo], used: &BTreeSet<String>) -> Option<(String, String)> {
    let tokens = track_tokens(wanted_id);
    if !tokens.is_empty() {
        let mut best: Option<(i32, &TrackInfo)> = None;
        for t in tracks {
            let hay = format!("{} {} {}", t.id, t.name, t.city).to_lowercase();
            let hits = tokens.iter().filter(|tok| hay.contains(tok.as_str())).count() as i32;
            if hits == 0 {
                continue;
            }
            let mut sc = hits * 100;
            if !used.contains(&t.id) {
                sc += 40;
            }
            if is_circuit_track(t) {
                sc += 25;
            }
            if t.id.starts_with("ks_") {
                sc += 10;
            }
            if best.map(|(bs, _)| sc > bs).unwrap_or(true) {
                best = Some((sc, t));
            }
        }
        if let Some((_, t)) = best {
            return Some((t.id.clone(), best_layout(&t.layouts)));
        }
    }
    // Fallback: pick an installed real circuit not yet used in this calendar (prefer Kunos tracks first).
    let mut cands: Vec<&TrackInfo> = tracks.iter().filter(|t| !used.contains(&t.id) && is_circuit_track(t)).collect();
    if cands.is_empty() {
        cands = tracks.iter().filter(|t| !used.contains(&t.id)).collect();
    }
    if cands.is_empty() {
        cands = tracks.iter().collect();
    }
    cands.sort_by_key(|t| (if t.id.starts_with("ks_") { 0 } else { 1 }, t.id.clone()));
    cands.first().map(|t| (t.id.clone(), best_layout(&t.layouts)))
}

fn car_keywords(series_id: &str, group_name: &str, g: &GroupDef) -> (Vec<&'static str>, Option<(f64, f64)>, usize) {
    let gn = group_name.to_lowercase();
    match (series_id, gn.as_str()) {
        ("abarth_cup", _) => (vec!["abarth", "500", "assetto_corse"], Some((140.0, 260.0)), 1),
        ("gr86_cup", _) => (vec!["gr86", "gt86", "brz", "mx5", "miata", "cup"], Some((150.0, 280.0)), 1),
        ("formula4", _) => (vec!["formula_4", "formula4", "f4", "tatuus", "fa01", "formula_abarth"], Some((140.0, 250.0)), 1),
        ("formula3", _) => (vec!["formula_3", "formula3", "f3", "gp3", "dallara"], Some((220.0, 420.0)), 1),
        ("formula2", _) => (vec!["formula_2", "formula2", "f2", "gp2"], Some((500.0, 720.0)), 1),
        ("formula1", _) => (vec!["formula_1", "formula1", "formula_hybrid", "f1", "sf15", "sf70", "f2004", "exos"], Some((700.0, 1100.0)), 1),
        ("indy", _) => (vec!["indy", "formula_na", "ir18", "dw12"], Some((600.0, 850.0)), 1),
        ("nascar", _) => (vec!["nascar", "hyperion", "cup_car", "stock"], Some((550.0, 850.0)), 1),
        ("stock_copa", _) => (vec!["montana", "copa", "stock"], Some((250.0, 450.0)), 1),
        ("stock_2026", _) => (vec!["stockcar", "stock_car", "stock_20", "stock"], Some((400.0, 650.0)), 3),
        ("touring_erc", _) => (vec!["btcc", "supertouring", "touring", "wtcc", "dtm", "155", "e30"], Some((240.0, 450.0)), 6),
        ("tcr", _) => (vec!["tcr", "wtcr", "cupra", "rs3", "elantra", "touring"], Some((280.0, 400.0)), 4),
        (_, "gt3") => (vec!["gt3"], Some((450.0, 650.0)), 8),
        (_, "gt-m") => (vec!["gtm", "gt-m", "gt3", "gte", "gt2"], Some((450.0, 650.0)), 8),
        (_, "lmp3") => (vec!["lmp3", "px320", "ligier", "prototype"], Some((400.0, 520.0)), 2),
        (_, "lmp2") => (vec!["lmp2", "oreca", "loire", "prototype"], Some((500.0, 650.0)), 2),
        (_, "hypercar") => (vec!["hypercar", "lmdh", "lmh", "lmp1", "919", "ts040", "r18", "prototype"], Some((620.0, 1050.0)), 6),
        _ => {
            let max_c = g.cars.len().clamp(1, 8);
            (vec!["race", "cup", "gt"], None, max_c)
        }
    }
}

fn pick_replacement_cars(series: &SeriesDef, g: &GroupDef, cars: &[CarInfo], existing: &[String]) -> Vec<String> {
    let valid: Vec<&CarInfo> = cars.iter().filter(|c| c.skins > 0 && c.variant_of.is_none()).collect();
    if valid.is_empty() {
        return Vec::new();
    }
    let (keywords, bhp_range, target_count) = car_keywords(&series.id, &g.name, g);
    let mut out: Vec<String> = existing.to_vec();
    let want_total = target_count.max(out.len()).min(12);

    let mut scored: Vec<(i32, &CarInfo)> = valid
        .iter()
        .filter(|c| !out.contains(&c.id))
        .map(|c| {
            let hay = format!("{} {} {} {} {}", c.id, c.name, c.brand, c.class, c.tags.join(" ")).to_lowercase();
            let mut sc = 0i32;
            for (idx, kw) in keywords.iter().enumerate() {
                if hay.contains(kw) {
                    sc += (80 - (idx as i32 * 6)).max(25);
                }
            }
            for tag in &g.cars_tags {
                let t = tag.trim_start_matches('#').to_lowercase();
                if !t.is_empty() && hay.contains(&t) {
                    sc += 60;
                }
            }
            if c.class.eq_ignore_ascii_case("race") || hay.contains("#race") || hay.contains("race") {
                sc += 12;
            }
            if ["traffic", "drift", "police", "bus", "truck", "kart", "mower"].iter().any(|b| hay.contains(b)) {
                sc -= 120;
            }
            if let (Some((lo, hi)), Some(bhp)) = (bhp_range, c.bhp) {
                if (lo..=hi).contains(&bhp) {
                    sc += 18;
                }
            }
            if c.id.starts_with("ks_") {
                sc += 8;
            }
            (sc, *c)
        })
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    for (sc, c) in scored.iter() {
        if out.len() >= want_total {
            break;
        }
        // If we already have some valid cars in a multi-car class, only add strong matches.
        if !out.is_empty() && *sc < 25 {
            break;
        }
        out.push(c.id.clone());
    }
    if out.is_empty() {
        if let Some((_, c)) = scored.first() {
            out.push(c.id.clone());
        }
    }
    out
}

/// Automatically adapts missing tracks, layouts, and cars to what is actually installed on this PC.
/// Saves overrides to `custom` without overwriting items that are already installed and valid.
pub fn auto_adapt(
    data: &CareerData,
    custom: &mut Custom,
    save: Option<&Save>,
    tracks: &[TrackInfo],
    cars: &[CarInfo],
    only_series: Option<&str>,
) -> AdaptReport {
    let mut rep = AdaptReport::default();
    let valid_cars: BTreeSet<&str> = cars.iter().filter(|c| c.skins > 0).map(|c| c.id.as_str()).collect();
    let track_map: BTreeMap<&str, &TrackInfo> = tracks.iter().map(|t| (t.id.as_str(), t)).collect();

    for s in &data.series {
        if let Some(only) = only_series {
            if s.id != only {
                continue;
            }
        }
        let locked = save.filter(|sv| sv.series == s.id && !sv.closed).map(|sv| sv.season.done).unwrap_or(0);
        let mut touched = false;

        // 1. Adapt calendar (only unlocked rounds).
        if !tracks.is_empty() {
            let mut new_cal = s.calendar.clone();
            let mut used: BTreeSet<String> = new_cal.iter().map(|e| e.track.clone()).collect();
            let mut cal_changed = false;
            for (i, ev) in new_cal.iter_mut().enumerate() {
                if i < locked {
                    continue;
                }
                if let Some(t) = track_map.get(ev.track.as_str()) {
                    let layout_ok = t.layouts.iter().any(|l| l.id == ev.layout);
                    if !layout_ok {
                        ev.layout = best_layout(&t.layouts);
                        rep.layouts_fixed += 1;
                        cal_changed = true;
                    }
                } else if let Some((tid, lid)) = pick_replacement_track(&ev.track, tracks, &used) {
                    ev.track = tid.clone();
                    ev.layout = lid;
                    ev.kit = None;
                    used.insert(tid);
                    rep.tracks_fixed += 1;
                    cal_changed = true;
                }
            }
            if cal_changed {
                custom.series.entry(s.id.clone()).or_default().calendar = Some(new_cal);
                touched = true;
            }
        }

        // 2. Adapt cars per class.
        if !valid_cars.is_empty() {
            for g in s.groups.iter().filter(|g| !g.cars.iter().any(|c| crate::career::is_unset_car(c))) {
                let norm = |t: &str| t.trim_start_matches('#').to_lowercase();
                let current_ids: Vec<String> = if !g.cars.is_empty() {
                    g.cars.clone()
                } else {
                    cars.iter()
                        .filter(|c| c.variant_of.is_none() && !g.cars_tags.is_empty())
                        .filter(|c| g.cars_tags.iter().all(|t| c.tags.iter().any(|x| norm(x) == norm(t))))
                        .map(|c| c.id.clone())
                        .collect()
                };
                let installed: Vec<String> = current_ids.iter().filter(|id| valid_cars.contains(id.as_str())).cloned().collect();
                let had_missing = installed.len() < current_ids.len() || installed.is_empty();
                if had_missing {
                    let chosen = pick_replacement_cars(s, g, cars, &installed);
                    if !chosen.is_empty() {
                        custom.series.entry(s.id.clone()).or_default().cars.insert(g.name.clone(), chosen);
                        rep.cars_fixed += 1;
                        touched = true;
                    }
                }
            }
        }

        if touched {
            rep.series_touched += 1;
        }
    }
    rep
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::career::CareerData;

    fn data() -> CareerData {
        CareerData::from_json(crate::play::DEFAULT_DATA).unwrap()
    }
    fn ev(track: &str, layout: &str) -> EventDef {
        EventDef { track: track.into(), layout: layout.into(), kit: None }
    }

    #[test]
    fn a_chosen_kit_car_replaces_only_existing_kits() {
        let mut d = CareerData::from_json(crate::play::DEFAULT_DATA).unwrap();
        let c: Custom = serde_json::from_str(r#"{"series":{"indy":{"variants":{"Indy":{"oval":"x_oval","nope":"y"}}}}}"#).unwrap();
        apply(&mut d, &c);
        let g = &d.series("indy").unwrap().groups[0];
        assert_eq!(g.variants["oval"], "x_oval");
        assert!(!g.variants.contains_key("nope"));
    }

    #[test]
    fn custom_choices_replace_calendar_and_cars_and_survive_a_json_round_trip() {
        let mut d = data();
        let mut c = Custom::default();
        let sc = c.series.entry("gt3".into()).or_default();
        sc.calendar = Some(vec![ev("monza", ""), ev("spa", "")]);
        sc.cars.insert("GT3".into(), vec!["car_a".into(), "car_b".into()]);
        let text = serde_json::to_string(&c).unwrap();
        let back: Custom = serde_json::from_str(&text).unwrap();
        apply(&mut d, &back);
        let s = d.series("gt3").unwrap();
        assert_eq!(s.calendar.len(), 2);
        assert_eq!(s.groups[0].cars, vec!["car_a", "car_b"]);
        assert!(s.groups[0].cars_tags.is_empty(), "an explicit list replaces the tag query");
        // untouched series keep their defaults; unknown ids are ignored
        assert_eq!(d.series("tcr").unwrap().calendar.len(), 6);
        let mut c2 = Custom::default();
        c2.series.insert("nope".into(), SeriesCustom::default());
        apply(&mut d, &c2);
    }

    #[test]
    fn empty_overrides_do_not_wipe_the_defaults() {
        let mut d = data();
        let mut c = Custom::default();
        let sc = c.series.entry("gt3".into()).or_default();
        sc.calendar = Some(vec![]);
        sc.cars.insert("GT3".into(), vec![]);
        apply(&mut d, &c);
        assert_eq!(d.series("gt3").unwrap().calendar.len(), 6);
        assert_eq!(d.series("gt3").unwrap().groups[0].cars_tags, vec!["FIA GT3"]);
    }

    #[test]
    fn rounds_already_driven_are_locked_future_rounds_are_editable() {
        let d = data();
        let cur = d.series("abarth_cup").unwrap().calendar.clone();
        let mut save = crate::career::new_career(&d, "abarth_cup", "P", &|g| g.cars.clone(), &|_| vec!["s".into()]).unwrap();
        // nothing driven yet: anything goes
        assert!(check_calendar(Some(&save), "abarth_cup", &cur, &[ev("monza", "")]).is_ok());
        save.season.done = 2;
        // changing round 3+ is fine, also adding rounds
        let mut ok = cur.clone();
        ok[3] = ev("monza", "");
        ok.push(ev("spa", ""));
        assert!(check_calendar(Some(&save), "abarth_cup", &cur, &ok).is_ok());
        // changing a driven round, or cutting the calendar below the driven rounds, is refused
        let mut bad = cur.clone();
        bad[1] = ev("monza", "");
        assert!(check_calendar(Some(&save), "abarth_cup", &cur, &bad).unwrap_err().to_string().contains("already driven"));
        assert!(check_calendar(Some(&save), "abarth_cup", &cur, &cur[..1]).is_err());
        // another series, or a finished season, is unrestricted
        assert!(check_calendar(Some(&save), "gt3", &cur, &bad).is_ok());
        save.closed = true;
        assert!(check_calendar(Some(&save), "abarth_cup", &cur, &bad).is_ok());
        // limits
        assert!(check_calendar(None, "gt3", &cur, &[]).is_err());
        let many: Vec<EventDef> = (0..21).map(|_| ev("spa", "")).collect();
        assert!(check_calendar(None, "gt3", &cur, &many).is_err());
    }

    #[test]
    fn auto_adapt_replaces_missing_cars_tracks_and_layouts_with_installed_ones() {
        let mut d = data();
        let mut c = Custom::default();
        let tracks = vec![
            TrackInfo {
                id: "ks_vallelunga".into(),
                name: "Vallelunga".into(),
                country: "Italy".into(),
                city: "".into(),
                author: String::new(),
                url: String::new(),
                year: None,
                description: String::new(),
                category: "world".into(),
                tags: vec!["circuit".into()],
                layouts: vec![LayoutInfo { id: "gp".into(), name: "Vallelunga GP".into(), length_m: Some(4085.0), pitboxes: Some(24), width: String::new(), description: String::new(), url: String::new() }],
                created_ts: 0,
                is_new: false,
            },
            TrackInfo {
                id: "ks_monza66".into(),
                name: "Monza".into(),
                country: "Italy".into(),
                city: "".into(),
                author: String::new(),
                url: String::new(),
                year: None,
                description: String::new(),
                category: "world".into(),
                tags: vec!["circuit".into()],
                layouts: vec![LayoutInfo { id: String::new(), name: "Monza".into(), length_m: Some(5793.0), pitboxes: Some(24), width: String::new(), description: String::new(), url: String::new() }],
                created_ts: 0,
                is_new: false,
            },
        ];
        let cars = vec![
            CarInfo {
                id: "ks_toyota_gt86".into(),
                name: "Toyota GT86".into(),
                brand: "Toyota".into(),
                raw_brand: "Toyota".into(),
                extra_brands: vec![],
                class: "GT4 / Cup".into(),
                raw_class: "race".into(),
                tags: vec!["cup".into()],
                year: Some(2015),
                author: "Kunos".into(),
                url: String::new(),
                country: "Japan".into(),
                bhp: Some(200.0),
                weight_kg: Some(1200.0),
                skin: "00_red".into(),
                skins: 3,
                badge_ok: true,
                is_traffic: false,
                is_encrypted: false,
                variant_of: None,
                created_ts: 0,
            },
        ];
        let rep = auto_adapt(&d, &mut c, None, &tracks, &cars, Some("gr86_cup"));
        assert_eq!(rep.series_touched, 1);
        assert!(rep.cars_fixed >= 1);
        assert!(rep.layouts_fixed >= 1);
        assert!(rep.tracks_fixed >= 1);
        apply(&mut d, &c);
        let s = d.series("gr86_cup").unwrap();
        assert_eq!(s.groups[0].cars, vec!["ks_toyota_gt86"]);
        assert!(s.calendar.iter().all(|e| e.track == "ks_vallelunga" || e.track == "ks_monza66"));
    }
}
