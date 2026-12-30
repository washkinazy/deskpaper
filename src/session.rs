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

const MAX_MESSAGE: u64 = 16 * 1024;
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
            "Veil requires a private XDG_RUNTIME_DIR"
        );
        let display = env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
        let mut hash = DefaultHasher::new();
        display.hash(&mut hash);
        let name = format!("veil-{:016x}", hash.finish());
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
            Err(err) => Err(err).context("connect to the Veil renderer"),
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
            .context("start the Veil renderer")?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(stream) = self.connect()? {
                return Ok(stream);
            }
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Veil renderer exited with {status}");
            }
            thread::sleep(Duration::from_millis(50));
        }
        bail!("the Veil renderer did not start in time")
    }

    pub fn claim(&self) -> Result<Option<Instance<'_>>> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.lock)
            .context("open the Veil renderer lock")?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Instance {
                _lock: lock,
                socket: &self.socket,
                bound: false,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => Err(err).context("lock the Veil renderer"),
        }
    }
}

use std::os::unix::process::CommandExt;

pub struct Instance<'a> {
    _lock: File,
    socket: &'a Path,
    bound: bool,
}

pub struct Request {
    pub wallpaper: Option<PathBuf>,
    pub reply: mpsc::Sender<Result<()>>,
}

impl Instance<'_> {
    pub fn listen(&mut self, sender: channel::Sender<Request>) -> Result<()> {
        // Only the lock holder can replace a socket left behind by an exited renderer.
        match fs::remove_file(self.socket) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).context("remove a stale Veil socket"),
        }
        let listener = UnixListener::bind(self.socket).context("bind the Veil renderer socket")?;
        self.bound = true;
        thread::Builder::new()
            .name("veil-control".into())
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
                            eprintln!("veil: accept a control request: {err}");
                            break;
                        }
                    }
                }
            })
            .context("start the Veil control thread")?;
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
    let mut path = String::new();
    stream.take(MAX_MESSAGE + 1).read_to_string(&mut path)?;
    ensure!(
        path.len() as u64 <= MAX_MESSAGE,
        "wallpaper path is too long"
    );
    let (reply, result) = mpsc::channel();
    let wallpaper = if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    };
    sender
        .send(Request { wallpaper, reply })
        .map_err(|_| anyhow::anyhow!("renderer exited"))?;
    result
        .recv_timeout(IO_TIMEOUT)
        .context("wait for the renderer")?
}

pub fn request(mut stream: UnixStream, wallpaper: Option<&Path>) -> Result<()> {
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.set_read_timeout(Some(IO_TIMEOUT + Duration::from_secs(1)))?;
    if let Some(path) = wallpaper {
        let path = path
            .to_str()
            .context("Veil requires a UTF-8 wallpaper path")?;
        ensure!(
            path.len() as u64 <= MAX_MESSAGE,
            "wallpaper path is too long"
        );
        stream.write_all(path.as_bytes())?;
    }
    stream.shutdown(Shutdown::Write)?;
    let mut response = String::new();
    stream
        .take(MAX_MESSAGE + 1)
        .read_to_string(&mut response)
        .context("read the Veil renderer response")?;
    if response == "ok" {
        Ok(())
    } else if response.is_empty() {
        bail!("the renderer closed the connection without replying")
    } else {
        bail!("{response}")
    }
}
