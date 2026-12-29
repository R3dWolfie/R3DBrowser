//! Downloads the browser makes for itself, through Windows' own HTTP client: with the proxy and
//! the certificates Windows is set up with, and no library to ship.
use anyhow::{Context, Result, bail, ensure};
use r3dbrowser_core::sync::api::{Answer, MAX_ANSWER, Request};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DECOMPRESSION,
    WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_CUSTOM, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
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

/// Several requests to one server, which share a connection. What is asked through it carries the
/// token of an account: it follows no redirect, which could take that elsewhere, and keeps no cookies.
pub struct Session(Handle);

// SAFETY: WinHTTP's sessions may be used by several threads at once.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

impl Session {
    pub fn open() -> Result<Self> {
        Ok(Self(session(concat!("R3DBrowser/", env!("CARGO_PKG_VERSION")), "WinHTTP")?))
    }

    /// Sends a request of sync and returns the answer, whatever its status. Waits for the
    /// network: not for the main thread.
    pub fn send(&self, request: &Request) -> Result<Answer> {
        let mut headers = "Accept: application/json\r\n".to_string();
        if let Some(token) = &request.token {
            ensure!(!token.contains(char::is_control), "that is no token");
            headers += &format!("Authorization: Bearer {token}\r\n");
        }
        if request.body.is_some() {
            headers += "Content-Type: application/json\r\n";
        }
        let reply = ask(&self.0, &request.url, request.method, &headers, request.body.as_deref(), WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS)?;
        let mut body = Vec::new();
        reply.read(&request.url, MAX_ANSWER, &mut body)?;
        Ok(Answer { status: reply.number(WINHTTP_QUERY_STATUS_CODE).unwrap_or(0), retry: reply.text("Retry-After").and_then(|text| text.trim().parse().ok()), body })
    }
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
    let headers = body.map_or(String::new(), |(kind, _)| format!("Content-Type: {kind}\r\n"));
    let session = session("R3DBrowser", url)?;
    let reply = ask(&session, url, method, &headers, body.map(|(_, data)| data), 0)?;
    let status = reply.number(WINHTTP_QUERY_STATUS_CODE).with_context(|| format!("{url}: no status"))?;
    ensure!(status == 200, "{url}: HTTP {status}");
    reply.read(url, max, into)
}

fn worked(done: i32, url: &str, what: &str) -> Result<()> {
    ensure!(done != 0, "{url}: {what}: {}", std::io::Error::last_os_error());
    Ok(())
}

fn session(agent: &str, url: &str) -> Result<Handle> {
    const MINUTE: i32 = 60_000;
    // SAFETY: the text is zero-terminated and outlives the call, and the handle is open.
    unsafe {
        let session = Handle::new(WinHttpOpen(wide(agent).as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0), url)?;
        worked(WinHttpSetTimeouts(session.0, MINUTE, MINUTE, MINUTE, MINUTE), url, "timeouts")?;
        Ok(session)
    }
}

/// A request that was answered. It is closed before its connection.
struct Reply {
    request: Handle,
    _connection: Handle,
}

/// Sends a request and waits for the head of the answer. `without` are the features of WinHTTP
/// that it is to go without.
fn ask(session: &Handle, url: &str, method: &str, headers: &str, body: Option<&[u8]>, without: u32) -> Result<Reply> {
    let (host, port, path, secure) = parts(url)?;
    let path = if path.starts_with('/') { path.to_string() } else { format!("/{path}") };
    // SAFETY: every text is zero-terminated and outlives its call, every handle is open, and
    // the buffers are as long as WinHTTP is told.
    unsafe {
        let connection = Handle::new(WinHttpConnect(session.0, wide(host).as_ptr(), port, 0), url)?;
        let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = Handle::new(WinHttpOpenRequest(connection.0, wide(method).as_ptr(), wide(&path).as_ptr(), null(), null(), null(), flags), url)?;
        // Lists are text and several megabytes. Windows 8.1 and later unpack; earlier ones ask for nothing packed.
        const GZIP_AND_DEFLATE: u32 = 3;
        let unpack = GZIP_AND_DEFLATE;
        WinHttpSetOption(request.0, WINHTTP_OPTION_DECOMPRESSION, (&raw const unpack).cast(), size_of::<u32>() as u32);
        if without != 0 {
            let set = WinHttpSetOption(request.0, WINHTTP_OPTION_DISABLE_FEATURE, (&raw const without).cast(), size_of::<u32>() as u32);
            worked(set, url, "could not set up the request")?;
        }
        let text = wide(headers);
        let (headers, headers_length) = if headers.is_empty() { (null(), 0) } else { (text.as_ptr(), u32::MAX) }; // Ends in a zero.
        let (data, length) = body.map_or((null(), 0), |data| (data.as_ptr().cast(), data.len() as u32));
        worked(WinHttpSendRequest(request.0, headers, headers_length, data, length, length, 0), url, "could not connect")?;
        worked(WinHttpReceiveResponse(request.0, null_mut()), url, "no answer")?;
        Ok(Reply { request, _connection: connection })
    }
}

impl Reply {
    /// A header by its name. WinHTTP has a number for `Retry-After`, but finds nothing by it.
    fn text(&self, name: &str) -> Option<String> {
        let mut text = vec![0u16; 256];
        let mut size = (text.len() * 2) as u32;
        // SAFETY: the handle is open, the name ends in a zero, and the buffer is as long as WinHTTP is told.
        let done = unsafe { WinHttpQueryHeaders(self.request.0, WINHTTP_QUERY_CUSTOM, wide(name).as_ptr(), text.as_mut_ptr().cast(), &mut size, null_mut()) };
        (done != 0).then(|| String::from_utf16_lossy(&text[..size as usize / 2]))
    }

    /// The status, or another number of the answer's head.
    fn number(&self, which: u32) -> Option<u32> {
        let (mut number, mut size) = (0u32, size_of::<u32>() as u32);
        // SAFETY: the handle is open, and the buffer as long as WinHTTP is told.
        let done = unsafe { WinHttpQueryHeaders(self.request.0, which | WINHTTP_QUERY_FLAG_NUMBER, null(), (&raw mut number).cast(), &mut size, null_mut()) };
        (done != 0).then_some(number)
    }

    fn read(&self, url: &str, max: usize, into: &mut dyn std::io::Write) -> Result<()> {
        let mut length = 0;
        let mut chunk = vec![0u8; 1 << 16];
        loop {
            let mut read = 0u32;
            // SAFETY: as above.
            worked(unsafe { WinHttpReadData(self.request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read) }, url, "the download broke off")?;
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

    /// What sync needs of a request: the token, any status, how long to wait, and nothing that
    /// would take the token elsewhere.
    #[test]
    fn sync_asks_with_its_token_and_hears_any_status() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let (tell, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (mut request, mut chunk) = (Vec::new(), [0; 4096]);
                let text = loop {
                    let length = stream.read(&mut chunk).unwrap_or(0);
                    request.extend_from_slice(&chunk[..length]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if length == 0 || text.ends_with("\r\n\r\n") && !text.starts_with("POST") || text.ends_with("{\"a\":1}") {
                        break text;
                    }
                };
                let (head, body) = match text.split(' ').nth(1) {
                    Some("/v1/busy") => ("429 Too Many Requests\r\nRetry-After: 120", "{\"error\":\"too_many\"}"),
                    Some("/v1/elsewhere") => ("302 Found\r\nLocation: /v1/stolen", ""),
                    _ => ("200 OK\r\nSet-Cookie: followed=you", "{}"),
                };
                let _ = stream.write_all(format!("HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
                tell.send(text).unwrap();
            }
        });
        let session = Session::open().unwrap();
        let ask = |method: &'static str, path: &str, body: Option<&[u8]>| {
            let request = Request { method, url: format!("{site}{path}"), token: Some("abc-123_x".into()), body: body.map(Into::into) };
            (session.send(&request).unwrap(), heard.recv().unwrap())
        };
        let (answer, request) = ask("POST", "/v1/sync/bookmarks", Some(b"{\"a\":1}"));
        assert_eq!((answer.status, answer.retry, &answer.body[..]), (200, None, &b"{}"[..]));
        assert!(request.starts_with("POST /v1/sync/bookmarks HTTP/1.1\r\n") && request.ends_with("\r\n\r\n{\"a\":1}"), "{request}");
        assert!(request.contains("Authorization: Bearer abc-123_x\r\n") && request.contains("Content-Type: application/json\r\n"), "{request}");
        let (_, request) = ask("GET", "/v1/sync/bookmarks?since=1", None);
        assert!(request.starts_with("GET /v1/sync/bookmarks?since=1 HTTP/1.1\r\n") && !request.contains("Cookie:"), "{request}");
        let (answer, _) = ask("DELETE", "/v1/busy", None);
        assert_eq!((answer.status, answer.retry, &answer.body[..]), (429, Some(120), &b"{\"error\":\"too_many\"}"[..]));
        let (answer, request) = ask("GET", "/v1/elsewhere", None);
        assert_eq!(answer.status, 302);
        assert!(request.starts_with("GET /v1/elsewhere"));
        assert!(heard.try_recv().is_err(), "the token went after a redirect");
        // A token with a line break in it could bring headers of its own.
        let forged = Request { method: "GET", url: format!("{site}/v1/x"), token: Some("a\r\nX: y".into()), body: None };
        assert!(session.send(&forged).is_err());
    }
}
