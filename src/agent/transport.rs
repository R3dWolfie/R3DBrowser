//! The stdio adapter owns one Unix connection. The browser assigns its identity.
use super::{dispatch, protocol, release};
use crate::{app::App, settings::Settings};
use adw::prelude::*;
use anyhow::{Context, Result, bail, ensure};
use gtk::{gio, glib};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::inotify,
    net::sockopt::socket_peercred,
    process::geteuid,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::{
    fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    net::{UnixListener, UnixStream},
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

const MAX_RESPONSE: usize = 48 * 1024 * 1024;
const DISABLED: &str = "Enable Agent Control in the R3DBrowser menu, then retry.";
const PRIORITY: glib::Priority = glib::Priority::DEFAULT;

fn runtime() -> Result<PathBuf> {
    let dir = PathBuf::from(
        std::env::var_os("XDG_RUNTIME_DIR").context("Set XDG_RUNTIME_DIR to a private runtime directory")?,
    );
    ensure!(dir.is_absolute(), "XDG_RUNTIME_DIR must be absolute");
    Ok(dir)
}

fn socket_path(runtime: &Path) -> Result<PathBuf> {
    let dir = runtime.join("r3dbrowser");
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == 0o700,
        "Expected a private, owned 0700 directory at {}",
        dir.display()
    );
    Ok(dir.join("agent.sock"))
}

fn bind(path: &Path) -> Result<UnixListener> {
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(
            meta.file_type().is_socket() && meta.uid() == geteuid().as_raw(),
            "Unexpected file at agent socket path"
        );
        match UnixStream::connect(path) {
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
            _ => bail!("Another browser owns the agent socket"),
        }
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn frame(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 4);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}

fn size(header: [u8; 4], max: usize) -> Result<usize> {
    let n = u32::from_be_bytes(header) as usize;
    ensure!(n > 0 && n <= max, "Invalid browser frame length");
    Ok(n)
}

pub struct Server {
    service: gio::SocketService,
    path: Rc<RefCell<Option<PathBuf>>>,
    sessions: Rc<RefCell<BTreeMap<u32, glib::JoinHandle<()>>>>,
    pub clients: RefCell<BTreeMap<u32, webkit6::WebContext>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.service.stop();
        self.service.close();
        for (_, task) in self.sessions.take() {
            task.abort();
        }
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

impl Server {
    fn start(app: &Rc<App>) -> Self {
        let service = gio::SocketService::new();
        let path = Rc::new(RefCell::new(None));
        let sessions: Rc<RefCell<BTreeMap<u32, glib::JoinHandle<()>>>> = Rc::default();
        let running = Rc::downgrade(&sessions);
        let weak = Rc::downgrade(app);
        service.connect_incoming(move |_, conn, _| {
            if conn.socket().credentials().and_then(|c| c.unix_user()).ok() != Some(geteuid().as_raw()) {
                return true;
            }
            let Some(tasks) = running.upgrade() else { return true };
            let running = running.clone();
            let id = super::next_id();
            let app = weak.clone();
            let conn = conn.clone();
            let handle = glib::spawn_future_local(async move {
                let _ = session(&app, &conn, id).await;
                if let Some(tasks) = running.upgrade() {
                    tasks.borrow_mut().remove(&id);
                }
                if let Some(app) = app.upgrade() {
                    if let Some(server) = app.agent.borrow().as_ref() {
                        server.clients.borrow_mut().remove(&id);
                    }
                    release(&app, Some(id));
                }
            });
            tasks.borrow_mut().insert(id, handle);
            true
        });
        let active = Rc::downgrade(&path);
        let weak = Rc::downgrade(app);
        let listener = service.clone();
        glib::spawn_future_local(async move {
            let bound = gio::spawn_blocking(|| -> Result<_> {
                let path = socket_path(&runtime()?)?;
                let socket = bind(&path)?;
                Ok((path, socket))
            })
            .await
            .unwrap();
            let result = bound.and_then(|(path, socket)| {
                let Some(active) = active.upgrade() else {
                    let _ = fs::remove_file(path);
                    return Ok(());
                };
                active.replace(Some(path));
                let socket = gio::Socket::from_fd(socket.into())?;
                listener.add_socket(&socket, None::<&glib::Object>)?;
                listener.start();
                Ok(())
            });
            if let Err(e) = result
                && let Some(app) = weak.upgrade()
            {
                app.toast(&format!("Could not start agent control. {e:#}"));
            }
        });
        Self {
            service,
            path,
            sessions,
            clients: RefCell::default(),
        }
    }
}

pub fn sync(app: &Rc<App>) {
    if !app.ready.get() {
        return;
    }
    if app.settings.borrow().agent_control {
        if app.agent.borrow().is_none() {
            app.agent.replace(Some(Server::start(app)));
        }
    } else if app.agent.take().is_some() {
        release(app, None);
    }
}

async fn read(input: &gio::InputStream, n: usize) -> Result<Vec<u8>> {
    let (data, count, error) = input.read_all_future(vec![0; n], PRIORITY).await.map_err(|(_, e)| e)?;
    ensure!(count == n && error.is_none(), "Client disconnected");
    Ok(data)
}

async fn session(weak: &Weak<App>, conn: &gio::SocketConnection, id: u32) -> Result<()> {
    let input = conn.input_stream();
    let output = conn.output_stream();
    let mut selected = None;
    // Separate contexts keep native console recording out of ordinary and private processes.
    let extension = gio::spawn_blocking(|| -> Result<tempfile::TempDir> {
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(runtime()?)?;
        fs::write(
            dir.path().join("console.so"),
            include_bytes!(concat!(env!("OUT_DIR"), "/console.so")),
        )?;
        Ok(dir)
    })
    .await
    .unwrap()?;
    let mut memory = webkit6::MemoryPressureSettings::new();
    memory.set_memory_limit(crate::app::MEMORY_LIMIT);
    let context = webkit6::WebContext::builder().memory_pressure_settings(&memory).build();
    context.set_web_process_extensions_directory(extension.path().to_str().context("Expected a UTF-8 runtime path")?);
    let Some(app) = weak.upgrade() else { return Ok(()) };
    if let Some(server) = app.agent.borrow().as_ref() {
        server.clients.borrow_mut().insert(id, context);
    }
    drop(app);
    loop {
        let len = size(read(&input, 4).await?.try_into().unwrap(), protocol::MAX_REQUEST)?;
        let params: Value = serde_json::from_slice(&read(&input, len).await?)?;
        let Some(app) = weak.upgrade() else { break };
        ensure!(super::connected(&app, id), "{DISABLED}");
        let reply = match glib::future_with_timeout(Duration::from_secs(30), dispatch(&app, id, &mut selected, &params))
            .await
        {
            Ok(Ok(value)) => value,
            Ok(Err(e)) => protocol::error(&format!("{e:#}")),
            Err(_) => protocol::error("Timed out. Check handle_dialog or take a new snapshot."),
        };
        drop(app);
        let bytes = gio::spawn_blocking(move || frame(&serde_json::to_vec(&reply).unwrap()))
            .await
            .unwrap();
        let (_, _, error) = output.write_all_future(bytes, PRIORITY).await.map_err(|(_, e)| e)?;
        if let Some(e) = error {
            return Err(e.into());
        }
    }
    Ok(())
}

// Keep the X server and throwaway profile alive exactly as long as the adapter.
struct Instance {
    child: Child,
    _profile: tempfile::TempDir,
}

impl Drop for Instance {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

fn start(headless: bool) -> Result<(UnixStream, Option<Instance>)> {
    let settings = glib::user_data_dir().join("r3dbrowser/settings.json");
    let mut command = Command::new(std::env::current_exe()?);
    let mut profile = None;
    let path = if headless {
        ensure!(Settings::load(&settings).agent_control, "{DISABLED}");
        let temp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .prefix("r3d-")
            .tempdir()?;
        let root = temp.path();
        let data = root.join("data/r3dbrowser");
        fs::create_dir_all(&data)?;
        Settings {
            agent_control: true,
            offer_passwords: false,
            ..Settings::default()
        }
        .save(&data.join("settings.json"))?;
        command = Command::new("xvfb-run");
        command
            .args(["-a", "-s", "-screen 0 1280x900x24"])
            .arg(std::env::current_exe()?)
            .env("R3D_MCP_INSTANCE", "1")
            .env("HOME", root)
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("GDK_BACKEND", "x11")
            .env_remove("WAYLAND_DISPLAY")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .env("GTK_A11Y", "none")
            .stdin(Stdio::piped());
        let path = socket_path(root)?;
        profile = Some(temp);
        path
    } else {
        let path = socket_path(&runtime()?)?;
        if let Ok(stream) = UnixStream::connect(&path) {
            return Ok((stream, None));
        }
        command.stdin(Stdio::null());
        path
    };
    // Watch before spawning so a fast startup cannot race the first connection.
    let ready = inotify::init(inotify::CreateFlags::CLOEXEC)?;
    inotify::add_watch(
        &ready,
        path.parent().unwrap(),
        inotify::WatchFlags::ATTRIB | inotify::WatchFlags::CREATE,
    )?;
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .context(if headless {
            "Headless mode requires xvfb-run, Xvfb and xauth"
        } else {
            "Could not start R3DBrowser"
        })?;
    if !headless && !Settings::load(&settings).agent_control {
        bail!("{DISABLED}")
    }
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Ok(stream) = UnixStream::connect(&path) {
            let instance = profile.map(|p| Instance { child, _profile: p });
            return Ok((stream, instance));
        }
        let timeout = Timespec::try_from(deadline.saturating_duration_since(Instant::now()))?;
        let mut events = [PollFd::new(&ready, PollFlags::IN)];
        if poll(&mut events, Some(&timeout))? == 0 {
            if headless {
                drop(child.stdin.take());
                let _ = child.wait();
                bail!("Headless startup failed. Install xvfb-run, Xvfb and xauth with GTK X11 support.")
            }
            bail!("Browser did not start. Check the display and Agent Control setting.")
        }
        rustix::io::read(&ready, &mut [0u8; 1024])?;
    }
}

fn exchange(stream: &mut UnixStream, params: &Value) -> Result<Value> {
    ensure!(
        socket_peercred(&*stream)?.uid == geteuid(),
        "Browser belongs to another user"
    );
    stream.set_read_timeout(Some(Duration::from_secs(40)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(&frame(&serde_json::to_vec(params)?))?;
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let mut data = vec![0; size(header, MAX_RESPONSE)?];
    stream.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}

pub fn stdio(headless: bool) -> glib::ExitCode {
    let mut browser = None;
    let result = protocol::serve(io::stdin().lock(), io::stdout().lock(), |params| {
        if browser.is_none() {
            browser = Some(start(headless)?);
        }
        let result = exchange(&mut browser.as_mut().unwrap().0, params);
        if result.is_err() {
            browser = None;
        }
        result.context("Browser disconnected. Check Agent Control and call list_tabs again")
    });
    match result {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("MCP stdio failed. {e:#}");
            glib::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn socket_security_and_framing() {
        let dir = tempfile::tempdir().unwrap();
        let path = socket_path(dir.path()).unwrap();
        let listener = bind(&path).unwrap();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        assert_eq!(path.parent().unwrap().metadata().unwrap().mode() & 0o777, 0o700);
        let stream = UnixStream::connect(&path).unwrap();
        assert_eq!(socket_peercred(stream).unwrap().uid, geteuid());
        drop(listener);
        fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(socket_path(dir.path()).is_err());
        assert_eq!(frame(b"ok"), b"\0\0\0\x02ok");
        assert!(size([255; 4], protocol::MAX_REQUEST).is_err());
        assert!(size([0; 4], protocol::MAX_REQUEST).is_err());
    }
}
