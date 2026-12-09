#![windows_subsystem = "windows"]

mod download;
mod download_progress;
mod msi;
mod ui;
mod installer;

fn main() {
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Single Instance Check
        use windows_sys::Win32::System::Threading::CreateMutexW;
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};

        fn to_wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(std::iter::once(0)).collect()
        }

        let mutex_name = to_wide("Global\\InstallerAppMutex");
        let _mutex = CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr());

        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
    }

    // Start UI on main thread
    ui::run_ui();
}
