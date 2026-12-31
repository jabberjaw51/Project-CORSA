//! Self-updater powered by GitHub Releases (`jabberjaw51/Project-CORSA`).
//!
//! Checks `releases/latest` in the background without blocking startup, compares version tags
//! (supporting decimal versions like `0.788` / `0.8`, letter suffixes like `0.775b`, and SemVer),
//! downloads the release `.zip` or `.exe`, verifies the PE header, and swaps the running binary
//! safely on Windows while leaving all user saves, configs, caches, and custom icons untouched.

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// Keep this synchronized with the GitHub Release tag whenever publishing a new build.
pub const APP_VERSION: &str = "0.798a";
#[allow(dead_code)]
pub const GITHUB_REPO: &str = "jabberjaw51/Project-CORSA";
pub const RELEASES_PAGE_URL: &str = "https://github.com/jabberjaw51/Project-CORSA/releases";
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/jabberjaw51/Project-CORSA/releases/latest";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[derive(Debug, Clone, Serialize)]
pub struct UpdateStatus {
    pub current_version: String,
    /// idle | checking | up_to_date | available | downloading | extracting | applying | error
    pub state: String,
    pub available: bool,
    pub latest_version: String,
    pub release_name: String,
    pub release_url: String,
    pub download_url: String,
    pub asset_name: String,
    pub asset_size: u64,
    pub notes: String,
    pub message: String,
    pub error: String,
    pub checked_once: bool,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self {
            current_version: APP_VERSION.to_string(),
            state: "idle".to_string(),
            available: false,
            latest_version: String::new(),
            release_name: String::new(),
            release_url: RELEASES_PAGE_URL.to_string(),
            download_url: String::new(),
            asset_name: String::new(),
            asset_size: 0,
            notes: String::new(),
            message: String::new(),
            error: String::new(),
            checked_once: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedRelease {
    tag: String,
    name: String,
    html_url: String,
    notes: String,
    download_url: String,
    asset_name: String,
    asset_size: u64,
}

/// Cleans a version string (strips leading `v`, `Project CORSA`, converts commas like `0,795` -> `0.795`)
/// into numeric segments + optional letter suffix.
fn split_version(raw: &str) -> (Vec<String>, String) {
    let normalized = raw.trim().replace(',', ".");
    let trimmed = normalized.as_str();
    // Find first digit so strings like "v0.788" or "Project CORSA 0.788" normalize cleanly.
    let start = trimmed.find(|c: char| c.is_ascii_digit()).unwrap_or(trimmed.len());
    let rest = &trimmed[start..];
    // Cut at whitespace or pre-release dash (e.g. "1.0.0-beta" -> base "1.0.0")
    let token = rest
        .split(|c: char| c.is_whitespace() || c == '-' || c == '+')
        .next()
        .unwrap_or("");
    let mut num_end = token.len();
    for (idx, ch) in token.char_indices() {
        if !(ch.is_ascii_digit() || ch == '.') {
            num_end = idx;
            break;
        }
    }
    let num_part = token[..num_end].trim_matches('.');
    let suffix = token[num_end..].to_ascii_lowercase();
    let segs: Vec<String> = num_part
        .split('.')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    (segs, suffix)
}

/// Compares two version tags, handling both AC/Project-CORSA decimal tags (`0.7` < `0.721` < `0.775` < `0.775b` < `0.788` < `0.8`)
/// and 3-part SemVer tags (`1.2.3` < `1.2.10`).
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (sa, sufa) = split_version(a);
    let (sb, sufb) = split_version(b);
    if sa.is_empty() && sb.is_empty() {
        return a.cmp(b);
    }
    let maj_a = sa.first().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let maj_b = sb.first().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    if maj_a != maj_b {
        return maj_a.cmp(&maj_b);
    }

    // Two-part versions like `0.788` vs `0.8` compare the fractional part left-aligned (decimal):
    // 0.788 -> .788, 0.8 -> .800, so 0.8 > 0.788.
    if sa.len() <= 2 && sb.len() <= 2 {
        let ma = sa.get(1).map(|s| s.as_str()).unwrap_or("0");
        let mb = sb.get(1).map(|s| s.as_str()).unwrap_or("0");
        let max_len = ma.len().max(mb.len());
        let mut pa = ma.to_string();
        let mut pb = mb.to_string();
        while pa.len() < max_len {
            pa.push('0');
        }
        while pb.len() < max_len {
            pb.push('0');
        }
        if pa != pb {
            return pa.cmp(&pb);
        }
        return sufa.cmp(&sufb);
    }

    // 3+ parts: classic SemVer numeric comparison per segment.
    let len = sa.len().max(sb.len());
    for i in 1..len {
        let na = sa.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let nb = sb.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        if na != nb {
            return na.cmp(&nb);
        }
    }
    sufa.cmp(&sufb)
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    compare_versions(remote, current) == Ordering::Greater
}

fn parse_release_json(v: &Value) -> Result<ParsedRelease> {
    if v.get("draft").and_then(|x| x.as_bool()).unwrap_or(false) {
        bail!("latest release is a draft");
    }
    if v.get("prerelease").and_then(|x| x.as_bool()).unwrap_or(false) {
        bail!("latest release is a pre-release");
    }
    let tag = v
        .get("tag_name")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing tag_name in release response"))?
        .to_string();
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&tag)
        .to_string();
    let html_url = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| s.starts_with("https://"))
        .unwrap_or(RELEASES_PAGE_URL)
        .to_string();
    let notes = v
        .get("body")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(8000)
        .collect::<String>();

    let mut best_asset: Option<(i32, String, String, u64)> = None;
    if let Some(assets) = v.get("assets").and_then(|x| x.as_array()) {
        for a in assets {
            let aname = a.get("name").and_then(|x| x.as_str()).unwrap_or("").trim();
            let dl = a.get("browser_download_url").and_then(|x| x.as_str()).unwrap_or("").trim();
            let sz = a.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
            if aname.is_empty() || !dl.starts_with("https://") {
                continue;
            }
            let low = aname.to_ascii_lowercase();
            let score = if low.ends_with(".zip") {
                if low.contains("corsa") || low.contains("windows") { 100 } else { 80 }
            } else if low.ends_with(".exe") {
                if low.contains("corsa") { 60 } else { 40 }
            } else {
                continue;
            };
            if best_asset.as_ref().map(|b| score > b.0).unwrap_or(true) {
                best_asset = Some((score, aname.to_string(), dl.to_string(), sz));
            }
        }
    }
    let (_, asset_name, download_url, asset_size) = best_asset.unwrap_or((0, String::new(), String::new(), 0));
    Ok(ParsedRelease {
        tag,
        name,
        html_url,
        notes,
        download_url,
        asset_name,
        asset_size,
    })
}

#[cfg(windows)]
fn run_hidden(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW).output()
}

#[cfg(not(windows))]
fn run_hidden(cmd: &mut Command) -> std::io::Result<std::process::Output> {
    cmd.output()
}

fn http_get_text(url: &str, timeout_secs: u64) -> Result<String> {
    let ua = format!("Project-CORSA/{APP_VERSION}");
    let mut curl = Command::new("curl.exe");
    curl.args([
        "-fsSL",
        "--max-time",
        &timeout_secs.to_string(),
        "-H",
        &format!("User-Agent: {ua}"),
        "-H",
        "Accept: application/vnd.github+json",
        url,
    ]);
    if let Ok(out) = run_hidden(&mut curl) {
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !err.is_empty() {
            bail!("HTTP request failed: {err}");
        }
    }

    #[cfg(windows)]
    {
        let ps_url = url.replace('\'', "''");
        let ps_ua = ua.replace('\'', "''");
        let script = format!(
            "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
             $r = Invoke-WebRequest -UseBasicParsing -TimeoutSec {timeout_secs} \
               -Headers @{{'User-Agent'='{ps_ua}';'Accept'='application/vnd.github+json'}} -Uri '{ps_url}'; \
             [Console]::OutputEncoding = [Text.Encoding]::UTF8; Write-Output $r.Content"
        );
        let mut ps = Command::new("powershell");
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        let out = run_hidden(&mut ps).context("could not invoke PowerShell for update check")?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("update check failed: {err}");
    }
    #[cfg(not(windows))]
    {
        bail!("could not reach GitHub API");
    }
}

fn http_download_file(url: &str, dest: &Path, timeout_secs: u64) -> Result<()> {
    if !url.starts_with("https://") {
        bail!("refusing non-HTTPS download URL");
    }
    let ua = format!("Project-CORSA/{APP_VERSION}");
    let mut curl = Command::new("curl.exe");
    curl.args([
        "-fsSL",
        "--max-time",
        &timeout_secs.to_string(),
        "-H",
        &format!("User-Agent: {ua}"),
        "-o",
    ]);
    curl.arg(dest);
    curl.arg(url);
    if let Ok(out) = run_hidden(&mut curl) {
        if out.status.success() && dest.is_file() {
            return Ok(());
        }
    }

    #[cfg(windows)]
    {
        let ps_url = url.replace('\'', "''");
        let ps_dest = dest.to_string_lossy().replace('\'', "''");
        let ps_ua = ua.replace('\'', "''");
        let script = format!(
            "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
             Invoke-WebRequest -UseBasicParsing -TimeoutSec {timeout_secs} \
               -Headers @{{'User-Agent'='{ps_ua}'}} -Uri '{ps_url}' -OutFile '{ps_dest}'"
        );
        let mut ps = Command::new("powershell");
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        let out = run_hidden(&mut ps).context("could not download update")?;
        if out.status.success() && dest.is_file() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("download failed: {err}");
    }
    #[cfg(not(windows))]
    {
        bail!("download failed");
    }
}

fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let mut tar = Command::new("tar.exe");
    tar.arg("-xf").arg(zip_path).arg("-C").arg(dest_dir);
    if let Ok(out) = run_hidden(&mut tar) {
        if out.status.success() {
            return Ok(());
        }
    }
    #[cfg(windows)]
    {
        let ps_zip = zip_path.to_string_lossy().replace('\'', "''");
        let ps_dest = dest_dir.to_string_lossy().replace('\'', "''");
        let script = format!("Expand-Archive -LiteralPath '{ps_zip}' -DestinationPath '{ps_dest}' -Force");
        let mut ps = Command::new("powershell");
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        let out = run_hidden(&mut ps).context("could not extract zip")?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!("zip extraction failed: {err}");
    }
    #[cfg(not(windows))]
    {
        bail!("zip extraction failed");
    }
}

fn is_valid_pe_exe(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if meta.len() < 400_000 {
        return false;
    }
    let Ok(mut f) = fs::File::open(path) else { return false };
    use std::io::Read;
    let mut hdr = [0u8; 2];
    f.read_exact(&mut hdr).is_ok() && &hdr == b"MZ"
}

fn find_extracted_exe(dir: &Path) -> Option<PathBuf> {
    let mut preferred: Option<PathBuf> = None;
    let mut fallback: Option<PathBuf> = None;
    fn walk(d: &Path, depth: usize, preferred: &mut Option<PathBuf>, fallback: &mut Option<PathBuf>) {
        if depth > 4 {
            return;
        }
        let Ok(rd) = fs::read_dir(d) else { return };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, depth + 1, preferred, fallback);
            } else if p.is_file() {
                let low = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                if low.ends_with(".exe") && is_valid_pe_exe(&p) {
                    if low == "project_corsa.exe" {
                        *preferred = Some(p);
                    } else if fallback.is_none() {
                        *fallback = Some(p);
                    }
                }
            }
        }
    }
    walk(dir, 0, &mut preferred, &mut fallback);
    preferred.or(fallback)
}

fn find_extracted_logos(dir: &Path) -> Option<PathBuf> {
    fn walk(d: &Path, depth: usize) -> Option<PathBuf> {
        if depth > 4 {
            return None;
        }
        let Ok(rd) = fs::read_dir(d) else { return None };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let low = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                if low == "logos" {
                    return Some(p);
                }
                if let Some(found) = walk(&p, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }
    walk(dir, 0)
}

/// Removes `.old` backup binaries and temporary staging folders left over from a previous self-update.
pub fn cleanup_after_update() {
    if let Ok(cur_exe) = std::env::current_exe() {
        let old_exe = PathBuf::from(format!("{}.old", cur_exe.display()));
        if old_exe.is_file() {
            let _ = fs::remove_file(&old_exe);
        }
        if let Some(dir) = cur_exe.parent() {
            let tmp_dir = dir.join("_update_tmp");
            if tmp_dir.is_dir() {
                let _ = fs::remove_dir_all(&tmp_dir);
            }
        }
    }
}

/// Queries GitHub Releases synchronously and updates the shared status.
pub fn check_now(shared: &Arc<Mutex<UpdateStatus>>) -> UpdateStatus {
    {
        let mut st = shared.lock().unwrap();
        if matches!(st.state.as_str(), "downloading" | "extracting" | "applying") {
            return st.clone();
        }
        st.state = "checking".to_string();
        st.error.clear();
    }

    let res = http_get_text(LATEST_RELEASE_API, 8)
        .and_then(|txt| serde_json::from_str::<Value>(&txt).context("invalid GitHub release JSON"))
        .and_then(|v| parse_release_json(&v));

    let mut st = shared.lock().unwrap();
    st.checked_once = true;
    match res {
        Ok(rel) => {
            let newer = is_newer_version(&rel.tag, APP_VERSION);
            st.available = newer;
            st.latest_version = rel.tag;
            st.release_name = rel.name;
            st.release_url = rel.html_url;
            st.download_url = rel.download_url;
            st.asset_name = rel.asset_name;
            st.asset_size = rel.asset_size;
            st.notes = rel.notes;
            st.error.clear();
            st.state = if newer { "available".to_string() } else { "up_to_date".to_string() };
            st.message.clear();
        }
        Err(e) => {
            st.state = "error".to_string();
            st.error = format!("{e:#}");
            st.message.clear();
        }
    }
    st.clone()
}

/// Spawns a non-blocking startup check so the launcher window opens immediately.
pub fn check_in_background(shared: Arc<Mutex<UpdateStatus>>) {
    std::thread::spawn(move || {
        // Brief delay so startup UI / catalog loading gets full priority.
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let _ = check_now(&shared);
    });
}

/// Downloads the latest release asset, validates `Project_CORSA.exe`, launches the swap script,
/// and signals the caller to exit cleanly so the updated executable takes over.
pub fn start_apply(shared: Arc<Mutex<UpdateStatus>>) -> Result<()> {
    let (dl_url, asset_name) = {
        let mut st = shared.lock().unwrap();
        if matches!(st.state.as_str(), "downloading" | "extracting" | "applying") {
            return Ok(());
        }
        if !st.available || st.download_url.is_empty() {
            bail!("no downloadable update is available");
        }
        st.state = "downloading".to_string();
        st.error.clear();
        (st.download_url.clone(), st.asset_name.clone())
    };

    std::thread::spawn(move || {
        if let Err(e) = apply_worker(&shared, &dl_url, &asset_name) {
            let mut st = shared.lock().unwrap();
            st.state = "error".to_string();
            st.error = format!("{e:#}");
        }
    });
    Ok(())
}

fn apply_worker(shared: &Arc<Mutex<UpdateStatus>>, dl_url: &str, asset_name: &str) -> Result<()> {
    let cur_exe = std::env::current_exe().context("cannot determine current executable path")?;
    let exe_dir = cur_exe
        .parent()
        .ok_or_else(|| anyhow!("executable has no parent folder"))?
        .to_path_buf();

    // Verify write permission in exe_dir before downloading.
    let stage_dir = exe_dir.join("_update_tmp");
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).with_context(|| {
        format!("cannot write to {} (try updating manually from GitHub)", exe_dir.display())
    })?;

    let is_zip = asset_name.to_ascii_lowercase().ends_with(".zip")
        || dl_url.to_ascii_lowercase().ends_with(".zip");
    let dl_path = stage_dir.join(if is_zip { "release.zip" } else { "Project_CORSA_new.exe" });
    http_download_file(dl_url, &dl_path, 120)?;

    let (new_exe, new_logos) = if is_zip {
        {
            let mut st = shared.lock().unwrap();
            st.state = "extracting".to_string();
        }
        let unpack_dir = stage_dir.join("unpacked");
        extract_zip(&dl_path, &unpack_dir)?;
        let exe = find_extracted_exe(&unpack_dir)
            .ok_or_else(|| anyhow!("Project_CORSA.exe was not found inside the downloaded zip"))?;
        let logos = find_extracted_logos(&unpack_dir);
        (exe, logos)
    } else {
        if !is_valid_pe_exe(&dl_path) {
            bail!("downloaded executable is invalid or incomplete");
        }
        (dl_path, None)
    };

    {
        let mut st = shared.lock().unwrap();
        st.state = "applying".to_string();
    }

    #[cfg(windows)]
    {
        spawn_windows_swap_script(std::process::id(), &cur_exe, &new_exe, new_logos.as_deref(), &stage_dir)?;
        // Allow the UI polling request to read state="applying" before exiting.
        std::thread::sleep(std::time::Duration::from_millis(650));
        std::process::exit(0);
    }
    #[cfg(not(windows))]
    {
        let _ = (new_exe, new_logos);
        bail!("automatic in-place restart is only supported on Windows");
    }
}

#[cfg(windows)]
fn spawn_windows_swap_script(
    pid: u32,
    cur_exe: &Path,
    new_exe: &Path,
    new_logos: Option<&Path>,
    stage_dir: &Path,
) -> Result<()> {
    spawn_windows_swap_script_inner(pid, cur_exe, new_exe, new_logos, stage_dir, true).map(|_| ())
}

#[cfg(windows)]
fn spawn_windows_swap_script_inner(
    pid: u32,
    cur_exe: &Path,
    new_exe: &Path,
    new_logos: Option<&Path>,
    stage_dir: &Path,
    relaunch: bool,
) -> Result<PathBuf> {
    use std::os::windows::process::CommandExt;
    let exe_dir = cur_exe.parent().ok_or_else(|| anyhow!("missing exe parent"))?;
    let old_exe = PathBuf::from(format!("{}.old", cur_exe.display()));
    let script_path = std::env::temp_dir().join(format!("project_corsa_update_{pid}.cmd"));

    let esc = |p: &Path| p.to_string_lossy().replace('%', "%%");
    let logos_cmd = match new_logos {
        Some(lp) => format!(
            "xcopy \"{}\\*\" \"{}\\logos\\\" /E /I /Y >nul 2>&1\r\n",
            esc(lp),
            esc(exe_dir)
        ),
        None => String::new(),
    };
    let launch_cmd = if relaunch {
        "start \"\" /D \"%DIR%\" \"%CUR%\"\r\n"
    } else {
        ""
    };

    let script = format!(
        "@echo off\r\n\
setlocal\r\n\
set \"PID={pid}\"\r\n\
set \"CUR={cur}\"\r\n\
set \"OLD={old}\"\r\n\
set \"NEW={new}\"\r\n\
set \"STAGE={stage}\"\r\n\
set \"DIR={dir}\"\r\n\
set /a WAIT_N=0\r\n\
:wait_loop\r\n\
tasklist /NH /FI \"PID eq %PID%\" 2>nul | find /I \"%PID%\" >nul\r\n\
if errorlevel 1 goto swapped\r\n\
set /a WAIT_N+=1\r\n\
if %WAIT_N% GEQ 30 goto swapped\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
goto wait_loop\r\n\
:swapped\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
if exist \"%OLD%\" del /F /Q \"%OLD%\" >nul 2>&1\r\n\
set /a MOVE_N=0\r\n\
:move_old_loop\r\n\
move /Y \"%CUR%\" \"%OLD%\" >nul 2>&1\r\n\
if not errorlevel 1 goto moved_old\r\n\
set /a MOVE_N+=1\r\n\
if %MOVE_N% GEQ 15 goto launch\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
goto move_old_loop\r\n\
:moved_old\r\n\
set /a NEW_N=0\r\n\
:move_new_loop\r\n\
move /Y \"%NEW%\" \"%CUR%\" >nul 2>&1\r\n\
if not errorlevel 1 goto moved_new\r\n\
set /a NEW_N+=1\r\n\
if %NEW_N% GEQ 10 (\r\n\
  move /Y \"%OLD%\" \"%CUR%\" >nul 2>&1\r\n\
  goto launch\r\n\
)\r\n\
ping -n 2 127.0.0.1 >nul\r\n\
goto move_new_loop\r\n\
:moved_new\r\n\
{logos_cmd}\
:launch\r\n\
{launch_cmd}\
:cleanup\r\n\
if exist \"%STAGE%\" rmdir /S /Q \"%STAGE%\" >nul 2>&1\r\n\
del /F /Q \"%~f0\" >nul 2>&1\r\n",
        cur = esc(cur_exe),
        old = esc(&old_exe),
        new = esc(new_exe),
        stage = esc(stage_dir),
        dir = esc(exe_dir),
    );

    fs::write(&script_path, script.as_bytes()).context("could not write updater script")?;
    // IMPORTANT: Never combine CREATE_NO_WINDOW with DETACHED_PROCESS — on Windows that
    // creates cmd.exe without a console and deadlocks piped commands like `tasklist | find`.
    Command::new("cmd.exe")
        .args(["/C", &script_path.to_string_lossy()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .context("could not launch updater helper")?;
    Ok(script_path)
}

/// Opens the GitHub Releases page in the default browser.
pub fn open_releases_page(url: &str) -> Result<()> {
    let target = if url.starts_with("https://github.com/") { url } else { RELEASES_PAGE_URL };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("cmd")
            .args(["/C", "start", "", target])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("could not open browser")?;
    }
    #[cfg(not(windows))]
    {
        let _ = target;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_decimal_letter_suffix_and_semver() {
        assert!(is_newer_version("0.721", "0.7"));
        assert!(is_newer_version("0.775", "0.721"));
        assert!(is_newer_version("0.775b", "0.775"));
        assert!(is_newer_version("0.788", "0.775b"));
        assert!(is_newer_version("0.789", "0.788"));
        assert!(is_newer_version("0.8", "0.789"));
        assert!(is_newer_version("v0.80", "0.79"));
        assert!(is_newer_version("1.0", "0.999"));
        assert!(is_newer_version("1.0.10", "1.0.2"));
        assert!(!is_newer_version("0.788", "0.788"));
        assert!(!is_newer_version("0.788", "0.789"));
        assert!(!is_newer_version("0.775b", "0.788"));
        assert_eq!(compare_versions("v0.8", "0.800"), Ordering::Equal);
        assert_eq!(compare_versions("0,795", "0.795"), Ordering::Equal);
        assert!(is_newer_version("0,795", "0.790"));
        assert!(is_newer_version("0.796", "0,795"));
    }

    #[test]
    fn parse_release_json_picks_zip_asset_and_skips_drafts() {
        let sample = serde_json::json!({
            "tag_name": "0.790",
            "name": "Project CORSA 0.790",
            "html_url": "https://github.com/jabberjaw51/Project-CORSA/releases/tag/0.790",
            "body": "- Auto updater\n- 3D AA improvements",
            "draft": false,
            "prerelease": false,
            "assets": [
                { "name": "notes.txt", "size": 100, "browser_download_url": "https://example.com/notes.txt" },
                { "name": "Project.CORSA.zip", "size": 2672276, "browser_download_url": "https://github.com/jabberjaw51/Project-CORSA/releases/download/0.790/Project.CORSA.zip" }
            ]
        });
        let rel = parse_release_json(&sample).unwrap();
        assert_eq!(rel.tag, "0.790");
        assert_eq!(rel.asset_name, "Project.CORSA.zip");
        assert_eq!(rel.asset_size, 2672276);
        assert!(rel.download_url.ends_with("/Project.CORSA.zip"));

        let draft = serde_json::json!({ "tag_name": "0.791", "draft": true });
        assert!(parse_release_json(&draft).is_err());
    }

    #[test]
    fn find_extracted_exe_validates_mz_header_and_size() {
        let tmp = std::env::temp_dir().join(format!("corsa_upd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let nested = tmp.join("Project_CORSA");
        fs::create_dir_all(nested.join("logos")).unwrap();
        let fake_small = nested.join("tiny.exe");
        fs::write(&fake_small, b"MZtiny").unwrap();
        assert!(find_extracted_exe(&tmp).is_none());

        let valid = nested.join("Project_CORSA.exe");
        let mut payload = vec![0u8; 500_000];
        payload[0] = b'M';
        payload[1] = b'Z';
        fs::write(&valid, &payload).unwrap();
        assert_eq!(find_extracted_exe(&tmp), Some(valid));
        assert_eq!(find_extracted_logos(&tmp), Some(nested.join("logos")));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[test]
    fn windows_swap_script_replaces_binary_and_cleans_up() {
        let root = std::env::temp_dir().join(format!("corsa swap test {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let stage = root.join("_update_tmp");
        let unpacked = stage.join("unpacked");
        let new_logos = unpacked.join("logos");
        fs::create_dir_all(&new_logos).unwrap();
        let cur_exe = root.join("Project_CORSA.exe");
        let new_exe = unpacked.join("Project_CORSA.exe");
        fs::write(&cur_exe, b"OLD_BINARY_0796").unwrap();
        fs::write(&new_exe, b"NEW_BINARY_0798").unwrap();
        fs::write(new_logos.join("test_logo.png"), b"PNGDATA").unwrap();

        let fake_pid = 999_991u32;
        let script = spawn_windows_swap_script_inner(
            fake_pid,
            &cur_exe,
            &new_exe,
            Some(&new_logos),
            &stage,
            false,
        )
        .unwrap();

        // Wait up to 8s for the detached helper script to swap and clean up.
        let mut swapped = false;
        for _ in 0..80 {
            if !script.exists() && fs::read(&cur_exe).ok().as_deref() == Some(b"NEW_BINARY_0798") {
                swapped = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(swapped, "swap script did not complete or clean itself up");
        assert_eq!(fs::read(&cur_exe).unwrap(), b"NEW_BINARY_0798");
        assert_eq!(fs::read(root.join("Project_CORSA.exe.old")).unwrap(), b"OLD_BINARY_0796");
        assert_eq!(fs::read(root.join("logos").join("test_logo.png")).unwrap(), b"PNGDATA");
        assert!(!stage.exists(), "stage folder should be removed after swap");
        let _ = fs::remove_dir_all(&root);
    }
}
