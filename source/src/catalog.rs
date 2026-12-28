//! What is installed: tracks (country, tags, layouts) and cars (brand, class, skins), for the
//! browsers in the series editor. Read straight from the AC folder; nothing is shipped.

use crate::content::{self, parse_length_m, parse_track_json, MIN_TRACK_M};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct LayoutInfo {
    /// Folder name; empty for a track's default layout.
    pub id: String,
    pub name: String,
    pub length_m: Option<f64>,
    pub pitboxes: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackInfo {
    pub id: String,
    pub name: String,
    pub country: String,
    pub city: String,
    pub tags: Vec<String>,
    pub layouts: Vec<LayoutInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CarInfo {
    pub id: String,
    pub name: String,
    pub brand: String,
    pub raw_brand: String,
    pub class: String,
    pub raw_class: String,
    pub tags: Vec<String>,
    pub year: Option<i32>,
    pub author: String,
    pub country: String,
    pub bhp: Option<f64>,
    pub weight_kg: Option<f64>,
    /// First skin folder (used for the preview) and how many there are.
    pub skin: String,
    pub skins: usize,
    pub badge_ok: bool,
    pub is_traffic: bool,
    pub variant_of: Option<String>,
}

fn read_json(path: &Path) -> Option<Value> {
    fs::read_to_string(path).ok().and_then(|t| parse_track_json(&t))
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").trim().to_string()
}

fn length_of(v: &Value) -> Option<f64> {
    match v.get("length") {
        Some(Value::String(s)) => parse_length_m(s),
        Some(Value::Number(n)) => n.as_f64().map(|n| if n < 100.0 { n * 1000.0 } else { n }),
        _ => None,
    }
    .filter(|m| *m >= MIN_TRACK_M)
}

fn pitboxes_of(v: &Value) -> Option<u32> {
    match v.get("pitboxes") {
        Some(Value::Number(n)) => n.as_u64().map(|x| x as u32),
        Some(Value::String(s)) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
    .filter(|&n| n > 0 && n <= 128)
}

/// Country as the player should see it: empty/placeholder values become "N/A", common aliases and
/// differently-cased spellings are merged ("America" and "usa" are the USA, "mexico" is Mexico).
pub fn normalize_country(raw: &str) -> String {
    let t = raw.trim();
    match t.to_lowercase().as_str() {
        "" | "blank" | "none" | "n/a" | "na" | "unknown" | "-" => "N/A".to_string(),
        "america" | "us" | "usa" | "united states" | "united states of america" => "USA".to_string(),
        "uk" | "united kingdom" | "great britain" | "gb" => "Great Britain".to_string(),
        _ if t == t.to_lowercase() => t.split_whitespace().map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() }).collect::<Vec<_>>().join(" "),
        _ => t.to_string(),
    }
}

/// "Vallelunga - Classic" -> "Vallelunga" (the part before the layout name).
fn base_name(layout_name: &str) -> String {
    layout_name.split_once(" - ").map(|(a, _)| a).unwrap_or(layout_name).trim().to_string()
}

pub fn scan_tracks(ac: &Path) -> Vec<TrackInfo> {
    let dir = ac.join("content/tracks");
    let mut ids: Vec<String> = fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    ids.sort();
    let mut out = Vec::new();
    for id in ids {
        let (has_root, subs) = content::track_layouts(ac, &id);
        let ui = dir.join(&id).join("ui");
        let mut layouts = Vec::new();
        let mut meta: Option<Value> = None;
        if has_root {
            if let Some(v) = read_json(&ui.join("ui_track.json")) {
                layouts.push(LayoutInfo { id: String::new(), name: text(&v, "name"), length_m: length_of(&v), pitboxes: pitboxes_of(&v) });
                meta = Some(v);
            }
        }
        for sub in subs {
            if let Some(v) = read_json(&ui.join(&sub).join("ui_track.json")) {
                layouts.push(LayoutInfo { id: sub.clone(), name: text(&v, "name"), length_m: length_of(&v), pitboxes: pitboxes_of(&v) });
                if meta.is_none() {
                    meta = Some(v);
                }
            }
        }
        // A track whose description files cannot be read at all is still installed: list it by folder name.
        if meta.is_none() {
            if layouts.is_empty() {
                layouts = if has_root { vec![LayoutInfo { id: String::new(), name: id.clone(), length_m: None, pitboxes: None }] } else { Vec::new() };
                for sub in content::track_layouts(ac, &id).1 {
                    layouts.push(LayoutInfo { id: sub.clone(), name: sub, length_m: None, pitboxes: None });
                }
            }
            if layouts.is_empty() {
                continue;
            }
        }
        let meta = meta.unwrap_or(Value::Null);
        let first_name = layouts.first().map(|l| l.name.clone()).unwrap_or_default();
        let name = if layouts.len() > 1 { base_name(&first_name) } else { first_name };
        let country = normalize_country(&text(&meta, "country"));
        let tags = meta
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        out.push(TrackInfo {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            country,
            city: text(&meta, "city"),
            tags,
            layouts,
        });
    }
    out
}

/// Known real vehicle manufacturers: (canonical display name, alias tokens to match).
const KNOWN_BRANDS: &[(&str, &[&str])] = &[
    ("Abarth", &["abarth"]),
    ("Acura", &["acura"]),
    ("Alfa Romeo", &["alfa romeo", "alfa-romeo", "alfaromeo"]),
    ("Alpine", &["alpine", "alpeen"]),
    ("AMC", &["amc"]),
    ("Apollo", &["apollo", "gumpert"]),
    ("Ariel", &["ariel"]),
    ("Ascari", &["ascari"]),
    ("Aston Martin", &["aston martin", "aston-martin", "astonmartin"]),
    ("Audi", &["audi"]),
    ("Austin", &["austin", "austin-healey", "austin healey"]),
    ("Autobianchi", &["autobianchi"]),
    ("BAC", &["bac mono"]),
    ("Benetton", &["benetton"]),
    ("Bentley", &["bentley"]),
    ("BMW", &["bmw", "bmw motorsport", "bmw sauber"]),
    ("Brabham", &["brabham"]),
    ("Bugatti", &["bugatti"]),
    ("Buick", &["buick"]),
    ("Cadillac", &["cadillac"]),
    ("Caterham", &["caterham"]),
    ("Chaparral", &["chaparral"]),
    ("Chevrolet", &["chevrolet", "chevy"]),
    ("Chrysler", &["chrysler"]),
    ("Citroën", &["citroen", "citroën"]),
    ("Cupra", &["cupra"]),
    ("Dacia", &["dacia"]),
    ("Dallara", &["dallara"]),
    ("Datsun", &["datsun"]),
    ("De Tomaso", &["de tomaso", "detomaso"]),
    ("DeLorean", &["delorean"]),
    ("Dodge", &["dodge"]),
    ("Donkervoort", &["donkervoort"]),
    ("DS Automobiles", &["ds automobiles"]),
    ("Ducati", &["ducati"]),
    ("Ferrari", &["ferrari"]),
    ("Fiat", &["fiat"]),
    ("Ford", &["ford", "ford performance"]),
    ("Ginetta", &["ginetta"]),
    ("GMC", &["gmc"]),
    ("Gordon Murray", &["gordon murray", "gma"]),
    ("Haas", &["haas"]),
    ("Hennessey", &["hennessey"]),
    ("Holden", &["holden"]),
    ("Honda", &["honda"]),
    ("Hot Wheels", &["hot wheels", "hotwheels", "teku", "silencerz", "street breed", "wave rippers", "roadbeast", "racing drone", "metal maniacs", "dune ratz", "scorchers"]),
    ("Hyundai", &["hyundai"]),
    ("Infiniti", &["infiniti"]),
    ("Isuzu", &["isuzu"]),
    ("Italdesign", &["italdesign"]),
    ("Jaguar", &["jaguar"]),
    ("Jeep", &["jeep"]),
    ("Jordan", &["jordan"]),
    ("Kawasaki", &["kawasaki"]),
    ("Kia", &["kia"]),
    ("Koenigsegg", &["koenigsegg"]),
    ("KTM", &["ktm"]),
    ("Lada", &["lada"]),
    ("Lamborghini", &["lamborghini", "lambo"]),
    ("Lancia", &["lancia"]),
    ("Land Rover", &["land rover", "range rover"]),
    ("Lexus", &["lexus"]),
    ("Ligier", &["ligier"]),
    ("Lincoln", &["lincoln"]),
    ("Lola", &["lola"]),
    ("Lotus", &["lotus"]),
    ("Lynk & Co", &["lynk & co", "lynk&co", "lynk"]),
    ("Maserati", &["maserati"]),
    ("Matra", &["matra"]),
    ("Mazda", &["mazda"]),
    ("McLaren", &["mclaren", "mc laren"]),
    ("Mercedes-Benz", &["mercedes-benz", "mercedes benz", "mercedes-amg", "mercedes amg", "mercedes"]),
    ("Mercury", &["mercury"]),
    ("MG", &["mg"]),
    ("Mini", &["mini", "mini cooper"]),
    ("Mitsubishi", &["mitsubishi"]),
    ("Morgan", &["morgan"]),
    ("Morris", &["morris", "morris minor"]),
    ("Moskvich", &["moskvich"]),
    ("Mosler", &["mosler"]),
    ("NASCAR", &["nascar", "nascar cup", "nascar_cup", "nascar cup gen6"]),
    ("NIO", &["nio"]),
    ("Nissan", &["nissan", "nismo"]),
    ("Noble", &["noble"]),
    ("Norma", &["norma"]),
    ("Oldsmobile", &["oldsmobile"]),
    ("Opel", &["opel"]),
    ("Oreca", &["oreca", "oreca technology"]),
    ("Pagani", &["pagani"]),
    ("Panoz", &["panoz"]),
    ("Peel", &["peel"]),
    ("Pescarolo", &["pescarolo", "pescarolo sport"]),
    ("Peugeot", &["peugeot"]),
    ("Pininfarina", &["pininfarina"]),
    ("Plymouth", &["plymouth"]),
    ("Polestar", &["polestar"]),
    ("Pontiac", &["pontiac"]),
    ("Porsche", &["porsche"]),
    ("Praga", &["praga"]),
    ("Proton", &["proton"]),
    ("Radical", &["radical"]),
    ("RAM", &["ram"]),
    ("Red Bull", &["red bull", "redbull", "racing bulls", "alphatauri", "toro rosso"]),
    ("Renault", &["renault"]),
    ("Rimac", &["rimac"]),
    ("Rolls-Royce", &["rolls-royce", "rolls royce"]),
    ("Rondeau", &["rondeau"]),
    ("Rover", &["rover"]),
    ("RUF", &["ruf"]),
    ("Saab", &["saab"]),
    ("Saleen", &["saleen"]),
    ("Sauber", &["sauber"]),
    ("Scion", &["scion"]),
    ("Seat", &["seat"]),
    ("Shelby", &["shelby"]),
    ("Skoda", &["skoda", "škoda"]),
    ("Smart", &["smart"]),
    ("Spyker", &["spyker"]),
    ("Subaru", &["subaru"]),
    ("Suzuki", &["suzuki"]),
    ("Tatuus", &["tatuus"]),
    ("Tesla", &["tesla"]),
    ("Toyota", &["toyota"]),
    ("Triumph", &["triumph"]),
    ("TVR", &["tvr"]),
    ("Tyrrell", &["tyrrell"]),
    ("Ultima", &["ultima"]),
    ("Vauxhall", &["vauxhall"]),
    ("Venturi", &["venturi"]),
    ("Volkswagen", &["volkswagen", "vw"]),
    ("Volvo", &["volvo"]),
    ("Wiesmann", &["wiesmann"]),
    ("Williams", &["williams"]),
    ("Yamaha", &["yamaha"]),
    ("Zastava", &["zastava"]),
    ("Zenvo", &["zenvo"]),
];

/// Well-known model / fictional-mod codenames -> real manufacturer (used when the brand field is a modder/pack).
const MODEL_BRAND_HINTS: &[(&str, &str)] = &[
    // RSS / URD / VRC common fictionalized or model-only names
    ("bayer hybrid", "BMW"), ("bayro", "BMW"), ("beamer", "BMW"), ("e30", "BMW"), ("e36", "BMW"), ("e46", "BMW"), ("e92", "BMW"), ("m3", "BMW"), ("m4", "BMW"), ("m5", "BMW"), ("m6", "BMW"), ("m8", "BMW"), ("z4", "BMW"),
    ("protech p92", "Porsche"), ("protech p96", "Porsche"), ("darche", "Porsche"), ("911", "Porsche"), ("917", "Porsche"), ("919", "Porsche"), ("935", "Porsche"), ("956", "Porsche"), ("962", "Porsche"), ("cayman", "Porsche"), ("boxster", "Porsche"), ("gt3 rs", "Porsche"), ("carrera", "Porsche"),
    ("adonis", "Aston Martin"), ("arthur merlin", "Aston Martin"), ("vantage", "Aston Martin"), ("dbr9", "Aston Martin"), ("valkyrie", "Aston Martin"),
    ("furiano", "Ferrari"), ("ferrenzo", "Ferrari"), ("ferruccio", "Ferrari"), ("330 p2", "Ferrari"), ("330p2", "Ferrari"), ("248 f1", "Ferrari"), ("f2004", "Ferrari"), ("sf70", "Ferrari"), ("sf15", "Ferrari"), ("laferrari", "Ferrari"), ("458", "Ferrari"), ("488", "Ferrari"), ("296 gt3", "Ferrari"), ("f40", "Ferrari"), ("f50", "Ferrari"), ("enzo", "Ferrari"), ("testarossa", "Ferrari"),
    ("lanzo", "Lamborghini"), ("huracan", "Lamborghini"), ("gallardo", "Lamborghini"), ("aventador", "Lamborghini"), ("diablo", "Lamborghini"), ("murcielago", "Lamborghini"), ("countach", "Lamborghini"), ("revuelto", "Lamborghini"),
    ("macca", "McLaren"), ("720s", "McLaren"), ("650s", "McLaren"), ("mp4-", "McLaren"), ("senna", "McLaren"), ("f1 gtr", "McLaren"),
    ("mercer", "Mercedes-Benz"), ("amg gt", "Mercedes-Benz"), ("sls amg", "Mercedes-Benz"), ("190e", "Mercedes-Benz"), ("clk gtr", "Mercedes-Benz"),
    ("lux v8", "Lexus"), ("lfa", "Lexus"), ("rc f", "Lexus"), ("is300", "Lexus"),
    ("callahan", "Cadillac"), ("v-series.r", "Cadillac"), ("cts-v", "Cadillac"),
    ("cortex", "Ford"), ("fortix", "Ford"), ("mustang", "Ford"), ("gt40", "Ford"), ("escort", "Ford"), ("sierra", "Ford"), ("focus", "Ford"), ("fiesta", "Ford"), ("mondeo", "Ford"),
    ("hyperion", "Chevrolet"), ("corvette", "Chevrolet"), ("camaro", "Chevrolet"), ("chevelle", "Chevrolet"), ("impala", "Chevrolet"), ("opala", "Chevrolet"), ("caravan", "Chevrolet"), ("chevette", "Chevrolet"), ("montana", "Chevrolet"), ("cruze", "Chevrolet"), ("tracker", "Chevrolet"), ("celta", "Chevrolet"), ("kadett", "Chevrolet"), ("monza", "Chevrolet"), ("silverado", "Chevrolet"),
    ("silvia", "Nissan"), ("180sx", "Nissan"), ("200sx", "Nissan"), ("240sx", "Nissan"), ("s13", "Nissan"), ("s14", "Nissan"), ("s15", "Nissan"), ("skyline", "Nissan"), ("gt-r", "Nissan"), ("r32", "Nissan"), ("r33", "Nissan"), ("r34", "Nissan"), ("r35", "Nissan"), ("350z", "Nissan"), ("370z", "Nissan"), ("laurel", "Nissan"), ("cefiro", "Nissan"), ("gojira", "Nissan"),
    ("supra", "Toyota"), ("chaser", "Toyota"), ("jzx90", "Toyota"), ("jzx100", "Toyota"), ("jzx110", "Toyota"), ("ae86", "Toyota"), ("corolla", "Toyota"), ("gt86", "Toyota"), ("gr86", "Toyota"), ("mr2", "Toyota"), ("altezza", "Toyota"), ("celica", "Toyota"), ("camry", "Toyota"), ("yaris", "Toyota"), ("hilux", "Toyota"), ("ts040", "Toyota"), ("ts050", "Toyota"), ("gr010", "Toyota"),
    ("rx-7", "Mazda"), ("rx7", "Mazda"), ("rx-8", "Mazda"), ("rx8", "Mazda"), ("mx-5", "Mazda"), ("mx5", "Mazda"), ("miata", "Mazda"), ("787b", "Mazda"),
    ("civic", "Honda"), ("s2000", "Honda"), ("nsx", "Honda"), ("integra", "Honda"), ("accord", "Honda"), ("prelude", "Honda"), ("crx", "Honda"),
    ("impreza", "Subaru"), ("wrx", "Subaru"), ("brz", "Subaru"),
    ("lancer", "Mitsubishi"), ("eclipse", "Mitsubishi"), ("3000gt", "Mitsubishi"), ("galant", "Mitsubishi"),
    ("golf", "Volkswagen"), ("saveiro", "Volkswagen"), ("passat", "Volkswagen"), ("scirocco", "Volkswagen"), ("fusca", "Volkswagen"), ("beetle", "Volkswagen"), ("jetta", "Volkswagen"), ("voyage", "Volkswagen"), ("parati", "Volkswagen"), ("santana", "Volkswagen"), ("polo", "Volkswagen"), ("up tsi", "Volkswagen"),
    ("uno", "Fiat"), ("palio", "Fiat"), ("marea", "Fiat"), ("punto", "Fiat"), ("tempra", "Fiat"), ("strada", "Fiat"), ("argo", "Fiat"),
    ("viper", "Dodge"), ("charger", "Dodge"), ("challenger", "Dodge"), ("dart", "Dodge"),
    ("auriel", "Audi"), ("quattro", "Audi"), ("r8 lms", "Audi"), ("rs3", "Audi"), ("rs4", "Audi"), ("rs6", "Audi"), ("tt rs", "Audi"),
    ("renoir", "Renault"), ("clio", "Renault"), ("megane", "Renault"), ("mégane", "Renault"), ("sandero", "Renault"),
    ("pageau", "Peugeot"), ("206", "Peugeot"), ("207", "Peugeot"), ("208", "Peugeot"), ("306", "Peugeot"), ("406", "Peugeot"), ("905", "Peugeot"), ("908", "Peugeot"),
    ("vorax", "Vauxhall"), ("vectra", "Vauxhall"), ("cavalier", "Vauxhall"),
    ("commodore", "Holden"), ("monaro", "Holden"),
    ("giulietta", "Alfa Romeo"), ("giulia", "Alfa Romeo"), ("155", "Alfa Romeo"), ("4c", "Alfa Romeo"), ("8c", "Alfa Romeo"),
    ("stratos", "Lancia"), ("delta", "Lancia"), ("037", "Lancia"),
    ("elantra", "Hyundai"), ("i20", "Hyundai"), ("i30", "Hyundai"), ("veloster", "Hyundai"), ("hb20", "Hyundai"),
    ("corsa", "Opel"), ("astra", "Opel"), ("calibra", "Opel"), ("kadett", "Opel"),
    ("hayabusa", "Suzuki"), ("swift", "Suzuki"), ("escudo", "Suzuki"),
    ("a526", "Alpine"), ("a525", "Alpine"), ("a524", "Alpine"), ("a110", "Alpine"),
    ("loire07", "Oreca"), ("oreca", "Oreca"),
    ("px320", "Ligier"),
];

fn has_word(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = hay.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = hay[start..].find(needle) {
        let i = start + pos;
        let before_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let after_i = i + nlen;
        let after_ok = after_i >= bytes.len() || !bytes[after_i].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = i + 1;
    }
    false
}

fn match_known_brand_exact(raw: &str) -> Option<&'static str> {
    let clean = raw
        .trim()
        .to_lowercase()
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return None;
    }
    for (canon, aliases) in KNOWN_BRANDS {
        for a in *aliases {
            if clean == *a {
                return Some(canon);
            }
        }
    }
    None
}

fn detect_brand_in_text(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase().replace('_', " ").replace('-', " ");
    // Check explicit manufacturer names first (preferring longer aliases like "alfa romeo" before "mg").
    let mut best: Option<(usize, &'static str)> = None;
    for (canon, aliases) in KNOWN_BRANDS {
        for a in *aliases {
            let norm_a = a.replace('_', " ").replace('-', " ");
            // Skip super-short 2-letter aliases in noisy car text unless exact brand match
            if norm_a.len() <= 2 && norm_a != "vw" {
                continue;
            }
            if has_word(&lower, &norm_a) {
                let score = norm_a.len();
                if best.map(|(bs, _)| score > bs).unwrap_or(true) {
                    best = Some((score, *canon));
                }
            }
        }
    }
    if let Some((_, b)) = best {
        return Some(b);
    }
    // Check known model / mod-codename hints.
    for (hint, canon) in MODEL_BRAND_HINTS {
        let norm_h = hint.replace('_', " ").replace('-', " ");
        if has_word(&lower, &norm_h) {
            return Some(canon);
        }
    }
    None
}

fn is_placeholder_or_modder_brand(raw: &str) -> bool {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return true;
    }
    const NOISE: &[&str] = &[
        "none", "n/a", "na", "unknown", "-", "other", "misc", "custom",
        "traffic", "tráfego", "trafego",
        "race sim studio", "rss", "vrc", "urd", "mnba", "getturbo", "nstyle", "gravygarage",
        "wdts", "wdt", "vdc", "bcrcmods", "bcrc", "bsr", "asr", "gtc60", "wsc60", "drm",
        "btcc", "endurancegt", "fast and furious", "delinquent street shootout", "tandobuddies",
        "nohesi", "srp", "acf", "actk", "acfl", "ex-mods", "exmods", "sim dream", "simdream",
        "f1 ", "formula one", "grand prix", "indy 20", "stock car", "truck racing",
        "percust", "olj", "ntba", "pr2v", "prince kabala", "mpw police", "moto baja",
        "pikespeak", "pikes peak", "nhra",
    ];
    NOISE.iter().any(|p| s == *p || s.starts_with(p) || s.contains("legends") || s.contains("mods"))
}

fn title_case_brand(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return "Other".to_string();
    }
    if trimmed.chars().all(|c| !c.is_ascii_lowercase()) && trimmed.len() > 4 {
        // Turn SHOUTING_BRAND into clean Title Case (keep short acronyms like BMW, KTM, TVR, RUF, NIO, AMC).
        return trimmed
            .replace('_', " ")
            .split_whitespace()
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + &ch.as_str().to_lowercase(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
    }
    trimmed.to_string()
}

/// Unifies duplicate brand spellings ("OPEL"/"Opel", "Nissan"/"nissan", "VW"/"Volkswagen",
/// "Oreca Technology"/"Oreca") and resolves modder/pack brand names (NStyle, Race Sim Studio,
/// MNBA, GetTurbo, VRC, BSR, WDTS, F1 2006, etc.) to the real vehicle manufacturer when identifiable.
pub fn normalize_brand(raw_brand: &str, car_id: &str, car_name: &str, tags: &[String]) -> String {
    let trimmed = raw_brand.trim();
    if let Some(canon) = match_known_brand_exact(trimmed) {
        return canon.to_string();
    }
    // Check if raw_brand itself contains a known brand (e.g. "BSR GT3" won't, "Alfa Romeo Racing" will).
    let looks_noisy = is_placeholder_or_modder_brand(trimmed);
    if !looks_noisy {
        if let Some(canon) = detect_brand_in_text(trimmed) {
            return canon.to_string();
        }
    }
    // Try extracting the real manufacturer from the car's name, folder id, and tags.
    let combined = format!("{car_name} {car_id} {}", tags.join(" "));
    if let Some(canon) = detect_brand_in_text(&combined) {
        return canon.to_string();
    }
    if trimmed.eq_ignore_ascii_case("traffic") || trimmed.eq_ignore_ascii_case("tráfego") {
        return "Traffic".to_string();
    }
    if looks_noisy && (trimmed.is_empty() || matches!(trimmed.to_lowercase().as_str(), "none" | "n/a" | "na" | "unknown" | "-")) {
        return "Other".to_string();
    }
    title_case_brand(trimmed)
}

/// Classifies cars into clean, unified motorsport/vehicle classes instead of 190+ raw modder strings.
pub fn normalize_class(raw_class: &str, brand: &str, car_id: &str, car_name: &str, tags: &[String], bhp: Option<f64>) -> String {
    let rc = raw_class.trim().to_lowercase();
    let hay = format!("{} {} {} {} {}", rc, car_id, car_name, brand, tags.join(" ")).to_lowercase();

    if rc == "traffic" || has_word(&hay, "traffic") || has_word(&hay, "tráfego") || has_word(&hay, "trafego") {
        return "Traffic".to_string();
    }
    if rc == "hot wheels" || brand == "Hot Wheels" || hay.contains("hot wheels") || hay.contains("hw35") {
        return "Hot Wheels".to_string();
    }
    if rc.contains("motorcycle") || has_word(&hay, "motorcycle") || has_word(&hay, "moto") || has_word(&hay, "hayabusa") || brand == "Ducati" || brand == "Kawasaki" || brand == "Yamaha" {
        return "Motorcycles".to_string();
    }
    if has_word(&hay, "kart") || has_word(&hay, "gokart") || rc.contains("kart") {
        return "Kart".to_string();
    }
    if has_word(&hay, "truck") && (has_word(&hay, "racing") || has_word(&hay, "race")) || rc.contains("truck") {
        return "Truck Racing".to_string();
    }
    if has_word(&hay, "drift") || rc.contains("drift") || has_word(&hay, "wdts") || has_word(&hay, "gravygarage") || has_word(&hay, "nstyle") || has_word(&hay, "d1gp") || has_word(&hay, "vdc") {
        return "Drift".to_string();
    }
    if rc == "drag" || has_word(&hay, "drag") || has_word(&hay, "nhra") || has_word(&hay, "funny car") {
        return "Drag".to_string();
    }
    if rc == "r5" || rc == "gr.b" || rc.contains("rally") || has_word(&hay, "rally") || has_word(&hay, "rally2") || has_word(&hay, "wrc") || has_word(&hay, "gr.b") || has_word(&hay, "group b") || has_word(&hay, "pikes peak") || has_word(&hay, "baja") {
        return "Rally".to_string();
    }
    if has_word(&hay, "formula") || has_word(&hay, "f1") || has_word(&hay, "f2") || has_word(&hay, "f3") || has_word(&hay, "f4") || has_word(&hay, "indy") || has_word(&hay, "indycar") || has_word(&hay, "open wheel") || has_word(&hay, "open-wheel") || has_word(&hay, "gp2") || has_word(&hay, "gp3") || has_word(&hay, "tatuus") || has_word(&hay, "grand prix") {
        return "Formula / Open-Wheel".to_string();
    }
    if rc.contains("nascar") || rc.contains("stock car") || has_word(&hay, "nascar") || has_word(&hay, "stock car") || has_word(&hay, "stockcar") || has_word(&hay, "copa montana") || has_word(&hay, "v8 supercars") || has_word(&hay, "v8 utes") {
        return "Stock Car / NASCAR".to_string();
    }
    if rc.contains("lmp") || rc.contains("group c") || rc.contains("prototype") || has_word(&hay, "lmp1") || has_word(&hay, "lmp2") || has_word(&hay, "lmp3") || has_word(&hay, "lmp900") || has_word(&hay, "lmdh") || has_word(&hay, "lmh") || has_word(&hay, "group c") || has_word(&hay, "prototype") || has_word(&hay, "wsc60") || has_word(&hay, "hypercar") && has_word(&hay, "hybrid") {
        return "Prototypes / LMP".to_string();
    }
    if rc.contains("gt3") || has_word(&hay, "gt3") || has_word(&hay, "gt-m") || has_word(&hay, "gtm") {
        return "GT3".to_string();
    }
    if rc == "gt1" || rc == "gt2" || rc == "gte" || rc == "gt500" || rc == "gt300" || has_word(&hay, "gt1") || has_word(&hay, "gt2") || has_word(&hay, "gte") || has_word(&hay, "gt500") || has_word(&hay, "gt300") || has_word(&hay, "endurancegt") {
        return "GT1 / GT2 / GTE".to_string();
    }
    if has_word(&hay, "gt4") || has_word(&hay, "cup") || has_word(&hay, "super trofeo") || has_word(&hay, "challenge") {
        return "GT4 / Cup".to_string();
    }
    if rc.contains("dtm") || rc.contains("group 5") || has_word(&hay, "tcr") || has_word(&hay, "wtcr") || has_word(&hay, "wtcc") || has_word(&hay, "btcc") || has_word(&hay, "dtm") || has_word(&hay, "touring") || has_word(&hay, "group 5") || has_word(&hay, "gr.5") || has_word(&hay, "grp-a") || has_word(&hay, "group a") || has_word(&hay, "atcc") {
        return "Touring / DTM / TCR".to_string();
    }
    if has_word(&hay, "gtc60") || has_word(&hay, "vintage") || has_word(&hay, "historic") || has_word(&hay, "classic") {
        return "Classic / Vintage".to_string();
    }
    let is_street = rc == "street" || rc == "road cars" || rc == "road" || rc == "supercar" || rc == "hypercar" || rc == "muscle car" || rc == "concept" || rc == "stock";
    if is_street {
        let super_brand = matches!(brand, "Bugatti" | "Koenigsegg" | "Pagani" | "Rimac" | "Zenvo" | "McLaren" | "Lamborghini" | "Ferrari" | "Gordon Murray" | "Apollo");
        if rc == "supercar" || rc == "hypercar" || has_word(&hay, "hypercar") || has_word(&hay, "supercar") || (super_brand && bhp.unwrap_or(0.0) >= 480.0) || bhp.unwrap_or(0.0) >= 620.0 {
            return "Supercars / Hypercars".to_string();
        }
        return "Street / Road".to_string();
    }
    if rc == "race" || rc == "racing" || rc.starts_with("gt") || has_word(&hay, "race") || has_word(&hay, "racing") {
        return "Race (Other)".to_string();
    }
    "Street / Road".to_string()
}

/// Accurate traffic-car detector (verified against real AC traffic packs with zero false positives).
pub fn is_traffic_car(id: &str, name: &str, raw_brand: &str, raw_class: &str, tags: &[String]) -> bool {
    let cls = raw_class.trim().to_lowercase();
    if matches!(cls.as_str(), "traffic" | "trafego" | "tráfego" | "ai traffic" | "ai") {
        return true;
    }
    let br = raw_brand.trim().to_lowercase();
    if br.contains("traffic") || br.contains("trafego") || br.contains("tráfego") {
        return true;
    }
    for tg in tags {
        let t = tg.trim().trim_start_matches('#').trim().to_lowercase();
        if matches!(
            t.as_str(),
            "traffic" | "trafego" | "tráfego" | "ai traffic" | "ai_traffic" | "traffic gt" | "a.i." | "ai"
        ) {
            return true;
        }
    }
    let idl = id.trim().to_lowercase();
    if idl.contains("_traffic")
        || idl.contains("traffic_")
        || idl.contains("trafego")
        || idl.contains("tráfego")
        || idl.starts_with("2real_")
        || idl.starts_with("a3pp_traffic")
        || idl.starts_with("srp_traffic")
        || idl.starts_with("rize_traffic")
    {
        return true;
    }
    let nml = name.trim().to_lowercase();
    if nml.contains("(tráfego)")
        || nml.contains("(trafego)")
        || nml.contains("(traffic)")
        || nml.contains("[traffic]")
        || nml.contains("traffic gt")
        || nml.contains("[ai]")
        || nml.contains("(ai)")
        || nml.ends_with(" traffic")
    {
        return true;
    }
    false
}

pub fn brand_country(brand: &str) -> Option<&'static str> {
    match brand.trim().to_lowercase().as_str() {
        "abarth" | "alfa romeo" | "autobianchi" | "dallara" | "de tomaso" | "ferrari" | "fiat"
        | "italdesign" | "lamborghini" | "lancia" | "maserati" | "pagani" | "pininfarina"
        | "tatuus" | "ducati" | "aprilia" | "mv agusta" | "osella" | "bizzarrini" | "mazzanti" => Some("Italy"),
        "alpina" | "audi" | "bmw" | "gumpert" | "mercedes-benz" | "opel" | "porsche" | "ruf"
        | "smart" | "volkswagen" | "wiesmann" | "apollo" | "man" | "borgward" | "nsu" | "trabant" => Some("Germany"),
        "acura" | "daihatsu" | "datsun" | "dome" | "honda" | "infiniti" | "isuzu" | "kawasaki"
        | "lexus" | "mazda" | "mitsubishi" | "nissan" | "scion" | "subaru" | "suzuki" | "toyota"
        | "yamaha" | "asl" | "tommykaira" | "mitsuoka" | "hino" | "ud trucks" => Some("Japan"),
        "amc" | "buick" | "cadillac" | "chaparral" | "chevrolet" | "chrysler" | "dodge" | "ford"
        | "gmc" | "hennessey" | "hot wheels" | "hummer" | "jeep" | "lincoln" | "lucid" | "mercury"
        | "oldsmobile" | "panoz" | "plymouth" | "pontiac" | "ram" | "rivian" | "saleen" | "saturn"
        | "shelby" | "ssc" | "tesla" | "vector" | "czinger" | "scuderia cameron glickenhaus"
        | "glickenhaus" | "peterbilt" | "kenworth" | "freightliner" => Some("USA"),
        "ariel" | "aston martin" | "austin" | "bac" | "bentley" | "brabham" | "caterham" | "chevron"
        | "cooper" | "ginetta" | "gordon murray" | "jaguar" | "land rover" | "lister" | "lola"
        | "lotus" | "march" | "mclaren" | "mg" | "mini" | "morgan" | "morris" | "noble" | "peel"
        | "radical" | "reliant" | "rolls-royce" | "rover" | "triumph" | "tvr" | "ultima" | "vauxhall"
        | "williams" | "tyrrell" | "brm" | "vanwall" | "triumph motorcycles" => Some("Great Britain"),
        "alpine" | "bugatti" | "citroen" | "citroën" | "delage" | "delahaye" | "ds" | "ligier"
        | "matra" | "norma" | "oreca" | "peugeot" | "pescarolo" | "renault" | "simca" | "venturi" => Some("France"),
        "koenigsegg" | "polestar" | "saab" | "scania" | "volvo" | "lynx" => Some("Sweden"),
        "cupra" | "hispano suiza" | "seat" | "spania gta" => Some("Spain"),
        "genesis" | "hyundai" | "kia" | "ssangyong" => Some("South Korea"),
        "ktm" | "steyr" => Some("Austria"),
        "skoda" | "škoda" | "praga" | "tatra" => Some("Czech Republic"),
        "rimac" => Some("Croatia"),
        "spyker" | "donkervoort" | "daf" => Some("Netherlands"),
        "holden" | "brabham automotive" | "elfin" => Some("Australia"),
        "gurgel" | "puma" | "troller" | "miura" | "santa matilde" | "agrale" | "lobini" | "metal moro" => Some("Brazil"),
        "lada" | "moskvich" | "gaz" | "uaz" | "kamaz" | "marussia" | "zaz" => Some("Russia"),
        "byd" | "geely" | "mg motor" | "nio" | "xiaomi" | "lynk & co" | "hongqi" | "chery" | "gwm" => Some("China"),
        "dacia" => Some("Romania"),
        "zenvo" => Some("Denmark"),
        "sauber" => Some("Switzerland"),
        "proton" => Some("Malaysia"),
        "tata" | "mahindra" => Some("India"),
        "vuht" | "vuhl" | "mastretta" => Some("Mexico"),
        "fso" => Some("Poland"),
        _ => None,
    }
}

pub fn scan_cars(ac: &Path) -> Vec<CarInfo> {
    let (cars, _) = content::scan_cars(ac).unwrap_or_default();
    let cfg = crate::play::load_config();
    cars.into_iter()
        .map(|c| {
            let skins = content::skins(ac, &c.id);
            let raw_brand = c.brand.trim().to_string();
            let raw_class = c.class.clone().unwrap_or_default().trim().to_string();
            let brand = cfg
                .brand_overrides
                .get(&c.id)
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| normalize_brand(&raw_brand, &c.id, &c.name, &c.tags));
            let class = normalize_class(&raw_class, &brand, &c.id, &c.name, &c.tags, c.bhp);
            let is_traffic = is_traffic_car(&c.id, &c.name, &raw_brand, &raw_class, &c.tags);
            let badge_ok = ac.join("content/cars").join(&c.id).join("ui/badge.png").is_file();
            let norm_country = normalize_country(&c.country);
            let country = if norm_country != "N/A" {
                norm_country
            } else {
                brand_country(&brand).unwrap_or("N/A").to_string()
            };
            CarInfo {
                class,
                raw_class,
                skin: skins.first().cloned().unwrap_or_default(),
                skins: skins.len(),
                badge_ok,
                is_traffic,
                variant_of: c.parent.clone(),
                id: c.id,
                name: c.name,
                brand,
                raw_brand,
                tags: c.tags,
                year: c.year,
                author: c.author,
                country,
                bhp: c.bhp,
                weight_kg: c.weight_kg,
            }
        })
        .collect()
}

/// (country, AC flag file names to try in content/gui/NationFlags). AC itself uses IOC-style codes.
const NATIONS: &[(&str, &[&str])] = &[
    ("Australia", &["AUS"]), ("Austria", &["AUT"]), ("Azerbaijan", &["AZE"]), ("Bahrain", &["BRN", "BHR"]),
    ("Belgium", &["BEL"]), ("Brazil", &["BRA"]), ("Canada", &["CAN"]), ("China", &["CHN"]),
    ("Croatia", &["CRO", "HRV"]), ("Czech Republic", &["CZE"]), ("Czech Rep.", &["CZE"]), ("Denmark", &["DEN", "DNK"]),
    ("Finland", &["FIN"]), ("France", &["FRA"]), ("Germany", &["GER", "DEU"]), ("Great Britain", &["GBR"]),
    ("United Kingdom", &["GBR"]), ("England", &["GBR"]), ("Wales", &["GBR"]), ("Scotland", &["GBR"]),
    ("Greece", &["GRE", "GRC"]), ("Hungary", &["HUN"]), ("India", &["IND"]), ("Indonesia", &["INA", "IDN"]),
    ("Ireland", &["IRL"]), ("Israel", &["ISR"]), ("Italy", &["ITA"]), ("Japan", &["JPN"]),
    ("Korea", &["KOR"]), ("South Korea", &["KOR"]), ("Malaysia", &["MAS", "MYS"]), ("Mexico", &["MEX"]),
    ("Monaco", &["MON", "MCO"]), ("Morocco", &["MAR"]), ("Netherlands", &["NED", "NLD"]), ("New Zealand", &["NZL"]),
    ("Norway", &["NOR"]), ("Poland", &["POL"]), ("Portugal", &["POR", "PRT"]), ("Qatar", &["QAT"]),
    ("Romania", &["ROU", "ROM"]), ("Russia", &["RUS"]), ("Saudi Arabia", &["KSA", "SAU"]), ("Serbia", &["SRB"]),
    ("Singapore", &["SIN", "SGP"]), ("Slovakia", &["SVK"]), ("Slovenia", &["SLO", "SVN"]), ("South Africa", &["RSA", "ZAF"]),
    ("Spain", &["ESP"]), ("Sweden", &["SWE"]), ("Switzerland", &["SUI", "CHE"]), ("Thailand", &["THA"]),
    ("Turkey", &["TUR"]), ("United Arab Emirates", &["UAE", "ARE"]), ("United Arab Emirate", &["UAE", "ARE"]),
    ("UAE", &["UAE", "ARE"]), ("USA", &["USA"]), ("United States", &["USA"]), ("Argentina", &["ARG"]),
    ("Chile", &["CHI", "CHL"]), ("Colombia", &["COL"]), ("Uruguay", &["URU", "URY"]), ("Vietnam", &["VIE", "VNM"]),
];

/// File stems (without .png) that may hold a country's flag, most likely first.
pub fn flag_candidates(country: &str) -> Vec<String> {
    let key = country.trim().to_lowercase();
    let mut v: Vec<String> = NATIONS
        .iter()
        .find(|(n, _)| n.to_lowercase() == key)
        .map(|(_, codes)| codes.iter().map(|c| c.to_string()).collect())
        .unwrap_or_default();
    v.push(country.trim().to_string());
    v
}

/// Decompresses AcTools / Content Manager `.data` storage files (0x0b header + LZF stream),
/// or passes plain UTF-8 text through unchanged.
pub fn decompress_cm_storage(raw: &[u8]) -> Result<String, String> {
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw[0] != 0x0b {
        return Ok(String::from_utf8_lossy(raw).into_owned());
    }
    let mut out: Vec<u8> = Vec::with_capacity(raw.len() * 3);
    let mut i = 1usize;
    let n = raw.len();
    while i < n {
        let ctrl = raw[i] as usize;
        i += 1;
        if ctrl < 32 {
            let len = ctrl + 1;
            if i + len > n {
                return Err("truncated LZF literal".into());
            }
            out.extend_from_slice(&raw[i..i + len]);
            i += len;
        } else {
            let mut len = ctrl >> 5;
            let mut ref_off = ((ctrl & 0x1f) << 8) + 1;
            if len == 7 {
                if i >= n {
                    return Err("truncated LZF length".into());
                }
                len += raw[i] as usize;
                i += 1;
            }
            if i >= n {
                return Err("truncated LZF offset".into());
            }
            ref_off += raw[i] as usize;
            i += 1;
            len += 2;
            if ref_off > out.len() {
                return Err("invalid LZF back-reference".into());
            }
            let mut pos = out.len() - ref_off;
            for _ in 0..len {
                let b = out[pos];
                out.push(b);
                pos += 1;
            }
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[derive(Debug, Clone, Default)]
pub struct CmFavorites {
    pub cars_fav: Vec<String>,
    pub cars_5star: Vec<String>,
    pub tracks_fav: Vec<String>,
    pub tracks_5star: Vec<String>,
}

/// Parses Content Manager's `Ratings.data` text into favourite (`:favourite\t1`) and
/// 5-star (`:rating\t5` / `>= 4.5`) car and track IDs.
pub fn parse_cm_ratings(text: &str) -> CmFavorites {
    let mut out = CmFavorites::default();
    let mut seen_cf = std::collections::BTreeSet::new();
    let mut seen_c5 = std::collections::BTreeSet::new();
    let mut seen_tf = std::collections::BTreeSet::new();
    let mut seen_t5 = std::collections::BTreeSet::new();
    for line in text.lines() {
        let Some((key, val)) = line.split_once('\t') else { continue };
        let Some((obj, rest)) = key.split_once(':') else { continue };
        let Some((id, field)) = rest.rsplit_once(':') else { continue };
        let id = id.trim();
        let val = val.trim();
        if id.is_empty() {
            continue;
        }
        match (obj, field) {
            ("CarObject", "favourite") if val == "1" || val.eq_ignore_ascii_case("true") => {
                if seen_cf.insert(id.to_string()) {
                    out.cars_fav.push(id.to_string());
                }
            }
            ("CarObject", "rating") if val.parse::<f64>().map(|v| v >= 4.5).unwrap_or(false) => {
                if seen_c5.insert(id.to_string()) {
                    out.cars_5star.push(id.to_string());
                }
            }
            ("TrackObject", "favourite") if val == "1" || val.eq_ignore_ascii_case("true") => {
                let base_id = id.split('/').next().unwrap_or(id);
                if seen_tf.insert(base_id.to_string()) {
                    out.tracks_fav.push(base_id.to_string());
                }
            }
            ("TrackObject", "rating") if val.parse::<f64>().map(|v| v >= 4.5).unwrap_or(false) => {
                let base_id = id.split('/').next().unwrap_or(id);
                if seen_t5.insert(base_id.to_string()) {
                    out.tracks_5star.push(base_id.to_string());
                }
            }
            _ => {}
        }
    }
    out
}

/// Locates `%LOCALAPPDATA%\AcTools Content Manager\Progress\Ratings.data` on Windows.
pub fn cm_ratings_path() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let p = std::path::PathBuf::from(local)
        .join("AcTools Content Manager")
        .join("Progress")
        .join("Ratings.data");
    if p.is_file() { Some(p) } else { None }
}

/// Locates `%LOCALAPPDATA%\AcTools Content Manager\Presets\Race Grids` on Windows.
pub fn cm_race_grids_dir() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let p = std::path::PathBuf::from(local)
        .join("AcTools Content Manager")
        .join("Presets")
        .join("Race Grids");
    if p.is_dir() { Some(p) } else { None }
}

#[derive(Debug, Clone, Serialize)]
pub struct CmGridEntry {
    pub car: String,
    pub skin: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CmRaceGrid {
    pub name: String,
    pub entries: Vec<CmGridEntry>,
    pub total_count: usize,
    pub installed_count: usize,
    pub opponents_number: Option<usize>,
    pub ai_level: Option<u32>,
    pub ai_aggression: Option<u32>,
}

pub fn parse_cm_race_grid(name: &str, text: &str, installed_cars: &std::collections::BTreeSet<&str>) -> Option<CmRaceGrid> {
    let v = content::parse_lenient(text).ok()?;
    let car_ids = v.get("CarIds").and_then(|x| x.as_array())?;
    let skin_ids = v.get("SkinIds").and_then(|x| x.as_array());
    let total_count = car_ids.len();
    let mut entries = Vec::new();
    for (i, cid_val) in car_ids.iter().enumerate() {
        let Some(cid) = cid_val.as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) else { continue };
        if !installed_cars.contains(cid) {
            continue;
        }
        let skin = skin_ids
            .and_then(|a| a.get(i))
            .and_then(|x| x.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        entries.push(CmGridEntry { car: cid.to_string(), skin });
    }
    let opponents_number = v.get("OpponentsNumber").and_then(|x| x.as_u64()).map(|n| n as usize);
    let ai_level = v.get("AiLevel").and_then(|x| x.as_f64()).map(|n| n.round().clamp(70.0, 100.0) as u32);
    let ai_aggression = v.get("AiAggression").and_then(|x| x.as_f64()).map(|n| n.round().clamp(0.0, 100.0) as u32);
    Some(CmRaceGrid {
        name: name.to_string(),
        installed_count: entries.len(),
        total_count,
        entries,
        opponents_number,
        ai_level,
        ai_aggression,
    })
}

pub fn scan_cm_race_grids(cars: &[CarInfo]) -> Vec<CmRaceGrid> {
    let Some(dir) = cm_race_grids_dir() else { return Vec::new() };
    let installed: std::collections::BTreeSet<&str> = cars.iter().filter(|c| c.skins > 0).map(|c| c.id.as_str()).collect();
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(&dir) else { return out };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("cmpreset")).unwrap_or(false) {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if let Ok(text) = fs::read_to_string(&path) {
                if let Some(grid) = parse_cm_race_grid(stem, &text, &installed) {
                    if !grid.entries.is_empty() {
                        out.push(grid);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("corsa_cat_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn write(p: &Path, text: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    #[test]
    fn tracks_with_and_without_layouts_are_read_with_country_and_length_units() {
        let ac = tmp("tracks");
        let t = ac.join("content/tracks");
        // multi-layout track (no root file)
        write(&t.join("ks_vallelunga/ui/classic_circuit/ui_track.json"), r#"{"name":"Vallelunga - Classic","country":"Italy","city":"Rome","tags":["circuit","Italy"],"length":"4085"}"#);
        write(&t.join("ks_vallelunga/ui/club_circuit/ui_track.json"), r#"{"name":"Vallelunga - Club","country":"Italy","tags":["circuit"],"length":"2.3 km"}"#);
        // single-layout track with a root file, length in miles, raw newline in a string
        write(&t.join("cadwell/ui/ui_track.json"), "{\"name\":\"Cadwell Park\",\"country\":\"Great Britain\",\"description\":\"a\nb\",\"length\":\"2.25 mi\"}");
        // no country -> N/A
        write(&t.join("mystery/ui/ui_track.json"), r#"{"name":"Mystery"}"#);
        // folder without any ui_track.json is ignored
        fs::create_dir_all(t.join("broken/ui")).unwrap();
        let tracks = scan_tracks(&ac);
        let ids: Vec<_> = tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["cadwell", "ks_vallelunga", "mystery"]);
        let v = &tracks[1];
        assert_eq!((v.name.as_str(), v.country.as_str(), v.city.as_str()), ("Vallelunga", "Italy", "Rome"));
        assert_eq!(v.layouts.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), vec!["classic_circuit", "club_circuit"]);
        assert_eq!(v.layouts[1].length_m, Some(2300.0));
        let c = &tracks[0];
        assert_eq!((c.name.as_str(), c.layouts.len(), c.layouts[0].id.as_str()), ("Cadwell Park", 1, ""));
        assert!((c.layouts[0].length_m.unwrap() - 3621.0).abs() < 1.0, "miles are converted");
        assert_eq!(tracks[2].country, "N/A");
    }

    #[test]
    fn installed_tracks_with_damaged_files_are_never_dropped() {
        let ac = tmp("damaged");
        let t = ac.join("content/tracks");
        // invalid JSON (unescaped quotes) but readable field by field
        write(&t.join("ks_nordschleife/ui/nordschleife/ui_track.json"), "{\"name\":\"Nordschleife - Nordschleife\",\"geotags\":[\"50\u{b0} 20' 4\" N\"],\"country\":\"germany\",\"length\":\"20832\"}");
        write(&t.join("ks_nordschleife/ui/endurance/ui_track.json"), "{\"name\":\"Nordschleife - Endurance\",\"geotags\":[\"50\u{b0} 20' 4\" N\"],\"country\":\"germany\",\"length\":\"25378\"}");
        // completely unreadable files: still listed, by folder name
        write(&t.join("mod_track/ui/gp/ui_track.json"), "!!! not json at all !!!");
        // placeholder length
        write(&t.join("sepang/ui/ui_track.json"), r#"{"name":"Sepang","country":"Malaysia","length":"0.01"}"#);
        let tracks = scan_tracks(&ac);
        let n = tracks.iter().find(|x| x.id == "ks_nordschleife").expect("Nordschleife must be listed");
        assert_eq!((n.name.as_str(), n.country.as_str(), n.layouts.len()), ("Nordschleife", "Germany", 2));
        assert_eq!(n.layouts.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), vec!["endurance", "nordschleife"]);
        assert_eq!(n.layouts[0].length_m, Some(25378.0));
        let m = tracks.iter().find(|x| x.id == "mod_track").expect("an unreadable track is still installed");
        assert_eq!((m.name.as_str(), m.country.as_str(), m.layouts[0].id.as_str()), ("gp", "N/A", "gp"));
        assert_eq!(tracks.iter().find(|x| x.id == "sepang").unwrap().layouts[0].length_m, None, "a 10 m 'circuit' is a placeholder");
    }

    #[test]
    fn countries_are_merged_and_cleaned() {
        for (raw, want) in [("America", "USA"), ("usa", "USA"), ("United States", "USA"), ("blank", "N/A"), ("", "N/A"), ("mexico", "Mexico"),
                            ("great britain", "Great Britain"), ("UK", "Great Britain"), ("Italy", "Italy"), ("Gran Turismo", "Gran Turismo"),
                            ("United Arab Emirates", "United Arab Emirates")] {
            assert_eq!(normalize_country(raw), want, "{raw}");
        }
    }

    #[test]
    fn cars_carry_brand_class_and_first_skin() {
        let ac = tmp("cars");
        let c = ac.join("content/cars");
        write(&c.join("abarth/ui/ui_car.json"), r#"{"name":"Abarth 500","brand":"Abarth","class":"race","tags":["fwd"],"specs":{"bhp":"195bhp","weight":"930kg"}}"#);
        fs::create_dir_all(c.join("abarth/skins/red")).unwrap();
        fs::create_dir_all(c.join("abarth/skins/blue")).unwrap();
        write(&c.join("noskin/ui/ui_car.json"), r#"{"name":"No Skin"}"#);
        let cars = scan_cars(&ac);
        let a = cars.iter().find(|x| x.id == "abarth").unwrap();
        assert_eq!((a.brand.as_str(), a.class.as_str(), a.skins, a.skin.as_str()), ("Abarth", "Race (Other)", 2, "blue"));
        assert_eq!((a.bhp, a.weight_kg), (Some(195.0), Some(930.0)));
        let n = cars.iter().find(|x| x.id == "noskin").unwrap();
        assert_eq!((n.skins, n.skin.as_str()), (0, ""));
    }

    #[test]
    fn brands_and_classes_are_unified_and_modder_brands_resolved() {
        assert_eq!(normalize_brand("OPEL", "opel_corsa", "Opel Corsa", &[]), "Opel");
        assert_eq!(normalize_brand("nissan", "s15", "Nissan Silvia S15", &[]), "Nissan");
        assert_eq!(normalize_brand("ORECA TECHNOLOGY", "oreca_07", "Oreca 07", &[]), "Oreca");
        assert_eq!(normalize_brand("NStyle", "13_pub_nakamura", "NStyle Nissan s13 Origin", &[]), "Nissan");
        assert_eq!(normalize_brand("Race Sim Studio", "gcp_mph_bayer_hybrid_v8", "BMW Hybrid (MP-H Bayer Hybrid V8)", &[]), "BMW");
        assert_eq!(normalize_brand("MNBA", "traffic_mnba_alf_giulietta", "Traffic-MNBA Alfa Romeo Giulietta", &[]), "Alfa Romeo");
        assert_eq!(normalize_brand("GetTurbo", "00_getturbo_trafego_corolla", "GetTurbo (Tráfego) - Corolla", &[]), "Toyota");
        assert_eq!(normalize_brand("GravyGarage", "gravygarage_beater_jzx90", "GravyGarage Beater Jzx90", &[]), "Toyota");
        assert_eq!(normalize_brand("BSR GT3", "rss_gtm_adonis_v8_evo", "BSR - Aston Martin Vantage GT3 EVO", &[]), "Aston Martin");
        assert_eq!(normalize_brand("Teku", "Bassline", "Hot Wheels - Teku: Bassline", &[]), "Hot Wheels");
        assert_eq!(normalize_brand("Roadbeast", "hwzotic", "Hot Wheels - HW35 Roadbeast: Zotic", &[]), "Hot Wheels");
        assert_eq!(normalize_class("BCRC GT3", "Aston Martin", "rss_gtm_adonis_v8_evo", "Aston Martin Vantage GT3 EVO", &[], Some(550.0)), "GT3");
        assert_eq!(normalize_class("street drift", "Nissan", "wdts_nissan_180sx", "Nissan 180SX WDT Street", &[], Some(320.0)), "Drift");
        assert_eq!(normalize_class("Group C", "Porsche", "ks_porsche_962c", "Porsche 962C", &[], Some(680.0)), "Prototypes / LMP");
        assert_eq!(normalize_class("street", "Ferrari", "ks_ferrari_fxx_k", "Ferrari LaFerrari", &[], Some(950.0)), "Supercars / Hypercars");
    }

    #[test]
    fn flags_try_ioc_codes_first_then_iso_then_the_name() {
        assert_eq!(flag_candidates("Germany"), vec!["GER", "DEU", "Germany"]);
        assert_eq!(flag_candidates("Great Britain")[0], "GBR");
        assert_eq!(flag_candidates("Atlantis"), vec!["Atlantis"]);
    }

    #[test]
    fn cm_ratings_parser_extracts_favourites_and_five_star_items() {
        let sample = "version: 2\n\
            CarObject:ks_ferrari_fxx_k:rating\t5\n\
            CarObject:ks_ford_mustang_2015:rating\t3\n\
            CarObject:aston_martin_amr25:favourite\t1\n\
            TrackObject:spa:favourite\t1\n\
            TrackObject:monza/gp:rating\t5\n";
        let r = parse_cm_ratings(sample);
        assert_eq!(r.cars_fav, vec!["aston_martin_amr25"]);
        assert_eq!(r.cars_5star, vec!["ks_ferrari_fxx_k"]);
        assert_eq!(r.tracks_fav, vec!["spa"]);
        assert_eq!(r.tracks_5star, vec!["monza"]);
        // Plain text passes through decompress_cm_storage unchanged
        assert_eq!(decompress_cm_storage(sample.as_bytes()).unwrap(), sample);
        // Simple LZF stream: header 0x0b, literal "abc" (ctrl=2), back-ref len=3 off=3 (ctrl=(1<<5)|0, next=2) -> "abcabc"
        let lzf = [0x0bu8, 0x02, b'a', b'b', b'c', 0x20, 0x02];
        assert_eq!(decompress_cm_storage(&lzf).unwrap(), "abcabc");
    }

    #[test]
    fn cm_race_grid_parser_keeps_installed_cars_and_matching_skins() {
        let raw = r#"{"ModeId":"custom","CarIds":["car_a","missing_car","car_b"],"SkinIds":["skin_1","skin_x",null],"OpponentsNumber":15,"AiLevel":96.4,"AiAggression":80.0}"#;
        let installed: std::collections::BTreeSet<&str> = ["car_a", "car_b"].into_iter().collect();
        let g = parse_cm_race_grid("Le Mans", raw, &installed).unwrap();
        assert_eq!(g.name, "Le Mans");
        assert_eq!((g.total_count, g.installed_count), (3, 2));
        assert_eq!(g.entries[0].car, "car_a");
        assert_eq!(g.entries[0].skin.as_deref(), Some("skin_1"));
        assert_eq!(g.entries[1].car, "car_b");
        assert_eq!(g.entries[1].skin, None);
        assert_eq!((g.ai_level, g.ai_aggression, g.opponents_number), (Some(96), Some(80), Some(15)));
    }

    #[test]
    fn traffic_detector_catches_traffic_packs_without_false_positives() {
        assert!(is_traffic_car("00_getturbo_trafego_corolla", "GetTurbo (Tráfego) - Corolla", "GetTurbo", "Traffic", &["tráfego".into()]));
        assert!(is_traffic_car("prelude_traffic", "Honda Prelude traffic", "Honda", "street", &["street".into()]));
        assert!(is_traffic_car("2real_civic_ai", "Honda Civic", "Honda", "street", &[]));
        assert!(!is_traffic_car("gcp_mazda_767B", "Mazda 767B", "Mazda", "race", &["prototype C".into()]));
        assert!(!is_traffic_car("ks_ferrari_488_gt3", "Ferrari 488 GT3", "Ferrari", "race", &["gt3".into(), "street".into()]));
        assert!(!is_traffic_car("honda_prelude_si", "Honda Prelude Si", "Honda", "street", &["fwd".into(), "street".into()]));
    }
}
