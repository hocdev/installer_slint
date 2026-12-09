use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::ApplicationInstallationAndServicing::*;

pub fn is_installed(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut database = 0;
    if unsafe { MsiOpenDatabaseW(path.as_ptr(), MSIDBOPEN_READONLY, &mut database) }
        != ERROR_SUCCESS
    {
        return false;
    }
    let database = Handle(database);
    if property(&database, "ProductCode")
        .is_some_and(|code| unsafe { MsiQueryProductStateW(code.as_ptr()) == INSTALLSTATE_DEFAULT })
    {
        return true;
    }
    property(&database, "UpgradeCode").is_some_and(|code| {
        let mut product = [0; 39];
        for index in 0.. {
            if unsafe { MsiEnumRelatedProductsW(code.as_ptr(), 0, index, product.as_mut_ptr()) }
                != ERROR_SUCCESS
            {
                break;
            }
            if unsafe { MsiQueryProductStateW(product.as_ptr()) } == INSTALLSTATE_DEFAULT {
                return true;
            }
        }
        false
    })
}

fn property(database: &Handle, name: &str) -> Option<[u16; 39]> {
    let query: Vec<_> = format!("SELECT `Value` FROM `Property` WHERE `Property` = '{name}'")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut view = 0;
    if unsafe { MsiDatabaseOpenViewW(database.0, query.as_ptr(), &mut view) } != ERROR_SUCCESS {
        return None;
    }
    let view = Handle(view);
    if unsafe { MsiViewExecute(view.0, 0) } != ERROR_SUCCESS {
        return None;
    }
    let mut record = 0;
    if unsafe { MsiViewFetch(view.0, &mut record) } != ERROR_SUCCESS {
        return None;
    }
    let record = Handle(record);
    let mut code = [0; 39];
    let mut len = code.len() as u32;
    let result = unsafe { MsiRecordGetStringW(record.0, 1, code.as_mut_ptr(), &mut len) };
    (result == ERROR_SUCCESS && len == 38).then_some(code)
}

struct Handle(MSIHANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { MsiCloseHandle(self.0) };
    }
}
