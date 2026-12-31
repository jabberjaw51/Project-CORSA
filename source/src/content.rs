//! Reading car/track metadata from the AC install (ui_car.json / ui_track.json).
//!
//! Kunos' own JSON files often contain raw newlines inside strings, which strict
//! JSON parsers reject, so everything goes through `sanitize_json` first.

use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Make AC-style "JSON" parseable: escape raw control characters inside strings,
/// drop trailing commas, strip a BOM.
pub fn sanitize_json(s: &str) -> String {
    let s = s.trim_start_matches('\u{feff}');
    let mut out = String::with_capacity(s.len());
    let mut in_str = false;
    let mut escaped = false;
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
                out.push(c);
            } else if c == '\\' {
                escaped = true;
                out.push(c);
            } else if c == '"' {
                in_str = false;
                out.push(c);
            } else if c == '\n' || c == '\r' || c == '\t' {
                out.push(' ');
            } else {
                out.push(c);
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if c == ',' {
            // trailing comma: next non-space char is ] or }
            let next = chars[i + 1..].iter().find(|x| !x.is_whitespace());
            if matches!(next, Some(']') | Some('}')) {
                continue;
            }
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_lenient(text: &str) -> Result<Value> {
    serde_json::from_str(&sanitize_json(text)).map_err(|e| anyhow!("invalid json: {e}"))
}

/// First number in a string like "535bhp", "168 whp", "1312 kg* (with driver)".
pub fn leading_number(s: &str) -> Option<f64> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let rest = &s[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[derive(Debug, Clone, Default)]
pub struct Car {
    pub id: String,
    pub name: String,
    pub brand: String,
    pub tags: Vec<String>,
    pub class: Option<String>,
    pub parent: Option<String>,
    pub year: Option<i32>,
    pub author: String,
    pub url: String,
    pub country: String,
    pub bhp: Option<f64>,
    pub weight_kg: Option<f64>,
}

impl Car {
    pub fn kg_per_hp(&self) -> Option<f64> {
        match (self.bhp, self.weight_kg) {
            (Some(p), Some(w)) if p > 0.0 => Some(w / p),
            _ => None,
        }
    }

    /// Case-insensitive tag test that ignores a leading '#'.
    pub fn has_tag(&self, tag: &str) -> bool {
        let want = tag.trim_start_matches('#').to_lowercase();
        self.tags
            .iter()
            .any(|t| t.trim_start_matches('#').to_lowercase() == want)
    }
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).map(|s| s.to_string())
}

pub fn load_car(ac_root: &Path, id: &str) -> Result<Car> {
    let path = ac_root.join("content/cars").join(id).join("ui/ui_car.json");
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let v = parse_lenient(&text).with_context(|| path.display().to_string())?;
    let tags = v
        .get("tags")
        .and_then(|t| t.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let specs = v.get("specs");
    let year = match v.get("year") {
        Some(Value::Number(n)) => n.as_i64().map(|y| y as i32),
        Some(Value::String(s)) => s.trim().parse::<i32>().ok(),
        _ => None,
    }
    .filter(|&y| (1880..=2100).contains(&y));
    Ok(Car {
        id: id.to_string(),
        name: str_field(&v, "name").unwrap_or_else(|| id.to_string()),
        brand: str_field(&v, "brand").unwrap_or_default(),
        tags,
        class: str_field(&v, "class"),
        parent: str_field(&v, "parent"),
        year,
        author: str_field(&v, "author").unwrap_or_default().trim().to_string(),
        url: str_field(&v, "url").unwrap_or_default().trim().to_string(),
        country: str_field(&v, "country").unwrap_or_default().trim().to_string(),
        bhp: specs.and_then(|s| str_field(s, "bhp")).and_then(|s| leading_number(&s)),
        weight_kg: specs
            .and_then(|s| str_field(s, "weight"))
            .and_then(|s| leading_number(&s)),
    })
}

/// Load every car folder. Returns the cars plus (id, error) for the ones that failed.
pub fn scan_cars(ac_root: &Path) -> Result<(Vec<Car>, Vec<(String, String)>)> {
    let dir = ac_root.join("content/cars");
    let mut cars = Vec::new();
    let mut errors = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let id = entry.file_name().to_string_lossy().to_string();
        match load_car(ac_root, &id) {
            Ok(c) => cars.push(c),
            Err(e) => errors.push((id, format!("{e:#}"))),
        }
    }
    cars.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((cars, errors))
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: String,
    pub layout: Option<String>,
    pub name: String,
    pub length_m: Option<f64>,
}

/// Track length string -> metres. Understands km, mi/miles, m/metres, ft; a bare number below 100
/// is read as kilometres, otherwise as metres ("5793", "5.793 km", "2.2 mi", "3,4 km").
pub fn parse_length_m(s: &str) -> Option<f64> {
    let lower = s.to_lowercase().replace(',', ".");
    let start = lower.find(|c: char| c.is_ascii_digit())?;
    let rest = &lower[start..];
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    let n: f64 = rest[..end].parse().ok()?;
    let unit = rest[end..].trim();
    Some(if unit.starts_with("km") {
        n * 1000.0
    } else if unit.starts_with("mi") {
        n * 1609.344
    } else if unit.starts_with("ft") || unit.starts_with("feet") {
        n * 0.3048
    } else if unit.starts_with('m') {
        n
    } else if n < 100.0 {
        n * 1000.0
    } else {
        n
    })
}

/// Value of `"key": "..."` found by plain text search (for files that are not valid JSON).
fn quoted_value(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let rest = text[text.find(&pat)? + pat.len()..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].replace(['\r', '\n', '\t'], " ").trim().to_string())
}

/// Strings of `"key": [ "a", "b" ]` found by plain text search.
fn quoted_list(text: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\"");
    let Some(i) = text.find(&pat) else { return vec![] };
    let Some(rest) = text[i + pat.len()..].trim_start().strip_prefix(':').map(|r| r.trim_start()) else { return vec![] };
    let Some(rest) = rest.strip_prefix('[') else { return vec![] };
    let end = rest.find(']').unwrap_or(rest.len());
    rest[..end].split('"').skip(1).step_by(2).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Track description as JSON. Many installed tracks have files that are not valid JSON (an unescaped
/// quote in a coordinate, a stray character); those are read field by field instead of being dropped.
pub fn parse_track_json(text: &str) -> Option<Value> {
    if let Ok(v) = parse_lenient(text) {
        return Some(v);
    }
    let mut m = serde_json::Map::new();
    for key in ["name", "country", "city", "length", "pitboxes"] {
        if let Some(v) = quoted_value(text, key) {
            m.insert(key.to_string(), Value::String(v));
        }
    }
    let tags = quoted_list(text, "tags");
    if !tags.is_empty() {
        m.insert("tags".into(), Value::Array(tags.into_iter().map(Value::String).collect()));
    }
    if m.is_empty() { None } else { Some(Value::Object(m)) }
}

/// A circuit shorter than this is a placeholder, not a length (some files carry "0.01").
pub const MIN_TRACK_M: f64 = 300.0;

pub fn load_track(ac_root: &Path, id: &str, layout: Option<&str>) -> Result<Track> {
    let base = ac_root.join("content/tracks").join(id).join("ui");
    let path = match layout {
        Some(l) if !l.is_empty() => base.join(l).join("ui_track.json"),
        _ => base.join("ui_track.json"),
    };
    let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let v = parse_track_json(&text).ok_or_else(|| anyhow!("{}: unreadable", path.display()))?;
    // `length` is sometimes a string, sometimes a number.
    let length_m = match v.get("length") {
        Some(Value::String(s)) => parse_length_m(s),
        Some(Value::Number(n)) => n.as_f64().map(|n| if n < 100.0 { n * 1000.0 } else { n }),
        _ => None,
    }
    .filter(|m| *m >= MIN_TRACK_M);
    Ok(Track {
        id: id.to_string(),
        layout: layout.filter(|l| !l.is_empty()).map(String::from),
        name: str_field(&v, "name").unwrap_or_else(|| id.to_string()),
        length_m,
    })
}

/// (has a default layout, layout folder names) of a track.
pub fn track_layouts(root: &Path, id: &str) -> (bool, Vec<String>) {
    let ui = root.join("content/tracks").join(id).join("ui");
    let has_root = ui.join("ui_track.json").exists();
    let mut v: Vec<String> = fs::read_dir(&ui)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().join("ui_track.json").exists())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    (has_root, v)
}

/// Skin folder names of a car (what AI cars can wear).
pub fn skins(ac_root: &Path, car_id: &str) -> Vec<String> {
    let dir = ac_root.join("content/cars").join(car_id).join("skins");
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_kunos_style_json() {
        let raw = "{\n\t\"name\": \"Abarth\",\n\t\"description\": \"line one\n line two\",\n\t\"tags\": [\"#a\", \"fwd\",],\n}";
        let v = parse_lenient(raw).unwrap();
        assert_eq!(v["name"], "Abarth");
        assert_eq!(v["tags"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn numbers_and_lengths() {
        assert_eq!(leading_number("535bhp"), Some(535.0));
        assert_eq!(leading_number("168 whp"), Some(168.0));
        assert_eq!(leading_number("1312 kg* (with driver)"), Some(1312.0));
        assert_eq!(leading_number("n/a"), None);
        assert_eq!(parse_length_m("5793"), Some(5793.0));
        assert_eq!(parse_length_m("5.793 km"), Some(5793.0));
        assert_eq!(parse_length_m("20832 m"), Some(20832.0));
        // units seen in track files: miles used to be read as metres ("0.00 km" in the UI)
        let mi = parse_length_m("2.25 mi").unwrap();
        assert!((mi - 3621.0).abs() < 1.0, "{mi}");
        assert!((parse_length_m("2.2 miles").unwrap() - 3540.9).abs() < 1.0);
        assert_eq!(parse_length_m("3,4 km"), Some(3400.0));
        assert_eq!(parse_length_m("3.4km"), Some(3400.0));
        assert_eq!(parse_length_m("5793m"), Some(5793.0));
        assert_eq!(parse_length_m("none"), None);
    }

    #[test]
    fn a_track_file_that_is_not_valid_json_is_still_read() {
        // unescaped quotes in the coordinates, as seen in installed tracks
        let broken = "{\n \"name\": \"Nordschleife - Endurance\",\n \"tags\": [\"circuit\", \"Germany\"],\n \"geotags\": [\"50\u{b0} 20' 4\" N\", \"6\u{b0} 56' 56\" E\"],\n \"country\": \"Germany\",\n \"city\": \"Nurburg\",\n \"length\": \"20832\"\n}";
        assert!(parse_lenient(broken).is_err(), "the sample really is invalid JSON");
        let v = parse_track_json(broken).unwrap();
        assert_eq!(v["name"], "Nordschleife - Endurance");
        assert_eq!((v["country"].as_str(), v["city"].as_str(), v["length"].as_str()), (Some("Germany"), Some("Nurburg"), Some("20832")));
        assert_eq!(v["tags"].as_array().unwrap().len(), 2);
        assert!(parse_track_json("complete garbage").is_none());
    }

    #[test]
    fn tag_matching_ignores_hash_and_case() {
        let c = Car {
            id: "x".into(),
            name: "x".into(),
            brand: String::new(),
            tags: vec!["#GT4".into(), "FIA GT3".into()],
            class: None,
            parent: None,
            year: None,
            author: String::new(),
            url: String::new(),
            country: String::new(),
            bhp: Some(400.0),
            weight_kg: Some(1200.0),
        };
        assert!(c.has_tag("gt4"));
        assert!(c.has_tag("fia gt3"));
        assert!(!c.has_tag("elms"));
        assert_eq!(c.kg_per_hp(), Some(3.0));
    }
}
