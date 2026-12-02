//! Assets: BC Agents' own images, then gpui-component's icon set.
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

/// The BmLabs wordmark shown in the sidebar footer.
pub const BMLABS_LOGO: &str = "bca/bmlabs-logo.png";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match path {
            BMLABS_LOGO => Ok(Some(Cow::Borrowed(include_bytes!("../assets/bmlabs-logo.png")))),
            _ => gpui_kit_assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit_assets::AllAssets.list(path)
    }
}
