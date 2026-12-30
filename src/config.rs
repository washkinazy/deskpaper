use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

const MAX_CONFIG_SIZE: u64 = 64 * 1024;

#[derive(Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub wallpaper: Option<PathBuf>,
}

pub fn path() -> Result<PathBuf> {
    let home = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("set HOME or an absolute XDG_CONFIG_HOME")?;
    ensure!(home.is_absolute(), "the config directory must be absolute");
    Ok(home.join("veil/config.toml"))
}

pub fn load(path: &Path) -> Result<Config> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => return Err(err).with_context(|| format!("open {}", path.display())),
    };
    ensure!(
        file.metadata()?.is_file(),
        "Veil configuration must be a regular file"
    );
    let mut text = String::new();
    file.take(MAX_CONFIG_SIZE + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("read {}", path.display()))?;
    ensure!(
        text.len() as u64 <= MAX_CONFIG_SIZE,
        "Veil configuration is too large"
    );
    toml::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

pub fn save(path: &Path, wallpaper: PathBuf) -> Result<()> {
    let text = toml::to_string(&Config {
        wallpaper: Some(wallpaper),
    })?;
    let parent = path.parent().context("configuration path has no parent")?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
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

    #[test]
    fn saves_and_reloads_a_wallpaper_path() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("veil/config.toml");
        assert_eq!(load(&path)?, Config::default());
        let wallpaper = PathBuf::from("/tmp/wallpapers/Snow \"day\".png");
        save(&path, wallpaper.clone())?;
        assert_eq!(load(&path)?.wallpaper, Some(wallpaper));
        Ok(())
    }
}
