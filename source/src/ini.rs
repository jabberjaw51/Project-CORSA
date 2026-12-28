//! Tiny order-preserving INI reader/writer, enough for AC's race.ini.

#[derive(Debug, Clone, Default)]
pub struct Ini {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                ini.sections
                    .push((line[1..line.len() - 1].to_string(), Vec::new()));
            } else if let Some((k, v)) = line.split_once('=') {
                if let Some(sec) = ini.sections.last_mut() {
                    sec.1.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
        }
        ini
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections
            .iter()
            .find(|(s, _)| s == section)
            .and_then(|(_, kv)| kv.iter().find(|(k, _)| k == key))
            .map(|(_, v)| v.as_str())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn has_section(&self, section: &str) -> bool {
        self.sections.iter().any(|(s, _)| s == section)
    }

    /// Set a key, creating the section (at the end) and/or key if needed.
    pub fn set(&mut self, section: &str, key: &str, value: impl ToString) {
        let value = value.to_string();
        let idx = match self.sections.iter().position(|(s, _)| s == section) {
            Some(i) => i,
            None => {
                self.sections.push((section.to_string(), Vec::new()));
                self.sections.len() - 1
            }
        };
        let kv = &mut self.sections[idx].1;
        match kv.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => kv.push((key.to_string(), value)),
        }
    }

    pub fn remove_sections_where(&mut self, pred: impl Fn(&str) -> bool) {
        self.sections.retain(|(s, _)| !pred(s));
    }

    /// Replace (or add) a whole section with the given keys.
    pub fn replace_section(&mut self, name: &str, kv: Vec<(&str, String)>) {
        self.sections.retain(|(s, _)| s != name);
        self.sections.push((
            name.to_string(),
            kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        ));
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        for (name, kv) in &self.sections {
            out.push_str(&format!("[{}]\r\n", name));
            for (k, v) in kv {
                out.push_str(&format!("{}={}\r\n", k, v));
            }
            out.push_str("\r\n");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_set() {
        let mut ini = Ini::parse("\u{feff}[RACE]\nTRACK=monza\nCARS=1\n\n[SESSION_0]\nNAME=Practice\n");
        assert_eq!(ini.get("RACE", "TRACK"), Some("monza"));
        ini.set("RACE", "TRACK", "spa");
        ini.set("RACE", "CONFIG_TRACK", "");
        ini.set("NEW", "A", 1);
        assert_eq!(ini.get("RACE", "TRACK"), Some("spa"));
        assert_eq!(ini.get("RACE", "CONFIG_TRACK"), Some(""));
        assert_eq!(ini.get("NEW", "A"), Some("1"));
        ini.remove_sections_where(|s| s.starts_with("SESSION_"));
        assert!(!ini.has_section("SESSION_0"));
        let again = Ini::parse(&ini.render());
        assert_eq!(again.get("RACE", "TRACK"), Some("spa"));
    }
}
