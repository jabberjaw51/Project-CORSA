//! Reading AC's race_out.json (written to Documents/Assetto Corsa/out/ after a weekend).
//!
//! Layout confirmed against a real file (v0.2 test, Spa, 12 cars):
//!   players[]  : {name, car, skin}                       (index = car index)
//!   sessions[] : {name, type 1=practice 2=qualify 3=race, duration, lapsCount,
//!                 bestLaps[{car,lap,time}], laps[{car,lap,time,cuts,sectors[],tyre}],
//!                 lapstotal[per car], raceResult[] (race only)}
//! `raceResult` lists car indices in finishing order (the player is car 0 like any other).
//! A `-1` entry means "not classified": the session was exited before everyone finished
//! (seen when quitting from the pit box). Such a result is flagged `incomplete`.
//! Confirmed against two real files (one early exit, one full finish).

use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub car_idx: usize,
    pub overall_pos: usize,
    pub class_pos: usize,
    pub class: String,
    pub name: String,
    pub car: String,
    pub best_lap_ms: Option<u64>,
    pub laps: usize,
    pub cuts: u64,
}

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub name: String,
    pub kind: u64,
    pub rows: Vec<Row>,
    /// True when raceResult contained -1 (session left before it finished).
    pub incomplete: bool,
    /// Scheduled race laps (`lapsCount`; 0 for timed sessions).
    pub laps_count: u64,
}

fn fmt_ms(ms: u64) -> String {
    format!("{}:{:02}.{:03}", ms / 60000, (ms / 1000) % 60, ms % 1000)
}

pub fn summarize(v: &Value, class_of: &dyn Fn(&str) -> String) -> Vec<SessionSummary> {
    let players: Vec<(String, String)> = v
        .get("players")
        .and_then(|p| p.as_array())
        .map(|a| {
            a.iter()
                .map(|p| {
                    (
                        p.get("name").and_then(|x| x.as_str()).unwrap_or("?").to_string(),
                        p.get("car").and_then(|x| x.as_str()).unwrap_or("?").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    let mut out = Vec::new();
    let sessions = v.get("sessions").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    for s in sessions {
        let name = s.get("name").and_then(|x| x.as_str()).unwrap_or("?").to_string();
        let kind = s.get("type").and_then(|x| x.as_u64()).unwrap_or(0);
        let laps_count = s.get("lapsCount").and_then(|x| x.as_u64()).unwrap_or(0);

        let mut best: BTreeMap<usize, u64> = BTreeMap::new();
        if let Some(bl) = s.get("bestLaps").and_then(|x| x.as_array()) {
            for b in bl {
                if let (Some(c), Some(t)) = (
                    b.get("car").and_then(|x| x.as_u64()),
                    b.get("time").and_then(|x| x.as_u64()),
                ) {
                    // 0 or an absurd value is the game's way of saying "no time"
                    if t > 0 && t < 3_600_000 {
                        best.insert(c as usize, t);
                    }
                }
            }
        }

        // Laps completed per car: `lapstotal` when it has data, else count `laps[]`.
        let mut lap_count: BTreeMap<usize, usize> = BTreeMap::new();
        let mut cuts: BTreeMap<usize, u64> = BTreeMap::new();
        if let Some(laps) = s.get("laps").and_then(|x| x.as_array()) {
            for l in laps {
                if let Some(c) = l.get("car").and_then(|x| x.as_u64()) {
                    *lap_count.entry(c as usize).or_default() += 1;
                    *cuts.entry(c as usize).or_default() += l.get("cuts").and_then(|x| x.as_u64()).unwrap_or(0);
                }
            }
        }
        if let Some(lt) = s.get("lapstotal").and_then(|x| x.as_array()) {
            for (i, n) in lt.iter().enumerate() {
                if let Some(n) = n.as_u64() {
                    if n > 0 {
                        lap_count.insert(i, n as usize);
                    }
                }
            }
        }

        // Finishing order: raceResult (race). A negative entry means "not classified"
        // (session exited early) and is kept as a placeholder. Otherwise (practice /
        // qualify): fastest lap first, cars without a time last.
        let mut incomplete = false;
        let order: Vec<Option<usize>> = match s.get("raceResult").and_then(|x| x.as_array()) {
            Some(r) if !r.is_empty() => r
                .iter()
                .filter_map(|x| x.as_i64())
                .map(|x| {
                    if x < 0 {
                        incomplete = true;
                        None
                    } else {
                        Some(x as usize)
                    }
                })
                .collect(),
            _ => {
                let mut timed: Vec<(usize, u64)> = best.iter().map(|(k, v)| (*k, *v)).collect();
                timed.sort_by_key(|(_, t)| *t);
                let mut idx: Vec<usize> = timed.into_iter().map(|(k, _)| k).collect();
                for i in 0..players.len() {
                    if !idx.contains(&i) {
                        idx.push(i);
                    }
                }
                idx.into_iter().map(Some).collect()
            }
        };

        let mut class_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut rows = Vec::new();
        for (i, slot) in order.iter().enumerate() {
            let Some(idx) = slot else {
                rows.push(Row {
                    car_idx: usize::MAX,
                    overall_pos: i + 1,
                    class_pos: 0,
                    class: "-".into(),
                    name: "(not classified)".into(),
                    car: "-".into(),
                    best_lap_ms: None,
                    laps: 0,
                    cuts: 0,
                });
                continue;
            };
            let (pname, car) = players.get(*idx).cloned().unwrap_or(("?".into(), "?".into()));
            let class = class_of(&car);
            let cp = class_counts.entry(class.clone()).or_default();
            *cp += 1;
            rows.push(Row {
                car_idx: *idx,
                overall_pos: i + 1,
                class_pos: *cp,
                class,
                name: pname,
                car,
                best_lap_ms: best.get(idx).copied(),
                laps: lap_count.get(idx).copied().unwrap_or(0),
                cuts: cuts.get(idx).copied().unwrap_or(0),
            });
        }
        out.push(SessionSummary { name, kind, rows, incomplete, laps_count });
    }
    out
}

pub fn print(summaries: &[SessionSummary]) {
    for s in summaries {
        println!("== {} ==", s.name);
        if s.incomplete {
            println!("   !! INCOMPLETE: session was exited before everyone finished - do not score");
        }
        println!(
            "{:>3} {:>3} {:<10} {:<22} {:<28} {:>9} {:>4} {:>4}",
            "pos", "cls", "class", "driver", "car", "best", "laps", "cuts"
        );
        for r in &s.rows {
            println!(
                "{:>3} {:>3} {:<10} {:<22} {:<28} {:>9} {:>4} {:>4}",
                r.overall_pos,
                r.class_pos,
                r.class,
                r.name,
                r.car,
                r.best_lap_ms.map(fmt_ms).unwrap_or_else(|| "-".into()),
                r.laps,
                r.cuts
            );
        }
        println!();
    }
    weekend_report(summaries);
}

/// Player (car 0) qualifying position vs finishing position.
pub fn weekend_report(summaries: &[SessionSummary]) {
    let pos_of = |kind: u64| -> Option<(usize, usize)> {
        let s = summaries.iter().find(|s| s.kind == kind)?;
        let r = s.rows.iter().find(|r| r.car_idx == 0)?;
        Some((r.overall_pos, s.rows.len()))
    };
    if summaries.iter().any(|s| s.incomplete) {
        println!("Weekend report skipped: race result is incomplete.");
        return;
    }
    if let (Some((q, n)), Some((f, _))) = (pos_of(2), pos_of(3)) {
        let gain = q as i64 - f as i64;
        println!("Player: qualified {q}/{n}, finished {f}/{n} ({gain:+} places)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Condensed from a REAL race_out.json (Spa, 12 cars, one launch with 3 sessions).
    fn real_weekend() -> Value {
        let mut players = vec![json!({"car":"rss_gtm_adonis_v8_evo","name":"Player"})];
        for i in 1..=11 {
            players.push(json!({"car":"rss_gtm_adonis_v8_evo","name":format!("AI {i}")}));
        }
        json!({
            "players": players,
            "sessions": [
                {"name":"Practice","type":1,"bestLaps":[],"laps":[],"lapstotal":[0,0,0,0,0,0,0,0,0,0,0,0]},
                {"name":"Qualify","type":2,
                 "bestLaps":[
                    {"car":0,"lap":1,"time":144241},{"car":1,"lap":0,"time":268487},
                    {"car":2,"lap":0,"time":269473},{"car":3,"lap":0,"time":243923},
                    {"car":4,"lap":0,"time":277971},{"car":5,"lap":0,"time":281021},
                    {"car":6,"lap":0,"time":197977},{"car":7,"lap":0,"time":291760},
                    {"car":8,"lap":0,"time":181156},{"car":9,"lap":0,"time":226172},
                    {"car":10,"lap":0,"time":204777},{"car":11,"lap":0,"time":200809}],
                 "laps":[{"car":0,"cuts":0,"lap":0,"time":152703},{"car":0,"cuts":1,"lap":1,"time":144241}],
                 "lapstotal":[2,1,1,1,1,1,1,1,1,1,1,1]},
                {"name":"Race","type":3,"bestLaps":[],"laps":[],"lapsCount":2,
                 "lapstotal":[0,0,0,0,0,0,0,0,0,0,0,0],
                 "raceResult":[0,11,7,10,8,2,9,3,4,6,5,1]}
            ]
        })
    }

    #[test]
    fn full_finish_player_wins_and_result_is_complete() {
        // Real file: player P1 on the road, raceResult starts with car 0.
        let s = summarize(&real_weekend(), &|_| "GT3".to_string());
        assert_eq!(s.len(), 3);
        let race = &s[2];
        assert!(!race.incomplete);
        assert_eq!(race.rows.len(), 12);
        assert_eq!(race.rows[0].car_idx, 0);
        assert_eq!(race.rows[0].name, "Player");
        assert_eq!(race.rows[1].car_idx, 11);
        assert_eq!(race.rows[11].car_idx, 1);
    }

    #[test]
    fn early_exit_minus_one_is_flagged_incomplete_not_the_player() {
        // Real file from quitting at the pit box: -1 in 2nd place, car 0 absent.
        let mut v = real_weekend();
        v["sessions"][2]["raceResult"] = json!([8, -1, 6, 11, 10, 9, 3, 1, 2, 4, 7, 5]);
        let s = summarize(&v, &|_| "GT3".to_string());
        let race = &s[2];
        assert!(race.incomplete);
        assert_eq!(race.rows[1].name, "(not classified)");
        assert!(race.rows.iter().all(|r| r.car_idx != 0), "player must not be invented");
    }

    #[test]
    fn qualifying_order_puts_untimed_cars_last_and_counts_laps() {
        let s = summarize(&real_weekend(), &|_| "GT3".to_string());
        let q = &s[1];
        assert_eq!(q.rows[0].car_idx, 0); // pole
        assert_eq!(q.rows[0].best_lap_ms, Some(144241));
        assert_eq!(q.rows[0].laps, 2);
        assert_eq!(q.rows[0].cuts, 1);
        assert_eq!(q.rows[1].car_idx, 8);
        assert_eq!(q.rows.last().unwrap().car_idx, 7);
        // practice: nobody has a time, every car still listed
        assert_eq!(s[0].rows.len(), 12);
    }

    #[test]
    fn class_positions_are_counted_per_class() {
        let v = json!({
            "players": [
                {"name":"Player","car":"rss_gtm_adonis_v8_evo"},
                {"name":"AI1","car":"urd_loire07_21"},
                {"name":"AI2","car":"rss_gtm_cortex_v8"}],
            "sessions": [{"name":"Race","type":3,"raceResult":[1,0,2]}]
        });
        let class_of = |car: &str| if car.starts_with("urd_") { "LMP2".to_string() } else { "GT3".to_string() };
        let rows = &summarize(&v, &class_of)[0].rows;
        assert_eq!((rows[0].overall_pos, rows[0].class_pos), (1, 1));
        assert_eq!((rows[1].name.as_str(), rows[1].overall_pos, rows[1].class_pos), ("Player", 2, 1));
        assert_eq!((rows[2].overall_pos, rows[2].class_pos), (3, 2));
        assert_eq!(fmt_ms(144241), "2:24.241");
    }
}
