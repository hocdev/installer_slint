#![allow(warnings)]
pub fn test_wininet() {
    use windows::Win32::Networking::WinInet::{
        InternetOpenW, InternetOpenUrlW, InternetReadFile, HttpQueryInfoW, InternetCloseHandle,
        INTERNET_FLAG_RELOAD, INTERNET_FLAG_SECURE,
        HTTP_QUERY_CONTENT_LENGTH, HTTP_QUERY_FLAG_NUMBER,
    };
    use windows::core::PCWSTR;
    use std::ffi::c_void;

    unsafe {
        let h = InternetOpenW(PCWSTR::null(), 0, PCWSTR::null(), PCWSTR::null(), 0);
        let valid = !h.is_null();
        let query_res = HttpQueryInfoW(
            h,
            HTTP_QUERY_CONTENT_LENGTH | HTTP_QUERY_FLAG_NUMBER,
            std::ptr::null_mut(),
            &mut 0,
            &mut 0,
        );
        let read = InternetReadFile(h, std::ptr::null_mut(), 0, &mut 0);
    }
}
