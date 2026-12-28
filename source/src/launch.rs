//! Three ways to start the prepared weekend. Which one works best on a given
//! machine is exactly what the prototype is for.

use anyhow::{bail, Context, Result};
use base64::Engine;
use std::fs;
use std::path::Path;
use std::process::Command;

pub fn write_race_ini(docs: &Path, text: &str) -> Result<()> {
    let path = docs.join("cfg/race.ini");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

#[derive(Debug, Clone)]
pub enum Via {
    /// Write cfg/race.ini and start acs.exe directly (CSP still loads from the AC folder).
    Acs,
    /// CM's older `acmanager:race/<base64 race.ini>` form: CM starts the game itself.
    CmBase64,
    /// Any `acmanager://...` URL you want to try (e.g. race/config?...).
    CmUri(String),
}

pub fn cm_base64_uri(race_ini: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(race_ini.as_bytes());
    format!("acmanager:race/{b64}")
}

#[cfg(windows)]
fn open_uri(uri: &str) -> Result<()> {
    Command::new("cmd").args(["/C", "start", "", uri]).spawn()?;
    Ok(())
}

#[cfg(not(windows))]
fn open_uri(_uri: &str) -> Result<()> {
    bail!("opening acmanager:// URLs only works on Windows")
}

/// Returns the game process when we started it ourselves (so the caller can wait for it).
pub fn launch(via: &Via, ac_root: &Path, race_ini: &str) -> Result<Option<std::process::Child>> {
    match via {
        Via::Acs => {
            let exe = ac_root.join("acs.exe");
            if !exe.exists() {
                bail!("{} not found", exe.display());
            }
            // Without Steam the game comes up as the plain version.
            crate::steam::ensure_ready()?;
            let child = Command::new(&exe).current_dir(ac_root).spawn()?;
            Ok(Some(child))
        }
        Via::CmBase64 => {
            let uri = cm_base64_uri(race_ini);
            // cmd.exe's command line limit is ~8191 chars; warn instead of failing silently.
            if uri.len() > 8000 {
                bail!("race.ini is too large ({} chars) for the base64 URL route; use --via acs", uri.len());
            }
            open_uri(&uri)?;
            Ok(None)
        }
        Via::CmUri(u) => {
            open_uri(u)?;
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_uri_has_expected_shape() {
        let uri = cm_base64_uri("[RACE]\nTRACK=monza\n");
        assert!(uri.starts_with("acmanager:race/"));
        let b64 = uri.trim_start_matches("acmanager:race/");
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
        assert_eq!(String::from_utf8(raw).unwrap(), "[RACE]\nTRACK=monza\n");
    }
}
