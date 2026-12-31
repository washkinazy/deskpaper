use std::{
    collections::hash_map::DefaultHasher,
    env,
    fs::{self, File, OpenOptions, TryLockError},
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use calloop::channel;
use serde::{Deserialize, Serialize};

use crate::config::{Config, MAX_CONFIG_SIZE};

// Legacy selections are absolute paths. The prefix cannot be confused with one.
const APPLY_PREFIX: &str = "deskpaper-config\n";
const SETTINGS_PREFIX: &str = "deskpaper-settings\n";
const LAYOUT_PREFIX: &str = "deskpaper-layout\n";
const MAX_MESSAGE: u64 = 3 * MAX_CONFIG_SIZE;
const IO_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Session {
    socket: PathBuf,
    lock: PathBuf,
}

impl Session {
    pub fn current() -> Result<Self> {
        let runtime =
            PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is unset")?);
        let mode = fs::metadata(&runtime)
            .context("read XDG_RUNTIME_DIR metadata")?
            .permissions()
            .mode();
        ensure!(
            runtime.is_absolute() && mode & 0o077 == 0,
            "Deskpaper requires a private XDG_RUNTIME_DIR"
        );
        let display = env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
        let mut hash = DefaultHasher::new();
        display.hash(&mut hash);
        let name = format!("deskpaper-{:016x}", hash.finish());
        Ok(Self {
            socket: runtime.join(format!("{name}.sock")),
            lock: runtime.join(format!("{name}.lock")),
        })
    }

    pub fn connect(&self) -> Result<Option<UnixStream>> {
        match UnixStream::connect(&self.socket) {
            Ok(stream) => Ok(Some(stream)),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err).context("connect to the Deskpaper renderer"),
        }
    }

    pub fn start(&self) -> Result<UnixStream> {
        if let Some(stream) = self.connect()? {
            return Ok(stream);
        }

        let mut child = Command::new(env::current_exe()?)
            .arg("restore")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()
            .context("start the Deskpaper renderer")?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(stream) = self.connect()? {
                return Ok(stream);
            }
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Deskpaper renderer exited with {status}");
            }
            thread::sleep(Duration::from_millis(50));
        }
        bail!("the Deskpaper renderer did not start in time")
    }

    pub fn claim(&self) -> Result<Option<Instance<'_>>> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.lock)
            .context("open the Deskpaper renderer lock")?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Instance {
                _lock: lock,
                socket: &self.socket,
                bound: false,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => Err(err).context("lock the Deskpaper renderer"),
        }
    }
}

use std::os::unix::process::CommandExt;

pub struct Instance<'a> {
    _lock: File,
    socket: &'a Path,
    bound: bool,
}

pub enum Update {
    Restore,
    Select(PathBuf),
    Apply(Config),
    ApplySettings(Config),
    ApplyLayout { expected: Config, next: Config },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutUpdate {
    expected: Config,
    next: Config,
}

pub struct Request {
    pub update: Update,
    pub reply: mpsc::Sender<Result<()>>,
}

impl Instance<'_> {
    pub fn listen(&mut self, sender: channel::Sender<Request>) -> Result<()> {
        // Only the lock holder can replace a socket left behind by an exited renderer.
        match fs::remove_file(self.socket) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).context("remove a stale Deskpaper socket"),
        }
        let listener =
            UnixListener::bind(self.socket).context("bind the Deskpaper renderer socket")?;
        self.bound = true;
        thread::Builder::new()
            .name("deskpaper-control".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(mut stream) => {
                            let result = handle(&mut stream, &sender);
                            let _ = match result {
                                Ok(()) => stream.write_all(b"ok"),
                                Err(err) => write!(stream, "error: {err:#}"),
                            };
                        }
                        Err(err) => {
                            eprintln!("deskpaper: accept a control request: {err}");
                            break;
                        }
                    }
                }
            })
            .context("start the Deskpaper control thread")?;
        Ok(())
    }
}

impl Drop for Instance<'_> {
    fn drop(&mut self) {
        if self.bound {
            let _ = fs::remove_file(self.socket);
        }
    }
}

fn handle(stream: &mut UnixStream, sender: &channel::Sender<Request>) -> Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut message = String::new();
    stream.take(MAX_MESSAGE + 1).read_to_string(&mut message)?;
    ensure!(
        message.len() as u64 <= MAX_MESSAGE,
        "Deskpaper update is too large"
    );
    let update = if let Some(config) = message.strip_prefix(LAYOUT_PREFIX) {
        let LayoutUpdate { expected, next } =
            toml::from_str(config).context("read display wallpaper settings")?;
        Update::ApplyLayout { expected, next }
    } else if let Some(config) = message.strip_prefix(APPLY_PREFIX) {
        Update::Apply(toml::from_str(config).context("read wallpaper settings")?)
    } else if let Some(config) = message.strip_prefix(SETTINGS_PREFIX) {
        Update::ApplySettings(toml::from_str(config).context("read wallpaper settings")?)
    } else if message.is_empty() {
        Update::Restore
    } else {
        Update::Select(PathBuf::from(message))
    };
    let (reply, result) = mpsc::channel();
    sender
        .send(Request { update, reply })
        .map_err(|_| anyhow::anyhow!("renderer exited"))?;
    result
        .recv_timeout(IO_TIMEOUT)
        .context("wait for the renderer")?
}

pub fn restore(stream: UnixStream) -> Result<()> {
    request(stream, "")
}

pub fn apply_layout(stream: UnixStream, expected: &Config, next: &Config) -> Result<()> {
    #[derive(Serialize)]
    struct LayoutUpdateRef<'a> {
        expected: &'a Config,
        next: &'a Config,
    }

    let layout = LayoutUpdateRef { expected, next };
    let message = format!("{LAYOUT_PREFIX}{}", toml::to_string(&layout)?);
    request(stream, &message)
}

fn request(mut stream: UnixStream, message: &str) -> Result<()> {
    ensure!(
        message.len() as u64 <= MAX_MESSAGE,
        "Deskpaper update is too large"
    );
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.set_read_timeout(Some(IO_TIMEOUT + Duration::from_secs(1)))?;
    stream.write_all(message.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut response = String::new();
    stream
        .take(MAX_MESSAGE + 1)
        .read_to_string(&mut response)
        .context("read the Deskpaper renderer response")?;
    if response == "ok" {
        Ok(())
    } else if response.is_empty() {
        bail!("the renderer closed the connection without replying")
    } else {
        bail!("{response}")
    }
}
