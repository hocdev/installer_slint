use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tempfile::NamedTempFile;
use windows_sys::Win32::Networking::WinInet::*;

const MAX_CONNECTIONS: u64 = 4;
const MIN_SEGMENT_BYTES: u64 = 4 * 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

pub fn download(
    url: &str,
    dest: &Path,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<()> {
    if dest.is_file() {
        return Ok(());
    }
    check_cancelled(cancelled)?;

    let mut temp = tempfile::Builder::new().suffix(".part").tempfile_in(
        dest.parent()
            .expect("Installer path has a parent directory"),
    )?;
    let session = InternetHandle::session()?;
    // A ranged GET tests the actual behavior. Reuse its body if the server sends the whole file.
    let probe = session
        .get(url, "Range: bytes=0-0\r\n")
        .and_then(|response| Ok((response.status()?, response)));
    let mut finished = false;
    let full_response = match probe {
        Ok((200, response)) => Some(response),
        Ok((206, response)) => {
            let resource = response
                .header(HTTP_QUERY_CONTENT_RANGE)
                .as_deref()
                .and_then(parse_content_range)
                .filter(|&(start, end, _)| start == 0 && end == 0)
                .zip(response.strong_etag());
            let identity = response.is_identity();
            drop(response);

            if let Some(((_, _, total), etag)) = resource.filter(|_| identity) {
                let connections = (total / MIN_SEGMENT_BYTES).min(MAX_CONNECTIONS);
                if connections >= 2 {
                    finished = download_segments(
                        url,
                        &temp,
                        total,
                        &etag,
                        connections,
                        cancelled,
                        &mut progress,
                    )?;
                }
            }
            None
        }
        _ => None,
    };

    check_cancelled(cancelled)?;
    if !finished {
        let response = match full_response {
            Some(response) => response,
            None => session.get(url, "")?,
        };
        let status = response.status()?;
        if status != 200 {
            return Err(io::Error::other(format!("HTTP {status}")));
        }
        let total = response
            .header(HTTP_QUERY_CONTENT_LENGTH)
            .and_then(|value| value.parse::<u64>().ok());
        progress(0, total.unwrap_or(0));
        let file = temp.as_file_mut();
        file.set_len(0)?;
        let mut last_update = Instant::now();
        copy_body(&response, file, total, cancelled, |downloaded, _| {
            if last_update.elapsed() >= PROGRESS_INTERVAL {
                progress(downloaded, total.unwrap_or(0));
                last_update = Instant::now();
            }
        })?;
    }

    check_cancelled(cancelled)?;
    match temp.persist_noclobber(dest) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists && dest.is_file() => {
            Ok(())
        }
        Err(error) => Err(error.error),
    }
}

fn download_segments(
    url: &str,
    temp: &NamedTempFile,
    total: u64,
    etag: &str,
    connections: u64,
    cancelled: &AtomicBool,
    progress: &mut impl FnMut(u64, u64),
) -> io::Result<bool> {
    check_cancelled(cancelled)?;
    temp.as_file().set_len(total)?;
    progress(0, total);
    let downloaded = AtomicU64::new(0);
    let stop_workers = AtomicBool::new(false);

    let finished = thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        let segment_size = total / connections;
        for index in 0..connections {
            let start = index * segment_size;
            let end = if index + 1 == connections {
                total - 1
            } else {
                start + segment_size - 1
            };
            let mut file = temp.reopen()?;
            let send = send.clone();
            let downloaded = &downloaded;
            let stop_workers = &stop_workers;
            scope.spawn(move || {
                let result = (|| {
                    check_cancelled(cancelled)?;
                    let session = InternetHandle::session()?;
                    let headers = format!("Range: bytes={start}-{end}\r\nIf-Range: {etag}\r\n");
                    let response = session.get(url, &headers)?;
                    let range = response
                        .header(HTTP_QUERY_CONTENT_RANGE)
                        .as_deref()
                        .and_then(parse_content_range);
                    if response.status()? != 206
                        || range != Some((start, end, total))
                        || response.strong_etag().as_deref() != Some(etag)
                        || !response.is_identity()
                    {
                        return Err(io::Error::other("Máy chủ trả về đoạn tải không hợp lệ."));
                    }

                    file.seek(SeekFrom::Start(start))?;
                    copy_body(
                        &response,
                        &mut file,
                        Some(end - start + 1),
                        stop_workers,
                        |_, bytes| {
                            downloaded.fetch_add(bytes, Relaxed);
                        },
                    )
                })();

                if result.is_err() {
                    stop_workers.store(true, Relaxed);
                }
                let _ = send.send(result);
            });
        }
        drop(send);

        let mut completed = 0;
        let mut last_reported = 0;
        loop {
            match receive.recv_timeout(PROGRESS_INTERVAL) {
                Ok(result) => completed += u64::from(result.is_ok()),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if cancelled.load(Relaxed) {
                        stop_workers.store(true, Relaxed);
                    }
                    let current = downloaded.load(Relaxed);
                    if current != last_reported && !stop_workers.load(Relaxed) {
                        progress(current, total);
                        last_reported = current;
                    }
                }
            }
        }
        Ok::<_, io::Error>(completed == connections)
    })?;

    check_cancelled(cancelled)?;
    Ok(finished)
}

fn copy_body(
    response: &InternetHandle,
    file: &mut File,
    expected: Option<u64>,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<()> {
    let mut buffer = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    loop {
        check_cancelled(cancelled)?;
        let mut bytes_read = 0;
        let read = unsafe {
            InternetReadFile(
                response.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut bytes_read,
            )
        };
        if read == 0 {
            return Err(io::Error::last_os_error());
        }
        if bytes_read == 0 {
            return match expected {
                Some(size) if downloaded != size => Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Tệp tải xuống chưa đủ dữ liệu.",
                )),
                _ => Ok(()),
            };
        }
        downloaded += u64::from(bytes_read);
        if expected.is_some_and(|size| downloaded > size) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Dữ liệu tải xuống vượt quá kích thước dự kiến.",
            ));
        }
        file.write_all(&buffer[..bytes_read as usize])?;
        progress(downloaded, u64::from(bytes_read));
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Relaxed) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Đã huỷ tải xuống.",
        ));
    }
    Ok(())
}

fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, total) = (start.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (start <= end && end < total).then_some((start, end, total))
}

struct InternetHandle(*mut c_void);

impl InternetHandle {
    fn session() -> io::Result<Self> {
        let agent = wide("InstallerApp");
        let handle = unsafe {
            InternetOpenW(
                agent.as_ptr(),
                INTERNET_OPEN_TYPE_PRECONFIG,
                null(),
                null(),
                0,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let session = Self(handle);
        for (option, value) in [
            (INTERNET_OPTION_CONNECT_TIMEOUT, 15_000u32),
            (INTERNET_OPTION_RECEIVE_TIMEOUT, 15_000),
            (INTERNET_OPTION_SEND_TIMEOUT, 15_000),
        ] {
            if unsafe { InternetSetOptionW(session.0, option, (&value as *const u32).cast(), 4) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(session)
    }

    fn get(&self, url: &str, extra_headers: &str) -> io::Result<Self> {
        let url = wide(url);
        let headers = wide(&format!("Accept-Encoding: identity\r\n{extra_headers}"));
        let handle = unsafe {
            InternetOpenUrlW(
                self.0,
                url.as_ptr(),
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_UI,
                0,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    fn status(&self) -> io::Result<u32> {
        let mut status = 0u32;
        let mut size = 4;
        let result = unsafe {
            HttpQueryInfoW(
                self.0,
                HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER,
                (&mut status as *mut u32).cast(),
                &mut size,
                null_mut(),
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status)
    }

    fn header(&self, query: u32) -> Option<String> {
        let mut buffer = [0u16; 1024];
        let mut bytes = (buffer.len() * 2) as u32;
        let result = unsafe {
            HttpQueryInfoW(
                self.0,
                query,
                buffer.as_mut_ptr().cast(),
                &mut bytes,
                null_mut(),
            )
        };
        (result != 0).then(|| {
            String::from_utf16_lossy(&buffer[..bytes as usize / 2])
                .trim()
                .to_owned()
        })
    }

    fn is_identity(&self) -> bool {
        self.header(HTTP_QUERY_CONTENT_ENCODING)
            .is_none_or(|encoding| encoding.eq_ignore_ascii_case("identity"))
    }

    fn strong_etag(&self) -> Option<String> {
        self.header(HTTP_QUERY_ETAG).filter(|etag| {
            etag.strip_prefix('"')
                .and_then(|tag| tag.strip_suffix('"'))
                .is_some_and(|tag| tag.bytes().all(|byte| matches!(byte, 0x21 | 0x23..=0x7e)))
        })
    }
}

impl Drop for InternetHandle {
    fn drop(&mut self) {
        unsafe { InternetCloseHandle(self.0) };
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
