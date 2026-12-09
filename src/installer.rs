use std::process::{Command, ExitStatus, Stdio};
use std::path::{Path, PathBuf};
use std::fs;
use std::os::windows::process::CommandExt;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x08000000;

pub static CANCEL_INSTALL: AtomicBool = AtomicBool::new(false);

/// Represents a software package that can be installed
pub struct Package {
    pub name: String,
    pub pkg_version: String,
    pub download_url: String,
    pub filename: String,
    pub install_args: Vec<String>,
    pub use_msiexec: bool,
    registry_names: Vec<String>,
    check_executables: Vec<String>,
}

pub static PACKAGES: OnceLock<Vec<Package>> = OnceLock::new();

/// Get or load packages list
pub fn get_packages() -> &'static Vec<Package> {
    PACKAGES.get_or_init(|| {
        let mut packages = Vec::new();
        let apps_txt = std::env::current_exe()
            .map(|p| p.parent().unwrap_or(Path::new(".")).join("apps.txt"))
            .unwrap_or_else(|_| PathBuf::from("apps.txt"));

        if let Ok(content) = fs::read_to_string(&apps_txt) {
            for line in content.trim_start_matches('\u{feff}').lines() {
                let line = line.trim();
                // Skip empty lines and comments (starting with # or //)
                if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                    continue;
                }
                let parts: Vec<&str> = line.split('|').map(|s| s.trim()).collect();
                if parts.len() >= 3 {
                    let name = parts[0].to_string();
                    let pkg_version = parts[1].to_string();
                    let download_url = parts[2].to_string();
                    
                    let filename = download_url.split('/').last().unwrap_or("installer.exe").to_string();
                    let use_msiexec = filename.to_lowercase().ends_with(".msi");
                    
                    let install_args = if parts.len() >= 4 && !parts[3].is_empty() {
                        // Custom silent args from apps.txt
                        parts[3].split_whitespace().map(|s| s.to_string()).collect()
                    } else {
                        // Default silent args
                        let mut args = vec!["/quiet".to_string()];
                        if use_msiexec {
                            args.push("/norestart".to_string());
                        }
                        args
                    };

                    let registry_names = list_items(parts.get(4).copied())
                        .map(str::to_lowercase)
                        .collect();
                    let check_executables = list_items(parts.get(5).copied())
                        .map(str::to_owned)
                        .collect();

                    packages.push(Package {
                        name,
                        pkg_version,
                        download_url,
                        filename,
                        install_args,
                        use_msiexec,
                        registry_names,
                        check_executables,
                    });
                }
            }
        }


        packages
    })
}

fn list_items(field: Option<&str>) -> impl Iterator<Item = &str> {
    field.unwrap_or_default().split(';').map(str::trim).filter(|item| !item.is_empty())
}

/// Get or create the installers directory next to the exe
pub fn get_installers_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .map(|p| p.parent().unwrap_or(Path::new(".")).to_path_buf())
        .unwrap_or_else(|_| PathBuf::from("."));
    let dir = exe_dir.join("installers");
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Check if a package installer file exists locally
pub fn is_cached(pkg: &Package) -> bool {
    let dir = get_installers_dir();
    dir.join(&pkg.filename).exists()
}

/// Download a file from URL to the installers directory.
pub fn download_file<F>(url: &str, filename: &str, progress_cb: F) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64),
{
    let dest = get_installers_dir().join(filename);
    crate::download::download(url, &dest, &CANCEL_INSTALL, progress_cb)
        .map_err(|error| error.to_string())?;
    Ok(dest)
}

pub enum InstallOutcome {
    Installed,
    RestartRequired,
    RestartInitiated,
}

/// Install a package from its local file.
pub fn run_installer(pkg: &Package) -> Result<InstallOutcome, String> {
    let dir = get_installers_dir();
    let file_path = dir.join(&pkg.filename);
    if !file_path.is_file() {
        return Err(format!("Không tìm thấy tệp cài đặt {}", pkg.filename));
    }

    let log_name = format!("{}.install.log", pkg.filename);
    let log_path = dir.join(&log_name);
    let custom_msi_log = pkg.use_msiexec && pkg.install_args.iter().any(|arg| {
        arg.get(..2).is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case("/l") || prefix.eq_ignore_ascii_case("-l")
        })
    });
    let mut cmd = if pkg.use_msiexec {
        let mut command = Command::new("msiexec");
        command.arg("/i").arg(&file_path).args(&pkg.install_args);
        if !custom_msi_log {
            command.arg("/L*V").arg(&log_path);
        }
        command
    } else {
        let mut command = Command::new(&file_path);
        command.args(&pkg.install_args);
        if let Ok(log) = fs::File::create(&log_path) {
            if let Ok(stderr) = log.try_clone() {
                command.stdout(Stdio::from(log)).stderr(Stdio::from(stderr));
            }
        }
        command
    };

    // If python is detected elsewhere, add it to the path for this process
    if let Some(py_exe) = find_python_exe() {
        if let Some(py_dir) = py_exe.parent() {
            if let Ok(current_path) = std::env::var("PATH") {
                let new_path = format!("{};{}", py_dir.display(), current_path);
                cmd.env("PATH", new_path);
            }
        }
    }

    let mut retries = 0;
    loop {
        let code = wait_for_installer(&mut cmd)?.code().map(|value| value as u32);
        if pkg.use_msiexec && code == Some(1618) && retries < 3 {
            retries += 1;
            for _ in 0..20 {
                check_install_cancelled()?;
                std::thread::sleep(Duration::from_millis(100));
            }
            continue;
        }
        return install_outcome(code, pkg.use_msiexec).map_err(|error| {
            if !custom_msi_log && fs::metadata(&log_path).is_ok_and(|metadata| metadata.len() > 0) {
                format!("{error} · Xem {log_name}")
            } else {
                error
            }
        });
    }
}

fn check_install_cancelled() -> Result<(), String> {
    if CANCEL_INSTALL.load(Ordering::SeqCst) {
        return Err("Đã huỷ cài đặt.".into());
    }
    Ok(())
}

fn wait_for_installer(cmd: &mut Command) -> Result<ExitStatus, String> {
    check_install_cancelled()?;
    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Không mở được bộ cài ({e})"))?;

    loop {
        if let Err(error) = check_install_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }

        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("Không đọc được kết quả cài đặt ({e})")),
        }
    }
}

fn install_outcome(code: Option<u32>, msi: bool) -> Result<InstallOutcome, String> {
    match (msi, code) {
        (_, Some(0)) => Ok(InstallOutcome::Installed),
        (true, Some(3010)) => Ok(InstallOutcome::RestartRequired),
        (true, Some(1641)) => Ok(InstallOutcome::RestartInitiated),
        (true, Some(1602)) => Err("Bộ cài đã hủy (1602)".into()),
        (true, Some(1603)) => Err("Windows Installer báo lỗi (1603)".into()),
        (true, Some(1618)) => Err("Windows Installer vẫn đang bận (1618)".into()),
        (true, Some(code @ (1619 | 1620))) => {
            Err(format!("Windows Installer không mở được gói MSI ({code})"))
        }
        (true, Some(1638)) => Err("Windows Installer phát hiện phiên bản khác (1638)".into()),
        (_, Some(code)) if code > i32::MAX as u32 => Err(format!("Bộ cài báo lỗi 0x{code:08X}")),
        (_, Some(code)) => Err(format!("Bộ cài báo lỗi {code}")),
        (_, None) => Err("Bộ cài kết thúc mà không trả về mã lỗi".into()),
    }
}

/// Find python.exe in common installation paths if it's not in PATH
fn find_python_exe() -> Option<PathBuf> {
    // 1. Check if 'python' is already in PATH
    if Command::new("python").arg("--version").creation_flags(CREATE_NO_WINDOW).output().is_ok() {
        return Some(PathBuf::from("python"));
    }

    // 2. Check common Windows installation paths
    let local_app_data = std::env::var("LOCALAPPDATA").ok()?;
    let python_local_base = Path::new(&local_app_data).join("Programs").join("Python");
    
    if python_local_base.exists() {
        if let Ok(entries) = fs::read_dir(python_local_base) {
            for entry in entries.flatten() {
                let py_exe = entry.path().join("python.exe");
                if py_exe.exists() {
                    return Some(py_exe);
                }
            }
        }
    }

    let program_files = std::env::var("ProgramFiles").ok()?;
    let python_pf_base = Path::new(&program_files).join("Python");
    if python_pf_base.exists() {
        if let Ok(entries) = fs::read_dir(python_pf_base) {
            for entry in entries.flatten() {
                let py_exe = entry.path().join("python.exe");
                if py_exe.exists() {
                    return Some(py_exe);
                }
            }
        }
    }

    None
}

pub fn is_app_installed(pkg: &Package, installed_names: &[String]) -> bool {
    let name = pkg.name.to_lowercase();
    let in_registry = installed_names.iter().any(|candidate| {
        let candidate = candidate.trim();
        if pkg.registry_names.is_empty() {
            automatic_registry_match(candidate, &name)
        } else {
            pkg.registry_names.iter().any(|pattern| registry_name_matches(candidate, pattern))
        }
    });
    in_registry
        || pkg.check_executables.iter().any(|entry| executable_exists(entry))
        || (pkg.registry_names.is_empty() && pkg.check_executables.is_empty()
            && automatic_executable_exists(&name))
        || is_msi_installed(pkg)
}

pub fn is_msi_installed(pkg: &Package) -> bool {
    pkg.use_msiexec && crate::msi::is_installed(&get_installers_dir().join(&pkg.filename))
}

fn automatic_executable_exists(name: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name.is_empty() || Path::new(name).file_name().is_none_or(|leaf| leaf != name) {
        return false;
    }
    let compact: String = name.chars().filter(|ch| ch.is_alphanumeric()).collect();
    let executable = format!("{name}.exe");
    let compact_executable = format!("{compact}.exe");
    let search_compact = !compact.is_empty() && compact != name;
    executable_exists(&executable)
        || (search_compact && executable_exists(&compact_executable))
        || ["%ProgramFiles%", "%ProgramFiles(x86)%", "%LOCALAPPDATA%", "%LOCALAPPDATA%\\Programs"]
            .into_iter()
            .filter_map(expand_environment_path)
            .filter(|folder| folder.is_absolute())
            .any(|folder| {
                let app = folder.join(name);
                is_executable_file(&app.join(&executable))
                    || (search_compact && is_executable_file(&app.join(&compact_executable)))
            })
}

fn executable_exists(entry: &str) -> bool {
    let Some(expanded) = expand_environment_path(entry) else {
        return false;
    };
    if expanded.is_absolute() {
        return is_executable_file(&expanded);
    }
    if expanded.file_name() != Some(expanded.as_os_str()) {
        return false;
    }
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            dir.is_absolute() && is_executable_file(&dir.join(&expanded))
        })
    })
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

fn expand_environment_path(entry: &str) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;

    let source = w(entry);
    let required = unsafe { ExpandEnvironmentStringsW(source.as_ptr(), std::ptr::null_mut(), 0) };
    if required == 0 {
        return None;
    }
    let mut buffer = vec![0; required as usize];
    let written = unsafe { ExpandEnvironmentStringsW(source.as_ptr(), buffer.as_mut_ptr(), required) };
    if written == 0 || written > required {
        return None;
    }
    Some(std::ffi::OsString::from_wide(&buffer[..written as usize - 1]).into())
}

pub fn registry_installed_names() -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        RegOpenKeyExW, RegEnumKeyExW, RegQueryValueExW, RegCloseKey,
        HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER, KEY_READ,
        KEY_WOW64_64KEY, KEY_WOW64_32KEY,
    };

    // Standard uninstall paths, checking both 64-bit and 32-bit views
    let paths = [
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall", KEY_READ | KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall", KEY_READ | KEY_WOW64_32KEY),
        (HKEY_CURRENT_USER, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall", KEY_READ),
    ];

    let mut names = Vec::new();

    for (hkey_root, path_str, access) in paths {
        unsafe {
            let mut hkey = 0;
            let path_wide = w(path_str);
            if RegOpenKeyExW(hkey_root, path_wide.as_ptr(), 0, access, &mut hkey) == 0 {
                let mut index = 0;
                
                loop {
                    let mut name_buf = [0u16; 256];
                    let mut name_len = name_buf.len() as u32;
                    if RegEnumKeyExW(
                        hkey,
                        index,
                        name_buf.as_mut_ptr(),
                        &mut name_len,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ) == 0 {
                        let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]).to_lowercase();
                        if !key_name.is_empty() {
                            names.push(key_name);
                        }

                        let mut subkey = 0;
                        let subkey_name = name_buf.as_ptr();
                        
                        if RegOpenKeyExW(hkey, subkey_name, 0, access, &mut subkey) == 0 {
                            let mut val_buf = [0u16; 512];
                            let mut val_len = (val_buf.len() * 2) as u32;
                            
                            let val_name = w("DisplayName");
                            if RegQueryValueExW(subkey, val_name.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), val_buf.as_mut_ptr() as *mut _, &mut val_len) == 0 {
                                let display = String::from_utf16_lossy(&val_buf[..(val_len / 2) as usize]).trim_matches(char::from(0)).to_lowercase();
                                if !display.is_empty() {
                                    names.push(display);
                                }
                            }
                            let _ = RegCloseKey(subkey);
                        }
                        index += 1;
                    } else {
                        break;
                    }
                }
                let _ = RegCloseKey(hkey);
            }
        }
    }

    names
}

fn registry_name_matches(candidate: &str, pattern: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => !prefix.is_empty() && candidate.starts_with(prefix),
        None => candidate == pattern,
    }
}

fn automatic_registry_match(candidate: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if candidate == name {
        return true;
    }
    let Some(suffix) = candidate.strip_prefix(name).and_then(|tail| tail.strip_prefix(char::is_whitespace)) else {
        return false;
    };
    let suffix = suffix.trim();
    let suffix = suffix.strip_prefix("for windows").unwrap_or(suffix).trim();
    let suffix = suffix.strip_prefix("version ").unwrap_or(suffix);
    let suffix = suffix.strip_prefix('v').filter(|tail| tail.starts_with(|ch: char| ch.is_ascii_digit()))
        .unwrap_or(suffix);
    let (version, rest) = suffix.split_once(char::is_whitespace).unwrap_or((suffix, ""));
    let architecture = |value| matches!(value, "" | "x64" | "x86" | "arm64"
        | "(x64)" | "(x86)" | "(arm64)" | "64-bit" | "32-bit" | "(64-bit)" | "(32-bit)");
    architecture(suffix)
        || (version.split('.').all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
            && architecture(rest.trim()))
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
