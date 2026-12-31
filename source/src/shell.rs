//! The launcher window: the career UI in a native WebView2 window (no console, no browser).
//! It steps out of the way while the game runs and comes back with the results.

#[cfg(windows)]
pub use win::{attach_console, fatal, run, set_racing};

#[cfg(not(windows))]
pub fn set_racing(_racing: bool) {}
#[cfg(not(windows))]
pub fn attach_console() {}

#[cfg(windows)]
mod win {
    use anyhow::Result;
    use std::sync::Mutex;
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
    use tao::window::{Icon, UserAttentionType, WindowBuilder};
    use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetClassNameW, GetForegroundWindow, IsIconic, IsWindowVisible,
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    use wry::{WebContext, WebViewBuilder};

    const TITLE: &str = "Project CORSA";
    enum ShellEvent {
        Racing(bool),
        DragWindow,
        ToggleMaximize,
    }
    static PROXY: Mutex<Option<EventLoopProxy<ShellEvent>>> = Mutex::new(None);

    /// Called by the weekend thread: true when the game starts, false when it has closed.
    pub fn set_racing(racing: bool) {
        if let Some(p) = PROXY.lock().unwrap().as_ref() {
            let _ = p.send_event(ShellEvent::Racing(racing));
        }
    }

    /// The exe has no console of its own; reuse the Command Prompt it was started from.
    pub fn attach_console() {
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }

    pub fn fatal(message: &str) {
        rfd::MessageDialog::new().set_title(TITLE).set_level(rfd::MessageLevel::Error).set_description(message).show();
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Returns true if the user is currently focused on another visible application window
    /// (browser, chat, editor, etc.), so Project CORSA must not pop up or steal keyboard focus
    /// when Assetto Corsa finishes closing.
    fn another_app_is_foreground(our_hwnd: isize) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() || fg as isize == our_hwnd || IsWindowVisible(fg) == 0 || IsIconic(fg) != 0 {
                return false;
            }
            let mut cls_buf = [0u16; 128];
            let n = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
            if n > 0 {
                let cls = String::from_utf16_lossy(&cls_buf[..n as usize]);
                if matches!(
                    cls.as_str(),
                    "Progman"
                        | "WorkerW"
                        | "Shell_TrayWnd"
                        | "Shell_SecondaryTrayWnd"
                        | "NotifyIconOverflowWindow"
                ) {
                    return false;
                }
            }
            true
        }
    }

    /// Two launchers would write the same save and race.ini: focus the first one instead.
    fn already_running() -> bool {
        unsafe {
            // The handle is deliberately kept until the process exits.
            CreateMutexW(std::ptr::null(), 0, wide("Local\\ProjectCorsaLauncher").as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return false;
            }
            let hwnd = FindWindowW(std::ptr::null(), wide(TITLE).as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            true
        }
    }

    /// Opens the window and runs until it is closed. `serve` starts the local engine
    /// and returns the page address.
    pub fn run(serve: impl FnOnce() -> Result<String>) -> Result<()> {
        if already_running() {
            return Ok(());
        }
        let url = serve()?;
        crate::steam::start(); // so it is already open by the time the player presses Start
        let events = EventLoopBuilder::<ShellEvent>::with_user_event().build();
        let ipc_proxy = events.create_proxy();
        *PROXY.lock().unwrap() = Some(events.create_proxy());
        let window = WindowBuilder::new()
            .with_title(TITLE)
            // Title bar and taskbar use the icon built into the exe (none if there is no icon.ico).
            .with_window_icon(Icon::from_resource(1, None).ok())
            .with_taskbar_icon(Icon::from_resource(1, None).ok())
            .with_inner_size(LogicalSize::new(1440.0, 880.0))
            .with_min_inner_size(LogicalSize::new(1024.0, 640.0))
            .build(&events)?;
        // Keep WebView2's cache in AppData, not in a folder beside the exe.
        let data = std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("ProjectCORSA"));
        let mut context = WebContext::new(data);
        let webview = WebViewBuilder::new_with_web_context(&mut context)
            .with_ipc_handler(move |req| match req.body().as_str() {
                "drag_window" => {
                    let _ = ipc_proxy.send_event(ShellEvent::DragWindow);
                }
                "toggle_maximize" => {
                    let _ = ipc_proxy.send_event(ShellEvent::ToggleMaximize);
                }
                _ => {}
            })
            .with_url(&url)
            .build(&window)?;

        let mut racing = false;
        events.run(move |event, _, flow| {
            let _ = &webview; // owned by the loop so it lives as long as the window
            *flow = ControlFlow::Wait;
            match event {
                Event::UserEvent(ShellEvent::Racing(now)) => {
                    racing = now;
                    if now {
                        window.set_minimized(true);
                    } else if another_app_is_foreground(window.hwnd()) {
                        // User switched to another app (browser, chat, etc.) while AC was running/closing:
                        // stay quietly in the taskbar instead of popping up and stealing focus.
                        window.request_user_attention(Some(UserAttentionType::Informational));
                    } else {
                        window.set_minimized(false);
                        window.set_focus();
                        window.request_user_attention(Some(UserAttentionType::Informational));
                    }
                }
                Event::UserEvent(ShellEvent::DragWindow) => {
                    let _ = window.drag_window();
                }
                Event::UserEvent(ShellEvent::ToggleMaximize) => {
                    window.set_maximized(!window.is_maximized());
                }
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                    // Closing mid-race would lose the result, so only minimise.
                    if racing {
                        window.set_minimized(true);
                    } else {
                        *flow = ControlFlow::Exit;
                    }
                }
                _ => {}
            }
        })
    }
}
