//! Downloads the browser makes for itself, through Windows' own HTTP client: with the proxy and
//! the certificates Windows is set up with, and no library to ship.
use anyhow::{Context, Result, bail, ensure};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DECOMPRESSION,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};

/// Something of WinHTTP's that has to be closed.
struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void, what: &str) -> Result<Self> {
        ensure!(!handle.is_null(), "{what}: {}", std::io::Error::last_os_error());
        Ok(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is open, and this is its only owner.
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Host, port, path and whether it is HTTPS.
fn parts(url: &str) -> Result<(&str, u16, &str, bool)> {
    let (secure, rest) = match url.split_once("://") {
        Some(("https", rest)) => (true, rest),
        Some(("http", rest)) => (false, rest),
        _ => bail!("{url}: not an http or https address"),
    };
    let at = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(at);
    let path = path.split('#').next().unwrap_or_default();
    let (host, port) = match host.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().with_context(|| format!("{url}: the port is no number"))?),
        None => (host, if secure { 443 } else { 80 }),
    };
    ensure!(!host.is_empty() && !host.contains(['@', '[']), "{url}: this kind of address cannot be downloaded");
    Ok((host, port, path, secure))
}

/// Downloads a file of at most `max` bytes. Waits for the network: not for the main thread.
pub fn get(url: &str, max: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    request(url, "GET", None, max, &mut body)?;
    Ok(body)
}

/// As `get`, for a file too large to hold in memory.
pub fn download(url: &str, to: &std::path::Path, max: usize) -> Result<()> {
    let mut file = std::fs::File::create(to).with_context(|| to.display().to_string())?;
    request(url, "GET", None, max, &mut file)?;
    file.sync_all().with_context(|| to.display().to_string())
}

/// Sends `body`, which is of the type `kind`, and returns the answer, of at most `max` bytes.
pub fn post(url: &str, kind: &str, body: &[u8], max: usize) -> Result<Vec<u8>> {
    let mut answer = Vec::new();
    request(url, "POST", Some((kind, body)), max, &mut answer)?;
    Ok(answer)
}

fn request(url: &str, method: &str, body: Option<(&str, &[u8])>, max: usize, into: &mut dyn std::io::Write) -> Result<()> {
    let (host, port, path, secure) = parts(url)?;
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    let ok = |done: i32, what: &str| -> Result<()> {
        ensure!(done != 0, "{url}: {what}: {}", std::io::Error::last_os_error());
        Ok(())
    };
    // SAFETY: every text is zero-terminated and outlives its call, every handle is open, and
    // the buffers are as long as WinHTTP is told.
    unsafe {
        let session = Handle::new(WinHttpOpen(wide("R3DBrowser").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0), url)?;
        const MINUTE: i32 = 60_000;
        ok(WinHttpSetTimeouts(session.0, MINUTE, MINUTE, MINUTE, MINUTE), "timeouts")?;
        let connection = Handle::new(WinHttpConnect(session.0, wide(host).as_ptr(), port, 0), url)?;
        let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = Handle::new(WinHttpOpenRequest(connection.0, wide(method).as_ptr(), wide(&path).as_ptr(), null(), null(), null(), flags), url)?;
        // Lists are text and several megabytes. Windows 8.1 and later unpack; earlier ones ask for nothing packed.
        const GZIP_AND_DEFLATE: u32 = 3;
        let unpack = GZIP_AND_DEFLATE;
        WinHttpSetOption(request.0, WINHTTP_OPTION_DECOMPRESSION, (&raw const unpack).cast(), size_of::<u32>() as u32);
        let headers = body.map(|(kind, _)| wide(&format!("Content-Type: {kind}\r\n")));
        let (headers, headers_length) = headers.as_ref().map_or((null(), 0), |h| (h.as_ptr(), u32::MAX)); // Ends in a zero.
        let (data, length) = body.map_or((null(), 0), |(_, data)| (data.as_ptr().cast(), data.len() as u32));
        ok(WinHttpSendRequest(request.0, headers, headers_length, data, length, length, 0), "could not connect")?;
        ok(WinHttpReceiveResponse(request.0, null_mut()), "no answer")?;
        let (mut status, mut size) = (0u32, size_of::<u32>() as u32);
        let level = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        ok(WinHttpQueryHeaders(request.0, level, null(), (&raw mut status).cast(), &mut size, null_mut()), "no status")?;
        ensure!(status == 200, "{url}: HTTP {status}");
        let mut length = 0;
        let mut chunk = vec![0u8; 1 << 16];
        loop {
            let mut read = 0u32;
            ok(WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read), "the download broke off")?;
            if read == 0 {
                return Ok(());
            }
            length += read as usize;
            ensure!(length <= max, "{url}: larger than expected");
            into.write_all(&chunk[..read as usize]).with_context(|| format!("{url}: could not be saved"))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn addresses_are_taken_apart() {
        assert_eq!(parts("https://easylist.to/easylist/easylist.txt").unwrap(), ("easylist.to", 443, "/easylist/easylist.txt", true));
        assert_eq!(parts("http://127.0.0.1:8080/a?b=c#d").unwrap(), ("127.0.0.1", 8080, "/a?b=c", false));
        assert_eq!(parts("https://a.test").unwrap(), ("a.test", 443, "", true));
        for bad in ["ftp://a.test/", "a.test/list", "https:///list", "https://user@a.test/", "https://a.test:x/"] {
            assert!(parts(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_is_downloaded_whole_and_a_large_one_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]).into_owned();
                let answer = match request.split(' ').nth(1) {
                    Some("/list?x=1") => format!("HTTP/1.1 200 OK\r\nContent-Length: 70000\r\nConnection: close\r\n\r\n{}", "a".repeat(70000)),
                    _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                };
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        assert_eq!(get(&format!("{site}/list?x=1"), 70000).unwrap().len(), 70000);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("list");
        download(&format!("{site}/list?x=1"), &file, 70000).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), [b'a'; 70000]);
        assert!(download(&format!("{site}/list?x=1"), &file, 69999).is_err());
        assert!(format!("{:#}", get(&format!("{site}/list?x=1"), 69999).unwrap_err()).contains("larger than expected"));
        assert!(format!("{:#}", get(&format!("{site}/gone"), 70000).unwrap_err()).contains("HTTP 404"));
    }

    #[test]
    fn a_post_sends_its_body_and_its_type() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut stream = listener.incoming().next().unwrap().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            // The head, then as much body as it says.
            while !String::from_utf8_lossy(&request).contains("{\"a\":1}") {
                let length = stream.read(&mut chunk).unwrap();
                if length == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..length]);
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            tell.send(String::from_utf8_lossy(&request).into_owned()).unwrap();
        });
        assert_eq!(post(&format!("{site}/v1/crash"), "application/json", b"{\"a\":1}", 100).unwrap(), b"{}");
        let request = heard.recv().unwrap();
        assert!(request.starts_with("POST /v1/crash HTTP/1.1\r\n"), "{request}");
        assert!(request.contains("Content-Type: application/json\r\n") && request.ends_with("\r\n\r\n{\"a\":1}"), "{request}");
    }
}
