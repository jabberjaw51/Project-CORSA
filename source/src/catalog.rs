//! What is installed: tracks (country, tags, layouts) and cars (brand, class, skins), for the
//! browsers in the series editor. Read straight from the AC folder; nothing is shipped.

use crate::content::{self, parse_length_m, parse_track_json, MIN_TRACK_M};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize)]
pub struct LayoutInfo {
    /// Folder name; empty for a track's default layout.
    pub id: String,
    pub name: String,
    pub length_m: Option<f64>,
    pub pitboxes: Option<u32>,
    pub width: String,
    pub description: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackInfo {
    pub id: String,
    pub name: String,
    pub country: String,
    pub city: String,
    pub author: String,
    pub url: String,
    pub year: Option<i32>,
    pub description: String,
    pub category: String,
    pub tags: Vec<String>,
    pub layouts: Vec<LayoutInfo>,
    pub created_ts: u64,
    pub is_new: bool,
}

fn fold_char(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        other => other,
    }
}

/// Content Manager / Windows Word Sort (`StrCmpLogicalW` / .NET `CurrentCultureIgnoreCase`):
/// Hyphens `-` and apostrophes `'` are ignored in the primary pass (so `-BCRC` sorts under `B`
/// and `ACF- Genesis` sorts before `ACF GT3`), primary symbols (`,`, `.`, `[`, `#`, `!`, `_`) come
/// before digits (natural numeric order), which come before accent/case-folded letters.
pub fn cm_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ac: Vec<char> = a.chars().filter(|&c| c != '-' && c != '\'').collect();
    let bc: Vec<char> = b.chars().filter(|&c| c != '-' && c != '\'').collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ac.len() && j < bc.len() {
        let ca = ac[i];
        let cb = bc[j];
        let ka = if ca.is_ascii_digit() { 1u8 } else if ca.is_alphabetic() { 2 } else { 0 };
        let kb = if cb.is_ascii_digit() { 1u8 } else if cb.is_alphabetic() { 2 } else { 0 };
        if ka != kb {
            return ka.cmp(&kb);
        }
        if ka == 1 {
            let (si, sj) = (i, j);
            while i < ac.len() && ac[i].is_ascii_digit() { i += 1; }
            while j < bc.len() && bc[j].is_ascii_digit() { j += 1; }
            let sa: String = ac[si..i].iter().collect();
            let sb: String = bc[sj..j].iter().collect();
            let na = sa.parse::<u128>().unwrap_or(0);
            let nb = sb.parse::<u128>().unwrap_or(0);
            match na.cmp(&nb) {
                Ordering::Equal => match sa.len().cmp(&sb.len()) {
                    Ordering::Equal => {}
                    ord => return ord,
                },
                ord => return ord,
            }
        } else if ka == 2 {
            let fa = fold_char(ca);
            let fb = fold_char(cb);
            if fa != fb {
                return fa.cmp(&fb);
            }
            i += 1;
            j += 1;
        } else {
            if ca != cb {
                return ca.cmp(&cb);
            }
            i += 1;
            j += 1;
        }
    }
    ac.len().cmp(&bc.len()).then_with(|| a.cmp(b))
}

/// Classifies a track into one of 5 Gran Turismo-style categories:
/// `"world"` | `"original"` | `"city"` | `"rally"` | `"freeroam"`
pub fn classify_track_category(country: &str, name: &str, id: &str, tags: &[String], layouts: &[LayoutInfo]) -> &'static str {
    let tags_l: Vec<String> = tags.iter().map(|t| t.trim().trim_start_matches('#').to_lowercase()).collect();
    let hay = format!(" {} {} {} ", name.to_lowercase(), id.to_lowercase(), tags_l.join(" "));
    let has_tag = |needles: &[&str]| tags_l.iter().any(|t| needles.iter().any(|n| t == n || t.contains(n)));
    let has_text = |needles: &[&str]| needles.iter().any(|n| hay.contains(n));

    // 1. Snow & Rally
    if has_tag(&["rally", "gravel", "dirt", "snow", "ice", "offroad", "off-road", "wrc", "rallycross", "rx", "baja", "neve", "terra"])
        || has_text(&["rally", "gravel", "dirt", "snow", "ice_ring", "ice arena", "offroad", "off-road", "wrc", "rallycross", "dakar", "baja", "subida", "pikes peak"])
    {
        return "rally";
    }

    // 2. Free Roam / Open World / Touge / Highway
    if has_tag(&["freeroam", "free roam", "free-roam", "open world", "open-world", "highway", "touge", "mountain pass", "traffic", "traffic-planner", "cruising", "a2b"])
        || has_text(&[
            "freeroam", "free roam", "free-roam", "mapa livre", "open world", "shutoko", "shuto",
            "srp", "highway", "expressway", "canyons", "la canyons", "lac", "pacific coast",
            "mulholland", "union island", "bella vista", "high force", "azure coast", "balneario",
            "balneário", "burnout", "forza horizon", "touge", "daikoku", "wangan", "belt parkway",
            "fdr", "grandcentralsouth", "hanshin", "hiroshima", "ac_georgia", "ac_ny",
            "bay area", "realparis", "endless floor", "clear lake", "clear_lake", "glencoe",
            "glence", "fukuoka", "nagoya",
        ])
    {
        return "freeroam";
    }

    // 3. City / Street Circuits
    if has_tag(&["street", "city", "urban", "urbano"])
        || has_text(&[
            "street circuit", "city circuit", "monaco", "monte carlo", "baku", "macau", "macao",
            "long beach", "singapore", "marina bay", "detroit", "las vegas", "miami", "pau",
            "vila real", "surfers paradise", "adelaide", "albert park", "montjuic", "norisring",
            "toronto", "jeddah", "tokyo r246", "seattle", "hong kong", "seoul", "barcelona-city",
            "barcelona city", "barcelona cathedral", "st. petersburg", "st pete", "rome",
            "london", "kowloon", "urban",
        ])
    {
        return "city";
    }

    // 4. Original / Fictional Circuits
    if country == "No Location"
        || has_tag(&["fictional", "fantasy", "gran turismo", "gt sport", "gt4", "gt5", "gt6", "gt7", "hot wheels", "acceleracers", "carx", "trackmania"])
        || has_text(&[
            "fictional", "fantasy", "gran turismo", "ps2", "ps3", "gt4", "gt5", "gt6", "gt7",
            "lago maggiore", "trial mountain", "deep forest", "high speed ring", "autumn ring",
            "grand valley", "apricot hill", "mid-field", "midfield", "el capitan", "cape ring",
            "dragon trail", "sardegna", "alsace", "blue moon bay", "broad bean", "kyoto driving park",
            "special stage", "complex string", "black cat county", "ks_black_cat_county",
            "ks_highlands", "highlands", "hot wheels", "acceleracers", "driftplayground",
            "essington", "kameno", "sonyland", "bayview", "mario",
        ])
    {
        return "original";
    }

    // Fallback: very long non-real-world-circuit maps (> 25 km and not Nordschleife/Isle of Man/Targa Florio) -> freeroam
    let max_len = layouts.iter().filter_map(|l| l.length_m).fold(0.0_f64, f64::max);
    if max_len > 26_000.0 && !has_text(&["nordschleife", "nurburgring", "nürburgring", "isle of man", "targa florio", "iom"]) {
        return "freeroam";
    }

    // 5. World Circuits
    "world"
}

#[derive(Debug, Clone, Serialize)]
pub struct CarInfo {
    pub id: String,
    pub name: String,
    pub brand: String,
    pub raw_brand: String,
    #[serde(default)]
    pub extra_brands: Vec<String>,
    pub class: String,
    pub raw_class: String,
    pub tags: Vec<String>,
    pub year: Option<i32>,
    pub author: String,
    pub url: String,
    pub country: String,
    pub bhp: Option<f64>,
    pub weight_kg: Option<f64>,
    /// First skin folder (used for the preview) and how many there are.
    pub skin: String,
    pub skins: usize,
    pub badge_ok: bool,
    pub is_traffic: bool,
    pub is_encrypted: bool,
    pub variant_of: Option<String>,
    pub created_ts: u64,
}

fn read_json(path: &Path) -> Option<Value> {
    fs::read_to_string(path).ok().and_then(|t| parse_track_json(&t))
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").trim().to_string()
}

/// Normalizes an AC `ui_track.json` / `ui_car.json` `"url"` field into a valid `http(s)://` URL, or `""` if blank/invalid.
pub fn normalize_author_url(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() || s.len() > 512 || s.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"') {
        return String::new();
    }
    let low = s.to_ascii_lowercase();
    if matches!(low.as_str(), "-" | "n/a" | "none" | "null" | "unknown" | "http://" | "https://") {
        return String::new();
    }
    let full = if low.starts_with("https://") || low.starts_with("http://") {
        s.to_string()
    } else if low.starts_with("www.") || (s.contains('.') && !s.starts_with('.')) {
        format!("https://{s}")
    } else {
        return String::new();
    };
    // Require a host with at least one dot after the scheme
    let after = full.split("://").nth(1).unwrap_or("");
    let host = after.split('/').next().unwrap_or("");
    if host.len() < 4 || !host.contains('.') || host.starts_with('.') || host.ends_with('.') {
        return String::new();
    }
    full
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

fn year_of(v: &Value) -> Option<i32> {
    match v.get("year") {
        Some(Value::Number(n)) => n.as_i64().map(|y| y as i32),
        Some(Value::String(s)) => s.trim().parse::<i32>().ok(),
        _ => None,
    }
    .filter(|&y| (1880..=2100).contains(&y))
}

/// Canonical real country lookup for aliases, native names, and ISO/IOC codes.
fn canonical_real_country(raw: &str) -> Option<&'static str> {
    let clean = raw
        .trim()
        .to_lowercase()
        .replace('.', "")
        .replace('_', " ");
    let s = clean.trim();
    if s.is_empty() {
        return None;
    }
    match s {
        "usa" | "us" | "america" | "united states" | "united states of america" | "eeuu" => Some("USA"),
        "uk" | "gb" | "gbr" | "en" | "united kingdom" | "great britain" | "england" | "scotland" | "wales" | "northern ireland" | "britain" => Some("Great Britain"),
        "brazil" | "brasil" | "braza" | "br" | "bra" => Some("Brazil"),
        "germany" | "deutschland" | "alemanha" | "ger" | "deu" | "de" => Some("Germany"),
        "italy" | "italia" | "itália" | "ita" | "it" => Some("Italy"),
        "japan" | "japao" | "japão" | "nippon" | "jpn" | "jp" => Some("Japan"),
        "france" | "franca" | "frança" | "fra" | "fr" | "tahiti" | "tahiti road" => Some("France"),
        "spain" | "espana" | "españa" | "espanha" | "esp" | "es" => Some("Spain"),
        "australia" | "aus" | "au" => Some("Australia"),
        "austria" | "osterreich" | "österreich" | "aut" => Some("Austria"),
        "azerbaijan" | "aze" => Some("Azerbaijan"),
        "argentina" | "arg" => Some("Argentina"),
        "bahrain" | "bhr" | "brn" => Some("Bahrain"),
        "belgium" | "belgie" | "belgië" | "belgique" | "belgica" | "bélgica" | "bel" => Some("Belgium"),
        "bosnia" | "bosnia and herzegovina" | "bih" => Some("Bosnia and Herzegovina"),
        "bulgaria" | "bgr" => Some("Bulgaria"),
        "canada" | "can" | "ca" => Some("Canada"),
        "cayman islands" | "cay" => Some("Cayman Islands"),
        "chile" | "chl" | "chi" => Some("Chile"),
        "china" | "prc" | "chn" | "cn" => Some("China"),
        "colombia" | "col" => Some("Colombia"),
        "croatia" | "hrvatska" | "cro" | "hrv" => Some("Croatia"),
        "cyprus" | "cyp" => Some("Cyprus"),
        "czech republic" | "czech rep" | "czechia" | "ceska republika" | "česká republika" | "cze" => Some("Czech Republic"),
        "denmark" | "danmark" | "dinamarca" | "den" | "dnk" => Some("Denmark"),
        "ecuador" | "ecu" => Some("Ecuador"),
        "egypt" | "egito" | "egy" => Some("Egypt"),
        "el salvador" | "esa" => Some("El Salvador"),
        "estonia" | "est" => Some("Estonia"),
        "finland" | "suomi" | "finlandia" | "finlândia" | "fin" => Some("Finland"),
        "georgia" | "geo" => Some("Georgia"),
        "greece" | "grecia" | "grécia" | "gre" | "grc" => Some("Greece"),
        "hong kong" | "hk" | "hkg" => Some("Hong Kong"),
        "hungary" | "hungria" | "magyarorszag" | "hun" => Some("Hungary"),
        "iceland" | "isl" => Some("Iceland"),
        "india" | "ind" => Some("India"),
        "indonesia" | "ina" | "idn" => Some("Indonesia"),
        "ireland" | "irlanda" | "irl" => Some("Ireland"),
        "israel" | "isr" => Some("Israel"),
        "kenya" | "quenia" | "ken" => Some("Kenya"),
        "korea" | "south korea" | "republic of korea" | "kor" => Some("South Korea"),
        "latvia" | "lat" | "lva" => Some("Latvia"),
        "lithuania" | "ltu" => Some("Lithuania"),
        "luxembourg" | "lux" => Some("Luxembourg"),
        "malaysia" | "malasia" | "malásia" | "mas" | "mys" => Some("Malaysia"),
        "malta" | "mlt" => Some("Malta"),
        "mexico" | "méxico" | "mex" => Some("Mexico"),
        "monaco" | "mônaco" | "principality of monaco" | "mon" | "mco" => Some("Monaco"),
        "morocco" | "marrocos" | "maroc" | "mar" => Some("Morocco"),
        "netherlands" | "the netherlands" | "nederland" | "holland" | "holanda" | "ned" | "nld" | "nl" => Some("Netherlands"),
        "new zealand" | "nova zelandia" | "nova zelândia" | "nz" | "nzl" => Some("New Zealand"),
        "norway" | "norge" | "noruega" | "nor" => Some("Norway"),
        "pakistan" | "pak" => Some("Pakistan"),
        "peru" | "per" => Some("Peru"),
        "philippines" | "phi" => Some("Philippines"),
        "poland" | "polska" | "polonia" | "polônia" | "pol" => Some("Poland"),
        "portugal" | "por" | "prt" => Some("Portugal"),
        "qatar" | "catar" | "qat" => Some("Qatar"),
        "romania" | "romenia" | "romênia" | "rou" | "rom" => Some("Romania"),
        "russia" | "russian federation" | "russia federation" | "rússia" | "rus" | "ru" => Some("Russia"),
        "saint vincent and the grenadines" | "st vincent" | "vin" => Some("Saint Vincent and the Grenadines"),
        "san marino" | "smr" => Some("San Marino"),
        "saudi arabia" | "arabia saudita" | "arábia saudita" | "ksa" | "sau" => Some("Saudi Arabia"),
        "serbia" | "srb" => Some("Serbia"),
        "singapore" | "cingapura" | "singapura" | "sin" | "sgp" => Some("Singapore"),
        "slovakia" | "eslovaquia" | "svk" => Some("Slovakia"),
        "slovenia" | "eslovenia" | "slo" | "svn" => Some("Slovenia"),
        "south africa" | "africa do sul" | "áfrica do sul" | "rsa" | "zaf" => Some("South Africa"),
        "sweden" | "sverige" | "suecia" | "suécia" | "swe" => Some("Sweden"),
        "switzerland" | "schweiz" | "suisse" | "svizzera" | "suica" | "suíça" | "sui" | "che" => Some("Switzerland"),
        "taiwan" | "twn" => Some("Taiwan"),
        "thailand" | "tailandia" | "tailândia" | "tha" => Some("Thailand"),
        "tunisia" | "tun" => Some("Tunisia"),
        "turkey" | "turkiye" | "türkiye" | "turquia" | "tur" => Some("Turkey"),
        "ukraine" | "ucrania" | "ucrânia" | "ukr" => Some("Ukraine"),
        "united arab emirates" | "united arab emirate" | "uae" | "are" | "emirates" => Some("United Arab Emirates"),
        "uruguay" | "uruguai" | "uru" | "ury" => Some("Uruguay"),
        "venezuela" | "ven" => Some("Venezuela"),
        "vietnam" | "vietna" | "vie" | "vnm" => Some("Vietnam"),
        _ => None,
    }
}

/// Infer a real country from city, state, or well-known track names when the track's `country`
/// field is missing, blank, or filled with a modder/game label.
fn infer_country_from_text(haystack: &str) -> Option<&'static str> {
    let h = format!(" {} ", haystack.to_lowercase());
    let has_any = |needles: &[&str]| needles.iter().any(|n| h.contains(n));

    if has_any(&[
        "los angeles", "new york", "new-york", "san francisco", "las vegas", "seattle",
        "miami", "daytona", "sebring", "laguna seca", "long beach", "watkins glen",
        "indianapolis", "detroit", "chicago", "california", "nevada", "texas", "florida",
        "virginia", "michigan", "arizona", "colorado", "utah", "oregon", "washington",
        "brooklyn", "manhattan", "road america", "road atlanta", "sonoma", "pikes peak",
        "el capitan", "willow springs", "limerock", "lime rock", "mid-ohio", "mid ohio",
        "barber motorsports", "homestead", "talladega", "charlotte", "pocono", "cota",
    ]) {
        return Some("USA");
    }
    if has_any(&[
        "sao paulo", "são paulo", "rio de janeiro", "interlagos", "curitiba", "goiania",
        "goiânia", "londrina", "cascavel", "balneario", "balneário", "brasilia", "brasília",
        "belo horizonte", "porto alegre", "taruma", "tarumã", "velocitta", "velocittà",
        "jacarepagua", "jacarepaguá", "campo grande", "florianopolis", "florianópolis",
        "guaruja", "guarujá", "fortaleza", "salvador", "recife", "cuiaba", "cuiabá",
        "mirandopolis", "mirandópolis", "deodoro", "santa catarina", "parana", "paraná",
        "minas gerais",
    ]) {
        return Some("Brazil");
    }
    if has_any(&[
        "tokyo", "tóquio", "osaka", "tsukuba", "suzuka", "fuji", "motegi", "ebisu",
        "yokohama", "hiroshima", "kobe", "okayama", "sugo", "autopolis", "shibuya",
        "shibuja", "ginza", "shuto", "daikoku", "hakone", "akina", "haruna", "irohazaka",
        "gunsai", "nikko", "meihan", "bihoku", "sekia", "okinawa", "sapporo", "nagoya",
        "kyoto", "matsuyama", "fukuoka",
    ]) {
        return Some("Japan");
    }
    if has_any(&[
        "silverstone", "brands hatch", "donington", "oulton park", "snetterton",
        "thruxton", "cadwell", "croft", "knockhill", "goodwood", "castle combe",
        "london", "liverpool", "manchester", "birmingham", "edinburgh", "glasgow",
        "forza horizon 4", "yorkshire", "kent", "derbyshire", "scotland", "england",
    ]) {
        return Some("Great Britain");
    }
    if has_any(&[
        "nordschleife", "nurburgring", "nürburgring", "adenau", "hockenheim", "stuttgart",
        "munich", "berlin", "hamburg", "oschersleben", "sachsenring", "lausitzring",
        "norisring", "bilster berg", "avus", "solitude",
    ]) {
        return Some("Germany");
    }
    if has_any(&[
        "monza", "imola", "mugello", "vallelunga", "misano", "magione", "trento",
        "milan", "milano", "rome", "roma", "turin", "torino", "napoli", "florence",
        "firenze", "venice", "venezia", "aosta", "pergusa", "varano", "franciacorta",
        "adria", "targa florio", "sicily", "sicilia",
    ]) {
        return Some("Italy");
    }
    if has_any(&[
        "le mans", "paris", "paul ricard", "magny-cours", "magny cours", "dijon",
        "charade", "pau", "rouen", "reims", "nice", "lyon", "marseille", "cote d'azur",
        "côte d'azur", "albi", "nogaro", "ledenon", "lédenon", "anneau du rhin",
    ]) {
        return Some("France");
    }
    if has_any(&[
        "barcelona", "catalunya", "madrid", "jarama", "jerez", "valencia", "aragon",
        "aragón", "motorland", "navarra", "ascari", "montjuic", "montjuïc", "asturias",
        "montserrat", "tenerife", "ibiza",
    ]) {
        return Some("Spain");
    }
    if has_any(&["moskow", "moscow", "moscou", "sochi", "kazan", "karelia", "st petersburg", "smolensk"]) {
        return Some("Russia");
    }
    if has_any(&["giza", "cairo", "alexandria", "pyramids"]) {
        return Some("Egypt");
    }
    if has_any(&["jeddah", "riyadh", "dakar 2023", "dakar 23", "dirab", "qiddiya"]) {
        return Some("Saudi Arabia");
    }
    if has_any(&["abu dhabi", "yas marina", "dubai"]) {
        return Some("United Arab Emirates");
    }
    if has_any(&["bathurst", "melbourne", "sydney", "adelaide", "phillip island", "eastern creek", "sandown", "surfers paradise", "gold coast"]) {
        return Some("Australia");
    }
    if has_any(&["montreal", "montréal", "toronto", "vancouver", "quebec", "mosport", "calabogie", "trois-rivieres"]) {
        return Some("Canada");
    }
    if has_any(&["francorchamps", "zolder", "chimay", "mettet", "bruxelles", "brussels"]) {
        return Some("Belgium");
    }
    if has_any(&["zandvoort", "assen", "amsterdam", "rotterdam", "apeldoorn"]) {
        return Some("Netherlands");
    }
    if has_any(&["spielberg", "red bull ring", "salzburg", "salzburgring", "vienna", "wien", "rechberg"]) {
        return Some("Austria");
    }
    if has_any(&["portimao", "portimão", "estoril", "algarve", "lisbon", "lisboa", "porto", "braga", "vila real"]) {
        return Some("Portugal");
    }
    if has_any(&["monte carlo", "monaco"]) {
        return Some("Monaco");
    }
    if has_any(&["buenos aires", "potrero", "termas de rio hondo", "cordoba", "córdoba", "rosario", "rafaela", "galvez"]) {
        return Some("Argentina");
    }
    if has_any(&["mexico city", "ciudad de mexico", "hermanos rodriguez", "monterrey", "guadalajara"]) {
        return Some("Mexico");
    }
    if has_any(&["tbilisi"]) {
        return Some("Georgia");
    }
    if has_any(&["hong kong", "kowloon", "macau", "macao"]) {
        return Some("Hong Kong");
    }
    if has_any(&["shanghai", "zhuhai", "beijing", "guangzhou", "chengdu", "ningbo"]) {
        return Some("China");
    }
    if has_any(&["sepang", "kuala lumpur"]) {
        return Some("Malaysia");
    }
    if has_any(&["mandalika", "jakarta", "sentul"]) {
        return Some("Indonesia");
    }
    if has_any(&["budapest", "hungaroring", "mogyorod", "mogyoród"]) {
        return Some("Hungary");
    }
    if has_any(&["brno", "prague", "praha", "most"]) {
        return Some("Czech Republic");
    }
    if has_any(&["istanbul", "marmaris"]) {
        return Some("Turkey");
    }
    if has_any(&["kyalami", "johannesburg", "cape town", "zwartkops"]) {
        return Some("South Africa");
    }
    if has_any(&["helsinki", "ahvenisto", "alastaro", "kouvola"]) {
        return Some("Finland");
    }
    if has_any(&["oslo", "rudskogen", "valerbanen"]) {
        return Some("Norway");
    }
    if has_any(&["anderstorp", "mantorp", "knutstorp", "stockholm", "gothenburg"]) {
        return Some("Sweden");
    }
    if has_any(&["lauterbrunnen", "grindelwald", "zurich", "geneva", "eiger", "bremgarten"]) {
        return Some("Switzerland");
    }
    None
}

/// Country as the player should see it: empty/placeholder values become "N/A", common aliases and
/// differently-cased spellings are merged ("America" and "usa" are the USA, "mexico" is Mexico).
pub fn normalize_country(raw: &str) -> String {
    let t = raw.trim();
    if let Some(real) = canonical_real_country(t) {
        return real.to_string();
    }
    match t.to_lowercase().as_str() {
        "" | "blank" | "none" | "n/a" | "na" | "unknown" | "unknow" | "-" => "N/A".to_string(),
        _ if t == t.to_lowercase() => t.split_whitespace().map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() }).collect::<Vec<_>>().join(" "),
        _ => t.to_string(),
    }
}

/// Resolves a track's country to a canonical real country name (checking country, city, name, and id),
/// or `"No Location"` when the track is fictional / has no identifiable real-world location.
pub fn resolve_track_country(raw_country: &str, city: &str, name: &str, id: &str) -> String {
    if let Some(real) = canonical_real_country(raw_country) {
        return real.to_string();
    }
    if let Some(real) = canonical_real_country(city) {
        return real.to_string();
    }
    if let Some(real) = infer_country_from_text(city) {
        return real.to_string();
    }
    if let Some(real) = infer_country_from_text(raw_country) {
        return real.to_string();
    }
    let combo = format!("{name} {id}");
    if let Some(real) = infer_country_from_text(&combo) {
        return real.to_string();
    }
    "No Location".to_string()
}

/// "Vallelunga - Classic" -> "Vallelunga" (the part before the layout name).
fn base_name(layout_name: &str) -> String {
    layout_name.split_once(" - ").map(|(a, _)| a).unwrap_or(layout_name).trim().to_string()
}

fn cm_new_period_secs() -> u64 {
    let days = cm_values_path()
        .and_then(|p| fs::read(&p).ok())
        .and_then(|raw| decompress_cm_storage(&raw).ok())
        .map(|t| parse_cm_new_period_days(&t))
        .unwrap_or(7);
    days.saturating_mul(86_400)
}

pub fn scan_tracks(ac: &Path) -> Vec<TrackInfo> {
    let dir = ac.join("content/tracks");
    let mut ids: Vec<String> = fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    ids.sort();
    let new_period_secs = cm_new_period_secs();
    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut out = Vec::new();
    for id in ids {
        let (has_root, subs) = content::track_layouts(ac, &id);
        let ui = dir.join(&id).join("ui");
        let mut layouts = Vec::new();
        let mut meta: Option<Value> = None;
        if has_root {
            if let Some(v) = read_json(&ui.join("ui_track.json")) {
                layouts.push(LayoutInfo {
                    id: String::new(),
                    name: text(&v, "name"),
                    length_m: length_of(&v),
                    pitboxes: pitboxes_of(&v),
                    width: text(&v, "width"),
                    description: text(&v, "description"),
                    url: normalize_author_url(&text(&v, "url")),
                });
                meta = Some(v);
            }
        }
        for sub in subs {
            if let Some(v) = read_json(&ui.join(&sub).join("ui_track.json")) {
                layouts.push(LayoutInfo {
                    id: sub.clone(),
                    name: text(&v, "name"),
                    length_m: length_of(&v),
                    pitboxes: pitboxes_of(&v),
                    width: text(&v, "width"),
                    description: text(&v, "description"),
                    url: normalize_author_url(&text(&v, "url")),
                });
                if meta.is_none() {
                    meta = Some(v);
                }
            }
        }
        // A track whose description files cannot be read at all is still installed: list it by folder name.
        if meta.is_none() {
            if layouts.is_empty() {
                layouts = if has_root {
                    vec![LayoutInfo { id: String::new(), name: id.clone(), length_m: None, pitboxes: None, width: String::new(), description: String::new(), url: String::new() }]
                } else {
                    Vec::new()
                };
                for sub in content::track_layouts(ac, &id).1 {
                    layouts.push(LayoutInfo { id: sub.clone(), name: sub, length_m: None, pitboxes: None, width: String::new(), description: String::new(), url: String::new() });
                }
            }
            if layouts.is_empty() {
                continue;
            }
        }
        let meta = meta.unwrap_or(Value::Null);
        let first_name = layouts.first().map(|l| l.name.clone()).unwrap_or_default();
        let name = if layouts.len() > 1 { base_name(&first_name) } else { first_name };
        let display_name = if name.is_empty() { id.clone() } else { name };
        let city_raw = text(&meta, "city");
        let city = match city_raw.to_lowercase().as_str() {
            "blank" | "none" | "n/a" | "unknown" | "unknow" | "-" => String::new(),
            _ => city_raw,
        };
        let country = resolve_track_country(&text(&meta, "country"), &city, &display_name, &id);
        let tags: Vec<String> = meta
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let category = classify_track_category(&country, &display_name, &id, &tags, &layouts).to_string();
        let created_ts = fs::metadata(dir.join(&id))
            .ok()
            .and_then(|m| m.created().ok().or_else(|| m.modified().ok()))
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let is_new = created_ts > 0 && now_ts.saturating_sub(created_ts) <= new_period_secs;
        let url = {
            let u = normalize_author_url(&text(&meta, "url"));
            if !u.is_empty() {
                u
            } else {
                layouts.iter().find(|l| !l.url.is_empty()).map(|l| l.url.clone()).unwrap_or_default()
            }
        };
        out.push(TrackInfo {
            name: display_name,
            id,
            country,
            city,
            author: text(&meta, "author"),
            url,
            year: year_of(&meta),
            description: text(&meta, "description"),
            category,
            tags,
            layouts,
            created_ts,
            is_new,
        });
    }
    out.sort_by(|a, b| cm_cmp(&a.name, &b.name));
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
    ("HiPole Vento", &["hipole vento", "hipole"]),
    ("Holden", &["holden"]),
    ("Honda", &["honda"]),
    ("Hot Wheels", &["hot wheels", "hotwheels", "teku", "silencerz", "street breed", "wave rippers", "roadbeast", "racing drone", "metal maniacs", "dune ratz", "scorchers"]),
    ("Hyundai", &["hyundai"]),
    ("Infiniti", &["infiniti"]),
    ("Isotta Fraschini", &["isotta fraschini", "isottisotta franchini", "isotta"]),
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
    ("Lister", &["lister"]),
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
    ("Rebellion", &["rebellion"]),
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
    ("macca", "McLaren"), ("mclenna", "McLaren"), ("720s", "McLaren"), ("650s", "McLaren"), ("mp4-", "McLaren"), ("senna", "McLaren"), ("f1 gtr", "McLaren"),
    ("mercer", "Mercedes-Benz"), ("maures", "Mercedes-Benz"), ("amg gt", "Mercedes-Benz"), ("sls amg", "Mercedes-Benz"), ("190e", "Mercedes-Benz"), ("clk gtr", "Mercedes-Benz"),
    ("lux v8", "Lexus"), ("lfa", "Lexus"), ("rc f", "Lexus"), ("is300", "Lexus"),
    ("callahan", "Cadillac"), ("cadenza", "Cadillac"), ("v-series.r", "Cadillac"), ("cts-v", "Cadillac"),
    ("hyperion", "Ford"), ("fortix", "Ford"), ("mustang", "Ford"), ("gt40", "Ford"), ("escort", "Ford"), ("sierra", "Ford"), ("focus", "Ford"), ("fiesta", "Ford"), ("mondeo", "Ford"),
    ("cortex", "Chevrolet"), ("chevrette", "Chevrolet"), ("cherette", "Chevrolet"), ("corvette", "Chevrolet"), ("camaro", "Chevrolet"), ("chevelle", "Chevrolet"), ("impala", "Chevrolet"), ("opala", "Chevrolet"), ("caravan", "Chevrolet"), ("chevette", "Chevrolet"), ("montana", "Chevrolet"), ("cruze", "Chevrolet"), ("tracker", "Chevrolet"), ("celta", "Chevrolet"), ("kadett", "Chevrolet"), ("monza", "Chevrolet"), ("silverado", "Chevrolet"),
    ("nisumo", "Nissan"), ("silvia", "Nissan"), ("180sx", "Nissan"), ("200sx", "Nissan"), ("240sx", "Nissan"), ("s13", "Nissan"), ("s14", "Nissan"), ("s15", "Nissan"), ("skyline", "Nissan"), ("gt-r", "Nissan"), ("r32", "Nissan"), ("r33", "Nissan"), ("r34", "Nissan"), ("r35", "Nissan"), ("350z", "Nissan"), ("370z", "Nissan"), ("laurel", "Nissan"), ("cefiro", "Nissan"), ("gojira", "Nissan"),
    ("toyama", "Toyota"), ("moyoda", "Toyota"), ("supra", "Toyota"), ("chaser", "Toyota"), ("jzx90", "Toyota"), ("jzx100", "Toyota"), ("jzx110", "Toyota"), ("ae86", "Toyota"), ("corolla", "Toyota"), ("gt86", "Toyota"), ("gr86", "Toyota"), ("mr2", "Toyota"), ("altezza", "Toyota"), ("celica", "Toyota"), ("camry", "Toyota"), ("yaris", "Toyota"), ("hilux", "Toyota"), ("ts040", "Toyota"), ("ts050", "Toyota"), ("gr010", "Toyota"),
    ("akuro", "Acura"), ("arden", "Acura"),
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
    ("vokker", "Volvo"),
    ("commodore", "Holden"), ("monaro", "Holden"),
    ("alfio romani", "Alfa Romeo"), ("alfio", "Alfa Romeo"), ("giulietta", "Alfa Romeo"), ("giulia", "Alfa Romeo"), ("155", "Alfa Romeo"), ("4c", "Alfa Romeo"), ("8c", "Alfa Romeo"),
    ("isola santini", "Isotta Fraschini"),
    ("revenga", "Rebellion"),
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

fn detect_brand_in_text(text: &str, allow_model_hints: bool) -> Option<&'static str> {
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
    if allow_model_hints {
        // Check known model / mod-codename hints only when raw_brand is a modder/pack or empty.
        for (hint, canon) in MODEL_BRAND_HINTS {
            let norm_h = hint.replace('_', " ").replace('-', " ");
            if has_word(&lower, &norm_h) {
                return Some(canon);
            }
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
        "race sim studio", "rss", "vrc", "f1 vrc", "urd", "united racing design", "unitedracingdesign",
        "mnba", "getturbo", "nstyle", "gravygarage", "t5",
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

/// Fictional codenames used exclusively by Race Sim Studio (RSS), VRC Modding Team, and United Racing Design (URD).
/// Scoped to those studios so common words ("tornado", "shadow", "mare", "aura", "aero", "dagger", "venom", etc.)
/// never misclassify unrelated cars (e.g. Berta Tornado SP, Shadow's Garage Camaro).
const STUDIO_CODENAME_BRANDS: &[(&str, &str)] = &[
    ("ferruccio", "Ferrari"), ("furiano", "Ferrari"), ("ferrenzo", "Ferrari"),
    ("protech", "Porsche"), ("darche", "Porsche"),
    ("bayer", "BMW"), ("bayro", "BMW"), ("beamer", "BMW"), ("bevor", "BMW"),
    ("mercer", "Mercedes-Benz"), ("maures", "Mercedes-Benz"),
    ("auriel", "Audi"), ("aura", "Audi"), ("aero", "Audi"),
    ("lanzo", "Lamborghini"),
    ("macca", "McLaren"), ("mclenna", "McLaren"),
    ("adonis", "Aston Martin"), ("arthur merlin", "Aston Martin"), ("urd egt am", "Aston Martin"),
    ("callahan", "Cadillac"), ("cadenza", "Cadillac"),
    ("cortex", "Chevrolet"), ("chevrette", "Chevrolet"), ("cherette", "Chevrolet"), ("michigan", "Chevrolet"),
    ("hyperion", "Ford"), ("fortix", "Ford"), ("mare", "Ford"), ("detroit", "Ford"),
    ("vortex", "Dodge"), ("dagger", "Dodge"), ("venom", "Dodge"), ("vider", "Dodge"),
    ("tornado", "Lister"),
    ("shadow", "Saleen"),
    ("nisumo", "Nissan"), ("gojira", "Nissan"), ("shiro", "Nissan"),
    ("toyama", "Toyota"), ("moyoda", "Toyota"),
    ("arden", "Acura"), ("akuro", "Acura"),
    ("lux v8", "Lexus"), ("lux", "Lexus"),
    ("alfio romani", "Alfa Romeo"), ("alfio", "Alfa Romeo"),
    ("pageau", "Peugeot"),
    ("renoir", "Renault"),
    ("vorax", "Vauxhall"),
    ("vokker", "Volvo"),
    ("isola", "Isotta Fraschini"),
    ("revenga", "Rebellion"), ("revolution", "Rebellion"),
    ("loire07", "Oreca"), ("loire", "Oreca"),
    ("px320", "Ligier"),
];

/// Identifies if a car is a Race Sim Studio (RSS), VRC, or United Racing Design (URD) mod
/// so it can be linked to its real manufacturer while ALSO remaining browsable under its studio brand.
pub fn detect_studio_brand(raw_brand: &str, car_id: &str, author: &str) -> Option<&'static str> {
    let rb = raw_brand.trim().to_lowercase();
    let id = car_id.trim().to_lowercase();
    let au = author.trim().to_lowercase();

    if au.contains("race sim studio")
        || rb == "race sim studio"
        || rb == "rss"
        || id.starts_with("rss_")
    {
        return Some("Race Sim Studio");
    }
    if au.contains("vrc")
        || au.contains("virtual racing cars")
        || rb == "vrc"
        || rb.starts_with("f1 vrc")
        || id.starts_with("vrc_")
    {
        return Some("VRC");
    }
    if au.contains("united racing design")
        || au.contains("unitedracingdesign")
        || rb == "united racing design"
        || rb == "unitedracingdesign"
        || id.starts_with("urd_")
    {
        return Some("URD");
    }
    None
}

/// Resolves the real vehicle manufacturer for an RSS/VRC/URD car from explicit names or fictional codenames.
pub fn resolve_studio_real_brand(raw_brand: &str, car_id: &str, car_name: &str, tags: &[String]) -> Option<&'static str> {
    if let Some(canon) = match_known_brand_exact(raw_brand) {
        return Some(canon);
    }
    let combined = format!("{raw_brand} {car_name} {car_id} {}", tags.join(" "));
    if let Some(canon) = detect_brand_in_text(&combined, false) {
        return Some(canon);
    }
    let lower = combined.to_lowercase().replace('_', " ").replace('-', " ");
    for (code, canon) in STUDIO_CODENAME_BRANDS {
        if has_word(&lower, code) {
            return Some(canon);
        }
    }
    detect_brand_in_text(&combined, true)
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
        if let Some(canon) = detect_brand_in_text(trimmed, false) {
            return canon.to_string();
        }
    }
    // Try extracting the real manufacturer from the car's name, folder id, and tags.
    // Only apply loose model-name hints (like "uno" -> Fiat) when raw_brand is empty or a modder/pack,
    // so genuine/custom brands like "HiPole Vento" ("Vento Uno") are never hijacked.
    let combined = format!("{car_name} {car_id} {}", tags.join(" "));
    if let Some(canon) = detect_brand_in_text(&combined, looks_noisy) {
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
        "abarth" | "alfa romeo" | "autobianchi" | "cizeta" | "dallara" | "de tomaso" | "ferrari" | "fiat"
        | "isotta fraschini" | "italdesign" | "lamborghini" | "lancia" | "maserati" | "pagani" | "pininfarina"
        | "tatuus" | "ducati" | "aprilia" | "mv agusta" | "osella" | "bizzarrini" | "mazzanti" => Some("Italy"),
        "alpina" | "audi" | "bmw" | "gumpert" | "mercedes-benz" | "opel" | "porsche" | "ruf"
        | "smart" | "volkswagen" | "wiesmann" | "apollo" | "man" | "borgward" | "nsu" | "trabant" => Some("Germany"),
        "acura" | "daihatsu" | "datsun" | "dome" | "honda" | "infiniti" | "isuzu" | "kawasaki"
        | "lexus" | "mazda" | "mitsubishi" | "nissan" | "scion" | "subaru" | "suzuki" | "toyota"
        | "yamaha" | "asl" | "autobacs" | "tommykaira" | "mitsuoka" | "hino" | "ud trucks" => Some("Japan"),
        "amc" | "buick" | "cadillac" | "chaparral" | "chevrolet" | "chrysler" | "dodge" | "ford"
        | "gmc" | "hennessey" | "hot wheels" | "hummer" | "jeep" | "lincoln" | "lucid" | "mercury"
        | "oldsmobile" | "panoz" | "plymouth" | "pontiac" | "ram" | "rivian" | "saleen" | "saturn"
        | "shelby" | "ssc" | "tesla" | "vector" | "czinger" | "scuderia cameron glickenhaus"
        | "glickenhaus" | "peterbilt" | "kenworth" | "freightliner" => Some("USA"),
        "ariel" | "aston martin" | "austin" | "bac" | "bentley" | "brabham" | "caterham" | "chevron"
        | "cooper" | "ginetta" | "gordon murray" | "jaguar" | "land rover" | "lister" | "lola"
        | "lotus" | "lotus classic cars" | "march" | "marcos" | "mclaren" | "mg" | "mini" | "morgan" | "morris" | "noble" | "peel"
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
        "gurgel" | "puma" | "troller" | "miura" | "santa matilde" | "agrale" | "lobini" | "metal moro" | "formula truck" => Some("Brazil"),
        "berta" | "crespi" | "torino" | "pronello" | "bucci" | "anasagasti" => Some("Argentina"),
        "lada" | "moskvich" | "gaz" | "uaz" | "kamaz" | "marussia" | "zaz" => Some("Russia"),
        "byd" | "geely" | "mg motor" | "nio" | "xiaomi" | "lynk & co" | "hongqi" | "chery" | "gwm" | "hipole vento" | "hipole" => Some("China"),
        "dacia" => Some("Romania"),
        "zenvo" => Some("Denmark"),
        "sauber" | "rebellion" => Some("Switzerland"),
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
    let mut out: Vec<CarInfo> = cars
        .into_iter()
        .map(|c| {
            let skins = content::skins(ac, &c.id);
            let raw_brand = c.brand.trim().to_string();
            let raw_class = c.class.clone().unwrap_or_default().trim().to_string();
            let studio = detect_studio_brand(&raw_brand, &c.id, &c.author);
            let brand = cfg
                .brand_overrides
                .get(&c.id)
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if let Some(st) = studio {
                        if let Some(real) = resolve_studio_real_brand(&raw_brand, &c.id, &c.name, &c.tags) {
                            real.to_string()
                        } else {
                            st.to_string()
                        }
                    } else {
                        normalize_brand(&raw_brand, &c.id, &c.name, &c.tags)
                    }
                });
            let extra_brands = match studio {
                Some(st) if !brand.eq_ignore_ascii_case(st) => vec![st.to_string()],
                _ => Vec::new(),
            };
            let class = normalize_class(&raw_class, &brand, &c.id, &c.name, &c.tags, c.bhp);
            let is_traffic = is_traffic_car(&c.id, &c.name, &raw_brand, &raw_class, &c.tags);
            let car_dir = ac.join("content/cars").join(&c.id);
            let badge_ok = car_dir.join("ui/badge.png").is_file();
            let is_encrypted = crate::kn5::is_car_dir_encrypted(&car_dir);
            let created_ts = fs::metadata(&car_dir)
                .ok()
                .and_then(|m| m.created().ok().or_else(|| m.modified().ok()))
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let country = if studio.is_some() && !extra_brands.is_empty() {
                brand_country(&brand).or_else(|| canonical_real_country(&c.country))
            } else {
                canonical_real_country(&c.country).or_else(|| brand_country(&brand))
            }
            .unwrap_or("N/A")
            .to_string();
            CarInfo {
                class,
                raw_class,
                skin: skins.first().cloned().unwrap_or_default(),
                skins: skins.len(),
                badge_ok,
                is_traffic,
                is_encrypted,
                variant_of: c.parent.clone(),
                created_ts,
                id: c.id,
                name: c.name,
                brand,
                raw_brand,
                extra_brands,
                tags: c.tags,
                year: c.year,
                author: c.author,
                url: normalize_author_url(&c.url),
                country,
                bhp: c.bhp,
                weight_kg: c.weight_kg,
            }
        })
        .collect();
    // Sort in Content Manager natural order by default
    out.sort_by(|a, b| cm_cmp(&a.name, &b.name));
    out
}

/// (country, AC flag file names to try in content/gui/NationFlags). AC itself uses IOC-style codes.
const NATIONS: &[(&str, &[&str])] = &[
    ("Australia", &["AUS"]), ("Austria", &["AUT"]), ("Azerbaijan", &["AZE"]), ("Bahrain", &["BRN", "BHR"]),
    ("Belgium", &["BEL"]), ("Bosnia and Herzegovina", &["BIH"]), ("Brazil", &["BRA"]), ("Bulgaria", &["BUL", "BGR"]),
    ("Canada", &["CAN"]), ("Cayman Islands", &["CAY", "CYM"]), ("China", &["CHN"]),
    ("Croatia", &["CRO", "HRV"]), ("Cyprus", &["CYP"]), ("Czech Republic", &["CZE"]), ("Czech Rep.", &["CZE"]),
    ("Denmark", &["DEN", "DNK"]), ("Ecuador", &["ECU"]), ("Egypt", &["EGY"]), ("El Salvador", &["ESA", "SLV"]),
    ("Estonia", &["EST"]), ("Finland", &["FIN"]), ("France", &["FRA"]), ("Georgia", &["GEO"]),
    ("Germany", &["GER", "DEU"]), ("Great Britain", &["GBR"]),
    ("United Kingdom", &["GBR"]), ("England", &["GBR"]), ("Wales", &["GBR"]), ("Scotland", &["GBR"]),
    ("Greece", &["GRE", "GRC"]), ("Hong Kong", &["HKG"]), ("Hungary", &["HUN"]), ("Iceland", &["ISL"]),
    ("India", &["IND"]), ("Indonesia", &["INA", "IDN"]),
    ("Ireland", &["IRL"]), ("Israel", &["ISR"]), ("Italy", &["ITA"]), ("Japan", &["JPN"]), ("Kenya", &["KEN"]),
    ("Korea", &["KOR"]), ("South Korea", &["KOR"]), ("Latvia", &["LAT", "LVA"]), ("Lithuania", &["LTU"]),
    ("Luxembourg", &["LUX"]), ("Malaysia", &["MAS", "MYS"]), ("Malta", &["MLT"]), ("Mexico", &["MEX"]),
    ("Monaco", &["MON", "MCO"]), ("Morocco", &["MAR"]), ("Netherlands", &["NED", "NLD"]), ("New Zealand", &["NZL"]),
    ("Norway", &["NOR"]), ("Pakistan", &["PAK"]), ("Peru", &["PER"]), ("Philippines", &["PHI", "PHL"]),
    ("Poland", &["POL"]), ("Portugal", &["POR", "PRT"]), ("Qatar", &["QAT"]),
    ("Romania", &["ROU", "ROM"]), ("Russia", &["RUS"]), ("Saint Vincent and the Grenadines", &["VIN", "VCT"]),
    ("San Marino", &["SMR"]), ("Saudi Arabia", &["KSA", "SAU"]), ("Serbia", &["SRB"]),
    ("Singapore", &["SIN", "SGP"]), ("Slovakia", &["SVK"]), ("Slovenia", &["SLO", "SVN"]), ("South Africa", &["RSA", "ZAF"]),
    ("Spain", &["ESP"]), ("Sweden", &["SWE"]), ("Switzerland", &["SUI", "CHE"]), ("Taiwan", &["TPE", "TWN"]),
    ("Thailand", &["THA"]), ("Tunisia", &["TUN"]), ("Turkey", &["TUR"]), ("Ukraine", &["UKR"]),
    ("United Arab Emirates", &["UAE", "ARE"]), ("United Arab Emirate", &["UAE", "ARE"]),
    ("UAE", &["UAE", "ARE"]), ("USA", &["USA"]), ("United States", &["USA"]), ("Argentina", &["ARG"]),
    ("Chile", &["CHI", "CHL"]), ("Colombia", &["COL"]), ("Uruguay", &["URU", "URY"]), ("Venezuela", &["VEN"]),
    ("Vietnam", &["VIE", "VNM"]),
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

/// Returns the ISO 3166-1 alpha-3 code that Assetto Corsa's `content/gui/NationFlags/<CODE>.png`
/// expects (e.g. "Germany" -> "DEU", "Netherlands" -> "NLD", "Brazil" -> "BRA").
/// Country names offered to the player, one per flag code, alphabetical.
pub fn nation_names() -> Vec<&'static str> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out: Vec<&str> = NATIONS.iter().filter(|(_, codes)| seen.insert(codes[0])).map(|(n, _)| *n).collect();
    out.sort_unstable();
    out
}

pub fn iso_nation_code(country: &str) -> String {
    let clean = country.trim();
    if clean.is_empty() {
        return "ITA".to_string();
    }
    let key = clean.to_lowercase();
    if let Some((_, codes)) = NATIONS.iter().find(|(n, codes)| {
        n.to_lowercase() == key || codes.iter().any(|c| c.eq_ignore_ascii_case(clean))
    }) {
        if let Some(last) = codes.last() {
            return (*last).to_string();
        }
    }
    if clean.len() == 3 && clean.chars().all(|c| c.is_ascii_alphabetic()) {
        return clean.to_ascii_uppercase();
    }
    "ITA".to_string()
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

/// Locates `%LOCALAPPDATA%\AcTools Content Manager\Values.data` (or `Centrale.data` fallback).
pub fn cm_values_path() -> Option<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let base = std::path::PathBuf::from(local).join("AcTools Content Manager");
    for name in ["Values.data", "Centrale.data"] {
        let p = base.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct CmPinnedCarTab {
    pub title: String,
    pub filter: String,
    pub kind: String,
    pub car_ids: Vec<String>,
}

fn cm_percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `.selectCar/pinned` (or `.selectTrack/pinned`) from Content Manager's `Values.data`
/// into `(title, decoded_filter)` entries in the exact pinned order.
pub fn parse_cm_pinned_tabs(values_text: &str, key: &str) -> Vec<(String, String)> {
    let prefix = format!("{key}\t");
    let Some(val) = values_text.lines().find_map(|l| l.strip_prefix(&prefix)) else {
        return Vec::new();
    };
    // CM separates pinned entries with literal `\n` (not preceded by `\`)
    // and separates title/uri within an entry with `\\n`.
    let bytes = val.as_bytes();
    let mut entries: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' && bytes[i + 1] == b'n' {
            let prev_backslash = i > 0 && bytes[i - 1] == b'\\';
            if !prev_backslash {
                entries.push(&val[start..i]);
                i += 2;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    if start < val.len() {
        entries.push(&val[start..]);
    }

    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (raw_title, url) = match entry.split_once(r"\\n") {
            Some((t, u)) => (t.trim(), u.trim()),
            None => (entry, ""),
        };
        let mut filter = String::new();
        let mut url_title = String::new();
        if let Some((_, query)) = url.split_once('?') {
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k.eq_ignore_ascii_case("Filter") {
                        filter = cm_percent_decode(v);
                    } else if k.eq_ignore_ascii_case("Title") {
                        url_title = cm_percent_decode(v);
                    }
                }
            }
        }
        let title = if !raw_title.is_empty() {
            raw_title.to_string()
        } else if !url_title.is_empty() {
            url_title
        } else {
            filter.clone()
        };
        if !title.is_empty() && !filter.is_empty() {
            out.push((title, filter));
        }
    }
    out
}

/// Reads `Settings.ContentSettings.NewContentPeriod` from `Values.data` (in days, default 7).
pub fn parse_cm_new_period_days(values_text: &str) -> u64 {
    for line in values_text.lines() {
        if let Some(v) = line.strip_prefix("Settings.ContentSettings.NewContentPeriod\t") {
            let v = v.trim();
            if let Some((days_str, _)) = v.split_once('.') {
                if let Ok(d) = days_str.trim().parse::<u64>() {
                    return d.max(1);
                }
            } else if let Ok(d) = v.parse::<u64>() {
                return d.max(1);
            }
        }
    }
    7
}

/// Extracts numeric car ratings and favourite flags from CM's `Ratings.data` (keys lowercased).
pub fn parse_cm_car_ratings_map(text: &str) -> (BTreeMap<String, f64>, std::collections::BTreeSet<String>) {
    let mut ratings = BTreeMap::new();
    let mut favs = std::collections::BTreeSet::new();
    for line in text.lines() {
        let Some((key, val)) = line.split_once('\t') else { continue };
        let Some(rest) = key.strip_prefix("CarObject:") else { continue };
        let Some((id, field)) = rest.rsplit_once(':') else { continue };
        let id_l = id.trim().to_lowercase();
        let val = val.trim();
        if id_l.is_empty() {
            continue;
        }
        match field {
            "rating" => {
                if let Ok(n) = val.parse::<f64>() {
                    ratings.insert(id_l, n);
                }
            }
            "favourite" if val == "1" || val.eq_ignore_ascii_case("true") => {
                favs.insert(id_l);
            }
            _ => {}
        }
    }
    (ratings, favs)
}

fn cm_num_match(actual: f64, op: &str, target: f64) -> bool {
    match op {
        "≈" | "~" => (actual - target).abs() <= 0.5,
        ">=" | "≥" => actual >= target,
        "<=" | "≤" => actual <= target,
        ">" => actual > target,
        "<" => actual < target,
        "!=" | "≠" => (actual - target).abs() > 1e-6,
        _ => (actual - target).abs() <= 0.5,
    }
}

fn split_num_expr(s: &str) -> Option<(&str, f64)> {
    let s = s.trim();
    for op in ["≥", "≤", "≠", "≈", ">=", "<=", "!=", "=", ":", ">", "<", "~"] {
        if let Some(rest) = s.strip_prefix(op) {
            if let Ok(n) = rest.trim().parse::<f64>() {
                return Some((op, n));
            }
        }
    }
    s.parse::<f64>().ok().map(|n| ("=", n))
}

fn eval_cm_atom(atom: &str, car: &CarInfo, rating: f64, is_fav: bool, is_new: bool) -> bool {
    let a = atom.trim();
    if a.is_empty() {
        return true;
    }
    let a = a.trim_matches('"').trim();
    let al = a.to_lowercase();

    // Flag checks
    if al == "enabled+" || al == "enabled" || al == "*" {
        return true;
    }
    if al == "enabled-" {
        return false;
    }
    if al == "new+" || al == "new" {
        return is_new;
    }
    if al == "new-" {
        return !is_new;
    }
    if al == "favourite+" || al == "favorite+" || al == "fav+" {
        return is_fav;
    }
    if al == "favourite-" || al == "favorite-" || al == "fav-" {
        return !is_fav;
    }

    // Numeric comparisons without colon: rating≈5, rating>=4, year>=2020, power>500
    for (prefix, val_opt) in [
        ("rating", Some(rating)),
        ("year", car.year.map(|y| y as f64)),
        ("power", car.bhp),
        ("bhp", car.bhp),
        ("weight", car.weight_kg),
    ] {
        if let Some(rest) = al.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.starts_with(['≈', '~', '>', '<', '=', '!', '≥', '≤', '≠', ':']) {
                if let Some((op, target)) = split_num_expr(rest) {
                    return val_opt.map(|v| cm_num_match(v, op, target)).unwrap_or(false);
                }
            }
        }
    }

    // Key:Value filters
    if let Some((k, v)) = a.split_once(':') {
        let kl = k.trim().to_lowercase();
        let vl = v.trim().trim_matches('"').to_lowercase();
        match kl.as_str() {
            "tag" | "tags" => {
                return car.tags.iter().any(|t| t.trim().to_lowercase() == vl);
            }
            "brand" | "make" => {
                return car.raw_brand.trim().to_lowercase() == vl
                    || car.brand.trim().to_lowercase() == vl;
            }
            "author" => {
                return !vl.is_empty() && car.author.to_lowercase().contains(&vl);
            }
            "class" => {
                return car.raw_class.trim().to_lowercase() == vl
                    || car.class.trim().to_lowercase() == vl;
            }
            "country" => {
                return car.country.trim().to_lowercase() == vl;
            }
            "name" => {
                return car.name.to_lowercase().contains(&vl);
            }
            "id" => {
                return car.id.to_lowercase().contains(&vl);
            }
            "rating" => {
                if let Some((op, target)) = split_num_expr(&vl) {
                    return cm_num_match(rating, op, target);
                }
            }
            "year" => {
                if let Some((op, target)) = split_num_expr(&vl) {
                    return car.year.map(|y| cm_num_match(y as f64, op, target)).unwrap_or(false);
                }
            }
            _ => {}
        }
    }

    // Shorthand `#tag`
    if let Some(tag_part) = a.strip_prefix('#') {
        let tl = tag_part.trim().to_lowercase();
        return car.tags.iter().any(|t| {
            let x = t.trim().to_lowercase();
            x == tl || x == al
        });
    }

    // Bare text fallback
    car.name.to_lowercase().contains(&al)
        || car.id.to_lowercase().contains(&al)
        || car.brand.to_lowercase().contains(&al)
        || car.raw_brand.to_lowercase().contains(&al)
        || car.author.to_lowercase().contains(&al)
        || car.tags.iter().any(|t| t.to_lowercase().contains(&al))
}

fn split_top_level<'a>(s: &'a str, sep: char) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_quotes = false;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '(' if !in_quotes => depth += 1,
            ')' if !in_quotes => depth = (depth - 1).max(0),
            c if c == sep && !in_quotes && depth == 0 => {
                parts.push(&s[start..idx]);
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Evaluates a Content Manager filter query (e.g. `enabled+&tag:#NFS`, `rating≈5`,
/// `enabled+&(author:VRC)`, `enabled+&(new+)`) against a `CarInfo`.
pub fn eval_cm_car_filter(filter: &str, car: &CarInfo, rating: f64, is_fav: bool, is_new: bool) -> bool {
    let mut s = filter.trim();
    if s.is_empty() {
        return true;
    }
    // Strip balanced outer parentheses
    loop {
        if s.starts_with('(') && s.ends_with(')') {
            let mut depth = 0i32;
            let mut wraps_all = true;
            for (idx, ch) in s.char_indices() {
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 && idx + 1 < s.len() {
                        wraps_all = false;
                        break;
                    }
                }
            }
            if wraps_all {
                s = s[1..s.len() - 1].trim();
                continue;
            }
        }
        break;
    }

    // OR (`|` or `,`)
    let or_parts = split_top_level(s, '|');
    if or_parts.len() > 1 {
        return or_parts.iter().any(|p| eval_cm_car_filter(p, car, rating, is_fav, is_new));
    }
    // AND (`&`)
    let and_parts = split_top_level(s, '&');
    if and_parts.len() > 1 {
        return and_parts.iter().all(|p| eval_cm_car_filter(p, car, rating, is_fav, is_new));
    }
    // NOT (`!`)
    if let Some(rest) = s.strip_prefix('!') {
        return !eval_cm_car_filter(rest, car, rating, is_fav, is_new);
    }
    eval_cm_atom(s, car, rating, is_fav, is_new)
}

fn classify_cm_pin_kind(filter: &str) -> String {
    let fl = filter.to_lowercase();
    if fl.contains("rating") || fl.contains("favourite") || fl.contains("favorite") || fl.contains("fav+") {
        "rating".into()
    } else if fl.contains("new+") {
        "new".into()
    } else if fl.contains("brand:") {
        "brand".into()
    } else if fl.contains("author:") {
        "author".into()
    } else if fl.contains("tag:") || fl.trim_start().starts_with('#') {
        "tag".into()
    } else {
        "filter".into()
    }
}

/// Loads pinned car categories from Content Manager's `Values.data` (`.selectCar/pinned`)
/// and resolves matching installed cars (with skins > 0) for each pinned tab.
pub fn load_cm_pinned_cars(
    cars: &[CarInfo],
    local_ratings: &BTreeMap<String, u8>,
    local_favs: &[String],
) -> Vec<CmPinnedCarTab> {
    let Some(vpath) = cm_values_path() else {
        return Vec::new();
    };
    let Ok(vraw) = fs::read(&vpath) else {
        return Vec::new();
    };
    let Ok(vtext) = decompress_cm_storage(&vraw) else {
        return Vec::new();
    };
    let pinned = parse_cm_pinned_tabs(&vtext, ".selectCar/pinned");
    if pinned.is_empty() {
        return Vec::new();
    }
    let new_period_secs = parse_cm_new_period_days(&vtext).saturating_mul(86_400);
    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let (cm_ratings, cm_favs) = cm_ratings_path()
        .and_then(|p| fs::read(&p).ok())
        .and_then(|raw| decompress_cm_storage(&raw).ok())
        .map(|t| parse_cm_car_ratings_map(&t))
        .unwrap_or_default();
    let local_fav_set: std::collections::BTreeSet<String> = local_favs.iter().map(|s| s.to_lowercase()).collect();

    pinned
        .into_iter()
        .map(|(title, filter)| {
            let kind = classify_cm_pin_kind(&filter);
            let mut car_ids = Vec::new();
            for car in cars.iter().filter(|c| c.skins > 0) {
                let id_l = car.id.to_lowercase();
                let rating = local_ratings
                    .get(&car.id)
                    .map(|&r| r as f64)
                    .or_else(|| cm_ratings.get(&id_l).copied())
                    .unwrap_or(0.0);
                let is_fav = local_fav_set.contains(&id_l) || cm_favs.contains(&id_l);
                let is_new = car.created_ts > 0 && now_ts.saturating_sub(car.created_ts) <= new_period_secs;
                if eval_cm_car_filter(&filter, car, rating, is_fav, is_new) {
                    car_ids.push(car.id.clone());
                }
            }
            CmPinnedCarTab { title, filter, kind, car_ids }
        })
        .collect()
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
    pub name: Option<String>,
    pub nationality: Option<String>,
    pub ai_level: Option<u32>,
    pub ai_aggression: Option<u32>,
    pub ballast: u32,
    pub restrictor: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CmRaceGrid {
    pub name: String,
    pub entries: Vec<CmGridEntry>,
    pub total_count: usize,
    pub installed_count: usize,
    pub opponents_number: Option<usize>,
    pub ai_level: Option<f64>,
    pub ai_level_min: Option<f64>,
    pub ai_aggression: Option<f64>,
    pub ai_aggression_min: Option<f64>,
    pub sequential_skins: bool,
    pub shuffle_candidates: bool,
    pub player_ballast: u32,
    pub player_restrictor: u32,
}

pub fn parse_cm_race_grid(name: &str, text: &str, installed_cars: &std::collections::BTreeSet<&str>) -> Option<CmRaceGrid> {
    let v = content::parse_lenient(text).ok()?;
    let car_ids = v.get("CarIds").and_then(|x| x.as_array())?;
    let skin_ids = v.get("SkinIds").and_then(|x| x.as_array());
    let details = v.get("CandidateDetails").and_then(|x| x.as_array());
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
        let det = details.and_then(|a| a.get(i));
        let d_name = det.and_then(|d| d.get("name")).and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let d_nat = det.and_then(|d| d.get("nationality")).and_then(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let d_lvl = det.and_then(|d| d.get("ai_level")).and_then(|x| x.as_u64()).map(|n| (n as u32).clamp(50, 100));
        let d_agg = det.and_then(|d| d.get("ai_aggression")).and_then(|x| x.as_u64()).map(|n| (n as u32).clamp(0, 100));
        let d_bal = det.and_then(|d| d.get("ballast")).and_then(|x| x.as_u64()).map(|n| (n as u32).min(500)).unwrap_or(0);
        let d_res = det.and_then(|d| d.get("restrictor")).and_then(|x| x.as_u64()).map(|n| (n as u32).min(100)).unwrap_or(0);
        entries.push(CmGridEntry {
            car: cid.to_string(),
            skin,
            name: d_name,
            nationality: d_nat,
            ai_level: d_lvl,
            ai_aggression: d_agg,
            ballast: d_bal,
            restrictor: d_res,
        });
    }
    let round1 = |n: f64| (n * 10.0).round() / 10.0;
    let opponents_number = v.get("OpponentsNumber").and_then(|x| x.as_u64()).map(|n| n as usize);
    let ai_level = v.get("AiLevel").and_then(|x| x.as_f64()).map(|n| round1(n.clamp(70.0, 100.0)));
    let ai_level_min = v
        .get("AiLevelMin")
        .and_then(|x| x.as_f64())
        .map(|n| round1(n.clamp(70.0, ai_level.unwrap_or(100.0))));
    let ai_aggression = v.get("AiAggression").and_then(|x| x.as_f64()).map(|n| round1(n.clamp(0.0, 100.0)));
    let ai_aggression_min = v
        .get("AiAggressionMin")
        .and_then(|x| x.as_f64())
        .map(|n| round1(n.clamp(0.0, ai_aggression.unwrap_or(100.0))));
    let sequential_skins = v.get("SequentialSkins").and_then(|x| x.as_bool()).unwrap_or(false);
    let shuffle_candidates = v.get("ShuffleCandidates").and_then(|x| x.as_bool()).unwrap_or(false);
    let player_ballast = v.get("PlayerBallast").and_then(|x| x.as_u64()).map(|n| (n as u32).min(500)).unwrap_or(0);
    let player_restrictor = v.get("PlayerRestrictor").and_then(|x| x.as_u64()).map(|n| (n as u32).min(100)).unwrap_or(0);
    Some(CmRaceGrid {
        name: name.to_string(),
        installed_count: entries.len(),
        total_count,
        entries,
        opponents_number,
        ai_level,
        ai_level_min,
        ai_aggression,
        ai_aggression_min,
        sequential_skins,
        shuffle_candidates,
        player_ballast,
        player_restrictor,
    })
}

/// Saves a Race Grid preset as `<name>.cmpreset` in Content Manager's Race Grids folder,
/// keeping full compatibility with Content Manager's JSON schema while storing extra per-car overrides.
pub fn save_cm_race_grid(name: &str, body: &Value) -> Result<(), String> {
    let clean: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let clean = clean.trim().trim_end_matches('.').to_string();
    if clean.is_empty() {
        return Err("invalid preset name".into());
    }
    let dir = cm_race_grids_dir().or_else(|| {
        let local = std::env::var_os("LOCALAPPDATA")?;
        let p = std::path::PathBuf::from(local)
            .join("AcTools Content Manager")
            .join("Presets")
            .join("Race Grids");
        let _ = fs::create_dir_all(&p);
        Some(p)
    }).ok_or_else(|| "cannot locate Race Grids preset folder".to_string())?;
    let path = dir.join(format!("{clean}.cmpreset"));

    let mut obj = fs::read_to_string(&path)
        .ok()
        .and_then(|t| content::parse_lenient(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let entries = body.get("entries").and_then(|x| x.as_array()).ok_or_else(|| "missing entries".to_string())?;
    let mut car_ids = Vec::with_capacity(entries.len());
    let mut skin_ids = Vec::with_capacity(entries.len());
    let mut details = Vec::with_capacity(entries.len());
    for en in entries {
        let Some(cid) = en.get("car").and_then(|x| x.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()) else { continue };
        let skin = en.get("skin").and_then(|x| x.as_str()).map(|s| s.trim()).unwrap_or("");
        car_ids.push(serde_json::json!(cid));
        skin_ids.push(serde_json::json!(skin));
        details.push(serde_json::json!({
            "name": en.get("name").and_then(|x| x.as_str()).unwrap_or("").trim(),
            "nationality": en.get("nationality").and_then(|x| x.as_str()).unwrap_or("").trim(),
            "ai_level": en.get("ai_level").and_then(|x| x.as_u64()),
            "ai_aggression": en.get("ai_aggression").and_then(|x| x.as_u64()),
            "ballast": en.get("ballast").and_then(|x| x.as_u64()).unwrap_or(0),
            "restrictor": en.get("restrictor").and_then(|x| x.as_u64()).unwrap_or(0),
        }));
    }
    obj.insert("ModeId".into(), serde_json::json!("custom"));
    obj.entry("FilterValue").or_insert_with(|| serde_json::json!(""));
    obj.insert("CarIds".into(), Value::Array(car_ids));
    obj.insert("SkinIds".into(), Value::Array(skin_ids));
    obj.insert("CandidateDetails".into(), Value::Array(details));
    if let Some(shuf) = body.get("shuffle").and_then(|x| x.as_bool()) {
        obj.insert("ShuffleCandidates".into(), serde_json::json!(shuf));
    }
    if let Some(seq) = body.get("sequential_skins").and_then(|x| x.as_bool()) {
        obj.insert("SequentialSkins".into(), serde_json::json!(seq));
    }
    if let Some(n) = body.get("opponents_number").and_then(|x| x.as_u64()) {
        obj.insert("OpponentsNumber".into(), serde_json::json!(n));
    }
    if let Some(lvl) = body.get("ai_level").and_then(|x| x.as_f64()) {
        obj.insert("AiLevel".into(), serde_json::json!(lvl));
    }
    if let Some(lvl_min) = body.get("ai_level_min").and_then(|x| x.as_f64()) {
        obj.insert("AiLevelMin".into(), serde_json::json!(lvl_min));
    }
    if let Some(agg) = body.get("ai_aggression").and_then(|x| x.as_f64()) {
        obj.insert("AiAggression".into(), serde_json::json!(agg));
    }
    if let Some(agg_min) = body.get("ai_aggression_min").and_then(|x| x.as_f64()) {
        obj.insert("AiAggressionMin".into(), serde_json::json!(agg_min));
    }
    if let Some(pb) = body.get("player_ballast").and_then(|x| x.as_u64()) {
        obj.insert("PlayerBallast".into(), serde_json::json!(pb.min(500)));
    }
    if let Some(pr) = body.get("player_restrictor").and_then(|x| x.as_u64()) {
        obj.insert("PlayerRestrictor".into(), serde_json::json!(pr.min(100)));
    }
    let text = serde_json::to_string(&Value::Object(obj)).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomModeOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomModeSetting {
    pub section: String,
    pub key: String,
    pub label: String,
    pub tooltip: String,
    /// "bool" | "select" | "range" | "file" | "text"
    pub kind: String,
    pub default_val: String,
    pub value: String,
    pub options: Vec<CustomModeOption>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub suffix: String,
    pub not_with: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomModeInfo {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub long_description: String,
    pub base_mode: String,
    pub start_type: String,
    pub ai_limit: Option<usize>,
    pub fixed_ai_level: Option<u32>,
    pub fixed_penalties: Option<bool>,
    pub opponent_noun: String,
    pub force_extended_physics: bool,
    pub settings: Vec<CustomModeSetting>,
}

/// Returns `<docs>/cfg/extension/state/lua/new_modes/<id>__settings.ini` where CSP & CM store per-mode overrides.
pub fn custom_mode_settings_path(docs: &Path, mode_id: &str) -> std::path::PathBuf {
    docs.join("cfg")
        .join("extension")
        .join("state")
        .join("lua")
        .join("new_modes")
        .join(format!("{mode_id}__settings.ini"))
}

fn split_label_tooltip(raw: &str) -> (String, String) {
    let s = raw.trim();
    if let Some(open) = s.find('(') {
        if s.ends_with(')') && open > 0 {
            let lbl = s[..open].trim().to_string();
            let tip = s[open + 1..s.len() - 1].trim().to_string();
            if !lbl.is_empty() {
                return (lbl, tip);
            }
        }
    }
    (s.to_string(), String::new())
}

fn parse_num_with_suffix(raw: &str) -> Option<(f64, String)> {
    let s = raw.trim();
    let mut end = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() || ch == '.' || (idx == 0 && (ch == '-' || ch == '+')) {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let val = s[..end].parse::<f64>().ok()?;
    let suffix = s[end..].trim().to_string();
    Some((val, suffix))
}

fn list_local_file_options(spec: &str, docs: &Path) -> Vec<CustomModeOption> {
    let mut out = Vec::new();
    let rel = if let Some(idx) = spec.to_ascii_lowercase().find("relative to") {
        spec[idx + "relative to".len()..]
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
    } else {
        return out;
    };
    let lower = rel.to_ascii_lowercase();
    let target_dir = if let Some(rest) = lower.strip_prefix("%documents%\\assetto corsa\\") {
        docs.join(&rel[rel.len() - rest.len()..])
    } else if let Some(rest) = lower.strip_prefix("%documents%/assetto corsa/") {
        docs.join(&rel[rel.len() - rest.len()..])
    } else {
        return out;
    };
    let Ok(rd) = fs::read_dir(&target_dir) else { return out };
    let mut files: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.to_ascii_lowercase().ends_with(".ini"))
        .collect();
    files.sort_by(|a, b| cm_cmp(a, b));
    for f in files {
        let label = f.strip_suffix(".ini").or_else(|| f.strip_suffix(".INI")).unwrap_or(&f).to_string();
        out.push(CustomModeOption { value: f, label });
    }
    out
}

/// Parses a CSP `extension/lua/new-modes/<id>/settings.ini` file into interactive UI controls
/// and overlays any saved user values from `<docs>/cfg/extension/state/lua/new_modes/<id>__settings.ini`.
pub fn parse_custom_mode_settings(
    raw: &str,
    user_overrides: Option<&crate::ini::Ini>,
    docs: &Path,
) -> Vec<CustomModeSetting> {
    let mut out = Vec::new();
    let mut section = "SETTINGS".to_string();

    for line_raw in raw.lines() {
        let line = line_raw.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let sec = line[1..line.len() - 1].trim();
            if !sec.is_empty() {
                section = sec.to_string();
            }
            continue;
        }
        let Some((lhs, rhs_all)) = line.split_once('=') else { continue };
        let key = lhs.trim();
        if key.is_empty() {
            continue;
        }
        // CSP hides any setting that has no `; Label ; Spec` comment metadata.
        let Some((val_part, comment_part)) = rhs_all.split_once(';') else { continue };
        let default_val = val_part.trim().to_string();
        let parts: Vec<&str> = comment_part.split(';').map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let (label, tooltip) = split_label_tooltip(parts[0]);
        if label.is_empty() {
            continue;
        }
        let rest_specs = &parts[1..];
        let joined_lower = rest_specs.join("; ").to_ascii_lowercase();
        if rest_specs.iter().any(|p| p.eq_ignore_ascii_case("hidden")) {
            continue;
        }

        let mut not_with: Option<String> = None;
        for sp in rest_specs {
            let low = sp.to_ascii_lowercase();
            if let Some(idx) = low.find("not available with ") {
                let target = sp[idx + "not available with ".len()..].trim();
                if !target.is_empty() {
                    not_with = Some(target.to_string());
                }
            }
        }

        let spec0 = rest_specs.first().copied().unwrap_or("");
        let spec0_low = spec0.to_ascii_lowercase();

        let mut kind = "text".to_string();
        let mut options = Vec::new();
        let mut min: Option<f64> = None;
        let mut max: Option<f64> = None;
        let mut step: Option<f64> = None;
        let mut suffix = String::new();

        if spec0_low == "1 or 0" || spec0_low == "0 or 1" || spec0_low == "true or false" || spec0_low == "false or true" {
            kind = "bool".to_string();
        } else if spec0_low.starts_with("from ") && spec0_low.contains(" to ") {
            kind = "range".to_string();
            let after_from = &spec0[5..];
            if let Some(to_idx) = after_from.to_ascii_lowercase().find(" to ") {
                let min_s = after_from[..to_idx].trim();
                let after_to = after_from[to_idx + 4..].trim();
                let comma_parts: Vec<&str> = after_to.split(',').map(str::trim).collect();
                let max_s = comma_parts.first().copied().unwrap_or("");
                if let Some((mn, sfx1)) = parse_num_with_suffix(min_s) {
                    min = Some(mn);
                    if !sfx1.is_empty() {
                        suffix = sfx1;
                    }
                }
                if let Some((mx, sfx2)) = parse_num_with_suffix(max_s) {
                    max = Some(mx);
                    if suffix.is_empty() && !sfx2.is_empty() {
                        suffix = sfx2;
                    }
                }
                for extra in comma_parts.iter().skip(1) {
                    let el = extra.to_ascii_lowercase();
                    if let Some(rest) = el.strip_prefix("round to ") {
                        if let Some((st, _)) = parse_num_with_suffix(rest) {
                            if st > 0.0 {
                                step = Some(st);
                            }
                        }
                    }
                }
                if step.is_none() {
                    if let (Some(mn), Some(mx)) = (min, max) {
                        let span = (mx - mn).abs();
                        step = Some(if span <= 3.0 {
                            0.05
                        } else if span <= 20.0 {
                            0.1
                        } else {
                            1.0
                        });
                    }
                }
                if suffix.is_empty() && joined_lower.contains("perc.") && !spec0_low.contains('x') {
                    // Only append % if the author didn't already put a multiplier suffix like "0.2x"
                    let is_frac = max.map(|m| m <= 10.0).unwrap_or(false) && min.map(|m| m < 1.0).unwrap_or(false);
                    if !is_frac {
                        suffix = "%".to_string();
                    }
                }
            }
        } else if spec0_low.contains(" for ") {
            kind = "select".to_string();
            for item in spec0.split(',') {
                let it = item.trim();
                if let Some(idx) = it.to_ascii_lowercase().find(" for ") {
                    let v = it[..idx].trim().to_string();
                    let l = it[idx + 5..].trim().to_string();
                    if !v.is_empty() && !l.is_empty() {
                        options.push(CustomModeOption { value: v, label: l });
                    }
                }
            }
            if options.is_empty() {
                kind = "text".to_string();
            }
        } else if spec0_low.starts_with("local file") {
            kind = "file".to_string();
            options = list_local_file_options(spec0, docs);
        }

        let value = user_overrides
            .and_then(|u| u.get(&section, key))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| default_val.clone());

        out.push(CustomModeSetting {
            section: section.clone(),
            key: key.to_string(),
            label,
            tooltip,
            kind,
            default_val,
            value,
            options,
            min,
            max,
            step,
            suffix,
            not_with,
        });
    }
    out
}

/// Scans CSP Lua New Modes in `<ac>/extension/lua/new-modes/*/manifest.ini` and loads their
/// `description.txt`, `settings.ini`, and user overrides from `<docs>/cfg/extension/state/lua/new_modes/`.
pub fn scan_custom_modes(ac: &Path, docs: &Path) -> Vec<CustomModeInfo> {
    let dir = ac.join("extension").join("lua").join("new-modes");
    let Ok(rd) = fs::read_dir(&dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(id) = p.file_name().and_then(|s| s.to_str()).map(|s| s.to_string()) else { continue };
        if id.starts_with('_') || id.starts_with('.') {
            continue;
        }
        let manifest = p.join("manifest.ini");
        let Ok(raw) = fs::read_to_string(&manifest) else { continue };
        let ini = crate::ini::Ini::parse(&raw);
        let name = ini.get("ABOUT", "NAME").map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or(&id).to_string();
        let author = ini.get("ABOUT", "AUTHOR").map(|s| s.trim().to_string()).unwrap_or_default();
        let description = ini.get("ABOUT", "DESCRIPTION").map(|s| s.trim().to_string()).unwrap_or_default();
        let long_description = fs::read_to_string(p.join("description.txt"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| description.clone());
        let base_mode = ini
            .get("RULES", "BASE_MODE")
            .map(|s| s.split(';').next().unwrap_or("").trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "PRACTICE".to_string());
        let start_type = ini
            .get("RULES", "START_TYPE")
            .map(|s| s.split(';').next().unwrap_or("").trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| if base_mode == "HOTLAP" { "HOTLAP_START".to_string() } else if base_mode == "RACE" { "START".to_string() } else { "PIT".to_string() });
        let ai_limit = ini
            .get("RULES", "AI_LIMIT")
            .and_then(|s| s.split(';').next().unwrap_or("").trim().parse::<usize>().ok());
        let fixed_ai_level = ini
            .get("RULES", "AI_LEVEL")
            .and_then(|s| s.split(';').next().unwrap_or("").trim().parse::<u32>().ok());
        let fixed_penalties = ini
            .get("RULES", "PENALTIES")
            .and_then(|s| match s.split(';').next().unwrap_or("").trim() {
                "0" => Some(false),
                "1" => Some(true),
                _ => None,
            });
        let opponent_noun = ini
            .get("DISPLAY", "OPPONENT_NOUN")
            .map(|s| s.split(';').next().unwrap_or("").trim().to_string())
            .unwrap_or_default();
        let force_extended_physics = ini
            .get("TWEAKS", "FORCE_EXTENDED_PHYSICS")
            .map(|s| s.split(';').next().unwrap_or("").trim() == "1")
            .unwrap_or(false);

        let user_ini = fs::read_to_string(custom_mode_settings_path(docs, &id))
            .ok()
            .map(|t| crate::ini::Ini::parse(&t));
        let settings = fs::read_to_string(p.join("settings.ini"))
            .ok()
            .map(|t| parse_custom_mode_settings(&t, user_ini.as_ref(), docs))
            .unwrap_or_default();

        out.push(CustomModeInfo {
            id,
            name,
            author,
            description,
            long_description,
            base_mode,
            start_type,
            ai_limit,
            fixed_ai_level,
            fixed_penalties,
            opponent_noun,
            force_extended_physics,
            settings,
        });
    }
    out.sort_by(|a, b| cm_cmp(&a.name, &b.name));
    out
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
    out.sort_by(|a, b| cm_cmp(&a.name, &b.name));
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
        assert_eq!(ids, vec!["cadwell", "mystery", "ks_vallelunga"]);
        let v = &tracks[2];
        assert_eq!((v.name.as_str(), v.country.as_str(), v.city.as_str()), ("Vallelunga", "Italy", "Rome"));
        assert_eq!(v.layouts.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), vec!["classic_circuit", "club_circuit"]);
        assert_eq!(v.layouts[1].length_m, Some(2300.0));
        let c = &tracks[0];
        assert_eq!((c.name.as_str(), c.layouts.len(), c.layouts[0].id.as_str()), ("Cadwell Park", 1, ""));
        assert!((c.layouts[0].length_m.unwrap() - 3621.0).abs() < 1.0, "miles are converted");
        assert_eq!(tracks[1].country, "No Location");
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
        assert_eq!((m.name.as_str(), m.country.as_str(), m.layouts[0].id.as_str()), ("gp", "No Location", "gp"));
        assert_eq!(tracks.iter().find(|x| x.id == "sepang").unwrap().layouts[0].length_m, None, "a 10 m 'circuit' is a placeholder");
    }

    #[test]
    fn countries_are_merged_and_cleaned() {
        for (raw, want) in [("America", "USA"), ("usa", "USA"), ("United States", "USA"), ("blank", "N/A"), ("", "N/A"), ("mexico", "Mexico"),
                            ("great britain", "Great Britain"), ("UK", "Great Britain"), ("Italy", "Italy"), ("Gran Turismo", "Gran Turismo"),
                            ("Deutschland", "Germany"), ("Braza", "Brazil"), ("United Arab Emirates", "United Arab Emirates")] {
            assert_eq!(normalize_country(raw), want, "{raw}");
        }
        assert_eq!(resolve_track_country("a moon or something", "", "Nova Station", "nova"), "No Location");
        assert_eq!(resolve_track_country("CarX", "Los Angeles", "LA Blocks", "bugx_la_blocks"), "USA");
        assert_eq!(resolve_track_country("", "Nevada", "Nevada Highway", "nfspsnevada"), "USA");
        assert_eq!(resolve_track_country("Arab", "Giza", "Desert", "bst_desert"), "Egypt");
        assert_eq!(resolve_track_country("world", "moskow", "MCP", "mcp_moskow"), "Russia");
        assert_eq!(resolve_track_country("Deutschland", "Adenau", "Adenauer", "adenauer"), "Germany");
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
        assert_eq!(normalize_brand("HiPole Vento", "hipole_vento_uno", "Vento Uno", &[]), "HiPole Vento");
        assert_eq!(normalize_brand("VentoMotors", "ventomotors_uno_concept", "VentoMotors Uno Prototype", &[]), "VentoMotors");
        // RSS / VRC / URD fictional codenames resolve to real brands while keeping studio dual-brand
        assert_eq!(detect_studio_brand("Race Sim Studio", "rss_gt_tornado_v12", "Race Sim Studio"), Some("Race Sim Studio"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gt_tornado_v12", "GT Tornado V12", &[]), Some("Lister"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gt_shadow_v8", "GT Shadow V8", &[]), Some("Saleen"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gt_vortex_v10", "GT Vortex V10", &[]), Some("Dodge"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gtm_cortex_v8", "GT-M Cortex V8", &[]), Some("Chevrolet"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gtm_hyperion_v8", "GT-M Hyperion V8", &[]), Some("Ford"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gtm_aero_v10_evo2", "GT-M Aero V10 Evo2", &[]), Some("Audi"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_gtm_akuro_v6_evo2", "GT-M Akuro V6 Evo2", &[]), Some("Acura"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_lmgt_nisumo_r39_v8", "LMGT Nisumo R39 V8", &[]), Some("Nissan"));
        assert_eq!(resolve_studio_real_brand("Race Sim Studio", "rss_lmgt_toyama_2zero_v8", "LMGT Toyama 2-Zero V8", &[]), Some("Toyota"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_pt_2024_cadenza", "Cadenza V", &[]), Some("Cadillac"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_pt_2024_arden", "Arden V24", &[]), Some("Acura"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_arc_ta2_chevrette", "TA2 Chevrette", &[]), Some("Chevrolet"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_arc_ta2_dagger", "TA2 Dagger", &[]), Some("Dodge"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_arc_ta2_mare", "TA2 Mare", &[]), Some("Ford"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_erc_1998_alfio", "Alfio Romani 56", &[]), Some("Alfa Romeo"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_erc_1998_pageau", "Pageau 46", &[]), Some("Peugeot"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_erc_1994_vokker", "Vokker 85", &[]), Some("Volvo"));
        assert_eq!(resolve_studio_real_brand("VRC", "vrc_formula_alpha_2007_mc22", "McLenna MC22", &[]), Some("McLaren"));
        assert_eq!(resolve_studio_real_brand("T5 2015", "urd_t5_aura_2015", "T5 Aura 2015", &[]), Some("Audi"));
        assert_eq!(resolve_studio_real_brand("T5 2015", "urd_t5_maures_2015", "T5 Maures 2015", &[]), Some("Mercedes-Benz"));
        assert_eq!(resolve_studio_real_brand("EnduranceGT", "urd_egt_venom", "Dodge Vider Endurance GT", &[]), Some("Dodge"));
        assert_eq!(resolve_studio_real_brand("IsottIsotta Franchini", "vrc_pt_2024_isola_csp", "Isotta Fraschini Tipo 6", &[]), Some("Isotta Fraschini"));
        // Unrelated cars with words like "Tornado" or "Shadow" are NOT hijacked
        assert_eq!(detect_studio_brand("Berta", "dj_berta_tornado_sp", "Daniel Jimenez"), None);
        assert_eq!(normalize_brand("Berta", "dj_berta_tornado_sp", "Berta Tornado SP", &[]), "Berta");
        assert_eq!(detect_studio_brand("URD", "gtsupreme_groupC_urd_c81_83LM", "TonyBarracuda"), None);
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
        let raw = r#"{"ModeId":"custom","CarIds":["car_a","missing_car","car_b"],"SkinIds":["skin_1","skin_x",null],"OpponentsNumber":15,"AiLevel":99.6,"AiLevelMin":97.0,"AiAggression":87.1,"AiAggressionMin":81.9}"#;
        let installed: std::collections::BTreeSet<&str> = ["car_a", "car_b"].into_iter().collect();
        let g = parse_cm_race_grid("Le Mans", raw, &installed).unwrap();
        assert_eq!(g.name, "Le Mans");
        assert_eq!((g.total_count, g.installed_count), (3, 2));
        assert_eq!(g.entries[0].car, "car_a");
        assert_eq!(g.entries[0].skin.as_deref(), Some("skin_1"));
        assert_eq!(g.entries[1].car, "car_b");
        assert_eq!(g.entries[1].skin, None);
        assert_eq!(
            (g.ai_level, g.ai_level_min, g.ai_aggression, g.ai_aggression_min, g.opponents_number),
            (Some(99.6), Some(97.0), Some(87.1), Some(81.9), Some(15))
        );
        assert_eq!(iso_nation_code("Germany"), "DEU");
        assert_eq!(iso_nation_code("Netherlands"), "NLD");
        assert_eq!(iso_nation_code("Brazil"), "BRA");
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

    #[test]
    fn cm_sort_and_track_categories_match_expected_rules() {
        let mut names = vec!["-BCRC M/E - DODGE VIPER GT3", "ACF GT3", "ACF- Genesis", "2020 Cadillac", ".Dodge SRT", "[GT2] Suzuki", "2003 Pagani", ",AC_GEORGIA", ",Balneário", ",Azure"];
        names.sort_by(|a, b| cm_cmp(a, b));
        assert_eq!(names, vec![",AC_GEORGIA", ",Azure", ",Balneário", ".Dodge SRT", "[GT2] Suzuki", "2003 Pagani", "2020 Cadillac", "ACF- Genesis", "ACF GT3", "-BCRC M/E - DODGE VIPER GT3"]);

        assert_eq!(classify_track_category("Norway", "Ice Arena Rally", "ice_ring", &["rally".into()], &[]), "rally");
        assert_eq!(classify_track_category("Japan", "Shutoko Revival Project", "shuto_revival_project_beta", &["highway".into()], &[]), "freeroam");
        assert_eq!(classify_track_category("Monaco", "Monaco GP", "monaco", &["street".into()], &[]), "city");
        assert_eq!(classify_track_category("No Location", "Kameno 1970-71", "00_kameno", &["circuit".into()], &[]), "original");
        assert_eq!(classify_track_category("Italy", "Monza", "monza", &["circuit".into()], &[]), "world");
    }

    #[test]
    fn cm_pinned_tabs_parser_and_filter_evaluator_work() {
        let values = "version: 2\n\
            Settings.ContentSettings.NewContentPeriod\t60.00:00:00\n\
            .selectCar/pinned\t##NFS\\\\n/Pages/Miscellaneous/AcObjectSelectList.xaml?Type=car&Filter=enabled%2B%26tag%3A%23NFS&Title=%23%23NFS\\n\
            5 Stares\\\\n/Pages/Miscellaneous/AcObjectSelectList.xaml?Type=car&Filter=rating%E2%89%885&Title=5%20Stares\\n\
            VRC Team\\\\n/Pages/Miscellaneous/AcObjectSelectList.xaml?Type=car&Filter=enabled%2B%26%28author%3AVRC%29&Title=VRC%20Team\\n\
            New\\\\n/Pages/Miscellaneous/AcObjectSelectList.xaml?Type=car&Filter=enabled%2B%26%28new%2B%29&Title=New\n";
        assert_eq!(parse_cm_new_period_days(values), 60);
        let tabs = parse_cm_pinned_tabs(values, ".selectCar/pinned");
        assert_eq!(tabs.len(), 4);
        assert_eq!(tabs[0], ("##NFS".into(), "enabled+&tag:#NFS".into()));
        assert_eq!(tabs[1], ("5 Stares".into(), "rating≈5".into()));
        assert_eq!(tabs[2], ("VRC Team".into(), "enabled+&(author:VRC)".into()));
        assert_eq!(tabs[3], ("New".into(), "enabled+&(new+)".into()));

        let car = CarInfo {
            id: "vrc_fa_2025".into(),
            name: "VRC Formula Alpha 2025".into(),
            brand: "Formula".into(),
            raw_brand: "VRC".into(),
            extra_brands: vec![],
            class: "Formula".into(),
            raw_class: "race".into(),
            tags: vec!["#NFS".into(), "f1".into()],
            year: Some(2025),
            author: "VRC Modding Team".into(),
            url: String::new(),
            country: "USA".into(),
            bhp: Some(1000.0),
            weight_kg: Some(798.0),
            skin: "01".into(),
            skins: 1,
            badge_ok: true,
            is_traffic: false,
            is_encrypted: false,
            variant_of: None,
            created_ts: 1,
        };
        assert!(eval_cm_car_filter("enabled+&tag:#NFS", &car, 5.0, false, true));
        assert!(!eval_cm_car_filter("enabled+&tag:#Group-C", &car, 5.0, false, true));
        assert!(eval_cm_car_filter("rating≈5", &car, 5.0, false, false));
        assert!(!eval_cm_car_filter("rating≈5", &car, 3.0, false, false));
        assert!(eval_cm_car_filter("enabled+&(author:VRC)", &car, 0.0, false, false));
        assert!(eval_cm_car_filter("enabled+&brand:VRC", &car, 0.0, false, false));
        assert!(eval_cm_car_filter("enabled+&(new+)", &car, 0.0, false, true));
        assert!(!eval_cm_car_filter("enabled+&(new+)", &car, 0.0, false, false));

        assert_eq!(normalize_author_url("https://www.patreon.com/fenryr"), "https://www.patreon.com/fenryr");
        assert_eq!(normalize_author_url("www.youtube.com/getturbo"), "https://www.youtube.com/getturbo");
        assert_eq!(normalize_author_url("racedepartment.com/downloads/123"), "https://racedepartment.com/downloads/123");
        assert_eq!(normalize_author_url("N/A"), "");
        assert_eq!(normalize_author_url("javascript:alert(1)"), "");
    }

    #[test]
    fn custom_mode_settings_parser_handles_select_range_bool_hidden_and_overrides() {
        let raw = "\
[SETTINGS]
TRANSITO=1 ; Trânsito; 0 for Madrugada, 1 for Leve, 2 for Normal, 3 for Intenso
SOM=80 ; Volume do trânsito; from 0 to 100, round to 5
SPEED_MULT=1 ; Top speed multiplier; from 0.2x to 2; perc.
hidden_key = 0 ; Secret ; hidden
raw_only = 57500

[TWEAKS]
SFP_TYRE_MODEL=0 ; SFP tyre model (alternative model); 1 or 0
FROZEN_DRIVE=0 ; Frozen track; 1 or 0; not available with SFP_TYRE_MODEL
";
        let user = crate::ini::Ini::parse("[SETTINGS]\nTRANSITO=3\nSOM=65\n");
        let items = parse_custom_mode_settings(raw, Some(&user), Path::new("."));
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].key, "TRANSITO");
        assert_eq!(items[0].kind, "select");
        assert_eq!(items[0].options.len(), 4);
        assert_eq!(items[0].value, "3");
        assert_eq!(items[1].key, "SOM");
        assert_eq!(items[1].kind, "range");
        assert_eq!((items[1].min, items[1].max, items[1].step), (Some(0.0), Some(100.0), Some(5.0)));
        assert_eq!(items[1].value, "65");
        assert_eq!(items[2].key, "SPEED_MULT");
        assert_eq!(items[2].suffix, "x");
        assert_eq!(items[3].section, "TWEAKS");
        assert_eq!(items[3].label, "SFP tyre model");
        assert_eq!(items[3].tooltip, "alternative model");
        assert_eq!(items[4].not_with.as_deref(), Some("SFP_TYRE_MODEL"));
    }
}
