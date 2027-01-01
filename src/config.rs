use std::{
    collections::BTreeMap,
    env, fmt, fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    str::FromStr,
    time::Instant,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(crate) const MAX_CONFIG_SIZE: u64 = 64 * 1024;
const WALLPAPER_CONFIG_VERSION: i64 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub wallpaper: Option<PathBuf>,
    pub scale: Scale,
    pub background: BackgroundColor,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, WallpaperSettings>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WallpaperSettings {
    pub wallpaper: Option<PathBuf>,
    pub scale: Scale,
    pub background: BackgroundColor,
}

impl Config {
    pub fn settings(&self, output: Option<&str>) -> WallpaperSettings {
        output
            .and_then(|name| self.outputs.get(name))
            .filter(|settings| settings.wallpaper.is_some())
            .cloned()
            .unwrap_or_else(|| WallpaperSettings {
                wallpaper: self.wallpaper.clone(),
                scale: self.scale,
                background: self.background,
            })
    }

    pub fn set_settings(&mut self, output: Option<&str>, settings: WallpaperSettings) {
        if let Some(name) = output {
            self.outputs.insert(name.to_owned(), settings);
        } else {
            self.wallpaper = settings.wallpaper;
            self.scale = settings.scale;
            self.background = settings.background;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scale {
    #[default]
    Crop,
    Fit,
    Center,
}

impl Scale {
    pub const ALL: [Self; 3] = [Self::Crop, Self::Fit, Self::Center];
}

impl fmt::Display for Scale {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Crop => "Crop",
            Self::Fit => "Fit",
            Self::Center => "Center",
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct BackgroundColor([u8; 3]);

impl BackgroundColor {
    pub fn from_rgb(rgb: [u8; 3]) -> Self {
        Self(rgb)
    }

    pub fn rgb(self) -> [u8; 3] {
        self.0
    }
}

impl FromStr for BackgroundColor {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let digits = text
            .trim()
            .strip_prefix('#')
            .context("use a color like #2E3440")?;
        ensure!(
            digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "use a color like #2E3440"
        );
        let [_, r, g, b] = u32::from_str_radix(digits, 16)?.to_be_bytes();
        Ok(Self::from_rgb([r, g, b]))
    }
}

impl fmt::Display for BackgroundColor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.rgb();
        write!(formatter, "#{r:02X}{g:02X}{b:02X}")
    }
}

impl TryFrom<String> for BackgroundColor {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        text.parse()
    }
}

impl From<BackgroundColor> for String {
    fn from(color: BackgroundColor) -> Self {
        color.to_string()
    }
}

pub fn path() -> Result<PathBuf> {
    let home = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("set HOME or an absolute XDG_CONFIG_HOME")?;
    ensure!(home.is_absolute(), "the config directory must be absolute");
    Ok(home.join("deskpaper/config.toml"))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GalleryConfig {
    pub folder: Option<PathBuf>,
    pub include_subfolders: bool,
}

pub fn load_selection(path: &Path) -> Result<Config> {
    let selection = read(path).and_then(|text| match text {
        Some(text) => {
            parse_selection(&text).with_context(|| format!("validate {}", path.display()))
        }
        None => Ok(Config::default()),
    });
    selection.context(
        "Could not load wallpaper settings. Fix config.toml or move it aside, then reopen Deskpaper.",
    )
}

fn parse_selection(text: &str) -> Result<Config> {
    let mut settings: toml::Table = toml::from_str(text)?;
    let version = settings.remove("version").with_context(|| {
        format!("missing wallpaper config version. Expected version = {WALLPAPER_CONFIG_VERSION}")
    })?;
    let version = version
        .as_integer()
        .context("wallpaper config version must be an integer")?;
    ensure!(
        version == WALLPAPER_CONFIG_VERSION,
        "unsupported wallpaper config version {version}. Expected {WALLPAPER_CONFIG_VERSION}"
    );
    settings.try_into().context("invalid wallpaper settings")
}

pub fn load<T: Default + DeserializeOwned>(path: &Path) -> Result<T> {
    match read(path)? {
        Some(text) => toml::from_str(&text).with_context(|| format!("parse {}", path.display())),
        None => Ok(T::default()),
    }
}

fn read(path: &Path) -> Result<Option<String>> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("open {}", path.display())),
    };
    ensure!(
        file.metadata()
            .with_context(|| format!("read metadata for {}", path.display()))?
            .is_file(),
        "{} must be a regular file",
        path.display()
    );
    let mut text = String::new();
    file.take(MAX_CONFIG_SIZE + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        text.len() as u64 <= MAX_CONFIG_SIZE,
        "{} exceeds the Deskpaper configuration size limit",
        path.display()
    );
    Ok(Some(text))
}

pub fn write(path: &Path, config: &impl Serialize) -> Result<()> {
    stage(path, &toml::to_string(config)?)?
        .persist(path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

pub fn write_selection(
    path: &Path,
    expected: &Config,
    selection: &Config,
    deadline: Instant,
) -> Result<()> {
    let settings = toml::to_string(selection)?;
    let text = format!("version = {WALLPAPER_CONFIG_VERSION}\n{settings}");
    let file = stage(path, &text)?;
    // Lock a separate file whose inode survives atomic replacement of config.toml.
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path.with_extension("lock"))
        .context("open the wallpaper configuration lock")?;
    ensure!(
        lock.metadata()?.is_file(),
        "the wallpaper configuration lock must be a regular file"
    );
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            bail!("another Deskpaper renderer is saving wallpapers. Try again")
        }
        Err(fs::TryLockError::Error(error)) => {
            return Err(error).context("lock the wallpaper configuration");
        }
    }
    ensure!(
        &load_selection(path)? == expected,
        "the saved wallpapers changed. Reopen Deskpaper to edit them"
    );
    ensure!(
        Instant::now() < deadline,
        "Deskpaper renderer request expired before the settings could be applied"
    );
    file.persist(path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

fn stage(path: &Path, text: &str) -> Result<tempfile::NamedTempFile> {
    ensure!(
        text.len() as u64 <= MAX_CONFIG_SIZE,
        "Deskpaper configuration is too large"
    );
    let parent = path.parent().context("configuration path has no parent")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .with_context(|| format!("create {}", parent.display()))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::{sync::Barrier, thread, time::Duration};

    #[test]
    fn two_renderers_cannot_commit_against_the_same_selection() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("deskpaper/config.toml");
        let expected = Config::default();
        let selections = [Scale::Fit, Scale::Center].map(|scale| Config {
            scale,
            ..Config::default()
        });
        let start = Barrier::new(2);
        let deadline = Instant::now() + Duration::from_secs(10);
        let results = thread::scope(|scope| {
            let writers = selections.each_ref().map(|selection| {
                let (path, expected, start) = (&path, &expected, &start);
                scope.spawn(move || {
                    start.wait();
                    write_selection(path, expected, selection, deadline)
                })
            });
            writers.map(|writer| writer.join().unwrap())
        });
        let [first, second] = results;
        assert_ne!(first.is_ok(), second.is_ok());
        let winner = usize::from(first.is_err());
        assert_eq!(load_selection(&path)?, selections[winner]);
        assert!(write_selection(&path, &expected, &selections[1 - winner], deadline).is_err());
        assert_eq!(load_selection(&path)?, selections[winner]);
        assert!(write_selection(&path, &selections[winner], &expected, Instant::now()).is_err());
        assert_eq!(load_selection(&path)?, selections[winner]);
        Ok(())
    }

    #[test]
    fn saves_and_reloads_a_wallpaper_and_appearance() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("deskpaper/config.toml");
        assert_eq!(load_selection(&path)?, Config::default());
        let config = Config {
            wallpaper: Some(PathBuf::from("/tmp/wallpapers/Snow \"day\".png")),
            scale: Scale::Fit,
            background: "#2e3440".parse()?,
            ..Config::default()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        write_selection(&path, &Config::default(), &config, deadline)?;
        assert_eq!(load_selection(&path)?, config);
        let saved = fs::read_to_string(&path)?;
        assert!(saved.starts_with("version = 1\n"));
        assert!(saved.contains("#2E3440"));
        assert_eq!(
            fs::metadata(path.parent().unwrap())?.permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
        Ok(())
    }

    #[test]
    fn wallpaper_path_alone_defaults_to_crop_and_black() -> Result<()> {
        let config = parse_selection("version = 1\nwallpaper = '/tmp/wallpaper.png'")?;
        assert_eq!(
            config.wallpaper.as_deref(),
            Some(Path::new("/tmp/wallpaper.png"))
        );
        assert_eq!(config.scale, Scale::Crop);
        assert_eq!(config.background.rgb(), [0, 0, 0]);
        assert!(parse_selection("version = 1\nbackground = '#é1234'").is_err());
        assert!(parse_selection("version = 1\nscale = 'stretch'").is_err());
        Ok(())
    }

    #[test]
    fn unsupported_config_is_reported_without_overwriting_the_file() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("config.toml");
        let deadline = Instant::now() + Duration::from_secs(10);
        for (text, diagnostic) in [
            (
                "wallpaper = '/tmp/wallpaper.png'\n",
                "missing wallpaper config version",
            ),
            ("version = 2\n", "unsupported wallpaper config version 2"),
            ("version = '1'\n", "version must be an integer"),
            ("version = 1\nextra = true\n", "unknown field `extra`"),
            (
                "version = 1\n[outputs.DP-1]\nextra = true\n",
                "unknown field `extra`",
            ),
        ] {
            fs::write(&path, text)?;
            let error = load_selection(&path).unwrap_err();
            assert!(error.to_string().contains("Fix config.toml"));
            let details = format!("{error:#}");
            assert!(details.contains(path.to_str().unwrap()), "{details}");
            assert!(details.contains(diagnostic), "{details}");
            assert!(
                write_selection(&path, &Config::default(), &Config::default(), deadline).is_err()
            );
            assert_eq!(fs::read_to_string(&path)?, text);
        }
        Ok(())
    }

    #[test]
    fn output_settings_round_trip_and_fall_back_to_default() -> Result<()> {
        let mut config = parse_selection("version = 1\nwallpaper = '/tmp/default.png'")?;
        let output = WallpaperSettings {
            wallpaper: Some("/tmp/laptop.png".into()),
            scale: Scale::Center,
            background: "#2E3440".parse()?,
        };
        config.set_settings(Some("eDP-1"), output.clone());
        let settings = toml::to_string(&config)?;
        let mut restored = parse_selection(&format!("version = 1\n{settings}"))?;
        assert_eq!(restored.settings(Some("eDP-1")), output);
        assert_eq!(restored.settings(Some("DP-3")), restored.settings(None));
        restored.outputs.remove("eDP-1");
        assert_eq!(restored.settings(Some("eDP-1")), restored.settings(None));
        Ok(())
    }
}
