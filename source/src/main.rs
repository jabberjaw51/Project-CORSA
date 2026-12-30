// No console window in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod career;
mod catalog;
mod custom;
mod content;
mod ini;
mod kn5;
mod launch;
mod play;
mod ui;
mod weather;
mod results;
mod shell;
mod steam;
mod updater;
mod weekend;

use anyhow::{anyhow, bail, Context, Result};
use content::Car;
use std::env;
use std::fs;
use std::path::PathBuf;

const DEFAULT_AC: &str = r"C:\Program Files (x86)\Steam\steamapps\common\assettocorsa";

const USAGE: &str = "\
ac_career_proto - Assetto Corsa career launch/result loop prototype

USAGE:
  (no arguments)            open the career UI (same as: ui)
  ui [--no-browser]         open the career UI
  scan                      check every ui_car.json parses; show tag counts
  laps    --car ID --track ID [--layout L]
                            estimate lap time and race laps (see the race block of career_data.json)
  build   --car ID --track ID [--layout L] [--ai-tag TAG] [--ai-count N]
          [--ai-level N] [--practice MIN] [--quali MIN] [--laps N] [--template FILE]
                            print the generated race.ini (nothing is written)
  launch  (same as build) [--via acs|cm-b64|cm-uri=URL] [--wait]
                            write cfg/race.ini and start the weekend;
                            --wait: wait for the game to close, then show results
  career  new|status|standings|play|apply|offers|accept|validate|series|export-data
                            the career mode (try: career series, career validate)
  cars    [--tag TAG]       list installed cars (ids, power, weight)
  layouts --track ID        list the layouts of a track
  results [--file PATH] [--raw]
                            read race_out.json and print class standings

GLOBAL: --ac DIR (AC install)  --docs DIR (Documents/Assetto Corsa; auto-detected on Windows)
";

struct Args(Vec<String>);

impl Args {
    fn flag(&self, name: &str) -> Option<String> {
        self.0.iter().position(|a| a == name).and_then(|i| self.0.get(i + 1)).cloned()
    }
    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|a| a == name)
    }
    fn num(&self, name: &str, default: u32) -> Result<u32> {
        match self.flag(name) {
            Some(v) => v.parse().with_context(|| format!("{name} expects a number")),
            None => Ok(default),
        }
    }
    fn require(&self, name: &str) -> Result<String> {
        self.flag(name).ok_or_else(|| anyhow!("missing {name}"))
    }
}

fn ac_root(a: &Args) -> PathBuf {
    // A chosen folder wins; otherwise find the game in any Steam library.
    match a.flag("--ac").or_else(|| play::load_config().ac) {
        Some(p) => PathBuf::from(p),
        None => play::detect_ac().into_iter().next().unwrap_or_else(|| PathBuf::from(DEFAULT_AC)),
    }
}

#[cfg(windows)]
fn windows_documents() -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    // The Documents folder is often moved (OneDrive, another drive); ask Windows where it is.
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "[Environment]::GetFolderPath('MyDocuments')"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW: no console flash
        .output()
        .ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if p.is_empty() { None } else { Some(PathBuf::from(p)) }
}

fn docs_dir(a: &Args) -> PathBuf {
    if let Some(d) = a.flag("--docs").or_else(|| play::load_config().docs) {
        return PathBuf::from(d);
    }
    #[cfg(windows)]
    {
        if let Some(docs) = windows_documents() {
            let candidate = docs.join("Assetto Corsa");
            if candidate.exists() {
                return candidate;
            }
        }
    }
    let home = env::var("USERPROFILE").or_else(|_| env::var("HOME")).unwrap_or_default();
    PathBuf::from(home).join("Documents").join("Assetto Corsa")
}

/// Class label used for class standings, from tags first, then the `class` field.
fn class_label(car: &Car) -> String {
    for (tag, label) in [
        ("lmdh", "Hypercar"),
        ("hypercar", "Hypercar"),
        ("lmp2", "LMP2"),
        ("lmp3", "LMP3"),
        ("fia gt3", "GT3"),
        ("gt3", "GT3"),
        ("tcr", "TCR"),
        ("singleseater", "Formula"),
    ] {
        if car.has_tag(tag) {
            return label.to_string();
        }
    }
    car.class.clone().unwrap_or_else(|| "-".to_string())
}

fn cmd_scan(a: &Args) -> Result<()> {
    let (cars, errors) = content::scan_cars(&ac_root(a))?;
    println!("{} cars parsed, {} failed", cars.len(), errors.len());
    for (id, e) in errors.iter().take(15) {
        println!("  FAIL {id}: {e}");
    }
    for tag in ["FIA GT3", "ELMS", "lmdh", "TCR", "singleseater"] {
        let n = cars.iter().filter(|c| c.has_tag(tag)).count();
        println!("  tag {tag:<13} {n} cars");
    }
    let children = cars.iter().filter(|c| c.parent.is_some()).count();
    println!("  {children} cars declare a `parent` (variants/kits)");
    Ok(())
}

fn lap_estimate(a: &Args) -> Result<(Car, content::Track, f64, u32)> {
    let root = ac_root(a);
    let car = content::load_car(&root, &a.require("--car")?)?;
    let layout = a.flag("--layout");
    let track = content::load_track(&root, &a.require("--track")?, layout.as_deref())?;
    let len = track.length_m.ok_or_else(|| anyhow!("track has no length in ui_track.json"))?;
    let kghp = car.kg_per_hp().ok_or_else(|| anyhow!("car has no bhp/weight in ui_car.json"))?;
    let lap_s = weekend::estimate_lap_seconds(len, kghp);
    let len = load_data().map(|d| d.race).unwrap_or_default();
    Ok((car, track, lap_s, weekend::race_laps(lap_s, &len)))
}

fn cmd_laps(a: &Args) -> Result<()> {
    let (car, track, lap_s, laps) = lap_estimate(a)?;
    println!("{} on {} ({:.0} m)", car.name, track.name, track.length_m.unwrap_or(0.0));
    println!("  {:.2} kg/hp -> avg {:.0} km/h", car.kg_per_hp().unwrap_or(0.0), weekend::avg_speed_kmh(car.kg_per_hp().unwrap_or(3.0)));
    println!("  estimated lap {:.0}s -> race of {} laps (~{:.1} min)", lap_s, laps, lap_s * laps as f64 / 60.0);
    Ok(())
}

fn load_template(a: &Args) -> Result<ini::Ini> {
    let template_path = match a.flag("--template") {
        Some(p) => PathBuf::from(p),
        None => docs_dir(a).join("cfg/race.ini"),
    };
    let template_text = fs::read_to_string(&template_path).with_context(|| {
        format!(
            "no template at {} - run any quick race from Content Manager once so a valid race.ini exists, or pass --template",
            template_path.display()
        )
    })?;
    Ok(ini::Ini::parse(&template_text))
}

fn build_ini(a: &Args) -> Result<ini::Ini> {
    let root = ac_root(a);
    let (car, track, _lap_s, est_laps) = lap_estimate(a)?;
    let laps = a.num("--laps", est_laps)?;

    let template = load_template(a)?;

    let player_skin = content::skins(&root, &car.id).into_iter().next().unwrap_or_default();

    // Opponents: cars carrying the requested tag (series membership comes from tags).
    let mut ai = Vec::new();
    let count = a.num("--ai-count", 11)? as usize;
    if let Some(tag) = a.flag("--ai-tag") {
        let (cars, _) = content::scan_cars(&root)?;
        let pool: Vec<&Car> = cars.iter().filter(|c| c.has_tag(&tag) && c.parent.is_none()).collect();
        if pool.is_empty() {
            bail!("no cars carry the tag '{tag}'");
        }
        for i in 0..count {
            let c = pool[i % pool.len()];
            let mut skins = content::skins(&root, &c.id);
            // Don't let an AI car wear the player's livery when it is the same model.
            if c.id == car.id && skins.len() > 1 {
                skins.retain(|s| *s != player_skin);
            }
            if skins.is_empty() {
                continue;
            }
            ai.push(weekend::AiEntry {
                model: c.id.clone(),
                skin: skins[(i / pool.len()) % skins.len()].clone(),
                name: format!("AI {}", i + 1),
                nationality: String::new(),
                ballast: 0,
                restrictor: 0,
                level: a.num("--ai-level", 90).unwrap_or(90),
                aggression: None,
            });
        }
    }

    let spec = weekend::WeekendSpec {
        track: track.id.clone(),
        layout: track.layout.clone().unwrap_or_default(),
        player_car: car.id.clone(),
        player_skin,
        player_name: "Player".to_string(),
        player_ballast: 0,
        ai,
        ai_level: a.num("--ai-level", 90)?,
        ai_aggression: a.num("--ai-aggression", 10)?,
        practice_min: a.num("--practice", 10)?,
        quali_min: a.num("--quali", 10)?,
        race_laps: laps,
    };
    Ok(weekend::build_race_ini(&template, &spec))
}

fn cmd_build(a: &Args) -> Result<()> {
    print!("{}", build_ini(a)?.render());
    Ok(())
}

fn cmd_launch(a: &Args) -> Result<()> {
    let ini = build_ini(a)?;
    let text = ini.render();
    let via = match a.flag("--via").as_deref() {
        None | Some("acs") => launch::Via::Acs,
        Some("cm-b64") => launch::Via::CmBase64,
        Some(s) if s.starts_with("cm-uri=") => launch::Via::CmUri(s["cm-uri=".len()..].to_string()),
        Some(other) => bail!("unknown --via '{other}'"),
    };
    // acs.exe reads cfg/race.ini; the CM base64 route carries the ini inside the URL.
    if matches!(via, launch::Via::Acs) {
        launch::write_race_ini(&docs_dir(a), &text)?;
    }
    println!("launching via {via:?} ...");
    let child = launch::launch(&via, &ac_root(a), &text)?;
    if a.has("--wait") {
        match child {
            Some(mut c) => {
                println!("waiting for the game to close (finish the race and leave via the results screen)...");
                c.wait()?;
                println!();
                cmd_results(a)?;
            }
            None => println!("--wait only works with --via acs; run `results` after the game closes"),
        }
    }
    Ok(())
}

fn cmd_results(a: &Args) -> Result<()> {
    let path = a
        .flag("--file")
        .map(PathBuf::from)
        .unwrap_or_else(|| docs_dir(a).join("out/race_out.json"));
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let v = content::parse_lenient(&text)?;
    if a.has("--raw") {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    // Class lookup from the AC install when available; otherwise everything is '-'.
    let root = ac_root(a);
    let class_of = move |car_id: &str| match content::load_car(&root, car_id) {
        Ok(c) => class_label(&c),
        Err(_) => "-".to_string(),
    };
    results::print(&results::summarize(&v, &class_of));
    Ok(())
}


// ------------------------------------------------------------------ career mode

fn exe_dir() -> PathBuf {
    play::exe_dir()
}

fn save_path(a: &Args) -> PathBuf {
    a.flag("--save").map(PathBuf::from).unwrap_or_else(|| exe_dir().join("career_save.json"))
}

fn load_data() -> Result<career::CareerData> {
    play::load_data()
}

fn load_save(a: &Args) -> Result<career::Save> {
    play::read_save(&save_path(a)).context("start one with: career new --series abarth_cup")
}

fn write_save(a: &Args, s: &career::Save) -> Result<()> {
    play::write_save(&save_path(a), s)
}

fn paths(a: &Args) -> play::Paths {
    play::Paths { ac: ac_root(a), docs: docs_dir(a), save: save_path(a) }
}

/// Closures the engine needs: car pool of a class and skins of a car, from the AC install.
struct Content {
    root: PathBuf,
    catalog: Vec<Car>,
}

impl Content {
    fn load(a: &Args) -> Result<Content> {
        let root = ac_root(a);
        let (catalog, _) = content::scan_cars(&root)?;
        Ok(Content { root, catalog })
    }
    fn pool(&self, g: &career::GroupDef) -> Vec<String> {
        career::resolve_cars(g, &self.catalog)
    }
    fn skins(&self, id: &str) -> Vec<String> {
        content::skins(&self.root, id)
    }
}

fn cmd_career(a: &Args) -> Result<()> {
    let sub = a.0.get(1).map(|s| s.as_str()).unwrap_or("status");
    match sub {
        "new" => career_new(a),
        "status" => career_status(a),
        "standings" => career_standings(a),
        "play" => career_play(a),
        "apply" => career_apply(a),
        "offers" => career_offers(a),
        "accept" => career_accept(a),
        "validate" => career_validate(a),
        "series" => career_series(),
        "weather" => career_weather(a),
        "export-data" => {
            let p = exe_dir().join("career_data.json");
            fs::write(&p, play::DEFAULT_DATA)?;
            println!("wrote {} - edit it to change series, teams, calendars, score weights", p.display());
            Ok(())
        }
        other => bail!("unknown career command '{other}' (new, status, standings, play, apply, offers, accept, validate, series, weather, export-data)"),
    }
}

fn career_weather(a: &Args) -> Result<()> {
    let data = load_data()?;
    let save = load_save(a)?;
    let series = data.series(&save.series)?;
    println!("{} {} - conditions per round", series.name, save.year);
    for (i, ev) in series.calendar.iter().enumerate() {
        match weather::for_event(&data, series, save.year, i) {
            Some(w) => println!("{:>2}. {:<26} {:<18} {:>3} °C (road {:>2})  {}{}", i + 1, ev.track, w.label, w.ambient, w.road, w.time_text(), if w.rain { "  RAIN" } else { "" }),
            None => println!("{:>2}. {:<26} (weather taken from your race.ini)", i + 1, ev.track),
        }
    }
    Ok(())
}

fn career_series() -> Result<()> {
    let data = load_data()?;
    println!("{:<14} {:<22} {:<8} {:>4}  classes", "id", "name", "path", "tier");
    for s in &data.series {
        let groups: Vec<_> = s.groups.iter().map(|g| g.name.as_str()).collect();
        println!("{:<14} {:<22} {:<8} {:>4}  {}{}", s.id, s.name, s.path, s.tier, groups.join("/"), if s.entry { "   <- start here" } else { "" });
    }
    Ok(())
}

fn career_new(a: &Args) -> Result<()> {
    let data = load_data()?;
    let series = a.require("--series")?;
    let name = a.flag("--name").unwrap_or_else(|| "Player".to_string());
    if save_path(a).exists() && !a.has("--force") {
        bail!("a career already exists ({}); pass --force to overwrite it", save_path(a).display());
    }
    let c = Content::load(a)?;
    let save = career::new_career(&data, &series, &name, &|g| c.pool(g), &|id| c.skins(id))?;
    write_save(a, &save)?;
    println!("New career: {} in {} ({}), year {}", save.player, data.series(&save.series)?.name, save.group, save.year);
    print_team(&save);
    println!("Next: career play");
    Ok(())
}

fn print_team(save: &career::Save) {
    if let Some(p) = save.player_entry() {
        println!("Team: {} (expected finish ~{}, car {}, ballast {} kg)", p.team, p.expected, p.car, p.ballast);
    }
}

fn career_status(a: &Args) -> Result<()> {
    let data = load_data()?;
    let save = load_save(a)?;
    let series = data.series(&save.series)?;
    println!("{} - {} {} ({})", save.player, series.name, save.year, save.group);
    print_team(&save);
    if save.closed {
        println!("Season finished. Pending offers: run `career offers`, then `career accept N`.");
    } else {
        let next = series.calendar.get(save.season.done);
        println!("Event {}/{}: next is {}", save.season.done + 1, series.calendar.len(), next.map(|e| e.track.as_str()).unwrap_or("-"));
    }
    let hall = career::live_hall(&save);
    println!("Hall of fame: {} seasons, {} titles, {} wins, {} podiums, {} poles (including this season so far)", hall.seasons, hall.titles, hall.wins, hall.podiums, hall.poles);
    for h in &save.history {
        println!("  {} {} / {}: P{} {} pts, score {}{}", h.year, h.series, h.team, h.champ_pos, h.points, h.score, if h.champion { "  CHAMPION" } else { "" });
    }
    Ok(())
}

fn career_standings(a: &Args) -> Result<()> {
    let save = load_save(a)?;
    for g in save.season.roster.iter().map(|e| e.group.clone()).collect::<std::collections::BTreeSet<_>>() {
        println!("== {} ==", g);
        for (i, (name, pts, me)) in career::standings(&save, &g).iter().enumerate() {
            let team = save.season.roster.iter().find(|e| e.name == *name).map(|e| e.team.as_str()).unwrap_or("");
            println!("{:>3}. {:<22} {:<22} {:>4}{}", i + 1, name, team, pts, if *me { "  <- you" } else { "" });
        }
    }
    Ok(())
}

fn career_offers(a: &Args) -> Result<()> {
    let save = load_save(a)?;
    if !save.closed {
        println!("The season is not over yet.");
        return Ok(());
    }
    for (i, o) in save.offers.iter().enumerate() {
        println!("  {}. {}", i + 1, o.text);
    }
    println!("Choose with: career accept N");
    Ok(())
}

fn career_accept(a: &Args) -> Result<()> {
    let data = load_data()?;
    let mut save = load_save(a)?;
    let n: usize = a.0.get(2).ok_or_else(|| anyhow!("usage: career accept N"))?.parse()?;
    let c = Content::load(a)?;
    let o = career::accept_offer(&mut save, &data, n.saturating_sub(1), &|g| c.pool(g), &|id| c.skins(id))?;
    write_save(a, &save)?;
    println!("Signed: {}", o.text);
    println!("Season {} begins.", save.year);
    print_team(&save);
    Ok(())
}

fn print_report(rep: &career::Report, save: &career::Save) {
    println!("=== Season {} report ===", save.year);
    println!("Championship: P{} of {} ({} pts), team expected ~P{}", rep.champ_pos, rep.class_size, rep.points, rep.expected);
    println!("Avg finish {:.1}, avg grid {:.1}, cuts/race {:.1}", rep.avg_finish, rep.avg_grid, rep.cuts_per_race);
    println!("Wins {}, podiums {}, poles {}, DNFs {}", rep.wins, rep.podiums, rep.poles, rep.dnfs);
    println!("Performance score: {:.0}/100{}", rep.score, if rep.champion { "  (CHAMPION)" } else { "" });
    println!();
    println!("Offers:");
    for (i, o) in save.offers.iter().enumerate() {
        println!("  {}. {}", i + 1, o.text);
    }
    println!("Choose with: career accept N");
}

fn career_play(a: &Args) -> Result<()> {
    let data = load_data()?;
    let save = load_save(a)?;
    let p = paths(a);
    let opts = play::PlayOpts {
        practice: a.num("--practice", 10)?,
        quali: a.num("--quali", 10)?,
        laps: match a.flag("--laps") {
            Some(v) => Some(v.parse()?),
            None => None,
        },
    };
    let Some(plan) = play::plan_weekend(&p, &data, &save, &opts, None)? else {
        println!("Nothing to play: the season is over (run `career offers`).");
        return Ok(());
    };
    let pl = &plan.planned;
    println!(
        "{} {} - round {}/{}: {}{}",
        pl.series_name, pl.year, pl.event + 1, pl.total, pl.track,
        if pl.layout.is_empty() { String::new() } else { format!(" [{}]", pl.layout) }
    );
    if let Some(w) = &plan.weather {
        println!("Conditions: {}, {} °C (road {} °C), {}{}", w.label, w.ambient, w.road, w.time_text(), if w.rain { "  [RAIN]" } else { "" });
    }
    if a.has("--dry-run") {
        print!("{}", plan.ini.render());
        return Ok(());
    }
    play::backup_race_ini(&p.docs);
    launch::write_race_ini(&p.docs, &plan.ini.render())?;
    println!("Race: {} laps vs {} AI cars. Finish the race and leave through the results screen.", plan.laps, plan.spec.ai.len());
    if let Some(mut child) = launch::launch(&launch::Via::Acs, &p.ac, &plan.ini.render())? {
        child.wait()?;
    }
    career_apply(a)
}

fn career_apply(a: &Args) -> Result<()> {
    let data = load_data()?;
    let mut save = load_save(a)?;
    let file = a.flag("--file").map(PathBuf::from);
    let applied = play::apply_race_out(&paths(a), &data, &mut save, file.as_deref())?;
    let o = &applied.outcome;
    println!(
        "Race {}: qualified P{}, finished P{}/{} ({} pts){}{} - championship P{}",
        o.event + 1, o.grid, o.finish, o.class_size, o.points,
        if o.dnf { " [DNF]" } else { "" },
        if o.cuts > 0 { format!(" [{} cuts]", o.cuts) } else { String::new() },
        o.champ_pos
    );
    write_save(a, &save)?;
    match &applied.report {
        Some(rep) => print_report(rep, &save),
        None => println!("Next: career play   (career standings to see the table)"),
    }
    Ok(())
}

fn career_validate(a: &Args) -> Result<()> {
    let data = load_data()?;
    let problems = play::validate(&ac_root(a), &data);
    for p in &problems {
        println!("  PROBLEM {}", p.message);
    }
    println!();
    if problems.is_empty() {
        println!("All series data matches your install.");
    } else {
        println!("{} problem(s). Fix them in the app (Settings > Customize series) or in career_data.json.", problems.len());
    }
    Ok(())
}

fn cmd_cars(a: &Args) -> Result<()> {
    let tag = a.flag("--tag");
    let (cars, _) = content::scan_cars(&ac_root(a))?;
    for c in cars.iter().filter(|c| tag.as_ref().map(|t| c.has_tag(t)).unwrap_or(true)) {
        println!("{:<34} {:<34} {:>5} hp {:>6} kg{}", c.id, c.name, c.bhp.map(|x| x as u32).unwrap_or(0), c.weight_kg.map(|x| x as u32).unwrap_or(0), c.parent.as_ref().map(|p| format!("  (variant of {p})")).unwrap_or_default());
    }
    Ok(())
}

fn cmd_layouts(a: &Args) -> Result<()> {
    let root = ac_root(a);
    let id = a.require("--track")?;
    let (has_root, layouts) = content::track_layouts(&root, &id);
    if has_root {
        let t = content::load_track(&root, &id, None)?;
        println!("(default layout)  {}  {:.0} m", t.name, t.length_m.unwrap_or(0.0));
    }
    for l in layouts {
        let t = content::load_track(&root, &id, Some(&l))?;
        println!("{:<28} {}  {:.0} m", l, t.name, t.length_m.unwrap_or(0.0));
    }
    Ok(())
}

fn main() -> Result<()> {
    shell::attach_console();
    let result = run_cli();
    #[cfg(windows)]
    if let Err(e) = &result {
        if env::args().len() == 1 {
            shell::fatal(&format!("Project CORSA could not start:\n{e:#}\n\nTry: Project_CORSA.exe ui --browser"));
        }
    }
    result
}

fn run_cli() -> Result<()> {
    let argv: Vec<String> = env::args().skip(1).collect();
    // Double-clicking the exe (no arguments) opens the UI.
    let cmd = argv.first().cloned().unwrap_or_else(|| "ui".to_string());
    let args = Args(argv);
    match cmd.as_str() {
        "scan" => cmd_scan(&args),
        "laps" => cmd_laps(&args),
        "build" => cmd_build(&args),
        "launch" => cmd_launch(&args),
        "results" => cmd_results(&args),
        "ui" => ui::run(paths(&args), !args.has("--no-browser"), args.has("--browser")),
        "career" => cmd_career(&args),
        "cars" => cmd_cars(&args),
        "layouts" => cmd_layouts(&args),
        _ => {
            print!("{USAGE}");
            Ok(())
        }
    }
}
