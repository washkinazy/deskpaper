use std::{
    collections::hash_map::DefaultHasher,
    env,
    fs::{self, File, OpenOptions, TryLockError},
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use calloop::channel;
use rustix::{fs::OFlags, process::geteuid};
use serde::{Deserialize, Serialize};

use crate::config::{Config, MAX_CONFIG_SIZE};

const LAYOUT_PREFIX: &str = "deskpaper-layout\n";
const MAX_MESSAGE: u64 = 3 * MAX_CONFIG_SIZE;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const OUTCOME_UNCONFIRMED: &str =
    "Deskpaper could not confirm the wallpaper update. Check the wallpaper before retrying.";
const RESTART_RENDERER: &str = "Restart the Deskpaper renderer, then reopen the gallery.";

pub struct Session {
    socket: PathBuf,
    lock: PathBuf,
}

impl Session {
    pub fn current() -> Result<Self> {
        let runtime =
            PathBuf::from(env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is unset")?);
        validate_runtime_dir(&runtime)?;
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
                ensure!(
                    status.success(),
                    "The wallpaper renderer failed to start ({status}). Run deskpaper restore in a terminal for details."
                );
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
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(&self.lock)
            .context("open the Deskpaper renderer lock")?;
        ensure!(
            lock.metadata()?.is_file(),
            "Deskpaper renderer lock must be a regular file"
        );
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

fn validate_runtime_dir(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "XDG_RUNTIME_DIR must be an absolute path"
    );
    let metadata = fs::metadata(path).context("read XDG_RUNTIME_DIR metadata")?;
    ensure!(
        metadata.is_dir()
            && metadata.uid() == geteuid().as_raw()
            && metadata.permissions().mode() & 0o7777 == 0o700,
        "XDG_RUNTIME_DIR must be a directory owned by the current user with mode 0700"
    );
    Ok(())
}

pub struct Instance<'a> {
    _lock: File,
    socket: &'a Path,
    bound: bool,
}

pub enum Update {
    Restore,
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
    pub deadline: Instant,
    pub reply: mpsc::Sender<Result<()>>,
}

impl Instance<'_> {
    pub fn listen(&mut self, sender: channel::Sender<Request>) -> Result<()> {
        // Only the lock holder can replace a socket left behind by an exited renderer.
        remove_stale_socket(self.socket)?;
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
                                Err(err) => {
                                    eprintln!("deskpaper: wallpaper renderer request: {err:#}");
                                    write!(stream, "error: {err}")
                                }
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
            let _ = remove_stale_socket(self.socket);
        }
    }
}

fn remove_stale_socket(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.file_type().is_socket(),
                "Deskpaper socket path contains a non-socket file"
            );
            fs::remove_file(path).context("remove a stale Deskpaper socket")
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).context("inspect the Deskpaper socket path"),
    }
}

fn handle(stream: &mut UnixStream, sender: &channel::Sender<Request>) -> Result<()> {
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let message = read_message(stream, Instant::now() + IO_TIMEOUT)?;
    let update = parse_request(&message)?;
    let (reply, result) = mpsc::channel();
    let deadline = Instant::now() + IO_TIMEOUT;
    sender
        .send(Request {
            update,
            deadline,
            reply,
        })
        .map_err(|_| anyhow::anyhow!("renderer exited"))?;
    result
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .context(OUTCOME_UNCONFIRMED)?
}

fn parse_request(message: &str) -> Result<Update> {
    if message.is_empty() {
        return Ok(Update::Restore);
    }
    let config = message.strip_prefix(LAYOUT_PREFIX).with_context(|| {
        format!("The Deskpaper renderer received an unsupported request. {RESTART_RENDERER}")
    })?;
    let LayoutUpdate { expected, next } = toml::from_str(config).with_context(|| {
        format!("The Deskpaper renderer could not read the wallpaper layout. {RESTART_RENDERER}")
    })?;
    Ok(Update::ApplyLayout { expected, next })
}

fn read_message(stream: &mut UnixStream, deadline: Instant) -> Result<String> {
    let mut message = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .context("timed out reading a Deskpaper IPC message")?;
        stream.set_read_timeout(Some(remaining))?;
        let count = match stream.read(&mut buffer) {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Err(err).context("timed out reading a Deskpaper IPC message");
            }
            result => result?,
        };
        if count == 0 {
            break;
        }
        ensure!(
            (message.len() + count) as u64 <= MAX_MESSAGE,
            "Deskpaper IPC message is too large"
        );
        message.extend_from_slice(&buffer[..count]);
    }
    String::from_utf8(message).context("Deskpaper IPC message is not valid UTF-8")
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
    stream
        .write_all(message.as_bytes())
        .context(OUTCOME_UNCONFIRMED)?;
    stream
        .shutdown(Shutdown::Write)
        .context(OUTCOME_UNCONFIRMED)?;
    let deadline = Instant::now() + IO_TIMEOUT + Duration::from_secs(1);
    let response = read_message(&mut stream, deadline).context(OUTCOME_UNCONFIRMED)?;
    if response == "ok" {
        Ok(())
    } else if response.is_empty() {
        bail!(OUTCOME_UNCONFIRMED)
    } else if let Some(error) = response.strip_prefix("error: ") {
        bail!("{error}")
    } else {
        bail!("The Deskpaper renderer sent an unexpected reply. {RESTART_RENDERER}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn ipc_accepts_restore_and_layout_and_rejects_other_requests() -> Result<()> {
        assert!(matches!(parse_request("")?, Update::Restore));
        let message = format!("{LAYOUT_PREFIX}[expected]\n[next]\nwallpaper = '/wallpaper.png'");
        let Update::ApplyLayout { expected, next } = parse_request(&message)? else {
            panic!("expected a layout request");
        };
        assert_eq!(expected, Config::default());
        assert_eq!(next.wallpaper.as_deref(), Some(Path::new("/wallpaper.png")));

        for message in [
            "/wallpaper.png",
            "deskpaper-config\n",
            "deskpaper-settings\n",
        ] {
            let error = parse_request(message).err().context("expected rejection")?;
            assert!(error.to_string().contains(RESTART_RENDERER));
        }
        let malformed = format!("{LAYOUT_PREFIX}next =");
        let error = parse_request(&malformed)
            .err()
            .context("expected rejection")?;
        assert!(
            error
                .to_string()
                .contains("could not read the wallpaper layout")
        );
        assert!(error.source().is_some());
        Ok(())
    }

    #[test]
    fn runtime_dir_must_be_private_and_a_directory() -> Result<()> {
        let runtime = tempfile::tempdir()?;
        fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700))?;
        validate_runtime_dir(runtime.path())?;
        fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o750))?;
        assert!(validate_runtime_dir(runtime.path()).is_err());

        let file = tempfile::NamedTempFile::new()?;
        fs::set_permissions(file.path(), fs::Permissions::from_mode(0o700))?;
        assert!(validate_runtime_dir(file.path()).is_err());
        Ok(())
    }

    #[test]
    fn renderer_lock_rejects_symbolic_links() -> Result<()> {
        let runtime = tempfile::tempdir()?;
        let lock = runtime.path().join("renderer.lock");
        let existing = runtime.path().join("other-file");
        fs::write(&existing, "keep this content")?;
        symlink(&existing, &lock)?;
        let session = Session {
            socket: runtime.path().join("renderer.sock"),
            lock,
        };
        assert!(session.claim().is_err());
        assert_eq!(fs::read_to_string(existing)?, "keep this content");
        Ok(())
    }

    #[test]
    fn socket_cleanup_preserves_other_files() -> Result<()> {
        let runtime = tempfile::tempdir()?;
        let path = runtime.path().join("renderer.sock");
        fs::write(&path, "keep this content")?;
        assert!(remove_stale_socket(&path).is_err());
        assert_eq!(fs::read_to_string(path)?, "keep this content");
        Ok(())
    }

    #[test]
    fn ipc_read_finishes_when_the_peer_leaves_a_partial_message() -> Result<()> {
        let (mut reader, mut writer) = UnixStream::pair()?;
        writer.write_all(b"partial message")?;
        let deadline = Instant::now() + Duration::from_millis(25);
        let error = read_message(&mut reader, deadline).unwrap_err();
        assert!(error.to_string().contains("timed out"));
        Ok(())
    }

    #[test]
    fn ipc_read_preserves_complete_utf8_messages() -> Result<()> {
        let message = "A wallpaper named forêt";
        let (mut reader, mut writer) = UnixStream::pair()?;
        writer.write_all(message.as_bytes())?;
        writer.shutdown(Shutdown::Write)?;
        assert_eq!(
            read_message(&mut reader, Instant::now() + IO_TIMEOUT)?,
            message
        );
        Ok(())
    }
}
