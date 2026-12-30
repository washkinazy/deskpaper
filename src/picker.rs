use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use ashpd::desktop::{ResponseError, file_chooser::SelectedFiles};
use url::Url;

pub async fn choose_folder(current: Option<&Path>) -> Result<Option<PathBuf>> {
    let request = SelectedFiles::open_file()
        .title("Choose wallpaper folder")
        .accept_label("Open Folder")
        .directory(true)
        .current_folder::<&Path>(current.filter(|path| path.is_dir()))?
        .send()
        .await
        .context("open the desktop folder chooser")?;
    match request.response() {
        Ok(files) => files
            .uris()
            .first()
            .map(|uri| {
                Url::parse(uri.as_str())?
                    .to_file_path()
                    .map_err(|()| anyhow!("choose a local folder"))
            })
            .transpose(),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(err) => Err(err).context("choose wallpaper folder"),
    }
}
