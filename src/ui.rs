use crate::download_progress::{DownloadProgress, PENDING_DETAILS};
use crate::installer::{self, InstallOutcome, CANCEL_INSTALL};
use slint::{Model, VecModel, ComponentHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::rc::Rc;
use std::time::Instant;

slint::include_modules!();

static PROCESS_RUNNING: AtomicBool = AtomicBool::new(false);

pub fn run_ui() {
    let ui = AppWindow::new().unwrap();
    
    // Center window on screen initially
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        let screen_width = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_height = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let x = (screen_width - 750) / 2;
        let y = (screen_height - 600) / 2;
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }

    let ui_weak = ui.as_weak();

    // Fix overlay bug and apply native rounded corners after window is shown
    #[cfg(target_os = "windows")]
    {
        let ui_handle = ui_weak.clone();
        slint::Timer::single_shot(std::time::Duration::from_millis(500), move || {
            if let Some(_ui) = ui_handle.upgrade() {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    SetWindowPos, FindWindowW, GetWindowLongW, SetWindowLongW,
                    HWND_NOTOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE, SWP_FRAMECHANGED,
                    GWL_EXSTYLE, WS_EX_TOPMOST
                };
                use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

                let title: Vec<u16> = "Auto Installer".encode_utf16().chain(std::iter::once(0)).collect();
                let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
                if hwnd != 0 {
                    unsafe {
                        // 1. Ensure it's not topmost and remove any topmost flags
                        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
                        let new_ex_style = ex_style & !(WS_EX_TOPMOST as i32); 
                        SetWindowLongW(hwnd, GWL_EXSTYLE, new_ex_style);

                        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED);

                        // 2. Use DWM for native rounded corners (Windows 11+)
                        let preference: u32 = 2; // DWMWCP_ROUND
                        DwmSetWindowAttribute(
                            hwnd,
                            33, // DWMWA_WINDOW_CORNER_PREFERENCE
                            &preference as *const u32 as *const _,
                            std::mem::size_of::<u32>() as u32,
                        );
                    }
                }
            }
        });
    }

    let ui_weak = ui.as_weak();

    // Load initial packages
    let packages_data = installer::get_packages();
    let model = Rc::new(VecModel::<PackageData>::from(
        packages_data.iter().map(|p| {
            PackageData {
                name: p.name.clone().into(),
                version: p.pkg_version.clone().into(),
                status: "Đang kiểm tra...".into(),
                progress: 0.0,
                download_details: "".into(),
                selected: true,
                is_installed: false,
            }
        }).collect::<Vec<_>>()
    ));

    ui.set_packages(model.clone().into());

    // Callbacks from UI
    let model_on_select = model.clone();
    ui.on_package_selected(move |idx, checked| {
        let mut pkg = model_on_select.row_data(idx as usize).unwrap();
        pkg.selected = checked;
        model_on_select.set_row_data(idx as usize, pkg);
    });

    ui.on_open_folder_clicked(|| {
        let dir = installer::get_installers_dir();
        let path = dir.to_string_lossy().to_string();
        open_folder(&path);
    });

    ui.on_cancel_clicked(|| {
        CANCEL_INSTALL.store(true, Ordering::SeqCst);
    });

    let ui_handle_inst = ui_weak.clone();
    ui.on_install_clicked(move || {
        start_process(ui_handle_inst.clone(), true);
    });

    let ui_handle_down = ui_weak.clone();
    ui.on_download_clicked(move || {
        start_process(ui_handle_down.clone(), false);
    });

    let ui_handle_move = ui_weak.clone();
    ui.on_window_move(move |delta_x, delta_y| {
        if let Some(ui) = ui_handle_move.upgrade() {
            let pos = ui.window().position();
            ui.window().set_position(slint::PhysicalPosition::new(
                pos.x + delta_x as i32,
                pos.y + delta_y as i32,
            ));
        }
    });

    let ui_handle_min = ui_weak.clone();
    ui.on_window_minimize(move || {
        if let Some(ui) = ui_handle_min.upgrade() {
            ui.window().set_minimized(true);
        }
    });

    ui.on_close_clicked(|| {
        slint::quit_event_loop().unwrap();
    });

    // Internal logic for thread-safe updates
    let model_pkg_up = model.clone();
    ui.on_update_pkg_info(move |idx, status, progress, details| {
        let mut p = model_pkg_up.row_data(idx as usize).unwrap();
        p.status = status;
        p.progress = progress;
        p.download_details = details;
        if matches!(p.status.as_str(), "Hoàn tất" | "Đã cài" | "Đã cài (Bỏ qua)"
            | "Cần khởi động lại" | "Đang khởi động lại")
        {
            p.is_installed = true;
        } else if p.status == "Chưa cài" {
            p.is_installed = false;
        }
        model_pkg_up.set_row_data(idx as usize, p);
    });

    let model_pkg_checked = model.clone();
    ui.on_update_pkg_checked(move |idx, status, installed| {
        let mut p = model_pkg_checked.row_data(idx as usize).unwrap();
        if p.status == "Đang kiểm tra..." {
            p.status = status;
        }
        p.is_installed |= installed;
        model_pkg_checked.set_row_data(idx as usize, p);
    });

    let ui_handle_msg = ui_weak.clone();
    ui.on_update_global_message(move |msg| {
        if let Some(ui) = ui_handle_msg.upgrade() {
            ui.set_global_status(msg);
        }
    });

    let ui_handle_check = ui_weak.clone();
    std::thread::spawn(move || {
        let packages = installer::get_packages();
        let installed_names = installer::registry_installed_names();
        for (idx, pkg) in packages.iter().enumerate() {
            let installed = installer::is_app_installed(pkg, &installed_names);
            let status = if installed { "Đã cài" } else { "Chưa cài" };
            send_pkg_checked(&ui_handle_check, idx as i32, status, installed);
        }
        send_global_update(&ui_handle_check, "Sẵn sàng.");
    });

    ui.run().unwrap();
}

fn start_process(ui_handle: slint::Weak<AppWindow>, run_after_download: bool) {
    let ui = match ui_handle.upgrade() {
        Some(ui) => ui,
        None => return,
    };

    let model = ui.get_packages();
    let mut selected_indices = Vec::new();
    for i in 0..model.row_count() {
        if model.row_data(i).unwrap().selected {
            selected_indices.push(i);
        }
    }

    if selected_indices.is_empty() {
        ui.set_global_status("Vui lòng chọn ít nhất một phần mềm.".into());
        return;
    }

    if PROCESS_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    CANCEL_INSTALL.store(false, Ordering::SeqCst);

    std::thread::spawn(move || {
        let packages = installer::get_packages();
        let installed_names = if run_after_download {
            installer::registry_installed_names()
        } else {
            Vec::new()
        };
        let mut all_ok = true;
        let mut restart_required = false;
        let mut last_install_error = None;

        for &idx in &selected_indices {
            if CANCEL_INSTALL.load(Ordering::SeqCst) { all_ok = false; break; }
            
            let pkg = &packages[idx];
            if run_after_download && installer::is_app_installed(pkg, &installed_names) {
                send_pkg_update(&ui_handle, idx as i32, "Đã cài (Bỏ qua)", 1.0);
                continue;
            }
            
            // Update status: Downloading
            send_pkg_progress(&ui_handle, idx as i32, "Đang tải...", 0.0, PENDING_DETAILS);
            send_global_update(&ui_handle, &format!("Đang xử lý: {}", pkg.name));

            // Download
            let ui_handle_cb = ui_handle.clone();
            let mut download_progress = DownloadProgress::default();
            let progress_cb = move |downloaded: u64, total: u64| {
                if let Some((fraction, details)) = download_progress.update(Instant::now(), downloaded, total) {
                    send_pkg_progress(&ui_handle_cb, idx as i32, "Đang tải...", fraction, &details);
                }
            };

            let cached = installer::is_cached(pkg);
            if !cached {
                match installer::download_file(&pkg.download_url, &pkg.filename, progress_cb) {
                    Ok(_) => {
                        send_pkg_update(&ui_handle, idx as i32, "Đã tải xong", 1.0);
                    }
                    Err(e) => {
                        send_pkg_update(&ui_handle, idx as i32, &format!("Lỗi tải: {}", e), 0.0);
                        all_ok = false;
                        continue;
                    }
                }
            } else {
                send_pkg_update(&ui_handle, idx as i32, "Sẵn sàng (Offline)", 1.0);
            }

            // Install
            if run_after_download && !CANCEL_INSTALL.load(Ordering::SeqCst) {
                if !cached && installer::is_msi_installed(pkg) {
                    send_pkg_update(&ui_handle, idx as i32, "Đã cài (Bỏ qua)", 1.0);
                } else {
                    send_pkg_update(&ui_handle, idx as i32, "Đang cài đặt...", 1.0);
                    match installer::run_installer(pkg) {
                        Ok(InstallOutcome::Installed) => {
                            send_pkg_update(&ui_handle, idx as i32, "Hoàn tất", 1.0);
                        }
                        Ok(InstallOutcome::RestartRequired) => {
                            send_pkg_update(&ui_handle, idx as i32, "Cần khởi động lại", 1.0);
                            restart_required = true;
                        }
                        Ok(InstallOutcome::RestartInitiated) => {
                            send_pkg_update(&ui_handle, idx as i32, "Đang khởi động lại", 1.0);
                            send_global_update(&ui_handle, "Windows đang khởi động lại.");
                            PROCESS_RUNNING.store(false, Ordering::SeqCst);
                            return;
                        }
                        Err(e) => {
                            send_pkg_update(&ui_handle, idx as i32, &format!("Lỗi cài: {}", e), 1.0);
                            last_install_error = Some(format!("{}: {}", pkg.name, e));
                            all_ok = false;
                        }
                    }
                }
            }

            if CANCEL_INSTALL.load(Ordering::SeqCst) { all_ok = false; break; }
        }

        let final_msg = if CANCEL_INSTALL.load(Ordering::SeqCst) {
            "Đã huỷ quá trình.".to_owned()
        } else if let Some(error) = last_install_error {
            error
        } else if !all_ok {
            "Có lỗi xảy ra trong quá trình xử lý.".to_owned()
        } else if restart_required {
            "Đã cài xong. Hãy khởi động lại Windows.".to_owned()
        } else {
            "Hoàn tất toàn bộ công việc!".to_owned()
        };
        send_global_update(&ui_handle, &final_msg);
        PROCESS_RUNNING.store(false, Ordering::SeqCst);
    });
}

fn send_pkg_update(ui_handle: &slint::Weak<AppWindow>, idx: i32, status: &str, progress: f32) {
    send_pkg_progress(ui_handle, idx, status, progress, "");
}

fn send_pkg_progress(
    ui_handle: &slint::Weak<AppWindow>,
    idx: i32,
    status: &str,
    progress: f32,
    details: &str,
) {
    let ui_handle = ui_handle.clone();
    let status = status.to_string();
    let details = details.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_handle.upgrade() {
            ui.invoke_update_pkg_info(idx, status.into(), progress, details.into());
        }
    });
}

fn send_pkg_checked(ui_handle: &slint::Weak<AppWindow>, idx: i32, status: &str, installed: bool) {
    let ui_handle = ui_handle.clone();
    let status = status.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_handle.upgrade() {
            ui.invoke_update_pkg_checked(idx, status.into(), installed);
        }
    });
}

fn send_global_update(ui_handle: &slint::Weak<AppWindow>, msg: &str) {
    let ui_handle = ui_handle.clone();
    let msg = msg.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = ui_handle.upgrade() {
            ui.invoke_update_global_message(msg.into());
        }
    });
}

fn open_folder(path: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    
    let wide_path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let wide_open: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    
    unsafe {
        ShellExecuteW(
            0,
            wide_open.as_ptr(),
            wide_path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW,
        );
    }
}
