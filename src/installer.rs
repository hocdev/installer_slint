use std::process::Command;
use std::path::{Path, PathBuf};
use std::fs;
use std::os::windows::process::CommandExt;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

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
    pub check_cmd: String,
    pub check_args: Vec<String>,
}

pub static PACKAGES: OnceLock<Vec<Package>> = OnceLock::new();
static REGISTRY_INSTALLED_NAMES: OnceLock<Vec<String>> = OnceLock::new();

/// Get or load packages list
pub fn get_packages() -> &'static Vec<Package> {
    PACKAGES.get_or_init(|| {
        let mut packages = Vec::new();
        let apps_txt = std::env::current_exe()
            .map(|p| p.parent().unwrap_or(Path::new(".")).join("apps.txt"))
            .unwrap_or_else(|_| PathBuf::from("apps.txt"));

        if let Ok(content) = fs::read_to_string(&apps_txt) {
            for line in content.lines() {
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

                    let mut check_cmd = String::new();
                    let mut check_args = Vec::new();

                    let name_lower = name.to_lowercase();
                    if name_lower.contains("python") {
                        check_cmd = "python".to_string();
                        check_args = vec!["--version".to_string()];
                    } else if name_lower.contains("node") {
                        check_cmd = "node".to_string();
                        check_args = vec!["-v".to_string()];
                    } else if name_lower == "git" || name_lower.contains("git ") {
                        check_cmd = "git".to_string();
                        check_args = vec!["--version".to_string()];
                    } else if name_lower == "go" || name_lower.contains("golang") {
                        check_cmd = "go".to_string();
                        check_args = vec!["version".to_string()];
                    } else if name_lower.contains("antigravity") {
                        check_cmd = "antigravity".to_string();
                        check_args = vec!["--version".to_string()];
                    }

                    packages.push(Package {
                        name,
                        pkg_version,
                        download_url,
                        filename,
                        install_args,
                        use_msiexec,
                        check_cmd,
                        check_args,
                    });
                }
            }
        }


        packages
    })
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

/// Install a package from its local file.
/// Returns Ok(()) on success.
pub fn run_installer(pkg: &Package) -> Result<(), String> {
    let dir = get_installers_dir();
    let file_path = dir.join(&pkg.filename);

    if !file_path.exists() {
        return Err(format!("Installer file not found: {}", pkg.filename));
    }

    let file_path_str = file_path.to_string_lossy().to_string();
    let mut cmd = if pkg.use_msiexec {
        // MSI: use msiexec /i file.msi /quiet
        let mut args: Vec<&str> = vec!["/i", &file_path_str];
        for a in &pkg.install_args {
            args.push(a);
        }
        let mut c = Command::new("msiexec");
        c.args(&args);
        c
    } else {
        // EXE installer
        let mut c = Command::new(&file_path);
        c.args(&pkg.install_args);
        c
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

    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to spawn process: {}", e))?;

    // Wait and check cancellation
    loop {
        if CANCEL_INSTALL.load(Ordering::SeqCst) {
            let _ = child.kill();
            return Err("Đã huỷ cài đặt.".to_string());
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                } else {
                    let code = status.code().unwrap_or(-1);
                    return Err(format!("Installer exited with code {}", code));
                }
            }
            Ok(None) => {
                // Not ready, sleep brief to yield
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(format!("Error waiting for process: {}", e)),
        }
    }
}

/// Find python.exe in common installation paths if it's not in PATH
pub fn find_python_exe() -> Option<PathBuf> {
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

/// Find antigravity.exe in common installation paths
pub fn find_antigravity_exe() -> Option<PathBuf> {
    // 1. Check if 'antigravity' is already in PATH
    if Command::new("antigravity").arg("--version").creation_flags(CREATE_NO_WINDOW).output().is_ok() {
        return Some(PathBuf::from("antigravity"));
    }

    // 2. Check common Windows installation paths
    let local_app_data = std::env::var("LOCALAPPDATA").ok()?;
    let ag_local = Path::new(&local_app_data).join("Antigravity").join("Antigravity.exe");
    if ag_local.exists() {
        return Some(ag_local);
    }

    let program_files = std::env::var("ProgramFiles").ok()?;
    let ag_pf = Path::new(&program_files).join("Antigravity").join("Antigravity.exe");
    if ag_pf.exists() {
        return Some(ag_pf);
    }

    None
}

/// Check if an app is installed by looking at the Windows Registry
pub fn is_app_installed_in_registry(display_name: &str) -> bool {
    let search_name = display_name.to_lowercase();
    registry_installed_names()
        .iter()
        .any(|candidate| registry_name_matches(candidate, &search_name))
}

fn registry_installed_names() -> &'static Vec<String> {
    REGISTRY_INSTALLED_NAMES.get_or_init(collect_registry_installed_names)
}

fn collect_registry_installed_names() -> Vec<String> {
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

fn registry_name_matches(candidate: &str, search_name: &str) -> bool {
    let candidate = candidate.trim().to_lowercase();
    let search_name = search_name.trim().to_lowercase();

    match search_name.as_str() {
        // Short names must not use raw substring matching. Otherwise "Go"
        // matches Google entries and "Git" can match GitHub-related entries.
        "go" => {
            candidate == "go"
                || candidate.starts_with("go ")
                || candidate.starts_with("go programming language")
                || candidate.starts_with("golang")
        }
        "git" => {
            candidate == "git"
                || candidate.starts_with("git ")
                || candidate.starts_with("git version")
                || candidate.starts_with("git for windows")
        }
        _ => candidate.contains(&search_name),
    }
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
