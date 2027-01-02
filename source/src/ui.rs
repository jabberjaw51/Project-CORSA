//! Local web UI: a tiny HTTP server (127.0.0.1 only) serving one HTML page, a JSON API
//! and the car/track images from the AC install. No dependencies beyond std.

use crate::career;
use crate::catalog::{self, CarInfo, TrackInfo};
use crate::content;
use crate::custom;
use crate::launch;
use crate::play::{self, Paths, PlayOpts};
use crate::updater::{self, UpdateStatus};
use crate::weather;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

const INDEX: &str = include_str!("../ui/index.html");

struct PlayStatus {
    state: String, // idle | running | done | error
    message: String,
    outcome: Option<Value>,
    quick: bool,
}

struct Cache {
    ac: PathBuf,
    cars_fp: u64,
    tracks_fp: u64,
    tracks: Arc<Vec<TrackInfo>>,
    cars: Arc<Vec<CarInfo>>,
}

struct CachedModel3d {
    cache_key: String,
    fingerprint: u64,
    skin_independent: bool,
    payload: Arc<Vec<u8>>,
    base_textures: Arc<BTreeMap<String, Vec<u8>>>,
}

const RAM_MODEL_CACHE_MAX: usize = 4;

struct Shared {
    cache: Mutex<Option<Cache>>,
    model_cache: Mutex<Vec<CachedModel3d>>,
    env_cache: Mutex<BTreeMap<String, Arc<Vec<u8>>>>,
    paths: Mutex<Paths>,
    token: String,
    port: u16,
    play: Mutex<PlayStatus>,
    update: Arc<Mutex<UpdateStatus>>,
}

struct Req {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct Resp {
    status: u16,
    ctype: &'static str,
    body: Vec<u8>,
}

impl Resp {
    fn json(v: Value) -> Resp {
        Resp { status: 200, ctype: "application/json", body: serde_json::to_vec(&v).unwrap_or_default() }
    }
    fn err(status: u16, msg: &str) -> Resp {
        Resp { status, ctype: "application/json", body: serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default() }
    }
}

/// Normal start: the launcher window. `--browser` keeps the old Edge/browser way as a fallback.
pub fn run(paths: Paths, open: bool, browser: bool) -> Result<()> {
    #[cfg(windows)]
    if open && !browser {
        return crate::shell::run(move || {
            let (listener, shared, url) = bind(paths)?;
            std::thread::spawn(move || serve(listener, shared));
            Ok(url)
        });
    }
    let (listener, shared, url) = bind(paths)?;
    let _ = browser; // only meaningful on Windows
    println!("Project CORSA is running at {url}");
    if open {
        open_window(&url);
    }
    serve(listener, shared);
    Ok(())
}

fn bind(paths: Paths) -> Result<(TcpListener, Arc<Shared>, String)> {
    let (listener, port) = (8787u16..8830)
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok().map(|l| (l, p)))
        .ok_or_else(|| anyhow!("no free port between 8787 and 8829"))?;
    let token = {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u32(std::process::id());
        let a = h.finish();
        let mut h2 = std::collections::hash_map::RandomState::new().build_hasher();
        h2.write_u64(a);
        format!("{:016x}{:016x}", a, h2.finish())
    };
    let url = format!("http://127.0.0.1:{port}/?t={token}");
    updater::cleanup_after_update();
    let update = Arc::new(Mutex::new(UpdateStatus::default()));
    updater::check_in_background(update.clone());
    let shared = Arc::new(Shared {
        cache: Mutex::new(None),
        model_cache: Mutex::new(Vec::new()),
        env_cache: Mutex::new(BTreeMap::new()),
        paths: Mutex::new(paths),
        token,
        port,
        play: Mutex::new(PlayStatus { state: "idle".into(), message: String::new(), outcome: None, quick: false }),
        update,
    });
    Ok((listener, shared, url))
}

fn serve(listener: TcpListener, shared: Arc<Shared>) {
    for stream in listener.incoming().flatten() {
        let sh = shared.clone();
        std::thread::spawn(move || {
            let _ = handle(stream, &sh);
        });
    }
}

fn open_window(url: &str) {
    #[cfg(windows)]
    {
        use std::process::Command;
        let edges = [
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        ];
        for e in edges {
            if Path::new(e).exists() {
                if Command::new(e).arg(format!("--app={url}")).arg("--window-size=1440,880").spawn().is_ok() {
                    return;
                }
            }
        }
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

// ------------------------------------------------------------------ HTTP plumbing

fn percent_decode(s: &str) -> String {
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
    String::from_utf8_lossy(&out).to_string()
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<Req>> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > 65536 {
            return Ok(None);
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers = BTreeMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len.min(1 << 20) {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let (path, qs) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let mut query = BTreeMap::new();
    for pair in qs.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(k), percent_decode(v));
    }
    Ok(Some(Req { method, path: percent_decode(path), query, headers, body }))
}

fn write_response(stream: &mut TcpStream, r: &Resp) -> std::io::Result<()> {
    let reason = match r.status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        422 => "Unprocessable Entity",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        r.status, reason, r.ctype, r.body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&r.body)?;
    stream.flush()
}

fn handle(mut stream: TcpStream, sh: &Arc<Shared>) -> std::io::Result<()> {
    let Some(req) = read_request(&mut stream)? else {
        return Ok(());
    };
    let quit = req.path == "/api/quit";
    let resp = route(&req, sh);
    write_response(&mut stream, &resp)?;
    if quit && resp.status == 200 {
        std::process::exit(0);
    }
    Ok(())
}

// ------------------------------------------------------------------ routing

/// A single path segment that is safe to join onto a content folder: anything a folder can be called
/// (skins such as "#77_Team (v2)" are common), but nothing that could leave the folder.
fn safe_segment(s: &str) -> bool {
    !s.is_empty() && s != "." && !s.contains("..") && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '\0'))
}

fn route(req: &Req, sh: &Arc<Shared>) -> Resp {
    // Only answer requests addressed to our own loopback address (blocks DNS rebinding),
    // and only with the per-run token (blocks other web pages poking the API).
    let host_ok = req
        .headers
        .get("host")
        .map(|h| *h == format!("127.0.0.1:{}", sh.port) || *h == format!("localhost:{}", sh.port))
        .unwrap_or(false);
    if !host_ok || req.query.get("t").map(|t| t != &sh.token).unwrap_or(true) {
        return Resp::err(403, "forbidden");
    }
    let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
    let r = match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            return Resp { status: 200, ctype: "text/html; charset=utf-8", body: INDEX.replace("__TOKEN__", &sh.token).into_bytes() };
        }
        ("GET", "/api/state") => state(sh),
        ("GET", "/api/play/status") => Ok(play_status(sh)),
        ("POST", "/api/new") => api_new(sh, &body),
        ("POST", "/api/play") => api_play(sh, &body),
        ("POST", "/api/apply") => api_apply(sh),
        ("POST", "/api/accept") => api_accept(sh, &body),
        ("POST", "/api/settings") => api_settings(sh, &body),
        ("GET", "/api/update/status") => api_update_status(sh),
        ("POST", "/api/update/check") => api_update_check(sh),
        ("POST", "/api/update/apply") => api_update_apply(sh),
        ("POST", "/api/update/open-page") => api_update_open_page(sh),
        ("POST", "/api/open-url") => api_open_url(&body),
        ("POST", "/api/quit") => Ok(json!({"ok": true})),
        ("GET", "/api/catalog/tracks") => api_catalog_tracks(sh, &req.query),
        ("GET", "/api/catalog/cars") => api_catalog_cars(sh, &req.query),
        ("GET", "/api/catalog/sync") => api_catalog_sync(sh),
        ("GET", "/api/editor") => editor(sh),
        ("POST", "/api/custom/calendar") => api_custom_calendar(sh, &body),
        ("POST", "/api/custom/cars") => api_custom_cars(sh, &body),
        ("POST", "/api/custom/names") => api_custom_names(sh, &body),
        ("POST", "/api/custom/reset") => api_custom_reset(&body),
        ("POST", "/api/custom/ai") => api_custom_ai(&body),
        ("POST", "/api/custom/name") => api_custom_name(sh, &body),
        ("POST", "/api/custom/logo") => api_custom_logo(sh, &body),
        ("POST", "/api/custom/auto-adapt") => api_custom_auto_adapt(sh, &body),
        ("POST", "/api/career/reset") => api_career_reset(sh),
        ("GET", "/api/car/skins") => api_car_skins(sh, &req.query),
        ("GET", "/api/car/model3d") => return api_car_model3d(sh, &req.query),
        ("GET", "/api/car/skin-delta") => return api_car_skin_delta(sh, &req.query),
        ("GET", "/api/car/tex") => return api_car_tex(sh, &req.query),
        ("GET", "/api/showroom/env") => return api_showroom_env(sh, &req.query),
        ("GET", "/api/cache3d/stats") => api_cache3d_stats(),
        ("POST", "/api/cache3d/clear") => api_cache3d_clear(sh),
        ("GET", "/api/car/details") => api_car_details_get(sh, &req.query),
        ("POST", "/api/car/details") => api_car_details_save(sh, &body),
        ("GET", "/api/car/setups") => api_car_setups_get(sh, &req.query),
        ("POST", "/api/car/setups/create") => api_car_setup_create(sh, &body),
        ("POST", "/api/car/setups/save") => api_car_setup_save(sh, &body),
        ("POST", "/api/car/setups/duplicate") => api_car_setup_duplicate(sh, &body),
        ("POST", "/api/car/setups/delete") => api_car_setup_delete(sh, &body),
        ("POST", "/api/car/rate") => api_rate_car(&body),
        ("POST", "/api/car/primary-skin") => api_car_primary_skin(&body),
        ("GET", "/api/track/skins") => api_track_skins(sh, &req.query),
        ("POST", "/api/track/skin") => api_track_skin_apply(sh, &body),
        ("POST", "/api/track/last-layout") => api_track_last_layout(&body),
        ("POST", "/api/track/open-folder") => api_open_track_folder(sh, &body),
        ("POST", "/api/track/open-cm") => api_open_cm(sh, &body),
        ("POST", "/api/custom-mode/settings") => api_custom_mode_settings_save(sh, &body),
        ("POST", "/api/car/transfer-brand") => api_car_transfer_brand(sh, &body),
        ("POST", "/api/brand/icon") => api_brand_icon(&body),
        ("POST", "/api/car/force-2d") => api_car_force_2d(&body),
        ("POST", "/api/car/hidden") => api_car_hidden(&body),
        ("POST", "/api/car/nation-popular") => api_car_nation_popular(&body),
        ("POST", "/api/car/open-folder") => api_open_car_folder(sh, &body),
        ("POST", "/api/car/open-showroom") => api_open_ac_showroom(sh, &body),
        ("POST", "/api/car/open-cm-showroom") => api_open_cm_showroom(sh, &body),
        ("POST", "/api/car/open-cm") => api_open_cm(sh, &body),
        ("GET", "/api/cm/grids") => api_cm_grids(sh),
        ("POST", "/api/cm/grids/save") => api_cm_grids_save(sh, &body),
        ("GET", "/api/cm/pinned-cars") => api_cm_pinned_cars(sh),
        ("POST", "/api/favorites") => api_toggle_favorite(&body),
        ("POST", "/api/favorites/track") => api_toggle_favorite_track(&body),
        ("POST", "/api/favorites/import-cm") => api_import_cm_favorites(sh, &body),
        ("GET", "/api/assists") => api_assists_get(sh),
        ("POST", "/api/assists") => api_assists_save(sh, &body),
        ("POST", "/api/quick-race/state") => api_quick_race_state(&body),
        ("POST", "/api/quick-race") => api_quick_race(sh, &body),
        ("POST", "/api/data/reset") => api_data_reset(),
        ("GET", "/api/validate") => api_validate(sh),
        ("GET", "/api/detect") => Ok(json!({ "candidates": play::detect_ac() })),
        ("POST", "/api/paths-check") => api_paths_check(&body),
        ("POST", "/api/pick-folder") => api_pick_folder(&body),
        ("POST", "/api/pick-avatar") => api_pick_avatar(),
        ("GET", "/img/brand-badge") => return brand_badge(sh, &req.query),
        ("GET", "/img/track-skin") => return track_skin_preview(sh, &req.query),
        ("GET", p) if p.starts_with("/img/flag/") => return flag(sh, p),
        ("GET", p) if p.starts_with("/img/badge/") => return badge(sh, p),
        ("GET", p) if p.starts_with("/img/") => return image(sh, p),
        ("GET", p) if p.starts_with("/logo/") => return logo(p),
        ("GET", "/avatar") => return avatar(),
        _ => return Resp::err(404, "not found"),
    };
    match r {
        Ok(v) => Resp::json(v),
        Err(e) => Resp::err(400, &format!("{e:#}")),
    }
}

/// Flag of a country from AC's own NationFlags folder (AC names them by IOC-style code).
fn flag(sh: &Arc<Shared>, path: &str) -> Resp {
    let country = path.trim_start_matches("/img/flag/");
    if !safe_segment(country) {
        return Resp::err(404, "bad path");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    for stem in catalog::flag_candidates(country) {
        if !safe_segment(&stem) {
            continue;
        }
        if let Ok(bytes) = std::fs::read(ac.join("content/gui/NationFlags").join(format!("{stem}.png"))) {
            return Resp { status: 200, ctype: "image/png", body: bytes };
        }
    }
    Resp::err(404, "no flag")
}

/// Brand badge of a car (its own ui/badge.png).
fn badge(sh: &Arc<Shared>, path: &str) -> Resp {
    let id = path.trim_start_matches("/img/badge/");
    if !safe_segment(id) {
        return Resp::err(404, "bad path");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    match std::fs::read(ac.join("content/cars").join(id).join("ui/badge.png")) {
        Ok(bytes) => Resp { status: 200, ctype: "image/png", body: bytes },
        Err(_) => Resp::err(404, "no badge"),
    }
}

fn brand_key(brand: &str) -> String {
    brand.trim().to_ascii_lowercase()
}

fn brand_alnum_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn brand_icon_ctype(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        _ => "image/png",
    }
}

fn find_cm_brand_badge(brand: &str) -> Option<(Vec<u8>, &'static str)> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)?
        .join("AcTools Content Manager");
    let clean = brand.trim();
    if clean.is_empty() {
        return None;
    }
    let target_alnum = brand_alnum_key(clean);
    let dirs = [
        base.join("Data (User)").join("Brand Badges"),
        base.join("Data").join("Brand Badges"),
    ];
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        // Fast direct hit (Windows NTFS is case-insensitive, covers 98% of brands in 1 syscall)
        if !clean.contains('/') && !clean.contains('\\') && !clean.contains("..") {
            for (ext, ctype) in LOGO_TYPES {
                let p = dir.join(format!("{clean}.{ext}"));
                if let Ok(bytes) = std::fs::read(&p) {
                    return Some((bytes, ctype));
                }
            }
        }
        // Normalized fallback (handles punctuation/hyphen/space differences like Rolls Royce <-> Rolls-Royce)
        if !target_alnum.is_empty() {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_file() {
                        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                        if brand_alnum_key(stem) == target_alnum {
                            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("png");
                            if LOGO_TYPES.iter().any(|(e, _)| e.eq_ignore_ascii_case(ext)) {
                                if let Ok(bytes) = std::fs::read(&p) {
                                    return Some((bytes, brand_icon_ctype(ext)));
                                }
                            }
                        }
                    } else if p.is_dir() {
                        let dname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                        if brand_alnum_key(dname) == target_alnum {
                            if let Ok(sub) = std::fs::read_dir(&p) {
                                for se in sub.flatten() {
                                    let sp = se.path();
                                    if sp.is_file() {
                                        let ext = sp.extension().and_then(|s| s.to_str()).unwrap_or("");
                                        if LOGO_TYPES.iter().any(|(e, _)| e.eq_ignore_ascii_case(ext)) {
                                            if let Ok(bytes) = std::fs::read(&sp) {
                                                return Some((bytes, brand_icon_ctype(ext)));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Unified brand logo endpoint:
/// 1. User's custom override (`brand_icons` in career_config.json: image file or picked car badge)
/// 2. Content Manager's User & Official Brand Badges (224 crisp transparent logos)
/// 3. Fallback car's `ui/badge.png`
fn brand_badge(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Resp {
    let brand = query.get("brand").map(|s| s.as_str()).unwrap_or("");
    let fallback_car = query.get("car").map(|s| s.as_str()).unwrap_or("");
    let ac = sh.paths.lock().unwrap().ac.clone();
    let key = brand_key(brand);
    if !key.is_empty() {
        let cfg = play::load_config();
        if let Some(val) = cfg.brand_icons.get(&key) {
            if let Some(fname) = val.strip_prefix("file:") {
                if safe_segment(fname) {
                    let p = play::exe_dir().join("brand_badges").join(fname);
                    if let Ok(bytes) = std::fs::read(&p) {
                        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("png");
                        return Resp { status: 200, ctype: brand_icon_ctype(ext), body: bytes };
                    }
                }
            } else if let Some(cid) = val.strip_prefix("car:") {
                if safe_segment(cid) {
                    if let Ok(bytes) = std::fs::read(ac.join("content/cars").join(cid).join("ui/badge.png")) {
                        return Resp { status: 200, ctype: "image/png", body: bytes };
                    }
                }
            }
        }
        if let Some((bytes, ctype)) = find_cm_brand_badge(brand) {
            return Resp { status: 200, ctype, body: bytes };
        }
    }
    if safe_segment(fallback_car) {
        if let Ok(bytes) = std::fs::read(ac.join("content/cars").join(fallback_car).join("ui/badge.png")) {
            return Resp { status: 200, ctype: "image/png", body: bytes };
        }
    }
    Resp::err(404, "no brand badge")
}

fn remove_custom_brand_icon_file(val: &str) {
    if let Some(fname) = val.strip_prefix("file:") {
        if safe_segment(fname) {
            let _ = std::fs::remove_file(play::exe_dir().join("brand_badges").join(fname));
        }
    }
}

fn api_brand_icon(body: &Value) -> Result<Value> {
    let brand = body["brand"].as_str().unwrap_or("").trim();
    let key = brand_key(brand);
    if key.is_empty() {
        bail!("missing brand");
    }
    let mut cfg = play::load_config();
    if body["remove"].as_bool() == Some(true) {
        if let Some(old) = cfg.brand_icons.remove(&key) {
            remove_custom_brand_icon_file(&old);
        }
        play::save_config(&cfg)?;
        return Ok(json!({ "changed": true, "brand_icons": cfg.brand_icons }));
    }
    if let Some(car_id) = body["car"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !safe_segment(car_id) {
            bail!("invalid car id");
        }
        if let Some(old) = cfg.brand_icons.insert(key, format!("car:{car_id}")) {
            remove_custom_brand_icon_file(&old);
        }
        play::save_config(&cfg)?;
        return Ok(json!({ "changed": true, "brand_icons": cfg.brand_icons }));
    }
    #[cfg(windows)]
    {
        let picked = rfd::FileDialog::new()
            .set_title(&format!("Choose brand icon: {brand}"))
            .add_filter("Pictures", &["png", "svg", "webp", "jpg", "jpeg"])
            .pick_file();
        let Some(file) = picked else {
            return Ok(json!({ "changed": false, "brand_icons": cfg.brand_icons }));
        };
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !LOGO_TYPES.iter().any(|(e, _)| *e == ext) {
            bail!("choose a PNG, SVG, WebP or JPG picture");
        }
        if std::fs::metadata(&file)?.len() > 5 * 1024 * 1024 {
            bail!("that picture is over 5 MB - choose a smaller one");
        }
        let bytes = std::fs::read(&file)?;
        let dir = play::exe_dir().join("brand_badges");
        std::fs::create_dir_all(&dir)?;
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in key.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        let slug: String = key
            .chars()
            .take(28)
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let fname = format!("{slug}_{h:08x}.{ext}");
        if let Some(old) = cfg.brand_icons.get(&key).cloned() {
            remove_custom_brand_icon_file(&old);
        }
        std::fs::write(dir.join(&fname), bytes)?;
        cfg.brand_icons.insert(key, format!("file:{fname}"));
        play::save_config(&cfg)?;
        Ok(json!({ "changed": true, "brand_icons": cfg.brand_icons }))
    }
    #[cfg(not(windows))]
    {
        bail!("choosing a picture is only available on Windows")
    }
}

/// Player picture: avatar.png/.jpg/.webp next to the exe. Without one the UI draws initials.
fn avatar() -> Resp {
    let dir = play::exe_dir();
    for (ext, ctype) in [("png", "image/png"), ("jpg", "image/jpeg"), ("jpeg", "image/jpeg"), ("webp", "image/webp")] {
        if let Ok(bytes) = std::fs::read(dir.join(format!("avatar.{ext}"))) {
            return Resp { status: 200, ctype, body: bytes };
        }
    }
    Resp::err(404, "no avatar")
}

/// Lets the player choose a picture and keeps a copy as avatar.<ext> next to the exe.
fn api_pick_avatar() -> Result<Value> {
    #[cfg(windows)]
    {
        let picked = rfd::FileDialog::new().set_title("Choose your picture").add_filter("Pictures", &["png", "jpg", "jpeg", "webp"]).pick_file();
        let Some(file) = picked else { return Ok(json!({ "changed": false })) };
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !["png", "jpg", "jpeg", "webp"].contains(&ext.as_str()) {
            bail!("choose a PNG, JPG or WebP picture");
        }
        if std::fs::metadata(&file)?.len() > 10 * 1024 * 1024 {
            bail!("that picture is over 10 MB - choose a smaller one");
        }
        // Read first: the chosen file may be the current avatar itself.
        let bytes = std::fs::read(&file)?;
        let dir = play::exe_dir();
        for old in ["png", "jpg", "jpeg", "webp"] {
            let _ = std::fs::remove_file(dir.join(format!("avatar.{old}")));
        }
        std::fs::write(dir.join(format!("avatar.{ext}")), bytes)?;
        Ok(json!({ "changed": true }))
    }
    #[cfg(not(windows))]
    {
        bail!("choosing a picture is only available on Windows")
    }
}

const LOGO_TYPES: [(&str, &str); 5] = [
    ("png", "image/png"),
    ("svg", "image/svg+xml"),
    ("webp", "image/webp"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
];

/// Removes only the player's own logo; the shipped one is never touched.
fn remove_custom_logo(series: &str) {
    for (ext, _) in LOGO_TYPES {
        let _ = std::fs::remove_file(play::exe_dir().join("logos").join(format!("custom_{series}.{ext}")));
    }
}

/// A series id from the request, checked against the real list (it ends up in a file name).
fn known_series(_sh: &Arc<Shared>, body: &Value) -> Result<String> {
    let sid = body["series"].as_str().ok_or_else(|| anyhow!("no series given"))?;
    play::load_data()?.series(sid)?;
    Ok(sid.to_string())
}

fn api_custom_name(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let sid = known_series(sh, body)?;
    let name = body["name"].as_str().unwrap_or("").trim().to_string();
    if name.chars().count() > 40 {
        bail!("use at most 40 characters");
    }
    let mut c = custom::load();
    c.series.entry(sid).or_default().name = (!name.is_empty()).then_some(name);
    custom::save(&c)?;
    Ok(json!({ "ok": true }))
}

fn api_custom_logo(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let sid = known_series(sh, body)?;
    if body["remove"].as_bool() == Some(true) {
        remove_custom_logo(&sid);
        return Ok(json!({ "changed": true }));
    }
    #[cfg(windows)]
    {
        let picked = rfd::FileDialog::new()
            .set_title("Choose the series logo")
            .add_filter("Pictures", &["png", "svg", "webp", "jpg", "jpeg"])
            .pick_file();
        let Some(file) = picked else { return Ok(json!({ "changed": false })) };
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !LOGO_TYPES.iter().any(|(e, _)| *e == ext) {
            bail!("choose a PNG, SVG, WebP or JPG picture");
        }
        if std::fs::metadata(&file)?.len() > 5 * 1024 * 1024 {
            bail!("that picture is over 5 MB - choose a smaller one");
        }
        let bytes = std::fs::read(&file)?;
        let dir = play::exe_dir().join("logos");
        std::fs::create_dir_all(&dir)?;
        remove_custom_logo(&sid);
        std::fs::write(dir.join(format!("custom_{sid}.{ext}")), bytes)?;
        Ok(json!({ "changed": true }))
    }
    #[cfg(not(windows))]
    {
        bail!("choosing a picture is only available on Windows")
    }
}

/// Series logos are plain files in a `logos` folder next to the exe: <series id>.png/.jpg/.webp/.svg
fn logo(path: &str) -> Resp {
    let id = path.trim_start_matches("/logo/");
    if !safe_segment(id) {
        return Resp::err(404, "bad path");
    }
    let dir = play::exe_dir().join("logos");
    // The player's own logo (custom_<id>) wins over the one shipped with the app.
    let custom = format!("custom_{id}");
    for (id, (ext, ctype)) in [custom.as_str(), id].into_iter().flat_map(|i| LOGO_TYPES.map(|t| (i, t))) {
        if let Ok(bytes) = std::fs::read(dir.join(format!("{id}.{ext}"))) {
            return Resp { status: 200, ctype, body: bytes };
        }
    }
    Resp::err(404, "no logo")
}

fn image(sh: &Arc<Shared>, path: &str) -> Resp {
    let ac = sh.paths.lock().unwrap().ac.clone();
    let parts: Vec<&str> = path.trim_start_matches("/img/").split('/').collect();
    if !parts.iter().all(|p| safe_segment(p)) {
        return Resp::err(404, "bad path");
    }
    let candidates: Vec<PathBuf> = match parts.as_slice() {
        ["car", id, skin] => vec![
            ac.join("content/cars").join(id).join("skins").join(skin).join("preview.jpg"),
            ac.join("content/cars").join(id).join("skins").join(skin).join("preview.png"),
        ],
        ["track", id, layout, kind] if *kind == "outline" || *kind == "preview" => {
            let file = if *kind == "outline" { "outline.png" } else { "preview.png" };
            let ui = ac.join("content/tracks").join(id).join("ui");
            if *layout == "-" {
                vec![ui.join(file)]
            } else {
                vec![ui.join(layout).join(file), ui.join(file)]
            }
        }
        _ => return Resp::err(404, "not found"),
    };
    for c in candidates {
        if let Ok(bytes) = std::fs::read(&c) {
            let ctype = if c.extension().map(|e| e == "png").unwrap_or(false) { "image/png" } else { "image/jpeg" };
            return Resp { status: 200, ctype, body: bytes };
        }
    }
    // A car skin without a preview (templates, work-in-progress skins): use any skin that has one.
    if let ["car", id, _] = parts.as_slice() {
        if let Some((bytes, ctype)) = any_car_preview(&ac, id) {
            return Resp { status: 200, ctype, body: bytes };
        }
    }
    Resp::err(404, "no image")
}

/// Preview of the first skin (alphabetically) of a car that has one.
fn any_car_preview(ac: &Path, id: &str) -> Option<(Vec<u8>, &'static str)> {
    let dir = ac.join("content/cars").join(id).join("skins");
    let mut skins: Vec<_> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()).collect();
    skins.sort_by_key(|e| e.file_name());
    for s in skins {
        for (file, ctype) in [("preview.jpg", "image/jpeg"), ("preview.png", "image/png")] {
            if let Ok(bytes) = std::fs::read(s.path().join(file)) {
                return Some((bytes, ctype));
            }
        }
    }
    None
}

// ------------------------------------------------------------------ state

fn weekend_laps(lap_s: f64, len: &crate::weekend::RaceLen) -> u32 {
    crate::weekend::race_laps(lap_s, len)
}

fn lay(l: &str) -> Option<&str> {
    if l.is_empty() {
        None
    } else {
        Some(l)
    }
}

fn first_skin(ac: &Path, car: &str) -> String {
    content::skins(ac, car).into_iter().next().unwrap_or_default()
}

fn state(sh: &Arc<Shared>) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let ac_ok = paths.ac.join("content/cars").is_dir();
    let template_ok = paths.docs.join("cfg/race.ini").is_file();

    let (tracks_arc, cars_arc) = if ac_ok {
        let (t, c) = cached(sh);
        (Some(t), Some(c))
    } else {
        (None, None)
    };
    let mut starts = Vec::new();
    for s in data.series.iter().filter(|s| s.entry) {
        let g = &s.groups[0];
        let car = g.cars.first().cloned().unwrap_or_default();
        let car_info = cars_arc.as_ref().and_then(|list| list.iter().find(|c| c.id == car));
        let car_ok = career::is_unset_car(&car) || car_info.map(|c| c.skins > 0).unwrap_or(false);
        let car_name = car_info.map(|c| c.name.clone()).unwrap_or_else(|| if career::is_unset_car(&car) { "Kart (choose a mod)".into() } else { car.clone() });
        let missing_tracks = tracks_arc
            .as_ref()
            .map(|list| {
                s.calendar
                    .iter()
                    .filter(|ev| {
                        !list
                            .iter()
                            .find(|t| t.id == ev.track)
                            .map(|t| t.layouts.iter().any(|l| l.id == ev.layout))
                            .unwrap_or(false)
                    })
                    .count()
            })
            .unwrap_or(0);
        let missing_cars = cars_arc
            .as_ref()
            .map(|list| {
                let ids = pool_of(g, list);
                if ids.is_empty() {
                    1
                } else {
                    ids.iter()
                        .filter(|id| !list.iter().any(|c| c.id == **id && c.skins > 0))
                        .count()
                }
            })
            .unwrap_or(0);
        starts.push(json!({
            "id": s.id, "name": s.name, "car": car, "car_name": car_name,
            "car_ok": car_ok, "missing_cars": missing_cars, "missing_tracks": missing_tracks,
            "ready": car_ok && missing_cars == 0 && missing_tracks == 0,
            "skin": first_skin(&paths.ac, &car), "events": s.calendar.len(),
        }));
    }

    let save = play::read_save(&paths.save).ok();
    let career = match &save {
        Some(sv) => Some(career_json(
            &paths,
            &data,
            sv,
            tracks_arc.as_deref().map(|v| v.as_slice()),
            cars_arc.as_deref().map(|v| v.as_slice()),
        )?),
        None => None,
    };
    let visited: BTreeSet<String> = save.as_ref().map(|sv| sv.history.iter().map(|h| h.series.clone()).collect()).unwrap_or_default();
    let map = map_json(&data, save.as_ref().map(|sv| sv.series.as_str()), &visited);
    let cfg = play::load_config();
    let weather_options: Vec<Value> = data
        .weather
        .dry
        .iter()
        .chain(data.weather.wet.iter())
        .map(|w| json!({ "id": w.id, "label": w.label }))
        .collect();
    let (cm_std, cm_centrale) = find_cm_executables(&paths.ac);
    let custom_modes = if ac_ok { catalog::scan_custom_modes(&paths.ac, &paths.docs) } else { Vec::new() };
    let mut last_track_layouts = cfg.last_track_layouts.clone();
    if let Some(qr) = cfg.quick_race.as_ref().and_then(|v| v.as_object()) {
        if let Some(tid) = qr.get("trackId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            let lid = qr.get("layoutId").and_then(|v| v.as_str()).unwrap_or("");
            last_track_layouts.entry(tid.to_string()).or_insert_with(|| lid.to_string());
        }
    }
    Ok(json!({
        "ac": paths.ac, "docs": paths.docs, "ac_ok": ac_ok, "template_ok": template_ok,
        "starts": starts, "career": career, "map": map, "driver": play::driver(),
        "custom_data_file": play::exe_dir().join("career_data.json").exists(),
        "ai_global": custom::load().ai_adjust,
        "lang": cfg.lang,
        "favorites": cfg.favorites,
        "favorite_tracks": cfg.favorite_tracks,
        "car_ratings": cfg.car_ratings,
        "primary_skins": cfg.primary_skins,
        "brand_icons": cfg.brand_icons,
        "last_track_layouts": last_track_layouts,
        "force_2d_cars": cfg.force_2d_cars,
        "force_3d_cars": cfg.force_3d_cars,
        "hidden_cars": cfg.hidden_cars,
        "unhidden_cars": cfg.unhidden_cars,
        "nation_popular_add": cfg.nation_popular_add,
        "nation_popular_remove": cfg.nation_popular_remove,
        "showroom_3d": cfg.showroom_3d,
        "garage_sort": cfg.garage_sort,
        "garage_mode": cfg.garage_mode,
        "garage_strip_rows": cfg.garage_strip_rows,
        "start_on_quick_race": cfg.start_on_quick_race,
        "quick_race": cfg.quick_race,
        "cm_found": cm_std.is_some(),
        "cm_centrale_found": cm_centrale.is_some(),
        "cm_ratings_found": catalog::cm_ratings_path().is_some(),
        "weather_options": weather_options,
        "custom_modes": custom_modes,
        "path_names": path_titles(),
    }))
}

/// Every series reachable from `from` by forward routes (promotions, crossovers, path choices),
/// including itself. Fallback "rebuild" steps after being sacked are deliberately not counted.
fn reachable(data: &career::CareerData, from: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![from.to_string()];
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Ok(s) = data.series(&id) {
            stack.extend(s.exits.iter().map(|e| e.to.clone()));
        }
    }
    seen
}

/// The career map: one entry per path with tiles and their state.
/// Without a career: starting series are "start", everything else "later".
/// With a career: "current", "reach" (still reachable from here) or "locked" (off your path).
fn map_json(data: &career::CareerData, current: Option<&str>, visited: &BTreeSet<String>) -> Value {
    let reach = current.map(|c| reachable(data, c));
    let mut order: Vec<String> = Vec::new();
    for s in &data.series {
        if !order.contains(&s.path) {
            order.push(s.path.clone());
        }
    }
    let name_of = |id: &str| data.series(id).map(|t| t.name.clone()).unwrap_or_else(|_| id.to_string());
    let paths: Vec<Value> = order
        .iter()
        .map(|p| {
            let mut ss: Vec<&career::SeriesDef> = data.series.iter().filter(|s| s.path == *p).collect();
            ss.sort_by_key(|s| s.tier);
            let series: Vec<Value> = ss
                .iter()
                .map(|s| {
                    let status = match (current, &reach) {
                        (Some(c), Some(r)) => {
                            if s.id == c { "current" } else if r.contains(&s.id) { "reach" } else { "locked" }
                        }
                        _ => if s.entry { "start" } else { "later" },
                    };
                    let short = s.short.clone().unwrap_or_else(|| s.name.chars().take(4).collect::<String>().to_uppercase());
                    json!({
                        "id": s.id, "name": s.name, "short": short, "tier": s.tier, "status": status,
                        "visited": visited.contains(&s.id), "entry": s.entry, "events": s.calendar.len(),
                        "classes": s.groups.iter().map(|g| json!({"name": g.name, "teams": g.teams, "entries": g.entries})).collect::<Vec<_>>(),
                        "rebuild_to": s.rebuild_to.as_ref().map(|r| name_of(r)),
                        "exits": s.exits.iter().map(|e| json!({
                            "to_id": e.to, "to": name_of(&e.to), "kind": e.kind, "max_pos": e.max_pos, "group": e.group,
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({ "path": p, "series": series })
        })
        .collect();
    json!(paths)
}

fn path_titles() -> Value {
    json!({
        "karting": "Karting", "entry": "Starting out", "formulas": "Single-seaters", "indy": "Indy", "nascar": "NASCAR",
        "stock": "Stock cars", "touring": "Touring", "gt": "GT & endurance"
    })
}

fn career_json(
    paths: &Paths,
    data: &career::CareerData,
    save: &career::Save,
    tracks_cat: Option<&[TrackInfo]>,
    cars_cat: Option<&[CarInfo]>,
) -> Result<Value> {
    let ac = &paths.ac;
    let series = data.series(&save.series)?;
    let group = series.group(&save.group)?;
    let player = save.player_entry().ok_or_else(|| anyhow!("no player in roster"))?;
    let car_name = |id: &str| content::load_car(ac, id).map(|c| c.name).unwrap_or_else(|_| id.to_string());
    let car_installed = |id: &str| -> bool {
        if let Some(list) = cars_cat {
            list.iter().any(|c| c.id == id && c.skins > 0)
        } else {
            content::load_car(ac, id).is_ok() && !content::skins(ac, id).is_empty()
        }
    };
    let track_installed = |tid: &str, layout: &str| -> bool {
        if let Some(list) = tracks_cat {
            list.iter().find(|t| t.id == tid).map(|t| t.layouts.iter().any(|l| l.id == layout)).unwrap_or(false)
        } else {
            content::load_track(ac, tid, lay(layout)).is_ok()
        }
    };

    let mut calendar = Vec::new();
    for (i, ev) in series.calendar.iter().enumerate() {
        let car = ev.kit.as_ref().and_then(|k| group.variants.get(k)).cloned().unwrap_or_else(|| player.car.clone());
        let track = content::load_track(ac, &ev.track, lay(&ev.layout)).ok();
        let lap_s = play::estimate_lap_time(ac, &car, &ev.track, &ev.layout);
        let laps = lap_s.map(|t| weekend_laps(t, &data.race));
        let result = save.season.races.iter().find(|r| r.event == i).map(|r| {
            json!({
                "grid": r.grid, "finish": r.finish, "class_size": r.class_size, "dnf": r.dnf, "cuts": r.cuts,
                "laps": r.laps, "laps_total": r.laps_total,
                "points": data.points.get(r.finish.saturating_sub(1) as usize).copied().unwrap_or(0),
            })
        });
        let status = if i < save.season.done {
            "done"
        } else if i == save.season.done && !save.closed {
            "next"
        } else {
            "upcoming"
        };
        let wx = weather::for_event(data, series, save.year, i).map(|w| {
            json!({ "id": w.id, "label": w.label, "temp": w.ambient, "road": w.road, "time": w.time_text(), "rain": w.rain,
                    "wind_min": w.wind_min, "wind_max": w.wind_max })
        });
        calendar.push(json!({
            "country": tracks_cat.and_then(|l| l.iter().find(|t| t.id == ev.track)).map(|t| t.country.clone()).unwrap_or_default(),
            "weather": wx, "i": i, "track": ev.track, "layout": ev.layout, "kit": ev.kit,
            "name": track.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| ev.track.clone()),
            "length_m": track.as_ref().and_then(|t| t.length_m),
            "track_ok": track_installed(&ev.track, &ev.layout),
            "car_ok": car_installed(&car),
            "laps": laps, "lap_s": lap_s, "car": car, "car_name": car_name(&car), "status": status, "result": result,
        }));
    }

    let mut missing_grid_cars: BTreeSet<String> = BTreeSet::new();
    for e in &save.season.roster {
        if !car_installed(&e.car) {
            missing_grid_cars.insert(e.car.clone());
        }
    }
    let next_missing_track = series
        .calendar
        .get(save.season.done)
        .filter(|_| !save.closed)
        .filter(|ev| !track_installed(&ev.track, &ev.layout))
        .map(|ev| if ev.layout.is_empty() { ev.track.clone() } else { format!("{} ({})", ev.track, ev.layout) });

    let mut groups: Vec<String> = save.season.roster.iter().map(|e| e.group.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    groups.sort_by_key(|g| if *g == save.group { 0 } else { 1 });
    // The player's own flag is whatever their game is set to.
    let player_country = Some(play::driver().nationality).filter(|n| !n.is_empty()).or_else(|| std::fs::read_to_string(paths.docs.join("cfg/race.ini"))
        .ok()
        .and_then(|t| crate::ini::Ini::parse(&t).get("CAR_0", "NATIONALITY").map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        ).unwrap_or_else(|| "Brazil".into());
    // One cell per round for the season grid.
    let round_cells = |name: &str, me: bool| -> Vec<Value> {
        (0..series.calendar.len())
            .map(|i| match save.season.races.iter().find(|r| r.event == i) {
                Some(r) => match r.field.iter().find(|f| f.name == name) {
                    Some(f) => json!(f),
                    // older saves only kept the player's result
                    None if me => json!({ "pos": r.finish, "ret": r.dnf }),
                    None => Value::Null,
                },
                None => Value::Null,
            })
            .collect()
    };
    let standings: Vec<Value> = groups
        .iter()
        .map(|g| {
            let rows: Vec<Value> = career::standings(save, g)
                .iter()
                .enumerate()
                .map(|(i, (name, pts, me))| {
                    let e = save.season.roster.iter().find(|e| e.name == *name);
                    let skill = e.filter(|e| !e.player).map(|e| career::ai_level_for(data, series, e));
                    json!({
                        "skill": skill,
                        "rounds": round_cells(name, *me),
                        "country": if *me { player_country.clone() } else { e.map(|e| e.nation.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| crate::weekend::home_country(name).0.to_string()) },
                        "pos": i + 1, "name": name, "points": pts, "me": me,
                        "team": e.map(|e| e.team.clone()).unwrap_or_default(),
                        "car": e.map(|e| car_name(&e.car)).unwrap_or_default(),
                        "car_id": e.map(|e| e.car.clone()).unwrap_or_default(),
                        "skin": e.map(|e| e.skin.clone()).unwrap_or_default(),
                    })
                })
                .collect();
            json!({ "group": g, "rows": rows })
        })
        .collect();

    let mut offers = Vec::new();
    let mut report = Value::Null;
    if save.closed {
        let (catalog, _) = content::scan_cars(ac)?;
        for o in &save.offers {
            let s = data.series(&o.series)?;
            let g = s.group(&o.group)?;
            let pool = career::resolve_cars(g, &catalog);
            let car = if pool.is_empty() { String::new() } else { pool[o.rank % pool.len()].clone() };
            offers.push(json!({
                "kind": o.kind, "series": o.series, "series_name": s.name, "group": o.group, "team": o.team,
                "rank": o.rank, "teams": g.teams, "text": o.text, "car": car, "car_name": car_name(&car),
                "skin": first_skin(ac, &car),
            }));
        }
        let r = career::evaluate(save, data)?;
        let sc = &data.scoring;
        report = json!({
            "champ_pos": r.champ_pos, "class_size": r.class_size, "points": r.points, "expected": r.expected,
            "avg_finish": r.avg_finish, "avg_grid": r.avg_grid, "cuts_per_race": r.cuts_per_race,
            "wins": r.wins, "podiums": r.podiums, "poles": r.poles, "dnfs": r.dnfs, "champion": r.champion,
            "h2h_ahead": r.h2h_ahead, "h2h_total": r.h2h_total,
            "score": r.score, "fired_below": sc.fired_below, "advance_from": sc.advance_from, "top_from": sc.top_from,
        });
    }

    Ok(json!({
        "player": save.player, "year": save.year, "closed": save.closed,
        "series": { "id": series.id, "name": series.name, "path": series.path, "tier": series.tier, "shared_livery": series.shared_livery,
                    "ai_level": series.ai_level, "ai_aggression": series.ai_aggression },
        "points_table": data.points,
        "group": save.group,
        "teammates": save.season.roster.iter().filter(|e| !e.player && e.team == player.team && e.group == player.group).map(|e| {
            let pts = *save.season.points.get(&e.name).unwrap_or(&0);
            json!({ "name": e.name, "skill": career::ai_level_for(data, series, e), "points": pts, "car": car_name(&e.car) })
        }).collect::<Vec<_>>(),
        "my_points": save.season.points.get(&player.name).copied().unwrap_or(0),
        "h2h": { "ahead": save.season.races.iter().filter(|r| r.mate > 0 && !r.dnf && r.finish < r.mate).count(), "total": save.season.races.iter().filter(|r| r.mate > 0).count() },
        "team": {
            "name": player.team, "rank": player.rank, "teams": group.teams, "expected": player.expected,
            "car": player.car, "car_name": car_name(&player.car), "car_ok": car_installed(&player.car), "skin": player.skin, "ballast": player.ballast,
        },
        "missing_cars": missing_grid_cars.into_iter().collect::<Vec<_>>(),
        "next_missing_track": next_missing_track,
        "calendar": calendar, "standings": standings,
        "hall": career::live_hall(save), "history": save.history,
        "season_stats": { "races": save.season.races.len(), "wins": career::season_tally(save).0, "podiums": career::season_tally(save).1, "poles": career::season_tally(save).2 }, "offers": offers, "report": report,
    }))
}

// ------------------------------------------------------------------ actions

fn api_new(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let series = body["series"].as_str().ok_or_else(|| anyhow!("missing series"))?;
    let name = body["name"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("Player");
    if name.chars().count() > 24 || name.chars().any(|c| c.is_control() || c == '[' || c == ']' || c == '=') {
        bail!("pick a shorter name without brackets or '='");
    }
    // only the new-career form sends these; other restarts keep what was chosen
    if body.get("number").is_some() {
        let nationality = body["nationality"].as_str().unwrap_or("").chars().filter(|c| c.is_alphabetic() || *c == ' ').take(30).collect();
        play::save_driver(&play::Driver { nationality, number: body["number"].as_u64().unwrap_or(0).min(999) as u32 })?;
    }
    if paths.save.exists() && !body["force"].as_bool().unwrap_or(false) {
        bail!("a career already exists");
    }
    let (catalog, _) = content::scan_cars(&paths.ac)?;
    let sdef = data.series(series)?;
    for g in &sdef.groups {
        let pool = career::resolve_cars(g, &catalog);
        let missing: Vec<String> = pool
            .iter()
            .filter(|id| !career::is_unset_car(id))
            .filter(|id| !catalog.iter().any(|c| c.id == **id) || content::skins(&paths.ac, id).is_empty())
            .cloned()
            .collect();
        if pool.is_empty() || !missing.is_empty() {
            bail!(
                "car(s) not installed for {}: {} — use Auto-adapt or Customize series first",
                sdef.name,
                if missing.is_empty() { g.name.clone() } else { missing.join(", ") }
            );
        }
    }
    let save = career::new_career(
        &data,
        series,
        name,
        &|g| career::resolve_cars(g, &catalog),
        &|id| content::skins(&paths.ac, id),
    )?;
    play::write_save(&paths.save, &save)?;
    Ok(json!({"ok": true}))
}

/// Before a kart weekend: put the kart the player has since chosen into the season, or
/// explain how to choose one.
fn fit_karts(sh: &Arc<Shared>) -> Result<()> {
    let paths = sh.paths.lock().unwrap().clone();
    let Ok(mut save) = play::read_save(&paths.save) else { return Ok(()) };
    if !save.season.roster.iter().any(|e| career::is_unset_car(&e.car)) {
        return Ok(());
    }
    let data = play::load_data()?;
    let series = data.series(&save.series)?;
    let (_, cars) = cached(sh);
    for (i, e) in save.season.roster.iter_mut().enumerate() {
        let pool: Vec<String> = pool_of(series.group(&e.group)?, &cars).into_iter().filter(|id| cars.iter().any(|c| c.id == *id && c.skins > 0)).collect();
        if pool.is_empty() {
            if play::load_config().lang.is_some_and(|l| l.starts_with("pt")) {
                bail!("Escolha um kart antes de começar: instale um mod de kart e selecione-o em Configurações > Personalizar categorias > {}.", series.name);
            }
            bail!("Set up a kart first: install a kart mod, then choose it in Settings > Customize series > {}.", series.name);
        }
        e.car = pool[e.rank % pool.len()].clone();
        let skins = content::skins(&paths.ac, &e.car);
        let k = if series.shared_livery { e.rank } else { i };
        e.skin = if skins.is_empty() { String::new() } else { skins[k % skins.len()].clone() };
    }
    play::write_save(&paths.save, &save)
}

fn api_play(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let opts = PlayOpts {
        practice: body["practice"].as_u64().unwrap_or(10).min(60) as u32,
        quali: body["quali"].as_u64().unwrap_or(10).min(60) as u32,
        laps: body["laps"].as_u64().filter(|l| *l > 0).map(|l| l as u32),
    };
    fit_karts(sh)?;
    {
        let mut st = sh.play.lock().unwrap();
        if st.state == "running" {
            bail!("a weekend is already running");
        }
        *st = PlayStatus { state: "running".into(), message: "Preparing the weekend...".into(), outcome: None, quick: false };
    }
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        let result = run_weekend(&sh2, &opts);
        let mut st = sh2.play.lock().unwrap();
        match result {
            Ok(v) => {
                st.state = "done".into();
                st.message = "Weekend complete".into();
                st.outcome = Some(v);
            }
            Err(e) => {
                st.state = "error".into();
                st.message = format!("{e:#}");
                st.outcome = None;
            }
        }
    });
    Ok(json!({"ok": true}))
}

fn set_msg(sh: &Arc<Shared>, m: &str) {
    sh.play.lock().unwrap().message = m.to_string();
}

fn outcome_json(a: &play::Applied) -> Value {
    let o = &a.outcome;
    json!({
        "event": o.event, "grid": o.grid, "finish": o.finish, "class_size": o.class_size, "points": o.points,
        "dnf": o.dnf, "cuts": o.cuts, "champ_pos": o.champ_pos, "season_complete": o.season_complete,
    })
}

fn run_weekend(sh: &Arc<Shared>, opts: &PlayOpts) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let save = play::read_save(&paths.save)?;
    if save.closed {
        bail!("the season is over - choose an offer first");
    }
    let plan = play::plan_weekend(&paths, &data, &save, opts, None)?.ok_or_else(|| anyhow!("no event left this season"))?;
    // Guard against launching AC with missing track/layout or missing car mods (prevents immediate crash).
    if content::load_track(&paths.ac, &plan.spec.track, lay(&plan.spec.layout)).is_err() {
        bail!(
            "track '{}' (layout '{}') is not installed in Assetto Corsa — fix it in Customize series or Auto-adapt",
            plan.spec.track,
            if plan.spec.layout.is_empty() { "default" } else { &plan.spec.layout }
        );
    }
    let mut missing_cars = BTreeSet::new();
    for id in std::iter::once(plan.spec.player_car.as_str()).chain(plan.spec.ai.iter().map(|a| a.model.as_str())) {
        if content::load_car(&paths.ac, id).is_err() || content::skins(&paths.ac, id).is_empty() {
            missing_cars.insert(id.to_string());
        }
    }
    if !missing_cars.is_empty() {
        let list: Vec<String> = missing_cars.into_iter().collect();
        bail!("car(s) not installed in Assetto Corsa: {} — use Auto-adapt or Customize series", list.join(", "));
    }
    play::backup_race_ini(&paths.docs);
    launch::write_race_ini(&paths.docs, &plan.ini.render())?;
    let started = SystemTime::now();
    if !crate::steam::ready() {
        set_msg(sh, "Starting Steam... sign in if it asks.");
        crate::steam::ensure_ready()?;
    }
    set_msg(sh, "Assetto Corsa is starting. Drive the weekend, let the race finish, then leave through the results screen.");
    if let Some(mut child) = launch::launch(&launch::Via::Acs, &paths.ac, &plan.ini.render())? {
        crate::shell::set_racing(true);
        let waited = child.wait();
        crate::shell::set_racing(false);
        waited?;
    }
    set_msg(sh, "Reading the results...");
    play::results_are_fresh(&paths, started)?;
    let mut save = play::read_save(&paths.save)?;
    let applied = play::apply_race_out(&paths, &data, &mut save, None)?;
    play::write_save(&paths.save, &save)?;
    Ok(outcome_json(&applied))
}

fn play_status(sh: &Arc<Shared>) -> Value {
    let st = sh.play.lock().unwrap();
    json!({ "state": st.state, "message": st.message, "outcome": st.outcome, "quick": st.quick })
}

/// Score the last race_out.json by hand (for example after the game crashed at the end).
fn api_apply(sh: &Arc<Shared>) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let mut save = play::read_save(&paths.save)?;
    let applied = play::apply_race_out(&paths, &data, &mut save, None)?;
    play::write_save(&paths.save, &save)?;
    Ok(outcome_json(&applied))
}

fn api_accept(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let mut save = play::read_save(&paths.save)?;
    let idx = body["index"].as_u64().ok_or_else(|| anyhow!("missing index"))? as usize;
    let (catalog, _) = content::scan_cars(&paths.ac)?;
    career::accept_offer(
        &mut save,
        &data,
        idx,
        &|g| career::resolve_cars(g, &catalog),
        &|id| content::skins(&paths.ac, id),
    )?;
    play::write_save(&paths.save, &save)?;
    Ok(json!({"ok": true}))
}

fn api_settings(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let mut cfg = play::load_config();
    let mut paths = sh.paths.lock().unwrap();
    let mut paths_changed = false;
    if let Some(ac) = body["ac"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        cfg.ac = Some(ac.to_string());
        paths.ac = PathBuf::from(ac);
        paths_changed = true;
    }
    if let Some(d) = body["docs"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        cfg.docs = Some(d.to_string());
        paths.docs = PathBuf::from(d);
        paths_changed = true;
    }
    if let Some(lang) = body["lang"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        cfg.lang = Some(lang.to_string());
    }
    if let Some(v) = body["showroom_3d"].as_bool() {
        cfg.showroom_3d = v;
    }
    if let Some(s) = body["garage_sort"].as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        cfg.garage_sort = s.to_string();
    }
    if let Some(m) = body["garage_mode"].as_str().map(|s| s.trim()).filter(|s| matches!(*s, "brands" | "countries")) {
        cfg.garage_mode = Some(m.to_string());
    }
    if let Some(r) = body["garage_strip_rows"].as_u64().filter(|&n| n == 1 || n == 2) {
        cfg.garage_strip_rows = r as u8;
    }
    if let Some(v) = body["start_on_quick_race"].as_bool() {
        cfg.start_on_quick_race = v;
    }
    play::save_config(&cfg)?;
    if paths_changed {
        *sh.cache.lock().unwrap() = None;
    }
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status_of(map: &Value, id: &str) -> String {
        for p in map.as_array().unwrap() {
            for s in p["series"].as_array().unwrap() {
                if s["id"] == id {
                    return s["status"].as_str().unwrap().to_string();
                }
            }
        }
        panic!("series {id} not in map");
    }

    fn data() -> career::CareerData {
        career::CareerData::from_json(play::DEFAULT_DATA).unwrap()
    }

    #[test]
    fn before_a_career_only_entry_series_can_be_started() {
        let m = map_json(&data(), None, &BTreeSet::new());
        assert_eq!(status_of(&m, "abarth_cup"), "start");
        assert_eq!(status_of(&m, "gr86_cup"), "start");
        assert_eq!(status_of(&m, "formula1"), "later");
    }

    #[test]
    fn from_the_start_series_every_path_is_open_but_the_other_start_is_greyed() {
        let m = map_json(&data(), Some("abarth_cup"), &BTreeSet::new());
        assert_eq!(status_of(&m, "abarth_cup"), "current");
        for id in ["formula1", "indy", "nascar", "stock_2026", "touring_erc", "gt3", "endurance"] {
            assert_eq!(status_of(&m, id), "reach", "{id}");
        }
        assert_eq!(status_of(&m, "gr86_cup"), "locked");
    }

    #[test]
    fn choosing_formulas_greys_out_everything_else() {
        let m = map_json(&data(), Some("formula4"), &BTreeSet::new());
        for id in ["formula3", "formula2", "formula1", "elms", "endurance"] {
            assert_eq!(status_of(&m, id), "reach", "{id}");
        }
        for id in ["abarth_cup", "indy", "nascar", "stock_copa", "touring_erc", "tcr", "gt3"] {
            assert_eq!(status_of(&m, id), "locked", "{id}");
        }
    }

    #[test]
    fn indy_keeps_its_crossovers_open_and_nascar_is_alone() {
        let m = map_json(&data(), Some("indy"), &BTreeSet::new());
        assert_eq!(status_of(&m, "formula2"), "reach");
        assert_eq!(status_of(&m, "formula1"), "reach");
        assert_eq!(status_of(&m, "endurance"), "reach");
        assert_eq!(status_of(&m, "gt3"), "locked");
        let n = map_json(&data(), Some("nascar"), &BTreeSet::new());
        let open: Vec<_> = ["abarth_cup", "formula4", "indy", "stock_copa", "touring_erc", "tcr", "gt3", "endurance"]
            .iter()
            .filter(|id| status_of(&n, id) != "locked")
            .collect();
        assert!(open.is_empty(), "nascar is a dead end: {open:?}");
    }

    #[test]
    fn skin_and_layout_names_with_special_characters_are_allowed_but_traversal_is_not() {
        for ok in ["#77_Team Name", "01_red (copy)", "skin [v2]+&@'", "full course", "Czech Rep.", "00_verstappen_69", "tri-oval"] {
            assert!(safe_segment(ok), "{ok} should be allowed");
        }
        for bad in ["", ".", "..", "a..b", "../x", "a/b", "a\\b", "C:\\x", "x\0y", "tab\there"] {
            assert!(!safe_segment(bad), "{bad:?} must be refused");
        }
    }

    #[test]
    fn a_skin_without_preview_falls_back_to_another_skins_preview() {
        let ac = std::env::temp_dir().join(format!("corsa_prev_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ac);
        let skins = ac.join("content/cars/gtm/skins");
        std::fs::create_dir_all(skins.join("00_template")).unwrap(); // no preview here
        std::fs::create_dir_all(skins.join("01_red")).unwrap();
        std::fs::write(skins.join("01_red/preview.jpg"), b"RED").unwrap();
        let (bytes, ctype) = any_car_preview(&ac, "gtm").unwrap();
        assert_eq!((bytes.as_slice(), ctype), (&b"RED"[..], "image/jpeg"));
        assert!(any_car_preview(&ac, "nope").is_none());
    }

    #[test]
    fn missing_avatar_is_a_404_so_the_ui_draws_initials() {
        // (no avatar.* file next to the test binary)
        assert_eq!(avatar().status, 404);
    }

    #[test]
    fn logo_ids_cannot_escape_the_logos_folder() {
        assert_eq!(logo("/logo/..%2Fsecret").status, 404);
        assert_eq!(logo("/logo/a/b").status, 404);
        assert_eq!(logo("/logo/formula4").status, 404); // no file -> UI falls back to the generated badge
    }
}

// ------------------------------------------------------------------ content catalog, editor, settings helpers

fn fnv_mix_bytes(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
    *h ^= 0xff;
    *h = h.wrapping_mul(0x100000001b3);
}

fn fnv_mix_meta(h: &mut u64, path: &Path) {
    if let Ok(m) = std::fs::metadata(path) {
        let len = m.len();
        let secs = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        fnv_mix_bytes(h, &len.to_le_bytes());
        fnv_mix_bytes(h, &secs.0.to_le_bytes());
        fnv_mix_bytes(h, &secs.1.to_le_bytes());
    }
}

/// Fast metadata-only fingerprint of `content/cars` (catches added/removed cars,
/// renamed cars / brand edits in `ui_car.json`, and new/removed skins).
fn fingerprint_cars(ac: &Path) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let cars_dir = ac.join("content/cars");
    let Ok(rd) = std::fs::read_dir(&cars_dir) else { return h };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_dir() || ft.is_symlink() {
                Some(e.file_name().to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .collect();
    names.sort_unstable();
    for name in &names {
        fnv_mix_bytes(&mut h, name.as_bytes());
        let dir = cars_dir.join(name);
        fnv_mix_meta(&mut h, &dir.join("ui/ui_car.json"));
        fnv_mix_meta(&mut h, &dir.join("skins"));
    }
    h
}

/// Fast metadata-only fingerprint of `content/tracks` (catches added/removed tracks,
/// `ui_track.json` edits, and CM track skin additions or activations).
fn fingerprint_tracks(ac: &Path) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let tracks_dir = ac.join("content/tracks");
    let Ok(rd) = std::fs::read_dir(&tracks_dir) else { return h };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_dir() || ft.is_symlink() {
                Some(e.file_name().to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .collect();
    names.sort_unstable();
    for name in &names {
        fnv_mix_bytes(&mut h, name.as_bytes());
        let dir = tracks_dir.join(name);
        fnv_mix_meta(&mut h, &dir.join("ui/ui_track.json"));
        fnv_mix_meta(&mut h, &dir.join("skins/cm_skins"));
        fnv_mix_meta(&mut h, &dir.join("skins/default/cm_skins_active.json"));
    }
    h
}

/// Fast metadata-only fingerprint of Content Manager race grid playlists, pinned tabs, and ratings.
fn fingerprint_cm_grids() -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    if let Some(dir) = catalog::cm_race_grids_dir() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut names: Vec<String> = rd
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.is_file() {
                        Some(e.file_name().to_string_lossy().into_owned())
                    } else {
                        None
                    }
                })
                .collect();
            names.sort_unstable();
            for name in &names {
                fnv_mix_bytes(&mut h, name.as_bytes());
                fnv_mix_meta(&mut h, &dir.join(name));
            }
        }
    }
    if let Some(p) = catalog::cm_values_path() {
        fnv_mix_meta(&mut h, &p);
    }
    if let Some(p) = catalog::cm_ratings_path() {
        fnv_mix_meta(&mut h, &p);
    }
    h
}

fn cached_with_refresh(sh: &Arc<Shared>, refresh_tracks: bool, refresh_cars: bool) -> (Arc<Vec<TrackInfo>>, Arc<Vec<CarInfo>>) {
    let ac = sh.paths.lock().unwrap().ac.clone();
    {
        let guard = sh.cache.lock().unwrap();
        if let Some(c) = guard.as_ref() {
            if c.ac == ac && !refresh_tracks && !refresh_cars {
                return (c.tracks.clone(), c.cars.clone());
            }
        }
    }
    let existing = {
        let guard = sh.cache.lock().unwrap();
        guard.as_ref().filter(|c| c.ac == ac).map(|c| (c.tracks.clone(), c.cars.clone(), c.tracks_fp, c.cars_fp))
    };
    let (tracks, tracks_fp) = match (&existing, refresh_tracks) {
        (Some((t, _, fp, _)), false) => (t.clone(), *fp),
        _ => (Arc::new(catalog::scan_tracks(&ac)), fingerprint_tracks(&ac)),
    };
    let (cars, cars_fp) = match (&existing, refresh_cars) {
        (Some((_, c, _, fp)), false) => (c.clone(), *fp),
        _ => (Arc::new(catalog::scan_cars(&ac)), fingerprint_cars(&ac)),
    };
    let mut guard = sh.cache.lock().unwrap();
    *guard = Some(Cache { ac, cars_fp, tracks_fp, tracks: tracks.clone(), cars: cars.clone() });
    (tracks, cars)
}

fn cached(sh: &Arc<Shared>) -> (Arc<Vec<TrackInfo>>, Arc<Vec<CarInfo>>) {
    cached_with_refresh(sh, false, false)
}

fn api_catalog_tracks(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Result<Value> {
    let refresh = query.get("refresh").map(|v| v == "1" || v == "true").unwrap_or(false);
    let (tracks, _) = cached_with_refresh(sh, refresh, false);
    Ok(json!({ "tracks": *tracks }))
}

fn api_catalog_cars(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Result<Value> {
    let refresh = query.get("refresh").map(|v| v == "1" || v == "true").unwrap_or(false);
    let (_, cars) = cached_with_refresh(sh, false, refresh);
    Ok(json!({ "cars": *cars }))
}

fn api_catalog_sync(sh: &Arc<Shared>) -> Result<Value> {
    let ac = sh.paths.lock().unwrap().ac.clone();
    let cars_fp = fingerprint_cars(&ac);
    let tracks_fp = fingerprint_tracks(&ac);
    let grids_fp = fingerprint_cm_grids();
    Ok(json!({
        "cars_fp": format!("{cars_fp:016x}"),
        "tracks_fp": format!("{tracks_fp:016x}"),
        "grids_fp": format!("{grids_fp:016x}"),
    }))
}

/// Cars of a class: explicit list, or every installed non-variant car carrying all the tags.
fn pool_of(g: &career::GroupDef, cars: &[CarInfo]) -> Vec<String> {
    if !g.cars.is_empty() {
        return g.cars.clone();
    }
    let norm = |t: &str| t.trim_start_matches('#').to_lowercase();
    cars.iter()
        .filter(|c| c.variant_of.is_none() && !g.cars_tags.is_empty())
        .filter(|c| g.cars_tags.iter().all(|t| c.tags.iter().any(|x| norm(x) == norm(t))))
        .map(|c| c.id.clone())
        .collect()
}

fn editor(sh: &Arc<Shared>) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let save = play::read_save(&paths.save).ok();
    let (tracks, cars) = cached(sh);
    let custom = custom::load();
    let series: Vec<Value> = data
        .series
        .iter()
        .map(|s| {
            let locked = save.as_ref().filter(|v| v.series == s.id && !v.closed).map(|v| v.season.done).unwrap_or(0);
            let calendar: Vec<Value> = s
                .calendar
                .iter()
                .map(|e| {
                    let t = tracks.iter().find(|t| t.id == e.track);
                    let l = t.and_then(|t| t.layouts.iter().find(|l| l.id == e.layout));
                    json!({
                        "track": e.track, "layout": e.layout, "kit": e.kit,
                        "name": t.map(|t| t.name.clone()).unwrap_or_else(|| e.track.clone()),
                        "layout_name": l.map(|l| l.name.clone()).unwrap_or_default(),
                        "length_m": l.and_then(|l| l.length_m),
                        "missing": l.is_none(),
                    })
                })
                .collect();
            let classes: Vec<Value> = s
                .groups
                .iter()
                .map(|g| {
                    let ids = pool_of(g, &cars);
                    json!({
                        "name": g.name, "teams": g.teams, "entries": g.entries, "from_tags": g.cars.is_empty(),
                        "tags": g.cars_tags, "variants": g.variants,
                        "field": field_of(s, g, save.as_ref(), &custom),
                        "cars": ids.iter().map(|id| {
                            let c = cars.iter().find(|c| c.id == *id);
                            json!({ "id": id, "name": c.map(|c| c.name.clone()).unwrap_or_else(|| id.clone()),
                                    "skin": c.map(|c| c.skin.clone()).unwrap_or_default(),
                                    "missing": c.map(|c| c.skins == 0).unwrap_or(true) })
                        }).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({
                "id": s.id, "name": s.name, "path": s.path, "tier": s.tier, "short": s.short,
                "current": save.as_ref().map(|v| v.series == s.id).unwrap_or(false),
                "locked": locked, "customized": custom.series.contains_key(&s.id),
                "ai": { "base": s.ai_level, "adjust": custom.series.get(&s.id).map(|x| x.ai_adjust).unwrap_or(0),
                        "global": custom.ai_adjust, "top": career::ai_range(&data, s).0, "bottom": career::ai_range(&data, s).1,
                        "spread": s.ai_spread.unwrap_or(data.ai.spread), "min": data.ai.min, "max": data.ai.max },
                "calendar": calendar, "classes": classes,
            })
        })
        .collect();
    Ok(json!({ "series": series, "path_names": path_titles(), "custom_file": custom::path(), "nations": crate::catalog::nation_names() }))
}

fn api_custom_calendar(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let sid = body["series"].as_str().ok_or_else(|| anyhow!("missing series"))?;
    let (tracks, _) = cached(sh);
    let mut new: Vec<career::EventDef> = Vec::new();
    for e in body["calendar"].as_array().ok_or_else(|| anyhow!("missing calendar"))? {
        let ev: career::EventDef = serde_json::from_value(e.clone()).map_err(|x| anyhow!("bad round: {x}"))?;
        let t = tracks.iter().find(|t| t.id == ev.track).ok_or_else(|| anyhow!("track '{}' is not installed", ev.track))?;
        if !t.layouts.iter().any(|l| l.id == ev.layout) {
            bail!("track '{}' has no layout '{}'", ev.track, ev.layout);
        }
        new.push(ev);
    }
    let save = play::read_save(&paths.save).ok();
    custom::check_calendar(save.as_ref(), sid, custom::calendar_of(&data, sid)?, &new)?;
    let mut c = custom::load();
    c.series.entry(sid.to_string()).or_default().calendar = Some(new);
    custom::save(&c)?;
    Ok(json!({"ok": true}))
}

fn api_custom_cars(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let data = play::load_data()?;
    let sid = body["series"].as_str().ok_or_else(|| anyhow!("missing series"))?;
    let class = body["class"].as_str().ok_or_else(|| anyhow!("missing class"))?;
    data.series(sid)?.group(class)?;
    let ids: Vec<String> = body["cars"].as_array().ok_or_else(|| anyhow!("missing cars"))?.iter().filter_map(|x| x.as_str().map(String::from)).collect();
    if ids.is_empty() || ids.len() > 40 {
        bail!("pick between 1 and 40 cars");
    }
    let (_, cars) = cached(sh);
    for id in &ids {
        match cars.iter().find(|c| c.id == *id) {
            None => bail!("car '{id}' is not installed"),
            Some(c) if c.skins == 0 => bail!("car '{id}' has no skins"),
            _ => {}
        }
    }
    let mut c = custom::load();
    let sc = c.series.entry(sid.to_string()).or_default();
    if let Some(kit) = body["kit"].as_str() {
        if ids.len() != 1 || !data.series(sid)?.group(class)?.variants.contains_key(kit) {
            bail!("pick one car for an existing kit");
        }
        sc.variants.entry(class.to_string()).or_default().insert(kit.to_string(), ids[0].clone());
    } else {
        sc.cars.insert(class.to_string(), ids);
    }
    custom::save(&c)?;
    Ok(json!({"ok": true}))
}

/// Teams and seats of one class for the name editor. Automatic driver names change every
/// season, so they are only listed for the season in progress.
fn field_of(s: &career::SeriesDef, g: &career::GroupDef, save: Option<&career::Save>, custom: &custom::Custom) -> Value {
    let sc = custom.series.get(&s.id);
    let save = save.filter(|v| v.series == s.id);
    let teams: Vec<Value> = (0..g.teams)
        .map(|r| {
            let now: Vec<&career::Entry> = save.map(|v| v.season.roster.iter().filter(|e| e.group == g.name && e.rank == r).collect()).unwrap_or_default();
            let seats: Vec<Value> = (0..g.entries)
                .map(|i| {
                    json!({
                        "own": sc.and_then(|c| c.driver_names.get(&g.name)).and_then(|m| m.get(&format!("{r}:{i}"))),
                        "now": now.get(i).map(|e| e.name.clone()),
                        "player": now.get(i).map(|e| e.player).unwrap_or(false),
                        "nation": sc.and_then(|c| c.driver_nations.get(&g.name)).and_then(|m| m.get(&format!("{r}:{i}"))),
                    })
                })
                .collect();
            json!({
                "own": sc.and_then(|c| c.team_names.get(&g.name)).and_then(|m| m.get(&r)),
                "now": now.first().map(|e| e.team.clone()).unwrap_or_else(|| career::team_name(&s.id, g, r)),
                "seats": seats,
            })
        })
        .collect();
    json!(teams)
}

/// Set or (empty name) clear one team or driver name.
fn api_custom_names(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    if sh.play.lock().unwrap().state == "running" {
        bail!("finish the current session before renaming");
    }
    let paths = sh.paths.lock().unwrap().clone();
    let sid = body["series"].as_str().ok_or_else(|| anyhow!("missing series"))?;
    let class = body["class"].as_str().ok_or_else(|| anyhow!("missing class"))?;
    let rank = body["rank"].as_u64().ok_or_else(|| anyhow!("missing rank"))? as usize;
    let seat = body["seat"].as_u64().map(|v| v as usize);
    // these end up in race.ini, so no line breaks or ini punctuation
    let name: String = body["name"].as_str().unwrap_or("").chars().filter(|c| !c.is_control() && !";[]=".contains(*c)).take(40).collect();
    let name = name.trim().to_string();

    let mut c = custom::load();
    let sc = c.series.entry(sid.to_string()).or_default();
    // a country choice is saved on its own, for one seat
    if let Some(nation) = body["nation"].as_str() {
        let i = seat.ok_or_else(|| anyhow!("missing seat"))?;
        if !nation.is_empty() && !crate::catalog::nation_names().contains(&nation) {
            bail!("unknown country '{nation}'");
        }
        let key = format!("{rank}:{i}");
        let m = sc.driver_nations.entry(class.to_string()).or_default();
        if nation.is_empty() {
            m.remove(&key);
        } else {
            m.insert(key, nation.to_string());
        }
        if let Ok(mut save) = play::read_save(&paths.save) {
            if save.series == sid {
                if let Some(e) = save.season.roster.iter_mut().filter(|e| e.group == class && e.rank == rank).nth(i).filter(|e| !e.player) {
                    e.nation = nation.to_string();
                    play::write_save(&paths.save, &save)?;
                }
            }
        }
        custom::save(&c)?;
        return Ok(json!({"ok": true}));
    }
    match seat {
        None => {
            let m = sc.team_names.entry(class.to_string()).or_default();
            if name.is_empty() {
                m.remove(&rank);
            } else if m.iter().any(|(r, n)| *r != rank && *n == name) {
                bail!("another team is already called '{name}'");
            } else {
                m.insert(rank, name.clone());
            }
        }
        Some(i) => {
            let key = format!("{rank}:{i}");
            if !name.is_empty() && sc.driver_names.iter().any(|(cl, m)| m.iter().any(|(k, n)| *n == name && (cl != class || *k != key))) {
                bail!("there is already a driver called '{name}'");
            }
            let m = sc.driver_names.entry(class.to_string()).or_default();
            if name.is_empty() {
                m.remove(&key);
            } else {
                m.insert(key, name.clone());
            }
        }
    }

    // the season in progress is renamed too
    if let Ok(mut save) = play::read_save(&paths.save) {
        if save.series == sid {
            let mut data = play::load_data()?;
            // defaults for a cleared box come from the data with the new choices applied
            if let Some(g) = data.series.iter_mut().find(|s| s.id == sid).and_then(|s| s.groups.iter_mut().find(|g| g.name == class)) {
                g.driver_names = c.series[sid].driver_names.get(class).cloned().unwrap_or_default();
                if name.is_empty() && seat.is_none() {
                    g.team_names = play::load_builtin_team_names(sid, class)?;
                }
            }
            let series = data.series(sid)?;
            let g = series.group(class)?;
            let new = if !name.is_empty() {
                name.clone()
            } else if let Some(i) = seat {
                let auto = career::generate_roster(series, save.year, &save.player, &save.group, save.rank, &|_| vec!["-".to_string()], &|_| Vec::new())?;
                auto.iter().filter(|e| e.group == class && e.rank == rank).nth(i).map(|e| e.name.clone()).ok_or_else(|| anyhow!("no such seat"))?
            } else {
                career::team_name(sid, g, rank)
            };
            career::rename_in_save(&mut save, class, rank, seat, &new)?;
            play::write_save(&paths.save, &save)?;
        }
    }
    custom::save(&c)?;
    Ok(json!({"ok": true}))
}

fn api_custom_reset(body: &Value) -> Result<Value> {
    let sid = body["series"].as_str().ok_or_else(|| anyhow!("missing series"))?;
    let mut c = custom::load();
    c.series.remove(sid);
    if safe_segment(sid) {
        remove_custom_logo(sid);
    }
    custom::save(&c)?;
    Ok(json!({"ok": true}))
}

fn api_custom_ai(body: &Value) -> Result<Value> {
    let adjust = body["adjust"].as_i64().ok_or_else(|| anyhow!("missing adjust"))?;
    let max = custom::AI_ADJUST_MAX as i64;
    if adjust < -max || adjust > max {
        bail!("the AI adjustment must be between -{max} and +{max}");
    }
    let mut c = custom::load();
    match body["series"].as_str() {
        Some(sid) => {
            play::load_data()?.series(sid)?;
            c.series.entry(sid.to_string()).or_default().ai_adjust = adjust as i32;
        }
        None => c.ai_adjust = adjust as i32,
    }
    custom::save(&c)?;
    Ok(json!({"ok": true}))
}

fn api_custom_auto_adapt(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let only_series = body["series"].as_str().filter(|s| !s.is_empty());
    let fix_save = body["fix_save"].as_bool().unwrap_or(true);
    let data = play::load_data()?;
    let (tracks, cars) = cached(sh);
    let mut c = custom::load();
    let save_opt = play::read_save(&paths.save).ok();
    let report = custom::auto_adapt(&data, &mut c, save_opt.as_ref(), &tracks, &cars, only_series);
    custom::save(&c)?;

    let mut save_cars_fixed = 0usize;
    if fix_save {
        if let Some(mut sv) = save_opt {
            let adapted_data = play::load_data()?;
            if let Ok(series) = adapted_data.series(&sv.series) {
                let valid_cars: BTreeSet<&str> = cars.iter().filter(|x| x.skins > 0).map(|x| x.id.as_str()).collect();
                let mut changed = false;
                for (i, e) in sv.season.roster.iter_mut().enumerate() {
                    if !valid_cars.contains(e.car.as_str()) {
                        if let Ok(g) = series.group(&e.group) {
                            let pool = pool_of(g, &cars);
                            let installed: Vec<String> = pool.into_iter().filter(|id| valid_cars.contains(id.as_str())).collect();
                            if !installed.is_empty() {
                                let new_car = installed[e.rank % installed.len()].clone();
                                let skins = content::skins(&paths.ac, &new_car);
                                let k = if series.shared_livery { e.rank } else { i };
                                e.car = new_car;
                                e.skin = if skins.is_empty() { String::new() } else { skins[k % skins.len()].clone() };
                                save_cars_fixed += 1;
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    play::write_save(&paths.save, &sv)?;
                }
            }
        }
    }
    Ok(json!({ "ok": true, "report": report, "save_cars_fixed": save_cars_fixed }))
}

fn api_career_reset(sh: &Arc<Shared>) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    if paths.save.exists() {
        let bak = paths.save.with_extension("json.old");
        let _ = std::fs::copy(&paths.save, &bak);
        std::fs::remove_file(&paths.save)?;
    }
    Ok(json!({ "ok": true }))
}

fn api_car_skins(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Result<Value> {
    let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let dir = ac.join("content/cars").join(id).join("skins");
    let skins = content::skins(&ac, id);
    let list: Vec<Value> = skins
        .into_iter()
        .map(|s| {
            let ui_path = dir.join(&s).join("ui_skin.json");
            let name = std::fs::read_to_string(&ui_path)
                .ok()
                .and_then(|t| content::parse_lenient(&t).ok())
                .and_then(|v| v.get("skinname").and_then(|x| x.as_str()).map(|x| x.trim().to_string()))
                .filter(|x| !x.is_empty())
                .unwrap_or_else(|| s.replace('_', " "));
            json!({ "id": s, "name": name })
        })
        .collect();
    Ok(json!({ "skins": list }))
}

fn api_cm_grids(sh: &Arc<Shared>) -> Result<Value> {
    let (_, cars) = cached(sh);
    let grids = catalog::scan_cm_race_grids(&cars);
    Ok(json!({ "grids": grids }))
}

fn api_cm_grids_save(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let name = body["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        bail!("preset name cannot be empty");
    }
    catalog::save_cm_race_grid(name, body).map_err(|e| anyhow!(e))?;
    let (_, cars) = cached(sh);
    let grids = catalog::scan_cm_race_grids(&cars);
    Ok(json!({ "ok": true, "name": name, "grids": grids }))
}

fn api_toggle_favorite(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().map(|s| s.trim()).filter(|s| safe_segment(s)).ok_or_else(|| anyhow!("missing car id"))?;
    let mut cfg = play::load_config();
    if let Some(pos) = cfg.favorites.iter().position(|x| x == id) {
        cfg.favorites.remove(pos);
    } else {
        cfg.favorites.push(id.to_string());
    }
    play::save_config(&cfg)?;
    Ok(json!({ "favorites": cfg.favorites }))
}

fn api_cm_pinned_cars(sh: &Arc<Shared>) -> Result<Value> {
    let (_, cars_cat) = cached(sh);
    let cfg = play::load_config();
    let tabs = catalog::load_cm_pinned_cars(&cars_cat, &cfg.car_ratings, &cfg.favorites);
    Ok(json!({
        "tabs": tabs,
        "source_found": catalog::cm_values_path().is_some(),
    }))
}

fn api_import_cm_favorites(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let include_5star = body["include_5star"].as_bool().unwrap_or(true);
    let path = catalog::cm_ratings_path().ok_or_else(|| {
        anyhow!("Content Manager Ratings.data not found in %LOCALAPPDATA%\\AcTools Content Manager\\Progress")
    })?;
    let raw = std::fs::read(&path)?;
    let text = catalog::decompress_cm_storage(&raw).map_err(|e| anyhow!("failed to read Ratings.data: {e}"))?;
    let parsed = catalog::parse_cm_ratings(&text);

    let (tracks_cat, cars_cat) = cached(sh);
    let installed_cars: BTreeSet<&str> = cars_cat.iter().filter(|c| c.skins > 0).map(|c| c.id.as_str()).collect();
    let installed_tracks: BTreeSet<&str> = tracks_cat.iter().map(|t| t.id.as_str()).collect();

    let mut cfg = play::load_config();
    let mut car_set: BTreeSet<String> = cfg.favorites.iter().cloned().collect();
    let mut track_set: BTreeSet<String> = cfg.favorite_tracks.iter().cloned().collect();

    let before_cars = car_set.len();
    let before_tracks = track_set.len();

    for id in &parsed.cars_fav {
        if installed_cars.contains(id.as_str()) {
            car_set.insert(id.clone());
        }
    }
    for id in &parsed.tracks_fav {
        if installed_tracks.contains(id.as_str()) {
            track_set.insert(id.clone());
        }
    }
    if include_5star {
        for id in &parsed.cars_5star {
            if installed_cars.contains(id.as_str()) {
                car_set.insert(id.clone());
            }
        }
        for id in &parsed.tracks_5star {
            if installed_tracks.contains(id.as_str()) {
                track_set.insert(id.clone());
            }
        }
    }

    cfg.favorites = car_set.into_iter().collect();
    cfg.favorite_tracks = track_set.into_iter().collect();
    play::save_config(&cfg)?;

    Ok(json!({
        "ok": true,
        "added_cars": cfg.favorites.len().saturating_sub(before_cars),
        "added_tracks": cfg.favorite_tracks.len().saturating_sub(before_tracks),
        "total_cars": cfg.favorites.len(),
        "total_tracks": cfg.favorite_tracks.len(),
        "favorites": cfg.favorites,
        "favorite_tracks": cfg.favorite_tracks,
    }))
}

const QUICK_AI_NAMES: &[&str] = &[
    "Luca Moretti", "Marco Rossi", "Daniel Silva", "Lucas Almeida", "Mateo Fernandez",
    "Kenji Takahashi", "Alex Martin", "Liam O'Connor", "Noah Weber", "Oliver Bennett",
    "Hugo Bernard", "Carlos Mendez", "Rafael Costa", "Tom van Dijk", "Max Lindqvist",
    "Viktor Novak", "Samira Haddad", "Elena Conti", "Gabriel Souza", "Diego Morales",
    "Sora Watanabe", "Felix Bauer", "Theo Laurent", "Jack Turner", "Pedro Rocha",
    "Henrik Olsen", "Kimi Korhonen", "Niklas Berg", "Bruno Ferreira", "Enzo Bianchi",
    "Leo Dupont", "Arthur Ribeiro", "Owen Davies", "Ivan Petrov", "Stefan Kovacs",
    "Matteo Gallo", "Julian Vargas", "Yuki Sato", "Tobias Richter", "Aiden Brooks",
];

fn api_toggle_favorite_track(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid track id");
    }
    let mut cfg = play::load_config();
    if let Some(pos) = cfg.favorite_tracks.iter().position(|x| x == id) {
        cfg.favorite_tracks.remove(pos);
    } else {
        cfg.favorite_tracks.push(id.to_string());
    }
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true, "favorite_tracks": cfg.favorite_tracks }))
}

fn read_assists_json(docs: &Path) -> Value {
    let path = docs.join("cfg").join("assists.ini");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let ini = crate::ini::Ini::parse(&text);
    let b = |k: &str, def: bool| -> bool {
        ini.get("ASSISTS", k)
            .and_then(|v| v.trim().parse::<i32>().ok())
            .map(|n| n != 0)
            .unwrap_or(def)
    };
    let i = |k: &str, def: i64| -> i64 {
        ini.get("ASSISTS", k)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .map(|n| n.round() as i64)
            .unwrap_or(def)
    };
    let f = |k: &str, def: f64| -> f64 {
        ini.get("ASSISTS", k)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(def)
    };
    json!({
        "auto_shifter": b("AUTO_SHIFTER", false),
        "auto_clutch": b("AUTO_CLUTCH", false),
        "auto_blip": b("AUTO_BLIP", false),
        "ideal_line": b("IDEAL_LINE", false),
        "tyre_blankets": b("TYRE_BLANKETS", true),
        "traction_control": i("TRACTION_CONTROL", 1).clamp(0, 2),
        "abs": i("ABS", 1).clamp(0, 2),
        "stability_control": i("STABILITY_CONTROL", 0).clamp(0, 100),
        "damage": i("DAMAGE", 0).clamp(0, 100),
        "fuel_rate": f("FUEL_RATE", 1.0).clamp(0.0, 5.0),
        "tyre_wear": f("TYRE_WEAR", 1.0).clamp(0.0, 5.0),
        "slipstream": f("SLIPSTREAM", 1.0).clamp(0.0, 5.0),
    })
}

fn write_assists_from_value(docs: &Path, a: &Value) -> Result<()> {
    let Some(obj) = a.as_object() else { return Ok(()) };
    let path = docs.join("cfg").join("assists.ini");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut ini = crate::ini::Ini::parse(&text);
    let set_b = |ini: &mut crate::ini::Ini, k: &str, jk: &str| {
        if let Some(v) = obj.get(jk).and_then(|x| x.as_bool()) {
            ini.set("ASSISTS", k, if v { 1 } else { 0 });
        }
    };
    let set_i = |ini: &mut crate::ini::Ini, k: &str, jk: &str, lo: i64, hi: i64| {
        if let Some(v) = obj.get(jk).and_then(|x| x.as_f64()) {
            ini.set("ASSISTS", k, (v.round() as i64).clamp(lo, hi));
        }
    };
    let set_f = |ini: &mut crate::ini::Ini, k: &str, jk: &str, lo: f64, hi: f64| {
        if let Some(v) = obj.get(jk).and_then(|x| x.as_f64()) {
            let clamped = v.clamp(lo, hi);
            if (clamped.fract()).abs() < 1e-4 {
                ini.set("ASSISTS", k, clamped.round() as i64);
            } else {
                ini.set("ASSISTS", k, format!("{clamped:.2}"));
            }
        }
    };
    set_b(&mut ini, "AUTO_SHIFTER", "auto_shifter");
    set_b(&mut ini, "AUTO_CLUTCH", "auto_clutch");
    set_b(&mut ini, "AUTO_BLIP", "auto_blip");
    set_b(&mut ini, "IDEAL_LINE", "ideal_line");
    set_b(&mut ini, "TYRE_BLANKETS", "tyre_blankets");
    set_i(&mut ini, "TRACTION_CONTROL", "traction_control", 0, 2);
    set_i(&mut ini, "ABS", "abs", 0, 2);
    set_i(&mut ini, "STABILITY_CONTROL", "stability_control", 0, 100);
    set_i(&mut ini, "DAMAGE", "damage", 0, 100);
    set_f(&mut ini, "FUEL_RATE", "fuel_rate", 0.0, 5.0);
    set_f(&mut ini, "TYRE_WEAR", "tyre_wear", 0.0, 5.0);
    set_f(&mut ini, "SLIPSTREAM", "slipstream", 0.0, 5.0);
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::write(&path, ini.render())?;
    Ok(())
}

fn api_assists_get(sh: &Arc<Shared>) -> Result<Value> {
    let docs = sh.paths.lock().unwrap().docs.clone();
    Ok(json!({ "assists": read_assists_json(&docs) }))
}

fn api_assists_save(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let docs = sh.paths.lock().unwrap().docs.clone();
    write_assists_from_value(&docs, body)?;
    Ok(json!({ "ok": true, "assists": read_assists_json(&docs) }))
}

fn api_quick_race_state(body: &Value) -> Result<Value> {
    if !body.is_object() {
        bail!("invalid quick race state");
    }
    let mut cfg = play::load_config();
    if let Some(tid) = body["trackId"].as_str().map(|s| s.trim()).filter(|s| safe_segment(s)) {
        let lid = body["layoutId"].as_str().unwrap_or("").trim();
        if lid.is_empty() || safe_segment(lid) {
            cfg.last_track_layouts.insert(tid.to_string(), lid.to_string());
        }
    }
    cfg.quick_race = Some(body.clone());
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true }))
}

fn api_quick_race(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let mode_str = body["mode"].as_str().unwrap_or("race");
    let mut custom_mode: Option<String> = None;
    let mut custom_spawn_set: Option<String> = None;
    let mut custom_ai_limit: Option<usize> = None;
    let mut custom_fixed_ai_level: Option<u32> = None;
    let mut custom_fixed_penalties: Option<bool> = None;
    let mut force_ext_phys = false;
    let mode = if let Some(cid) = mode_str.strip_prefix("custom:") {
        let cid = cid.trim();
        if !safe_segment(cid) {
            bail!("invalid custom mode id");
        }
        let modes = catalog::scan_custom_modes(&paths.ac, &paths.docs);
        let found = modes.iter().find(|m| m.id == cid);
        custom_mode = Some(cid.to_string());
        if let Some(m) = found {
            custom_spawn_set = m
                .settings
                .iter()
                .find(|s| s.key.eq_ignore_ascii_case("START_FROM") && !s.value.is_empty())
                .map(|s| s.value.clone())
                .or_else(|| Some(m.start_type.clone()));
            custom_ai_limit = m.ai_limit;
            custom_fixed_ai_level = m.fixed_ai_level;
            custom_fixed_penalties = m.fixed_penalties;
            force_ext_phys = m.force_extended_physics;
            match m.base_mode.as_str() {
                "HOTLAP" => crate::weekend::QuickMode::Hotlap,
                "TRACK_DAY" | "TRACKDAY" => crate::weekend::QuickMode::TrackDay,
                "RACE" => crate::weekend::QuickMode::Race,
                "DRIFT" => crate::weekend::QuickMode::Drift,
                "DRAG" => crate::weekend::QuickMode::Drag,
                "TIME_ATTACK" => crate::weekend::QuickMode::TimeAttack,
                _ => crate::weekend::QuickMode::Practice,
            }
        } else {
            crate::weekend::QuickMode::Practice
        }
    } else {
        match mode_str {
            "practice" => crate::weekend::QuickMode::Practice,
            "hotlap" => crate::weekend::QuickMode::Hotlap,
            "trackday" => crate::weekend::QuickMode::TrackDay,
            "weekend" => crate::weekend::QuickMode::Weekend,
            "drift" => crate::weekend::QuickMode::Drift,
            "drag" => crate::weekend::QuickMode::Drag,
            "time_attack" => crate::weekend::QuickMode::TimeAttack,
            _ => crate::weekend::QuickMode::Race,
        }
    };
    let drag_matches = (body["drag_matches"].as_u64().unwrap_or(3) as u32).clamp(1, 20);
    let car_id = body["car"].as_str().map(|s| s.trim()).filter(|s| safe_segment(s)).ok_or_else(|| anyhow!("choose a car first"))?.to_string();
    let track_id = body["track"].as_str().map(|s| s.trim()).filter(|s| safe_segment(s)).ok_or_else(|| anyhow!("choose a track first"))?.to_string();
    let layout_id = body["layout"].as_str().unwrap_or("").trim().to_string();
    if !layout_id.is_empty() && !safe_segment(&layout_id) {
        bail!("invalid track layout");
    }
    let skin_req = body["skin"].as_str().unwrap_or("").trim().to_string();
    let driver_name = body["driver_name"]
        .as_str()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Player")
        .to_string();
    let ai_mode = body["ai_mode"].as_str().unwrap_or("same_class").to_string();
    let ai_shuffle = body["ai_shuffle"].as_bool().unwrap_or(false);
    let ai_pool_req: Vec<String> = body["ai_pool"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().filter(|s| safe_segment(s)).map(String::from)).collect())
        .unwrap_or_default();
    #[derive(Clone)]
    struct ReqEntry {
        car: String,
        skin: Option<String>,
        name: Option<String>,
        nationality: Option<String>,
        ai_level: Option<u32>,
        ai_aggression: Option<u32>,
        ballast: u32,
        restrictor: u32,
    }
    let ai_entries_req: Vec<ReqEntry> = body["ai_entries"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let c = x.get("car").and_then(|v| v.as_str()).filter(|s| safe_segment(s))?.to_string();
                    let s = x.get("skin").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && safe_segment(s));
                    let nm = x.get("name").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    let nat = x.get("nationality").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                    let lvl = x.get("ai_level").and_then(|v| v.as_u64()).map(|n| (n as u32).clamp(50, 100));
                    let agg = x.get("ai_aggression").and_then(|v| v.as_u64()).map(|n| (n as u32).clamp(0, 100));
                    let bal = x.get("ballast").and_then(|v| v.as_u64()).map(|n| (n as u32).min(500)).unwrap_or(0);
                    let res = x.get("restrictor").and_then(|v| v.as_u64()).map(|n| (n as u32).min(100)).unwrap_or(0);
                    Some(ReqEntry { car: c, skin: s, name: nm, nationality: nat, ai_level: lvl, ai_aggression: agg, ballast: bal, restrictor: res })
                })
                .collect()
        })
        .unwrap_or_default();
    let player_ballast = (body["player_ballast"].as_u64().unwrap_or(0) as u32).min(500);
    let player_restrictor = (body["player_restrictor"].as_u64().unwrap_or(0) as u32).min(100);
    let sequential_skins = body["sequential_skins"].as_bool().unwrap_or(false);
    let ai_count = (body["ai_count"].as_u64().unwrap_or(11) as usize).min(511);
    let ai_level_max = custom_fixed_ai_level
        .map(|v| v as f64)
        .unwrap_or_else(|| body["ai_level"].as_f64().unwrap_or(92.0).clamp(70.0, 100.0));
    let ai_level_min = custom_fixed_ai_level
        .map(|v| v as f64)
        .unwrap_or_else(|| body["ai_level_min"].as_f64().unwrap_or(ai_level_max).clamp(70.0, ai_level_max));
    let ai_level = ((ai_level_min + ai_level_max) * 0.5).round() as u32;
    let ai_aggression_max = body["ai_aggression"].as_f64().unwrap_or(30.0).clamp(0.0, 100.0);
    let ai_aggression_min = body["ai_aggression_min"].as_f64().unwrap_or(ai_aggression_max).clamp(0.0, ai_aggression_max);
    let ai_aggression = ((ai_aggression_min + ai_aggression_max) * 0.5).round() as u32;
    let race_laps = (body["laps"].as_u64().unwrap_or(5) as u32).clamp(1, 200);
    let start_pos_req = body["starting_position"].as_u64().map(|v| v as u32);
    let penalties = custom_fixed_penalties
        .unwrap_or_else(|| body["penalties"].as_bool().unwrap_or(mode == crate::weekend::QuickMode::Race));
    let jump_start_penalty = (body["jump_start_penalty"].as_u64().unwrap_or(0) as u32).min(2);
    let track_grip = body["track_grip"].as_u64().filter(|&v| (80..=100).contains(&v)).map(|v| v as u32);
    let wind_min = body["wind_min"].as_f64().map(|v| (v.round().clamp(0.0, 60.0)) as u32);
    let wind_max = body["wind_max"].as_f64().map(|v| (v.round().clamp(0.0, 60.0)) as u32);
    let wind_dir = body["wind_dir"].as_u64().map(|v| (v as u32) % 360);
    let extended_physics = if force_ext_phys { Some(true) } else { body["extended_physics"].as_bool() };
    let practice_min = (body["practice_min"].as_u64().unwrap_or(0) as u32).min(120);
    let quali_min = (body["quali_min"].as_u64().unwrap_or(0) as u32).min(120);
    let weather_id = body["weather_id"].as_str().unwrap_or("template").to_string();
    let hour = body["hour"].as_f64().unwrap_or(14.0).clamp(6.0, 20.0);
    let temp = (body["temp"].as_i64().unwrap_or(24) as i32).clamp(0, 45);

    if content::load_track(&paths.ac, &track_id, lay(&layout_id)).is_err() {
        bail!("track '{track_id}' is not installed");
    }
    if content::load_car(&paths.ac, &car_id).is_err() {
        bail!("car '{car_id}' is not installed");
    }
    let player_skins = content::skins(&paths.ac, &car_id);
    if player_skins.is_empty() {
        bail!("car '{car_id}' has no skins");
    }
    let player_skin = if !skin_req.is_empty() && player_skins.contains(&skin_req) {
        skin_req
    } else {
        player_skins[0].clone()
    };

    // Build opponent list limited by `ai_count` (sampling from pool without removing cars from user's list).
    let (tracks_cat, cars_cat) = cached(sh);
    let max_pitboxes = tracks_cat
        .iter()
        .find(|t| t.id == track_id)
        .and_then(|t| t.layouts.iter().find(|l| l.id == layout_id).or_else(|| t.layouts.first()))
        .and_then(|l| l.pitboxes)
        .unwrap_or(128) as usize;
    let mut effective_ai_count = ai_count.min(max_pitboxes.saturating_sub(1));
    if mode == crate::weekend::QuickMode::Drag {
        effective_ai_count = effective_ai_count.min(1).max(1);
    }
    if let Some(lim) = custom_ai_limit {
        effective_ai_count = effective_ai_count.min(lim);
    }

    let mut ai_entries = Vec::new();
    if matches!(mode, crate::weekend::QuickMode::Race | crate::weekend::QuickMode::Weekend | crate::weekend::QuickMode::TrackDay | crate::weekend::QuickMode::Drag) && effective_ai_count > 0 {
        let valid_cars: BTreeSet<&str> = cars_cat.iter().filter(|c| c.skins > 0).map(|c| c.id.as_str()).collect();
        let plain_req = |id: String| ReqEntry { car: id, skin: None, name: None, nationality: None, ai_level: None, ai_aggression: None, ballast: 0, restrictor: 0 };
        let mut pool: Vec<ReqEntry> = match ai_mode.as_str() {
            "same_car" => vec![plain_req(car_id.clone())],
            "cm_preset" => ai_entries_req
                .into_iter()
                .filter(|en| valid_cars.contains(en.car.as_str()))
                .collect(),
            "custom_pool" => ai_pool_req
                .into_iter()
                .filter(|id| valid_cars.contains(id.as_str()))
                .map(plain_req)
                .collect(),
            _ => {
                // same_class: match class + closest BHP/tags among installed non-variant cars
                let me = cars_cat.iter().find(|c| c.id == car_id);
                let my_class = me.map(|c| c.class.to_lowercase()).unwrap_or_default();
                let my_bhp = me.and_then(|c| c.bhp);
                let mut peers: Vec<&CarInfo> = cars_cat
                    .iter()
                    .filter(|c| c.skins > 0 && c.variant_of.is_none())
                    .filter(|c| my_class.is_empty() || c.class.to_lowercase() == my_class)
                    .filter(|c| match (my_bhp, c.bhp) {
                        (Some(a), Some(b)) if a > 0.0 => (b - a).abs() / a <= 0.25,
                        _ => true,
                    })
                    .collect();
                if peers.is_empty() {
                    peers = cars_cat.iter().filter(|c| c.skins > 0 && c.id == car_id).collect();
                }
                peers.into_iter().map(|c| plain_req(c.id.clone())).collect()
            }
        };
        if pool.is_empty() {
            pool.push(plain_req(car_id.clone()));
        } else if ai_mode != "same_car" {
            effective_ai_count = effective_ai_count.min(pool.len());
        }

        // Fisher-Yates shuffle with time-based LCG so each race samples a fresh subset from large pools.
        let seed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1337);
        let mut rng = career::Lcg::new(seed ^ 0x9E37_79B9_7F4A_7C15);
        if ai_shuffle {
            for i in (1..pool.len()).rev() {
                let j = (rng.next() as usize) % (i + 1);
                pool.swap(i, j);
            }
        }
        let mut names: Vec<&str> = QUICK_AI_NAMES.to_vec();
        for i in (1..names.len()).rev() {
            let j = (rng.next() as usize) % (i + 1);
            names.swap(i, j);
        }

        const QUICK_AI_COUNTRIES: &[&str] = &[
            "Brazil", "Italy", "Germany", "Great Britain", "France", "Japan", "United States",
            "Spain", "Netherlands", "Belgium", "Australia", "Canada", "Switzerland", "Austria",
            "Sweden", "Finland", "Denmark", "Norway", "Portugal", "Argentina", "Mexico", "Poland",
            "Czech Republic", "South Africa", "New Zealand", "Ireland", "Hungary", "Colombia",
            "Chile", "South Korea",
        ];

        let mut skin_cache: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut skin_seq: BTreeMap<String, usize> = BTreeMap::new();
        for i in 0..effective_ai_count {
            let entry = pool[i % pool.len()].clone();
            let skins = skin_cache.entry(entry.car.clone()).or_insert_with(|| content::skins(&paths.ac, &entry.car));
            let skin = match entry.skin {
                Some(s) if skins.contains(&s) => s,
                _ => {
                    if skins.is_empty() {
                        String::new()
                    } else if sequential_skins {
                        let k = skin_seq.entry(entry.car.clone()).or_insert(0);
                        let picked = skins[*k % skins.len()].clone();
                        *k += 1;
                        picked
                    } else {
                        skins[(i + 1) % skins.len()].clone()
                    }
                }
            };
            // Sample AI level & aggression within the configured [min, max] range when entry is Auto.
            let lvl = entry.ai_level.unwrap_or_else(|| {
                let u = (rng.next() % 10001) as f64 / 10000.0;
                (ai_level_min + (ai_level_max - ai_level_min) * u).round().clamp(70.0, 100.0) as u32
            });
            let aggr = entry.ai_aggression.unwrap_or_else(|| {
                let u = (rng.next() % 10001) as f64 / 10000.0;
                (ai_aggression_min + (ai_aggression_max - ai_aggression_min) * u).round().clamp(0.0, 100.0) as u32
            });
            let name = entry.name.unwrap_or_else(|| {
                if i < names.len() { names[i].to_string() } else { format!("Driver #{}", i + 1) }
            });
            let is_random_nat = |s: &str| {
                let l = s.trim().to_lowercase();
                l.is_empty() || l == "random" || l == "randômico" || l == "randomico" || l == "aleatório" || l == "aleatorio"
            };
            let nationality = match entry.nationality.as_deref() {
                Some(nat) if !is_random_nat(nat) => nat.trim().to_string(),
                _ => QUICK_AI_COUNTRIES[(rng.next() as usize) % QUICK_AI_COUNTRIES.len()].to_string(),
            };
            ai_entries.push(crate::weekend::AiEntry {
                model: entry.car,
                skin,
                name,
                nationality,
                ballast: entry.ballast,
                restrictor: entry.restrictor,
                level: lvl,
                aggression: Some(aggr),
            });
        }
    }

    let tpl = play::load_template(&paths.docs, None)?;
    let total_cars = (1 + ai_entries.len()) as u32;
    let starting_position = if mode == crate::weekend::QuickMode::Race {
        match start_pos_req {
            Some(0) => {
                let seed = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(42);
                let mut rng = career::Lcg::new(seed ^ 0x517C_C1B7_2722_0A95);
                Some(((rng.next() as u32) % total_cars.max(1)) + 1)
            }
            Some(p) => Some(p.clamp(1, total_cars.max(1))),
            None => None,
        }
    } else {
        None
    };
    let spec = crate::weekend::QuickRaceSpec {
        mode,
        custom_mode,
        custom_spawn_set,
        drag_matches,
        track: track_id,
        layout: layout_id,
        player_car: car_id,
        player_skin,
        player_name: driver_name,
        player_ballast,
        player_restrictor,
        ai: ai_entries,
        ai_level,
        ai_aggression,
        practice_min,
        quali_min,
        race_laps,
        starting_position,
        penalties,
        jump_start_penalty,
        track_grip,
        wind_min,
        wind_max,
        wind_dir,
        extended_physics,
    };
    let mut ini = crate::weekend::build_quick_race_ini(&tpl, &spec);

    if weather_id != "template" {
        let data = play::load_data()?;
        let found = data
            .weather
            .dry
            .iter()
            .chain(data.weather.wet.iter())
            .find(|w| w.id == weather_id);
        if let Some(wt) = found {
            let rain = data.weather.wet.iter().any(|w| w.id == wt.id);
            let cond = weather::Conditions {
                id: wt.id.clone(),
                label: wt.label.clone(),
                name: wt.name.clone(),
                cm_type: wt.cm_type,
                rain,
                ambient: temp,
                road: (temp + wt.road_adj).clamp(-5, 65),
                hour,
                wind_dir: wind_dir.unwrap_or(120),
                wind_min: wind_min.unwrap_or(2),
                wind_max: wind_max.unwrap_or(if rain { 14 } else { 8 }),
            };
            weather::apply(&mut ini, &cond);
        }
    }
    if body.get("assists").is_some() {
        let _ = write_assists_from_value(&paths.docs, &body["assists"]);
    }

    {
        let mut st = sh.play.lock().unwrap();
        if st.state == "running" {
            bail!("a session is already running");
        }
        *st = PlayStatus {
            state: "running".into(),
            message: "Assetto Corsa is starting. Enjoy your session!".into(),
            outcome: None,
            quick: true,
        };
    }

    play::backup_race_ini(&paths.docs);
    launch::write_race_ini(&paths.docs, &ini.render())?;
    let ini_text = ini.render();
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        let res = (|| -> Result<()> {
            if !crate::steam::ready() {
                set_msg(&sh2, "Starting Steam... sign in if it asks.");
                crate::steam::ensure_ready()?;
                set_msg(&sh2, "Assetto Corsa is starting. Enjoy your session!");
            }
            if let Some(mut child) = launch::launch(&launch::Via::Acs, &paths.ac, &ini_text)? {
                crate::shell::set_racing(true);
                let waited = child.wait();
                crate::shell::set_racing(false);
                waited?;
            }
            Ok(())
        })();
        let mut st = sh2.play.lock().unwrap();
        match res {
            Ok(()) => {
                st.state = "idle".into();
                st.message.clear();
                st.outcome = None;
                st.quick = false;
            }
            Err(e) => {
                st.state = "error".into();
                st.message = format!("{e:#}");
                st.outcome = None;
            }
        }
    });

    Ok(json!({ "ok": true, "grid": 1 + spec.ai.len() }))
}

/// Stop using an old career_data.json (a full copy of the series data exported by an earlier
/// version keeps its old defaults forever): it is renamed, not deleted.
fn api_data_reset() -> Result<Value> {
    let p = play::exe_dir().join("career_data.json");
    if p.exists() {
        std::fs::rename(&p, play::exe_dir().join("career_data.json.old"))?;
    }
    Ok(json!({"ok": true}))
}

fn api_validate(sh: &Arc<Shared>) -> Result<Value> {
    let paths = sh.paths.lock().unwrap().clone();
    let data = play::load_data()?;
    let problems = play::validate(&paths.ac, &data);
    Ok(json!({ "problems": problems }))
}

fn api_paths_check(body: &Value) -> Result<Value> {
    let ac = PathBuf::from(body["ac"].as_str().unwrap_or(""));
    let docs = PathBuf::from(body["docs"].as_str().unwrap_or(""));
    Ok(json!(play::check_paths(&ac, &docs)))
}

fn resolve_cached_model(
    sh: &Arc<Shared>,
    ac: &Path,
    id: &str,
    skin: &str,
    allow_encrypted: bool,
) -> Result<(Arc<Vec<u8>>, Arc<BTreeMap<String, Vec<u8>>>, bool)> {
    let skin_independent = crate::kn5::car_skin_is_independent(ac, id, skin);
    if allow_encrypted {
        let build_skin = if skin_independent { "" } else { skin };
        let built = crate::kn5::build_showroom_car_opts(ac, id, build_skin, true)?;
        return Ok((Arc::new(built.payload), Arc::new(built.textures), skin_independent));
    }
    let cache_key = if skin_independent { id.to_string() } else { format!("{id}\0{skin}") };
    let fp = crate::kn5::car_source_fingerprint(ac, id, skin, skin_independent);

    // 1. RAM LRU hit
    {
        let mut guard = sh.model_cache.lock().unwrap();
        if let Some(pos) = guard.iter().position(|e| e.cache_key == cache_key && e.fingerprint == fp) {
            let entry = guard.remove(pos);
            let res = (entry.payload.clone(), entry.base_textures.clone(), entry.skin_independent);
            guard.push(entry);
            return Ok(res);
        }
    }

    // 2. On-disk mini cache hit
    if let Some((payload, textures)) = crate::kn5::load_disk_cache(&cache_key, fp) {
        let p_arc = Arc::new(payload);
        let t_arc = Arc::new(textures);
        let mut guard = sh.model_cache.lock().unwrap();
        guard.retain(|e| e.cache_key != cache_key);
        if guard.len() >= RAM_MODEL_CACHE_MAX {
            guard.remove(0);
        }
        guard.push(CachedModel3d {
            cache_key,
            fingerprint: fp,
            skin_independent,
            payload: p_arc.clone(),
            base_textures: t_arc.clone(),
        });
        return Ok((p_arc, t_arc, skin_independent));
    }

    // 3. Fresh parse from KN5 (+ background save to disk mini cache)
    let build_skin = if skin_independent { "" } else { skin };
    let built = crate::kn5::build_showroom_car_opts(ac, id, build_skin, false)?;
    let p_arc = Arc::new(built.payload);
    let t_arc = Arc::new(built.textures);

    {
        let p_bg = p_arc.clone();
        let t_bg = t_arc.clone();
        let k_bg = cache_key.clone();
        std::thread::spawn(move || {
            crate::kn5::save_disk_cache(&k_bg, fp, &p_bg, &t_bg);
        });
    }

    let mut guard = sh.model_cache.lock().unwrap();
    guard.retain(|e| e.cache_key != cache_key);
    if guard.len() >= RAM_MODEL_CACHE_MAX {
        guard.remove(0);
    }
    guard.push(CachedModel3d {
        cache_key,
        fingerprint: fp,
        skin_independent,
        payload: p_arc.clone(),
        base_textures: t_arc.clone(),
    });
    Ok((p_arc, t_arc, skin_independent))
}

/// Returns the 3D showroom car. With `bundle=1`, packs geometry + ALL textures into ONE binary response.
fn api_car_model3d(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Resp {
    let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
    let skin = query.get("skin").map(|s| s.as_str()).unwrap_or("");
    let want_bundle = query.get("bundle").map(|s| s == "1").unwrap_or(false);
    let force_3d = query.get("force3d").map(|s| s == "1").unwrap_or(false);
    if !safe_segment(id) || (!skin.is_empty() && !safe_segment(skin)) {
        return Resp::err(400, "invalid car or skin id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    match resolve_cached_model(sh, &ac, id, skin, force_3d) {
        Ok((payload, base_textures, skin_independent)) => {
            if want_bundle {
                let packed = if skin_independent && !skin.is_empty() {
                    let overrides = crate::kn5::skin_overrides_map(&ac, id, skin, &base_textures);
                    if overrides.is_empty() {
                        crate::kn5::pack_model_and_textures(&payload, &base_textures, true)
                    } else {
                        let mut merged = (*base_textures).clone();
                        for (k, v) in overrides {
                            merged.insert(k, v);
                        }
                        crate::kn5::pack_model_and_textures(&payload, &merged, true)
                    }
                } else {
                    crate::kn5::pack_model_and_textures(&payload, &base_textures, skin_independent)
                };
                Resp { status: 200, ctype: "application/octet-stream", body: packed }
            } else {
                Resp { status: 200, ctype: "application/octet-stream", body: (*payload).clone() }
            }
        }
        Err(e) => {
            let msg = format!("{e:#}");
            if msg.contains(crate::kn5::ENCRYPTED_3D_SENTINEL) {
                Resp { status: 422, ctype: "text/plain; charset=utf-8", body: b"encrypted".to_vec() }
            } else {
                Resp::err(404, &msg)
            }
        }
    }
}

/// Fast skin swap: returns ONLY the textures that changed between `prev` and `skin` on the same car.
fn api_car_skin_delta(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Resp {
    let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
    let skin = query.get("skin").map(|s| s.as_str()).unwrap_or("");
    let prev = query.get("prev").map(|s| s.as_str()).unwrap_or("");
    let force_3d = query.get("force3d").map(|s| s == "1").unwrap_or(false);
    if !safe_segment(id)
        || (!skin.is_empty() && !safe_segment(skin))
        || (!prev.is_empty() && !safe_segment(prev))
    {
        return Resp::err(400, "invalid car or skin id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    if !crate::kn5::car_skin_is_independent(&ac, id, skin)
        || !crate::kn5::car_skin_is_independent(&ac, id, prev)
    {
        return Resp::err(409, "skin has ext_config overrides; reload full model");
    }
    match resolve_cached_model(sh, &ac, id, skin, force_3d) {
        Ok((_, base_textures, true)) => {
            let delta = crate::kn5::skin_delta_textures(&ac, id, prev, skin, &base_textures);
            let packed = crate::kn5::pack_tex_bundle(&delta);
            Resp { status: 200, ctype: "application/octet-stream", body: packed }
        }
        Ok(_) => Resp::err(409, "skin not independent"),
        Err(e) => Resp::err(404, &format!("{e:#}")),
    }
}

fn api_car_tex(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Resp {
    let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
    let skin = query.get("skin").map(|s| s.as_str()).unwrap_or("");
    let name = query.get("name").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    if !safe_segment(id) || (!skin.is_empty() && !safe_segment(skin)) || name.is_empty() {
        return Resp::err(400, "invalid texture request");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let bytes = resolve_cached_model(sh, &ac, id, skin, false).ok().and_then(|(_, base, indep)| {
        if indep && !skin.is_empty() {
            let ov = crate::kn5::skin_overrides_map(&ac, id, skin, &base);
            if let Some(b) = ov.get(&name) {
                return Some(b.clone());
            }
        }
        base.get(&name).cloned()
    });
    let Some(bytes) = bytes else {
        return Resp::err(404, "texture not found");
    };
    let ctype = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else if bytes.starts_with(b"\xFF\xD8\xFF") {
        "image/jpeg"
    } else if bytes.starts_with(b"BM") {
        "image/bmp"
    } else {
        "application/octet-stream"
    };
    Resp { status: 200, ctype, body: bytes }
}

fn api_showroom_env(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Resp {
    let name = query.get("name").map(|s| s.as_str()).unwrap_or("parking");
    if !matches!(name, "parking" | "hangar" | "beach") {
        return Resp::err(400, "invalid showroom env");
    }
    if let Some(hit) = sh.env_cache.lock().unwrap().get(name).cloned() {
        return Resp { status: 200, ctype: "application/octet-stream", body: (*hit).clone() };
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    match crate::kn5::load_showroom_hdri(&ac, name) {
        Ok(bytes) => {
            let arc = Arc::new(bytes);
            sh.env_cache.lock().unwrap().insert(name.to_string(), arc.clone());
            Resp { status: 200, ctype: "application/octet-stream", body: (*arc).clone() }
        }
        Err(e) => Resp::err(404, &format!("{e:#}")),
    }
}

fn api_cache3d_stats() -> Result<Value> {
    let (files, bytes) = crate::kn5::cache3d_stats();
    Ok(json!({ "files": files, "bytes": bytes }))
}

fn api_cache3d_clear(sh: &Arc<Shared>) -> Result<Value> {
    sh.model_cache.lock().unwrap().clear();
    sh.env_cache.lock().unwrap().clear();
    crate::kn5::clear_disk_cache()?;
    Ok(json!({ "ok": true, "files": 0, "bytes": 0 }))
}

fn api_rate_car(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let rating = body["rating"].as_u64().unwrap_or(0).min(5) as u8;
    let mut cfg = play::load_config();
    if rating == 0 {
        cfg.car_ratings.remove(id);
    } else {
        cfg.car_ratings.insert(id.to_string(), rating);
    }
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true, "car_ratings": cfg.car_ratings }))
}

fn win_path_str(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

fn is_cm_centrale_exe(p: &Path) -> bool {
    if p.file_name()
        .and_then(|s| s.to_str())
        .map(|n| n.to_ascii_lowercase().contains("centrale"))
        .unwrap_or(false)
    {
        return true;
    }
    // Check PE version resource tail (last 128 KB) for UTF-16LE "Centrale Edition"
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return false };
    let start = len.saturating_sub(131_072);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let mut tail = Vec::new();
    if f.read_to_end(&mut tail).is_err() {
        return false;
    }
    let needle = b"C\0e\0n\0t\0r\0a\0l\0e\0 \0E\0d\0i\0t\0i\0o\0n\0";
    tail.windows(needle.len()).any(|w| w == needle)
}

/// Returns `(standard_or_any_cm, centrale_edition_cm)`.
fn find_cm_executables(ac: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.is_file() {
            return;
        }
        let s = win_path_str(&p).to_ascii_lowercase();
        if !candidates.iter().any(|x| win_path_str(x).to_ascii_lowercase() == s) {
            candidates.push(p);
        }
    };

    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Classes\acmanager\shell\open\command") {
            if let Ok(cmd) = key.get_value::<String, _>("") {
                let exe = if let Some(rest) = cmd.trim().strip_prefix('"') {
                    rest.split('"').next().unwrap_or("")
                } else {
                    cmd.split_whitespace().next().unwrap_or("")
                };
                push_unique(PathBuf::from(exe));
            }
        }
    }

    let mut scan_dir = |dir: &Path| {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let Some(name) = p.file_name().and_then(|s| s.to_str()) else { continue };
                let l = name.to_ascii_lowercase();
                if l.ends_with(".exe") && (l.contains("content manager") || l.contains("centrale")) {
                    push_unique(p);
                }
            }
        }
    };

    scan_dir(ac);
    if let Ok(home) = std::env::var("USERPROFILE") {
        let desk = PathBuf::from(&home).join("Desktop");
        scan_dir(&desk);
        if let Ok(rd) = std::fs::read_dir(&desk) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(n) = p.file_name().and_then(|s| s.to_str()) {
                        let l = n.to_ascii_lowercase();
                        if l.contains("content manager") || l.contains("centrale") {
                            scan_dir(&p);
                        }
                    }
                }
            }
        }
    }

    let mut cm_std: Option<PathBuf> = None;
    let mut cm_centrale: Option<PathBuf> = None;
    for p in candidates {
        if is_cm_centrale_exe(&p) {
            if cm_centrale.is_none() {
                cm_centrale = Some(p);
            }
        } else if cm_std.is_none() {
            cm_std = Some(p);
        }
    }
    if cm_std.is_none() {
        cm_std = cm_centrale.clone();
    }
    (cm_std, cm_centrale)
}

fn find_content_manager(ac: &Path) -> Option<PathBuf> {
    find_cm_executables(ac).0
}

fn api_car_primary_skin(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    let skin = body["skin"].as_str().unwrap_or("").trim();
    if !safe_segment(id) || (!skin.is_empty() && !safe_segment(skin)) {
        bail!("invalid car or skin id");
    }
    let mut cfg = play::load_config();
    if skin.is_empty() {
        cfg.primary_skins.remove(id);
    } else {
        cfg.primary_skins.insert(id.to_string(), skin.to_string());
    }
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true, "primary_skins": cfg.primary_skins }))
}

fn is_track_skin_meta_file(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "ui_track_skin.json"
            | "ui_skin.json"
            | "ext_config.ini"
            | "preview.png"
            | "preview.jpg"
            | "preview.jpeg"
            | "cm_skins_active.json"
    )
}

fn find_track_skin_preview(skin_dir: &Path) -> Option<PathBuf> {
    let Ok(rd) = std::fs::read_dir(skin_dir) else { return None };
    let mut best: Option<(u8, PathBuf)> = None;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let low = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let prio = match low.as_str() {
            "preview.png" => 1,
            "preview.jpg" => 2,
            "preview.jpeg" => 3,
            _ => continue,
        };
        if best.as_ref().map(|(b, _)| prio < *b).unwrap_or(true) {
            best = Some((prio, p));
        }
    }
    best.map(|(_, p)| p)
}

fn track_skin_preview(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Resp {
    let track = query.get("track").map(|s| s.trim()).unwrap_or("");
    let skin = query.get("skin").map(|s| s.trim()).unwrap_or("");
    if !safe_segment(track) || !safe_segment(skin) {
        return Resp::err(404, "bad path");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let dir = ac.join("content/tracks").join(track).join("skins/cm_skins").join(skin);
    let Some(p) = find_track_skin_preview(&dir) else {
        return Resp::err(404, "no preview");
    };
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("png");
    let ctype = brand_icon_ctype(ext);
    match std::fs::read(&p) {
        Ok(bytes) => Resp { status: 200, ctype, body: bytes },
        Err(_) => Resp::err(404, "no preview"),
    }
}

fn read_active_track_skins(default_dir: &Path) -> Vec<String> {
    let p = default_dir.join("cm_skins_active.json");
    let Ok(txt) = std::fs::read_to_string(&p) else { return Vec::new() };
    serde_json::from_str::<Vec<String>>(&txt).unwrap_or_default()
}

fn remove_skin_files_from_default(src_skin_dir: &Path, default_dir: &Path, rel: &Path) {
    let cur_src = if rel.as_os_str().is_empty() { src_skin_dir.to_path_buf() } else { src_skin_dir.join(rel) };
    let Ok(rd) = std::fs::read_dir(&cur_src) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        let fname = entry.file_name();
        let fname_s = fname.to_string_lossy();
        let sub_rel = if rel.as_os_str().is_empty() { PathBuf::from(&fname) } else { rel.join(&fname) };
        if p.is_dir() {
            remove_skin_files_from_default(src_skin_dir, default_dir, &sub_rel);
            let dst_sub = default_dir.join(&sub_rel);
            let _ = std::fs::remove_dir(&dst_sub); // succeeds only if empty
        } else if p.is_file() && !is_track_skin_meta_file(&fname_s) {
            let dst_file = default_dir.join(&sub_rel);
            if dst_file.is_file() {
                let _ = std::fs::remove_file(&dst_file);
            }
        }
    }
}

fn copy_skin_files_to_default(src_skin_dir: &Path, default_dir: &Path, rel: &Path) -> Result<()> {
    let cur_src = if rel.as_os_str().is_empty() { src_skin_dir.to_path_buf() } else { src_skin_dir.join(rel) };
    let Ok(rd) = std::fs::read_dir(&cur_src) else { return Ok(()) };
    for entry in rd.flatten() {
        let p = entry.path();
        let fname = entry.file_name();
        let fname_s = fname.to_string_lossy();
        let sub_rel = if rel.as_os_str().is_empty() { PathBuf::from(&fname) } else { rel.join(&fname) };
        if p.is_dir() {
            std::fs::create_dir_all(default_dir.join(&sub_rel))?;
            copy_skin_files_to_default(src_skin_dir, default_dir, &sub_rel)?;
        } else if p.is_file() && !is_track_skin_meta_file(&fname_s) {
            let dst_file = default_dir.join(&sub_rel);
            if let Some(parent) = dst_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&p, &dst_file)?;
        }
    }
    Ok(())
}

/// Applies zero, one, or multiple CM track skins in order, syncing `skins/default/cm_skins_active.json`
/// identically to Content Manager while preserving any track-native files in `skins/default/`.
/// `ext_config.ini` is intentionally not copied to `skins/default/` because CSP reads
/// `skins/cm_skins/<skin>/ext_config.ini` for every active entry in `cm_skins_active.json`.
fn apply_track_skins_on_disk(ac: &Path, track_id: &str, skin_ids: &[String]) -> Result<Vec<String>> {
    if !safe_segment(track_id) {
        bail!("invalid track id");
    }
    let skins_root = ac.join("content").join("tracks").join(track_id).join("skins");
    let cm_skins_dir = skins_root.join("cm_skins");
    let default_dir = skins_root.join("default");

    // Deduplicate and validate requested skins (preserving selection order).
    let mut clean: Vec<String> = Vec::new();
    for raw in skin_ids {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        if !safe_segment(s) {
            bail!("invalid skin id: {s}");
        }
        if !cm_skins_dir.join(s).is_dir() {
            bail!("track skin not found: {s}");
        }
        if !clean.iter().any(|x| x.eq_ignore_ascii_case(s)) {
            clean.push(s.to_string());
        }
    }

    // Remove only files previously deployed by cm_skins so any track-native files in skins/default stay intact.
    let prev_active = read_active_track_skins(&default_dir);
    for prev in &prev_active {
        if safe_segment(prev) {
            let prev_dir = cm_skins_dir.join(prev);
            if prev_dir.is_dir() {
                remove_skin_files_from_default(&prev_dir, &default_dir, Path::new(""));
            }
        }
    }

    let active_json = default_dir.join("cm_skins_active.json");
    if clean.is_empty() {
        if default_dir.is_dir() {
            std::fs::write(&active_json, "[]")?;
        }
        return Ok(Vec::new());
    }

    std::fs::create_dir_all(&default_dir)?;
    for sid in &clean {
        copy_skin_files_to_default(&cm_skins_dir.join(sid), &default_dir, Path::new(""))?;
    }
    std::fs::write(&active_json, serde_json::to_string_pretty(&clean)?)?;
    Ok(clean)
}

fn api_track_skins(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Result<Value> {
    let id = query.get("id").map(|s| s.trim()).unwrap_or("");
    if !safe_segment(id) {
        bail!("invalid track id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let skins_root = ac.join("content").join("tracks").join(id).join("skins");
    let cm_skins_dir = skins_root.join("cm_skins");
    let default_dir = skins_root.join("default");

    let mut skins: Vec<(String, String, bool)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&cm_skins_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let sid = entry.file_name().to_string_lossy().to_string();
            if !safe_segment(&sid) {
                continue;
            }
            let mut label = sid.clone();
            let ui_p = p.join("ui_track_skin.json");
            if let Ok(txt) = std::fs::read_to_string(&ui_p) {
                if let Ok(v) = content::parse_lenient(&txt) {
                    if let Some(nm) = v.get("name").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                        label = nm.to_string();
                    }
                }
            }
            let has_preview = find_track_skin_preview(&p).is_some();
            skins.push((sid, label, has_preview));
        }
    }
    skins.sort_by(|a, b| catalog::cm_cmp(&a.1, &b.1));
    let mut active_list: Vec<String> = Vec::new();
    for raw in read_active_track_skins(&default_dir) {
        if let Some((canon, _, _)) = skins.iter().find(|(sid, _, _)| sid.eq_ignore_ascii_case(&raw)) {
            if !active_list.iter().any(|x| x == canon) {
                active_list.push(canon.clone());
            }
        }
    }

    let items: Vec<Value> = skins
        .into_iter()
        .map(|(sid, name, has_preview)| json!({ "id": sid, "name": name, "has_preview": has_preview }))
        .collect();
    Ok(json!({ "skins": items, "active": active_list }))
}

fn api_track_skin_apply(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    let req_skins: Vec<String> = if let Some(arr) = body.get("skins").and_then(|v| v.as_array()) {
        arr.iter()
            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .collect()
    } else if let Some(one) = body.get("skin").and_then(|v| v.as_str()).map(str::trim) {
        if one.is_empty() { Vec::new() } else { vec![one.to_string()] }
    } else {
        Vec::new()
    };
    let ac = sh.paths.lock().unwrap().ac.clone();
    let active = apply_track_skins_on_disk(&ac, id, &req_skins)?;
    Ok(json!({ "ok": true, "active": active }))
}

fn save_custom_mode_settings_on_disk(
    docs: &Path,
    mode_id: &str,
    updates: &[(String, String, String)],
) -> Result<()> {
    if !safe_segment(mode_id) {
        bail!("invalid custom mode id");
    }
    let path = catalog::custom_mode_settings_path(docs, mode_id);
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut ini = crate::ini::Ini::parse(&existing);
    for (section, key, val) in updates {
        let sec = section.trim();
        let k = key.trim();
        if sec.is_empty() || k.is_empty() || sec.contains('\n') || k.contains('\n') || val.contains('\n') {
            continue;
        }
        ini.set(sec, k, val.trim());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, ini.render())?;
    Ok(())
}

fn api_custom_mode_settings_save(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let mode_id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(mode_id) {
        bail!("invalid custom mode id");
    }
    let mut updates: Vec<(String, String, String)> = Vec::new();
    if let Some(arr) = body["values"].as_array() {
        for item in arr {
            let sec = item["section"].as_str().unwrap_or("SETTINGS").to_string();
            let key = item["key"].as_str().unwrap_or("").to_string();
            let val = item["value"].as_str().map(|s| s.to_string()).unwrap_or_else(|| {
                if let Some(b) = item["value"].as_bool() {
                    if b { "1".into() } else { "0".into() }
                } else if let Some(n) = item["value"].as_f64() {
                    format!("{n}")
                } else {
                    String::new()
                }
            });
            if !key.is_empty() {
                updates.push((sec, key, val));
            }
        }
    } else if let Some(key) = body["key"].as_str() {
        let sec = body["section"].as_str().unwrap_or("SETTINGS").to_string();
        let val = body["value"].as_str().unwrap_or("").to_string();
        updates.push((sec, key.to_string(), val));
    }
    let docs = sh.paths.lock().unwrap().docs.clone();
    save_custom_mode_settings_on_disk(&docs, mode_id, &updates)?;
    Ok(json!({ "ok": true }))
}

fn api_track_last_layout(body: &Value) -> Result<Value> {
    let track = body["track"].as_str().unwrap_or("").trim();
    let layout = body["layout"].as_str().unwrap_or("").trim();
    if !safe_segment(track) || (!layout.is_empty() && !safe_segment(layout)) {
        bail!("invalid track or layout id");
    }
    let mut cfg = play::load_config();
    cfg.last_track_layouts.insert(track.to_string(), layout.to_string());
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true, "last_track_layouts": cfg.last_track_layouts }))
}

fn api_car_transfer_brand(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    let brand = body["brand"].as_str().unwrap_or("").trim();
    if !safe_segment(id) || brand.is_empty() {
        bail!("invalid car id or brand");
    }
    let mut cfg = play::load_config();
    cfg.brand_overrides.insert(id.to_string(), brand.to_string());
    play::save_config(&cfg)?;

    // Also update ui_car.json's brand field so Content Manager & future scans match cleanly.
    let ac = sh.paths.lock().unwrap().ac.clone();
    let ui_path = ac.join("content").join("cars").join(id).join("ui").join("ui_car.json");
    if let Ok(text) = std::fs::read_to_string(&ui_path) {
        if let Ok(mut v) = content::parse_lenient(&text) {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("brand".to_string(), json!(brand));
                if let Ok(pretty) = serde_json::to_string_pretty(&v) {
                    let _ = std::fs::write(&ui_path, pretty);
                }
            }
        }
    }
    *sh.cache.lock().unwrap() = None;
    Ok(json!({ "ok": true, "brand": brand }))
}

fn api_car_force_2d(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let force_2d = body["force_2d"].as_bool().unwrap_or(true);
    let is_encrypted = body["is_encrypted"].as_bool().unwrap_or(false);
    let mut cfg = play::load_config();
    if force_2d {
        cfg.force_3d_cars.retain(|x| x != id);
        if !is_encrypted && !cfg.force_2d_cars.iter().any(|x| x == id) {
            cfg.force_2d_cars.push(id.to_string());
        }
    } else {
        cfg.force_2d_cars.retain(|x| x != id);
        if is_encrypted && !cfg.force_3d_cars.iter().any(|x| x == id) {
            cfg.force_3d_cars.push(id.to_string());
        }
    }
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true, "force_2d_cars": cfg.force_2d_cars, "force_3d_cars": cfg.force_3d_cars }))
}

fn api_car_hidden(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let hide = body["hidden"].as_bool().unwrap_or(true);
    let is_traffic = body["is_traffic"].as_bool().unwrap_or(false);
    let mut cfg = play::load_config();
    if hide {
        cfg.unhidden_cars.retain(|x| x != id);
        if !is_traffic && !cfg.hidden_cars.iter().any(|x| x == id) {
            cfg.hidden_cars.push(id.to_string());
        }
    } else {
        cfg.hidden_cars.retain(|x| x != id);
        if is_traffic && !cfg.unhidden_cars.iter().any(|x| x == id) {
            cfg.unhidden_cars.push(id.to_string());
        }
    }
    play::save_config(&cfg)?;
    Ok(json!({ "ok": true, "hidden_cars": cfg.hidden_cars, "unhidden_cars": cfg.unhidden_cars }))
}

fn api_car_nation_popular(body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let country = body["country"].as_str().unwrap_or("Brazil").trim();
    if country.is_empty() || country.len() > 64 {
        bail!("invalid country");
    }
    let include = body["include"].as_bool().unwrap_or(true);
    let mut cfg = play::load_config();
    let add_list = cfg.nation_popular_add.entry(country.to_string()).or_default();
    let rem_list = cfg.nation_popular_remove.entry(country.to_string()).or_default();
    if include {
        rem_list.retain(|x| x != id);
        if !add_list.iter().any(|x| x == id) {
            add_list.push(id.to_string());
        }
    } else {
        add_list.retain(|x| x != id);
        if !rem_list.iter().any(|x| x == id) {
            rem_list.push(id.to_string());
        }
    }
    cfg.nation_popular_add.retain(|_, v| !v.is_empty());
    cfg.nation_popular_remove.retain(|_, v| !v.is_empty());
    play::save_config(&cfg)?;
    Ok(json!({
        "ok": true,
        "nation_popular_add": cfg.nation_popular_add,
        "nation_popular_remove": cfg.nation_popular_remove
    }))
}

fn api_open_car_folder(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let sub = body["sub"].as_str().unwrap_or("").trim();
    let paths = sh.paths.lock().unwrap().clone();
    let dir = match sub {
        "skins" => paths.ac.join("content").join("cars").join(id).join("skins"),
        "extension" => paths.ac.join("content").join("cars").join(id).join("extension"),
        "setups" => {
            let p = paths.docs.join("setups").join(id);
            let _ = std::fs::create_dir_all(&p);
            p
        }
        _ => paths.ac.join("content").join("cars").join(id),
    };
    if !dir.is_dir() {
        bail!("folder not found: {}", dir.display());
    }
    #[cfg(windows)]
    {
        // explorer.exe falls back to Documents if the path contains forward slashes (`/`).
        let clean = win_path_str(&dir);
        std::process::Command::new("explorer.exe").arg(clean).spawn()?;
    }
    Ok(json!({ "ok": true }))
}

fn api_open_track_folder(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid track id");
    }
    let sub = body["sub"].as_str().unwrap_or("").trim();
    let paths = sh.paths.lock().unwrap().clone();
    let root = paths.ac.join("content").join("tracks").join(id);
    if !root.is_dir() {
        bail!("folder not found: {}", root.display());
    }
    let dir = match sub {
        "skins" => {
            let cm = root.join("skins").join("cm_skins");
            let sk = root.join("skins");
            if cm.is_dir() {
                cm
            } else if sk.is_dir() {
                sk
            } else {
                root.clone()
            }
        }
        "extension" => {
            let ext = root.join("extension");
            if ext.is_dir() { ext } else { root.clone() }
        }
        _ => root.clone(),
    };
    #[cfg(windows)]
    {
        let clean = win_path_str(&dir);
        std::process::Command::new("explorer.exe").arg(clean).spawn()?;
    }
    Ok(json!({ "ok": true }))
}

fn api_open_cm_showroom(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let edition = body["edition"].as_str().unwrap_or("standard").trim();
    let ac = sh.paths.lock().unwrap().ac.clone();
    let (cm_std, cm_centrale) = find_cm_executables(&ac);
    let cm = if edition == "centrale" {
        cm_centrale.ok_or_else(|| anyhow!("Content Manager Centrale Edition not found"))?
    } else {
        cm_std.ok_or_else(|| anyhow!("Content Manager not found"))?
    };
    let car_dir = ac.join("content").join("cars").join(id);
    let kn5 = crate::kn5::find_primary_kn5(&car_dir)?;
    #[cfg(windows)]
    {
        std::process::Command::new(&cm)
            .arg(win_path_str(&kn5))
            .current_dir(cm.parent().unwrap_or(&ac))
            .spawn()?;
    }
    Ok(json!({ "ok": true }))
}

fn api_open_cm(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    let skin = body["skin"].as_str().unwrap_or("").trim();
    let mode = body["mode"].as_str().unwrap_or("content").trim();
    if !safe_segment(id) || (!skin.is_empty() && !safe_segment(skin)) {
        bail!("invalid car or skin id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let cm = find_content_manager(&ac).ok_or_else(|| anyhow!("Content Manager not found"))?;
    #[cfg(windows)]
    {
        if mode == "preview" {
            let mut uri = format!("acmanager://tool/update-car-preview?car={id}");
            if !skin.is_empty() {
                uri.push_str(&format!("&skin={skin}"));
            }
            std::process::Command::new(&cm)
                .arg(&uri)
                .current_dir(cm.parent().unwrap_or(&ac))
                .spawn()?;
            return Ok(json!({ "ok": true, "mode": "preview" }));
        }
        // Copy car id to clipboard so user can jump straight to it in CM's Content > Cars search.
        use std::os::windows::process::CommandExt;
        if let Ok(mut clip) = std::process::Command::new("clip.exe")
            .stdin(std::process::Stdio::piped())
            .creation_flags(0x0800_0000)
            .spawn()
        {
            if let Some(mut stdin) = clip.stdin.take() {
                let _ = stdin.write_all(id.as_bytes());
            }
            let _ = clip.wait();
        }
        std::process::Command::new(&cm)
            .arg("acmanager://launch")
            .current_dir(cm.parent().unwrap_or(&ac))
            .spawn()?;
    }
    Ok(json!({ "ok": true, "mode": "content", "copied_id": id }))
}

fn api_car_details_get(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Result<Value> {
    let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let car_dir = ac.join("content").join("cars").join(id);
    let ui_path = car_dir.join("ui").join("ui_car.json");
    let text = std::fs::read_to_string(&ui_path).unwrap_or_else(|_| "{}".into());
    let v = content::parse_lenient(&text).unwrap_or_else(|_| json!({}));
    Ok(json!({
        "id": id,
        "folder": win_path_str(&car_dir),
        "name": v["name"].as_str().unwrap_or(id),
        "brand": v["brand"].as_str().unwrap_or(""),
        "country": v["country"].as_str().unwrap_or(""),
        "year": v["year"],
        "class": v["class"].as_str().unwrap_or(""),
        "author": v["author"].as_str().unwrap_or(""),
        "description": v["description"].as_str().unwrap_or(""),
        "tags": v["tags"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default(),
        "specs": v["specs"],
        "torqueCurve": v["torqueCurve"],
        "powerCurve": v["powerCurve"],
        "has_ext_config": car_dir.join("extension").join("ext_config.ini").is_file(),
        "has_data_acd": car_dir.join("data.acd").is_file(),
        "has_data_folder": car_dir.join("data").is_dir(),
        "cm_found": find_cm_executables(&ac).0.is_some(),
        "cm_centrale_found": find_cm_executables(&ac).1.is_some(),
    }))
}

fn api_car_details_save(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let ac = sh.paths.lock().unwrap().ac.clone();
    let ui_path = ac.join("content").join("cars").join(id).join("ui").join("ui_car.json");
    let text = std::fs::read_to_string(&ui_path).unwrap_or_else(|_| "{}".into());
    let mut v = content::parse_lenient(&text).unwrap_or_else(|_| json!({}));
    let Some(obj) = v.as_object_mut() else {
        bail!("ui_car.json is not a JSON object");
    };
    for key in ["name", "brand", "country", "class", "author", "description"] {
        if let Some(s) = body[key].as_str() {
            obj.insert(key.to_string(), json!(s.trim()));
        }
    }
    if let Some(y) = body["year"].as_i64() {
        obj.insert("year".to_string(), json!(y));
    } else if let Some(ys) = body["year"].as_str() {
        if let Ok(y) = ys.trim().parse::<i64>() {
            obj.insert("year".to_string(), json!(y));
        }
    }
    if let Some(arr) = body["tags"].as_array() {
        let tags: Vec<Value> = arr
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| json!(s)))
            .collect();
        obj.insert("tags".to_string(), Value::Array(tags));
    }
    if let Some(parent) = ui_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&ui_path, serde_json::to_string_pretty(&v)?)?;
    // Invalidate catalog cache so updated brand/class/tags appear immediately in Garage.
    *sh.cache.lock().unwrap() = None;
    Ok(json!({ "ok": true }))
}

fn parse_car_setup_schema(ac: &Path, car_id: &str) -> BTreeMap<String, Value> {
    let mut schema = BTreeMap::new();
    let path = ac.join("content").join("cars").join(car_id).join("data").join("setup.ini");
    let Ok(text) = std::fs::read_to_string(&path) else { return schema };
    let mut sec = String::new();
    let mut cur: BTreeMap<String, String> = BTreeMap::new();
    let flush = |sec: &str, cur: &BTreeMap<String, String>, out: &mut BTreeMap<String, Value>| {
        if sec.is_empty() || matches!(sec, "DISPLAY_METHOD" | "GEARS") {
            return;
        }
        let min = cur.get("MIN").and_then(|s| s.parse::<f64>().ok());
        let max = cur.get("MAX").and_then(|s| s.parse::<f64>().ok());
        let step = cur.get("STEP").and_then(|s| s.parse::<f64>().ok()).unwrap_or(1.0);
        let tab = cur.get("TAB").cloned().unwrap_or_default();
        let name = cur.get("NAME").cloned().unwrap_or_else(|| sec.to_string());
        if min.is_some() || max.is_some() || !tab.is_empty() {
            out.insert(
                sec.to_string(),
                json!({
                    "tab": tab,
                    "name": name,
                    "min": min,
                    "max": max,
                    "step": if step > 0.0 { step } else { 1.0 },
                }),
            );
        }
    };
    for raw in text.lines() {
        let line = raw
            .split(';')
            .next()
            .unwrap_or("")
            .split("//")
            .next()
            .unwrap_or("")
            .trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush(&sec, &cur, &mut schema);
            sec = line[1..line.len() - 1].trim().to_ascii_uppercase();
            cur.clear();
        } else if let Some((k, v)) = line.split_once('=') {
            cur.insert(k.trim().to_ascii_uppercase(), v.trim().to_string());
        }
    }
    flush(&sec, &cur, &mut schema);
    schema
}

fn parse_saved_setup_ini(text: &str) -> BTreeMap<String, f64> {
    let mut values = BTreeMap::new();
    let mut sec = String::new();
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            sec = line[1..line.len() - 1].trim().to_ascii_uppercase();
        } else if let Some((k, v)) = line.split_once('=') {
            if k.trim().eq_ignore_ascii_case("VALUE") && !sec.is_empty() && sec != "CAR" && sec != "__EXT_PATCH" {
                if let Ok(num) = v.trim().parse::<f64>() {
                    values.insert(sec.clone(), num);
                }
            }
        }
    }
    values
}

fn api_car_setups_get(sh: &Arc<Shared>, query: &BTreeMap<String, String>) -> Result<Value> {
    let id = query.get("id").map(|s| s.as_str()).unwrap_or("");
    if !safe_segment(id) {
        bail!("invalid car id");
    }
    let paths = sh.paths.lock().unwrap().clone();
    let root = paths.docs.join("setups").join(id);
    let schema = parse_car_setup_schema(&paths.ac, id);
    let mut setups = Vec::new();

    if root.is_dir() {
        let mut track_dirs: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if let Some(tn) = p.file_name().and_then(|s| s.to_str()) {
                        track_dirs.push((tn.to_string(), p));
                    }
                } else if p.is_file() && p.extension().map(|x| x.eq_ignore_ascii_case("ini")).unwrap_or(false) {
                    if let (Some(stem), Ok(txt)) = (p.file_stem().and_then(|s| s.to_str()), std::fs::read_to_string(&p)) {
                        setups.push(json!({
                            "track": "",
                            "name": stem,
                            "values": parse_saved_setup_ini(&txt),
                        }));
                    }
                }
            }
        }
        track_dirs.sort_by(|a, b| (a.0 != "generic").cmp(&(b.0 != "generic")).then(a.0.cmp(&b.0)));
        for (track_name, tdir) in track_dirs {
            let mut files: Vec<PathBuf> = std::fs::read_dir(&tdir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().map(|x| x.eq_ignore_ascii_case("ini")).unwrap_or(false))
                .collect();
            files.sort();
            for f in files {
                if let (Some(stem), Ok(txt)) = (f.file_stem().and_then(|s| s.to_str()), std::fs::read_to_string(&f)) {
                    setups.push(json!({
                        "track": track_name,
                        "name": stem,
                        "values": parse_saved_setup_ini(&txt),
                    }));
                }
            }
        }
    }

    Ok(json!({
        "id": id,
        "folder": win_path_str(&root),
        "schema": schema,
        "setups": setups,
    }))
}

fn setup_file_path(docs: &Path, car_id: &str, track: &str, name: &str) -> Result<PathBuf> {
    if !safe_segment(car_id) || !safe_segment(name) || (!track.is_empty() && !safe_segment(track)) {
        bail!("invalid setup path");
    }
    let base = docs.join("setups").join(car_id);
    let dir = if track.is_empty() { base } else { base.join(track) };
    Ok(dir.join(format!("{name}.ini")))
}

fn api_car_setup_create(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let car_id = body["id"].as_str().unwrap_or("").trim();
    let track = body["track"].as_str().unwrap_or("generic").trim();
    let track = if track.is_empty() { "generic" } else { track };
    let name = body["name"].as_str().unwrap_or("").trim();
    if name.is_empty() {
        bail!("setup name cannot be empty");
    }
    let paths = sh.paths.lock().unwrap().clone();
    let path = setup_file_path(&paths.docs, car_id, track, name)?;
    if path.exists() {
        bail!("a setup with that name already exists");
    }
    let schema = parse_car_setup_schema(&paths.ac, car_id);
    let mut ini = crate::ini::Ini::parse("");
    if !schema.is_empty() {
        for (key, meta) in &schema {
            let min = meta["min"].as_f64();
            let max = meta["max"].as_f64();
            let step = meta["step"].as_f64().filter(|&s| s > 0.0).unwrap_or(1.0);
            let raw = match (min, max) {
                (Some(a), Some(b)) => {
                    let mid = (a + b) * 0.5;
                    a + ((mid - a) / step).round() * step
                }
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => 0.0,
            };
            let formatted = if raw.fract().abs() < 1e-6 {
                format!("{}", raw.round() as i64)
            } else {
                format!("{raw:.3}")
            };
            ini.set(key, "VALUE", &formatted);
        }
    } else {
        for (key, val) in [
            ("PRESSURE_LF", "26"),
            ("PRESSURE_RF", "26"),
            ("PRESSURE_LR", "26"),
            ("PRESSURE_RR", "26"),
            ("CAMBER_LF", "-20"),
            ("CAMBER_RF", "-20"),
            ("CAMBER_LR", "-15"),
            ("CAMBER_RR", "-15"),
            ("TOE_OUT_LF", "0"),
            ("TOE_OUT_RF", "0"),
            ("TOE_OUT_LR", "10"),
            ("TOE_OUT_RR", "10"),
            ("ARB_FRONT", "2"),
            ("ARB_REAR", "2"),
            ("BRAKE_POWER_MULT", "100"),
            ("FRONT_BIAS", "62"),
            ("FUEL", "30"),
            ("WING_0", "0"),
            ("WING_1", "2"),
        ] {
            ini.set(key, "VALUE", val);
        }
    }
    ini.set("CAR", "MODEL", &car_id.to_ascii_lowercase());
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, ini.render())?;
    Ok(json!({ "ok": true, "key": format!("{track}/{name}") }))
}

fn api_car_setup_save(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let car_id = body["id"].as_str().unwrap_or("").trim();
    let track = body["track"].as_str().unwrap_or("generic").trim();
    let name = body["name"].as_str().unwrap_or("").trim();
    let Some(vals) = body["values"].as_object() else {
        bail!("missing setup values");
    };
    let docs = sh.paths.lock().unwrap().docs.clone();
    let path = setup_file_path(&docs, car_id, track, name)?;
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut ini = crate::ini::Ini::parse(&existing);
    for (k, v) in vals {
        let key = k.trim().to_ascii_uppercase();
        if key.is_empty() || key == "CAR" {
            continue;
        }
        if let Some(n) = v.as_f64() {
            let formatted = if (n.fract()).abs() < 1e-6 {
                format!("{}", n.round() as i64)
            } else {
                format!("{n:.3}")
            };
            ini.set(&key, "VALUE", &formatted);
        }
    }
    if ini.get("CAR", "MODEL").is_none() {
        ini.set("CAR", "MODEL", &car_id.to_ascii_lowercase());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, ini.render())?;
    Ok(json!({ "ok": true }))
}

fn api_car_setup_duplicate(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let car_id = body["id"].as_str().unwrap_or("").trim();
    let track = body["track"].as_str().unwrap_or("generic").trim();
    let name = body["name"].as_str().unwrap_or("").trim();
    let new_name = body["new_name"].as_str().unwrap_or("").trim();
    let docs = sh.paths.lock().unwrap().docs.clone();
    let src = setup_file_path(&docs, car_id, track, name)?;
    let dst = setup_file_path(&docs, car_id, track, new_name)?;
    if !src.is_file() {
        bail!("source setup not found");
    }
    if dst.exists() {
        bail!("a setup with that name already exists");
    }
    std::fs::copy(&src, &dst)?;
    Ok(json!({ "ok": true }))
}

fn api_update_status(sh: &Arc<Shared>) -> Result<Value> {
    let st = sh.update.lock().unwrap().clone();
    Ok(serde_json::to_value(st)?)
}

fn api_update_check(sh: &Arc<Shared>) -> Result<Value> {
    let st = updater::check_now(&sh.update);
    Ok(serde_json::to_value(st)?)
}

fn api_update_apply(sh: &Arc<Shared>) -> Result<Value> {
    updater::start_apply(sh.update.clone())?;
    let st = sh.update.lock().unwrap().clone();
    Ok(serde_json::to_value(st)?)
}

fn api_update_open_page(sh: &Arc<Shared>) -> Result<Value> {
    let url = sh.update.lock().unwrap().release_url.clone();
    updater::open_releases_page(&url)?;
    Ok(json!({ "ok": true }))
}

fn api_open_url(body: &Value) -> Result<Value> {
    let raw = body["url"].as_str().unwrap_or("");
    let url = catalog::normalize_author_url(raw);
    if url.is_empty() || !(url.starts_with("https://") || url.starts_with("http://")) {
        bail!("invalid URL");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &url])
            .creation_flags(0x0800_0000)
            .spawn()?;
    }
    Ok(json!({ "ok": true }))
}

fn api_car_setup_delete(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let car_id = body["id"].as_str().unwrap_or("").trim();
    let track = body["track"].as_str().unwrap_or("generic").trim();
    let name = body["name"].as_str().unwrap_or("").trim();
    let docs = sh.paths.lock().unwrap().docs.clone();
    let target = setup_file_path(&docs, car_id, track, name)?;
    if target.is_file() {
        std::fs::remove_file(&target)?;
    }
    Ok(json!({ "ok": true }))
}

fn api_open_ac_showroom(sh: &Arc<Shared>, body: &Value) -> Result<Value> {
    let id = body["id"].as_str().unwrap_or("").trim();
    let skin = body["skin"].as_str().unwrap_or("").trim();
    if !safe_segment(id) || (!skin.is_empty() && !safe_segment(skin)) {
        bail!("invalid car or skin id");
    }
    let paths = sh.paths.lock().unwrap().clone();
    let exe = paths.ac.join("acShowroom.exe");
    if !exe.is_file() {
        bail!("acShowroom.exe not found in {}", paths.ac.display());
    }
    let skin_use = if !skin.is_empty() {
        skin.to_string()
    } else {
        content::skins(&paths.ac, id).into_iter().next().unwrap_or_default()
    };
    let ini_path = paths.docs.join("cfg/showroom_start.ini");
    let existing = std::fs::read_to_string(&ini_path).unwrap_or_default();
    let mut ini = crate::ini::Ini::parse(&existing);
    ini.set("SHOWROOM", "CAR", id);
    ini.set("SHOWROOM", "SKIN", &skin_use);
    ini.set("SHOWROOM", "ALLOW_SELECT_SKIN", "1");
    let cur_track = ini.get("SHOWROOM", "TRACK").unwrap_or("").to_string();
    let sr_dir = paths.ac.join("content/showroom");
    if cur_track.is_empty() || !sr_dir.join(&cur_track).is_dir() {
        let fallback = ["showroom", "studio_white", "industrial", "Hangar"]
            .into_iter()
            .find(|s| sr_dir.join(s).is_dir())
            .unwrap_or("showroom");
        ini.set("SHOWROOM", "TRACK", fallback);
    }
    ini.set("PREVIEW_MODE", "USE_CUSTOM_CAMERA", "0");
    if let Some(parent) = ini_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&ini_path, ini.render())?;
    #[cfg(windows)]
    {
        std::process::Command::new(&exe).current_dir(&paths.ac).spawn()?;
    }
    Ok(json!({ "ok": true }))
}

fn api_pick_folder(body: &Value) -> Result<Value> {
    #[cfg(windows)]
    {
        let title = if body["what"].as_str() == Some("ac") { "Select the Assetto Corsa install folder (the one containing content)" } else { "Select your Documents\\Assetto Corsa folder" };
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(start) = body["start"].as_str().filter(|s| Path::new(s).is_dir()) {
            dialog = dialog.set_directory(start);
        }
        let path = dialog.pick_folder().map(|p| p.to_string_lossy().into_owned());
        Ok(json!({ "path": path }))
    }
    #[cfg(not(windows))]
    {
        let _ = body;
        bail!("the folder dialog is only available on Windows - type the path instead")
    }
}

#[cfg(test)]
mod track_skin_tests {
    use super::*;

    #[test]
    fn track_skin_apply_preserves_original_default_files_and_swaps_cm_skin() {
        let tmp = std::env::temp_dir().join(format!("corsa_track_skin_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let skins = tmp.join("content/tracks/demo_track/skins");
        std::fs::create_dir_all(skins.join("default")).unwrap();
        std::fs::create_dir_all(skins.join("cm_skins/skin_a")).unwrap();
        std::fs::create_dir_all(skins.join("cm_skins/skin_b")).unwrap();
        std::fs::write(skins.join("default/native_track.dds"), b"KEEP").unwrap();
        std::fs::write(skins.join("cm_skins/skin_a/billboard.dds"), b"SKIN_A").unwrap();
        std::fs::write(skins.join("cm_skins/skin_a/ext_config.ini"), b"[A]").unwrap();
        std::fs::write(skins.join("cm_skins/skin_a/ui_track_skin.json"), r#"{"name":"Skin A"}"#).unwrap();
        std::fs::write(skins.join("cm_skins/skin_b/curbs.dds"), b"SKIN_B").unwrap();
        std::fs::write(skins.join("cm_skins/skin_b/ext_config.ini"), b"[B]").unwrap();
        std::fs::write(skins.join("cm_skins/skin_b/preview.PNG"), b"PNG").unwrap();

        assert!(find_track_skin_preview(&skins.join("cm_skins/skin_b")).is_some());
        assert!(find_track_skin_preview(&skins.join("cm_skins/skin_a")).is_none());

        // Activate skin_a alone
        assert_eq!(
            apply_track_skins_on_disk(&tmp, "demo_track", &["skin_a".into()]).unwrap(),
            vec!["skin_a".to_string()]
        );
        assert_eq!(std::fs::read(skins.join("default/billboard.dds")).unwrap(), b"SKIN_A");
        assert!(!skins.join("default/ui_track_skin.json").exists());
        assert!(!skins.join("default/ext_config.ini").exists(), "CSP reads ext_config.ini per active cm_skin");
        assert_eq!(std::fs::read(skins.join("default/native_track.dds")).unwrap(), b"KEEP");

        // Stack skin_a + skin_b simultaneously (like CM multi-select!)
        assert_eq!(
            apply_track_skins_on_disk(&tmp, "demo_track", &["skin_a".into(), "skin_b".into()]).unwrap(),
            vec!["skin_a".to_string(), "skin_b".to_string()]
        );
        assert_eq!(std::fs::read(skins.join("default/billboard.dds")).unwrap(), b"SKIN_A");
        assert_eq!(std::fs::read(skins.join("default/curbs.dds")).unwrap(), b"SKIN_B");
        assert_eq!(read_active_track_skins(&skins.join("default")), vec!["skin_a", "skin_b"]);
        assert_eq!(std::fs::read(skins.join("default/native_track.dds")).unwrap(), b"KEEP");

        // Uncheck skin_a while keeping skin_b -> skin_a removed, skin_b stays, native file kept
        assert_eq!(
            apply_track_skins_on_disk(&tmp, "demo_track", &["skin_b".into()]).unwrap(),
            vec!["skin_b".to_string()]
        );
        assert!(!skins.join("default/billboard.dds").exists());
        assert_eq!(std::fs::read(skins.join("default/curbs.dds")).unwrap(), b"SKIN_B");
        assert_eq!(std::fs::read(skins.join("default/native_track.dds")).unwrap(), b"KEEP");

        // Revert to default -> skin_b removed, native file still intact
        assert!(apply_track_skins_on_disk(&tmp, "demo_track", &[]).unwrap().is_empty());
        assert!(!skins.join("default/curbs.dds").exists());
        assert_eq!(std::fs::read(skins.join("default/native_track.dds")).unwrap(), b"KEEP");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn catalog_fingerprints_detect_new_and_edited_cars_and_tracks() {
        let tmp = std::env::temp_dir().join(format!("corsa_fp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("content/cars/car_a/ui")).unwrap();
        std::fs::write(tmp.join("content/cars/car_a/ui/ui_car.json"), r#"{"name":"Car A"}"#).unwrap();
        std::fs::create_dir_all(tmp.join("content/tracks/trk_a/ui")).unwrap();
        std::fs::write(tmp.join("content/tracks/trk_a/ui/ui_track.json"), r#"{"name":"Track A"}"#).unwrap();

        let fp_c1 = fingerprint_cars(&tmp);
        let fp_t1 = fingerprint_tracks(&tmp);
        assert_eq!(fp_c1, fingerprint_cars(&tmp));

        // Edit car name/brand (size changes immediately)
        std::fs::write(
            tmp.join("content/cars/car_a/ui/ui_car.json"),
            r#"{"name":"Car A Renamed","brand":"Porsche"}"#,
        )
        .unwrap();
        let fp_c2 = fingerprint_cars(&tmp);
        assert_ne!(fp_c1, fp_c2, "editing ui_car.json must change cars fingerprint");

        // Add a new car folder
        std::fs::create_dir_all(tmp.join("content/cars/car_b/ui")).unwrap();
        let fp_c3 = fingerprint_cars(&tmp);
        assert_ne!(fp_c2, fp_c3, "adding a new car must change cars fingerprint");

        // Update active track skins JSON
        std::fs::create_dir_all(tmp.join("content/tracks/trk_a/skins/default")).unwrap();
        std::fs::write(tmp.join("content/tracks/trk_a/skins/default/cm_skins_active.json"), r#"["Skin1"]"#).unwrap();
        let fp_t2 = fingerprint_tracks(&tmp);
        assert_ne!(fp_t1, fp_t2, "changing cm_skins_active.json must change tracks fingerprint");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
