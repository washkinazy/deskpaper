use std::{
    collections::BTreeMap,
    env, fmt, fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    str::FromStr,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub(crate) const MAX_CONFIG_SIZE: u64 = 64 * 1024;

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

pub fn load<T: Default + DeserializeOwned>(path: &Path) -> Result<T> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(err) => return Err(err).with_context(|| format!("open {}", path.display())),
    };
    ensure!(
        file.metadata()?.is_file(),
        "Deskpaper configuration must be a regular file"
    );
    let mut text = String::new();
    file.take(MAX_CONFIG_SIZE + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        text.len() as u64 <= MAX_CONFIG_SIZE,
        "Deskpaper configuration is too large"
    );
    toml::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

pub fn write(path: &Path, config: &impl Serialize) -> Result<()> {
    let text = toml::to_string(config)?;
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
    file.persist(path)
        .with_context(|| format!("replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn saves_and_reloads_a_wallpaper_and_appearance() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("deskpaper/config.toml");
        assert_eq!(load::<Config>(&path)?, Config::default());
        let config = Config {
            wallpaper: Some(PathBuf::from("/tmp/wallpapers/Snow \"day\".png")),
            scale: Scale::Fit,
            background: "#2e3440".parse()?,
            ..Config::default()
        };
        write(&path, &config)?;
        assert_eq!(load::<Config>(&path)?, config);
        assert!(fs::read_to_string(&path)?.contains("#2E3440"));
        assert_eq!(
            fs::metadata(path.parent().unwrap())?.permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o077, 0);
        Ok(())
    }

    #[test]
    fn legacy_selection_defaults_to_crop_and_black() -> Result<()> {
        let config: Config = toml::from_str("wallpaper = '/tmp/wallpaper.png'")?;
        assert_eq!(
            config.wallpaper.as_deref(),
            Some(Path::new("/tmp/wallpaper.png"))
        );
        assert_eq!(config.scale, Scale::Crop);
        assert_eq!(config.background.rgb(), [0, 0, 0]);
        assert!(toml::from_str::<Config>("background = '#é1234'").is_err());
        assert!(toml::from_str::<Config>("scale = 'stretch'").is_err());
        Ok(())
    }

    #[test]
    fn output_settings_round_trip_and_fall_back_to_default() -> Result<()> {
        let mut config: Config = toml::from_str("wallpaper = '/tmp/default.png'")?;
        let output = WallpaperSettings {
            wallpaper: Some("/tmp/laptop.png".into()),
            scale: Scale::Center,
            background: "#2E3440".parse()?,
        };
        config.set_settings(Some("eDP-1"), output.clone());
        let mut restored: Config = toml::from_str(&toml::to_string(&config)?)?;
        assert_eq!(restored.settings(Some("eDP-1")), output);
        assert_eq!(restored.settings(Some("DP-3")), restored.settings(None));
        restored.outputs.remove("eDP-1");
        assert_eq!(restored.settings(Some("eDP-1")), restored.settings(None));
        Ok(())
    }
}
