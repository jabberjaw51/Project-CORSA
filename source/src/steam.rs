//! Assetto Corsa started with Steam closed comes up as the plain game (no CSP/Pure setup),
//! so make sure Steam is running before launching it — without blocking when Steam is already
//! open (for example in Offline Mode or after sleep, where `ActiveUser` in the registry can be 0).

#[cfg(windows)]
mod win {
    use anyhow::{bail, Result};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    static LAUNCHED_AT: Mutex<Option<Instant>> = Mutex::new(None);

    fn value<T: winreg::types::FromRegValue>(key: &str, name: &str) -> Option<T> {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(key).ok()?.get_value(name).ok()
    }

    fn alive(pid: u32) -> bool {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == 259 // STILL_ACTIVE
        }
    }

    /// (Steam process is running, ActiveUser is non-zero)
    fn status() -> (bool, bool) {
        const ACTIVE: &str = r"Software\Valve\Steam\ActiveProcess";
        let running = value::<u32>(ACTIVE, "pid").is_some_and(|p| p != 0 && alive(p));
        // The registry can keep an old user after a crash, hence the process check first.
        (running, running && value::<u32>(ACTIVE, "ActiveUser").is_some_and(|u| u != 0))
    }

    pub fn ready() -> bool {
        let (running, signed_in) = status();
        if signed_in {
            return true;
        }
        if !running {
            return false;
        }
        // If Steam was ALREADY running before we launched it (or has been up > 12s since we
        // spawned it), treat it as ready: Offline Mode and post-sleep Steam often keep
        // ActiveUser == 0 even when Steam is fully logged in and working.
        let launched = *LAUNCHED_AT.lock().unwrap();
        match launched {
            None => true,
            Some(t) => t.elapsed() >= Duration::from_secs(12),
        }
    }

    /// Opens Steam in the background if it is closed. Does not wait.
    pub fn start() {
        if !status().0 {
            if let Some(exe) = value::<String>(r"Software\Valve\Steam", "SteamExe") {
                *LAUNCHED_AT.lock().unwrap() = Some(Instant::now());
                let _ = std::process::Command::new(exe).arg("-silent").spawn();
            }
        }
    }

    /// Opens Steam if needed and waits briefly for it to initialize before launching AC.
    pub fn ensure_ready() -> Result<()> {
        // No Steam in the registry, or already running & ready: proceed immediately.
        if ready() || value::<String>(r"Software\Valve\Steam", "SteamExe").is_none() {
            return Ok(());
        }
        if !status().0 {
            if let Some(exe) = value::<String>(r"Software\Valve\Steam", "SteamExe") {
                *LAUNCHED_AT.lock().unwrap() = Some(Instant::now());
                let _ = std::process::Command::new(exe).spawn();
            }
        }
        let began = Instant::now();
        loop {
            let (running, signed_in) = status();
            if signed_in {
                // Give the freshly signed-in client a short moment to finish loading.
                std::thread::sleep(Duration::from_secs(2));
                return Ok(());
            }
            if running && began.elapsed() >= Duration::from_secs(12) {
                // Steam is alive (e.g. Offline Mode where ActiveUser stays 0) — let AC launch.
                return Ok(());
            }
            if began.elapsed() > Duration::from_secs(30) {
                bail!("Steam is not ready. Open Steam, then press Start again.");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

#[cfg(windows)]
pub use win::{ensure_ready, ready, start};

#[cfg(not(windows))]
pub fn ready() -> bool {
    true
}
#[cfg(not(windows))]
pub fn start() {}
#[cfg(not(windows))]
pub fn ensure_ready() -> anyhow::Result<()> {
    Ok(())
}
