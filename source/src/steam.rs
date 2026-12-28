//! Assetto Corsa started with Steam closed comes up as the plain game (no CSP/Pure setup),
//! so make sure Steam is open and signed in before launching it.

#[cfg(windows)]
mod win {
    use anyhow::{bail, Result};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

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

    /// (Steam is running, someone is signed in)
    fn status() -> (bool, bool) {
        const ACTIVE: &str = r"Software\Valve\Steam\ActiveProcess";
        let running = value::<u32>(ACTIVE, "pid").is_some_and(|p| p != 0 && alive(p));
        // The registry can keep an old user after a crash, hence the process check first.
        (running, running && value::<u32>(ACTIVE, "ActiveUser").is_some_and(|u| u != 0))
    }

    pub fn ready() -> bool {
        status().1
    }

    /// Opens Steam in the background if it is closed. Does not wait.
    pub fn start() {
        if !status().0 {
            if let Some(exe) = value::<String>(r"Software\Valve\Steam", "SteamExe") {
                let _ = std::process::Command::new(exe).arg("-silent").spawn();
            }
        }
    }

    /// Opens Steam if needed and waits until it is signed in.
    pub fn ensure_ready() -> Result<()> {
        // No Steam in the registry: nothing we can open, let the game try.
        if ready() || value::<String>(r"Software\Valve\Steam", "SteamExe").is_none() {
            return Ok(());
        }
        start();
        let began = Instant::now();
        while !ready() {
            if began.elapsed() > Duration::from_secs(90) {
                bail!("Steam is not ready. Sign in to Steam, then press Start again.");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        // Give the client a moment to finish loading after sign-in.
        std::thread::sleep(Duration::from_secs(5));
        Ok(())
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
