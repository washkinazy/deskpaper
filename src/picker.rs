use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use ashpd::desktop::{
    ResponseError,
    file_chooser::{FileFilter, SelectedFiles},
};
use url::Url;

pub async fn choose() -> Result<Option<PathBuf>> {
    let request = SelectedFiles::open_file()
        .title("Choose wallpaper")
        .accept_label("Set Wallpaper")
        .filter(
            FileFilter::new("PNG and JPEG images")
                .mimetype("image/png")
                .mimetype("image/jpeg"),
        )
        .send()
        .await
        .context("open the desktop file chooser")?;
    match request.response() {
        Ok(files) => files
            .uris()
            .first()
            .map(|uri| {
                Url::parse(uri.as_str())?
                    .to_file_path()
                    .map_err(|()| anyhow!("choose a local image file"))
            })
            .transpose(),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(err) => Err(err).context("choose wallpaper"),
    }
}
