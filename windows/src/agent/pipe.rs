//! The way in for agents: a named pipe, where the Linux version has a socket in a folder of the
//! user's own. Windows has one list of pipes for the whole computer, so who may open this one is
//! written on the pipe itself (core/src/agent/pipe.rs): the user alone, never over the network, and
//! no process in an app container or at low integrity, which is what our own page processes are.
//!
//! WebKit and GTK belong to the main thread, and a pipe is waited for, so each connection has a
//! thread that reads the calls and writes the answers. What a call does happens on the main thread.
use anyhow::{Context, Result, anyhow, bail, ensure};
use gtk::glib;
use r3dbrowser_core::agent::{frame, next_id, pipe, protocol, size};
use serde_json::Value;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    HANDLE_FLAG_INHERIT, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT};
use windows_sys::Win32::Security::{EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent, WaitForMultipleObjects};

/// `SDDL_REVISION_1`.
const REVISION: u32 = 1;
/// How much of a call or an answer Windows holds for the other side.
const BUFFER: u32 = 64 * 1024;

/// A handle of Windows, closed with its last owner.
struct Handle(HANDLE);

// SAFETY: a handle is a number that any thread may use.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: ours, and not used after this.
        unsafe { CloseHandle(self.0) };
    }
}

fn failed(what: &str) -> anyhow::Error {
    anyhow!("{what}: {}", io::Error::last_os_error())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The user this process runs as, as Windows identifies them.
struct User {
    /// A `TOKEN_USER`, with the identifier it points to behind it.
    held: Vec<u64>,
    text: String,
}

impl User {
    fn current() -> Result<Self> {
        let mut token = null_mut();
        // SAFETY: plain calls for this process's own token. `held` is as long as Windows asked for,
        // and lined up as its structure needs.
        unsafe {
            ensure!(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0, failed("This process's token cannot be read"));
            let token = Handle(token);
            let mut length = 0;
            GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut length);
            let mut held = vec![0u64; (length as usize).div_ceil(8).max(1)];
            ensure!(GetTokenInformation(token.0, TokenUser, held.as_mut_ptr().cast(), length, &mut length) != 0, failed("The token names no user"));
            let mut out = null_mut();
            ensure!(ConvertSidToStringSidW((*held.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut out) != 0, failed("The user has no identifier"));
            let length = (0..).take_while(|&at| *out.add(at) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(out, length));
            LocalFree(out as HLOCAL);
            Ok(Self { held, text })
        }
    }

    fn sid(&self) -> PSID {
        // SAFETY: `held` is the structure Windows filled in, for as long as `self`.
        unsafe { (*self.held.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

/// The name of the pipe for the browser with this data folder, with a zero at its end.
fn name(user: &User, data: &Path) -> Result<Vec<u16>> {
    Ok(wide(&pipe::name(&user.text, &data.to_string_lossy()).context("The user has no usable identifier")?))
}

/// Who may open the pipe, as Windows keeps it. Freed with its owner.
struct Rights(PSECURITY_DESCRIPTOR);

// SAFETY: memory of our own that is only read.
unsafe impl Send for Rights {}

impl Rights {
    fn of(user: &User) -> Result<Self> {
        let text = wide(&pipe::security(&user.text).context("The user has no usable identifier")?);
        let mut descriptor = null_mut();
        // SAFETY: the text ends in a zero, and `descriptor` is there for the answer.
        let made = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), REVISION, &mut descriptor, null_mut()) };
        ensure!(made != 0, failed("Windows does not take the pipe's rights"));
        Ok(Self(descriptor))
    }
}

impl Drop for Rights {
    fn drop(&mut self) {
        // SAFETY: from `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
        unsafe { LocalFree(self.0 as HLOCAL) };
    }
}

/// One more place at the pipe for a client to connect to. The first one is made so that it fails
/// if the name is taken: nobody else has put a pipe there for agents to walk into.
fn instance(name: &[u16], rights: &Rights, first: bool) -> Result<Handle> {
    let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: rights.0, bInheritHandle: 0 };
    let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    // SAFETY: the name ends in a zero, and the attributes are there as long as the call.
    let made = unsafe { CreateNamedPipeW(name.as_ptr(), open, mode, PIPE_UNLIMITED_INSTANCES, BUFFER, BUFFER, 0, &attributes) };
    if made == INVALID_HANDLE_VALUE {
        // SAFETY: a plain call.
        if first && unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
            bail!("Another program owns the agent pipe");
        }
        return Err(failed("The agent pipe cannot be made"));
    }
    Ok(Handle(made))
}

/// An event that is set by hand and stays set.
fn event() -> Result<Handle> {
    // SAFETY: a plain call.
    let made = unsafe { CreateEventW(null(), 1, 0, null()) };
    ensure!(!made.is_null(), failed("Windows makes no event"));
    Ok(Handle(made))
}

/// One end of the pipe in the browser. Whatever it waits for, it stops waiting when the server ends.
struct Link {
    pipe: Handle,
    /// Set when what was asked of the pipe is done.
    done: Handle,
    stop: Arc<Handle>,
}

impl Link {
    fn new(pipe: Handle, stop: &Arc<Handle>) -> Result<Self> {
        Ok(Self { pipe, done: event()?, stop: stop.clone() })
    }

    /// Waits for what `start` asked of the pipe. Gives how many bytes it was.
    fn wait(&self, start: impl FnOnce(*mut OVERLAPPED) -> i32) -> io::Result<u32> {
        // SAFETY: `asked` is where it is until Windows is done with it: an operation that is
        // given up is waited for before this returns.
        unsafe {
            let mut asked: OVERLAPPED = std::mem::zeroed();
            asked.hEvent = self.done.0;
            if start(&mut asked) == 0 {
                match GetLastError() {
                    ERROR_IO_PENDING => {}
                    ERROR_PIPE_CONNECTED => return Ok(0), // A client was there before it was waited for.
                    other => return Err(io::Error::from_raw_os_error(other as i32)),
                }
            }
            let both = [self.done.0, self.stop.0];
            let mut count = 0;
            if WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) != WAIT_OBJECT_0 {
                CancelIoEx(self.pipe.0, &asked);
                GetOverlappedResult(self.pipe.0, &asked, &mut count, 1);
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "Agent control ended"));
            }
            if GetOverlappedResult(self.pipe.0, &asked, &mut count, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(count)
        }
    }

    /// Waits for a client.
    fn connect(&self) -> io::Result<()> {
        // SAFETY: the pipe and what `wait` hands in are valid for the call.
        self.wait(|asked| unsafe { ConnectNamedPipe(self.pipe.0, asked) }).map(drop)
    }
}

impl Read for &Link {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = buffer.len().min(u32::MAX as usize) as u32;
        // SAFETY: the buffer is there, and not touched, until `wait` returns.
        self.wait(|asked| unsafe { ReadFile(self.pipe.0, buffer.as_mut_ptr(), length, null_mut(), asked) }).map(|count| count as usize)
    }
}

impl Write for &Link {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        // In pieces, so that a long answer can be given up between them.
        let length = buffer.len().min(1024 * 1024) as u32;
        // SAFETY: as in `read`.
        self.wait(|asked| unsafe { WriteFile(self.pipe.0, buffer.as_ptr(), length, null_mut(), asked) }).map(|count| count as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: ours. A client that still reads finds the pipe closed.
        unsafe { DisconnectNamedPipe(self.pipe.0) };
    }
}

/// What a connection tells the main thread.
pub enum Heard {
    /// A client is there, under this number.
    Came(u32),
    /// It calls a tool. The answer goes into the channel; dropping that ends the connection.
    Calls(u32, Value, mpsc::Sender<Value>),
    Left(u32),
}

/// On the main thread, in the order it was said.
fn tell(heard: Heard) {
    glib::idle_add_once(move || super::heard(heard));
}

/// Reads calls and writes their answers until the client leaves or the server ends.
fn serve(link: &Link, id: u32) -> Result<()> {
    let mut stream = link;
    loop {
        let mut header = [0; 4];
        stream.read_exact(&mut header)?;
        let mut call = vec![0; size(header, protocol::MAX_REQUEST)?];
        stream.read_exact(&mut call)?;
        let (answer, answered) = mpsc::channel();
        tell(Heard::Calls(id, serde_json::from_slice(&call)?, answer));
        let answer = answered.recv().context("Agent control is off")?;
        stream.write_all(&frame(&serde_json::to_vec(&answer)?))?;
    }
}

/// Lets clients in, one thread each, until the server ends.
fn listen(mut waiting: Link, name: Vec<u16>, rights: Rights) {
    while waiting.connect().is_ok() {
        // The next place first, so that there is never none for another client to find.
        let next = instance(&name, &rights, false).and_then(|pipe| Link::new(pipe, &waiting.stop));
        let link = match next {
            Ok(next) => std::mem::replace(&mut waiting, next),
            Err(_) => return,
        };
        std::thread::spawn(move || {
            let id = next_id();
            tell(Heard::Came(id));
            let _ = serve(&link, id);
            tell(Heard::Left(id));
        });
    }
}

/// The pipe while agents are allowed. Dropping it closes the pipe and every connection.
pub struct Server {
    stop: Arc<Handle>,
}

impl Server {
    /// Opens the pipe of the browser with this data folder.
    pub fn start(data: &Path) -> Result<Self> {
        let user = User::current()?;
        let (name, rights) = (name(&user, data)?, Rights::of(&user)?);
        let stop = Arc::new(event()?);
        let first = Link::new(instance(&name, &rights, true)?, &stop)?;
        std::thread::spawn(move || listen(first, name, rights));
        Ok(Self { stop })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // SAFETY: the event is ours. Every thread that waits at the pipe waits for it too.
        unsafe { SetEvent(self.stop.0) };
    }
}

/// Whether the other end of a pipe was made by this user: no other can make one that says so.
fn is_ours(pipe: HANDLE, user: &User) -> bool {
    let (mut owner, mut descriptor) = (null_mut(), null_mut());
    // SAFETY: `pipe` is open, and the two are there for the answers. `owner` points into `descriptor`.
    unsafe {
        if GetSecurityInfo(pipe, SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, null_mut(), null_mut(), null_mut(), &mut descriptor) != 0 {
            return false;
        }
        let ours = !owner.is_null() && EqualSid(owner, user.sid()) != 0;
        LocalFree(descriptor as HLOCAL);
        ours
    }
}

/// Opens the pipe of a browser that runs with this data folder: `None` if there is none.
fn open(name: &[u16], user: &User) -> Result<Option<std::fs::File>> {
    loop {
        // The browser learns who we are and no more: it cannot act in our name.
        let flags = SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
        // SAFETY: the name ends in a zero.
        let pipe = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, null(), OPEN_EXISTING, flags, null_mut()) };
        if pipe != INVALID_HANDLE_VALUE {
            // SAFETY: just opened, and owned by the file from here on.
            let file = unsafe { std::fs::File::from_raw_handle(pipe) };
            ensure!(is_ours(file.as_raw_handle(), user), "Browser belongs to another user");
            return Ok(Some(file));
        }
        // SAFETY: plain calls. Every place at the pipe is taken for a moment: until one is free.
        match unsafe { GetLastError() } {
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_PIPE_BUSY => drop(unsafe { WaitNamedPipeW(name.as_ptr(), 2000) }),
            _ => return Err(failed("The browser's pipe cannot be opened")),
        }
    }
}

/// Connects the adapter to the browser that runs with this data folder: `None` if none does.
pub fn reach(data: &Path) -> Result<Option<std::fs::File>> {
    let user = User::current()?;
    open(&name(&user, data)?, &user)
}

/// The same, but `start` is called if none runs, and has to start one or say why not.
pub fn connect(data: &Path, start: impl FnOnce() -> Result<()>) -> Result<std::fs::File> {
    if let Some(pipe) = reach(data)? {
        return Ok(pipe);
    }
    start()?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(pipe) = reach(data)? {
            return Ok(pipe);
        }
        ensure!(Instant::now() < deadline, "Browser did not start. Check the Agent Control setting.");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Keeps a program that the adapter starts from holding on to what the adapter's client reads and writes.
pub fn keep_to_ourselves(handle: &impl AsRawHandle) {
    // SAFETY: a plain call for a handle of this process; nothing happens if there is none.
    unsafe { SetHandleInformation(handle.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs no window: the pipe is made as the browser makes it, and looked at as Windows has it.
    #[test]
    fn the_pipe_is_the_users_own_and_there_is_one() {
        let data = tempfile::tempdir().unwrap();
        let user = User::current().unwrap();
        assert!(user.text.starts_with("S-1-"), "{}", user.text);
        let (name, rights) = (name(&user, data.path()).unwrap(), Rights::of(&user).unwrap());
        let stop = Arc::new(event().unwrap());
        let first = instance(&name, &rights, true).expect("the first place at the pipe");
        assert!(is_ours(first.0, &user), "the pipe belongs to the user");
        // The name is taken: a second pipe of that name is refused, and one more place is not.
        assert!(instance(&name, &rights, true).is_err(), "nobody else makes this pipe");
        assert!(instance(&name, &rights, false).is_ok());
        // A client gets in, and what it writes arrives, both ways.
        let link = Link::new(first, &stop).unwrap();
        let server = std::thread::spawn(move || {
            link.connect().unwrap();
            let mut stream = &link;
            let mut asked = [0; 4];
            stream.read_exact(&mut asked).unwrap();
            stream.write_all(&asked).unwrap();
            // The server ends while it waits for more: the wait is given up.
            let mut more = [0; 1];
            stream.read_exact(&mut more).unwrap_err().kind()
        });
        let mut client = open(&name, &user).unwrap().expect("the pipe is there");
        client.write_all(b"ping").unwrap();
        let mut back = [0; 4];
        client.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"ping");
        unsafe { SetEvent(stop.0) };
        assert_eq!(server.join().unwrap(), io::ErrorKind::ConnectionAborted);
        // Without a browser there is no pipe, and nothing is waited for.
        let other = tempfile::tempdir().unwrap();
        assert!(open(&super::name(&user, other.path()).unwrap(), &user).unwrap().is_none());
    }
}
