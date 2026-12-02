//! Assets: BC Agents' own images, then gpui-component's icon set.
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

/// The BmLabs wordmark shown in the sidebar footer.
pub const BMLABS_LOGO: &str = "bca/bmlabs-logo.png";

/// The resident bots' portraits (`botportraits.ts`), by bot id.
const PORTRAITS: [(&str, &[u8]); 7] = [
    ("bca/bots/tabby.png", include_bytes!("../assets/bots/tabby.png")),
    ("bca/bots/calico.png", include_bytes!("../assets/bots/calico.png")),
    ("bca/bots/tuxedo.png", include_bytes!("../assets/bots/tuxedo.png")),
    ("bca/bots/rabbit.png", include_bytes!("../assets/bots/rabbit.png")),
    ("bca/bots/puppy.png", include_bytes!("../assets/bots/puppy.png")),
    ("bca/bots/red-panda.png", include_bytes!("../assets/bots/red-panda.png")),
    ("bca/bots/hedgehog.png", include_bytes!("../assets/bots/hedgehog.png")),
];

/// The portrait for a bot: its own for the built-in companions, else the preset cat closest to its coat (the web
/// app drew custom cats from layered SVG parts; the native app uses the painted presets).
pub fn portrait(bot: &bca_app_core::bots::ResidentBot) -> SharedString {
    use bca_app_core::bots::Coat;
    let id = bot.id.as_str();
    let own = format!("bca/bots/{id}.png");
    if PORTRAITS.iter().any(|(p, _)| *p == own) {
        return own.into();
    }
    let preset = match bot.appearance.as_ref().map(|a| a.coat) {
        Some(Coat::Calico) => "calico",
        Some(Coat::Tuxedo | Coat::Black) => "tuxedo",
        _ => "tabby",
    };
    format!("bca/bots/{preset}.png").into()
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == BMLABS_LOGO {
            return Ok(Some(Cow::Borrowed(include_bytes!("../assets/bmlabs-logo.png"))));
        }
        if let Some((_, bytes)) = PORTRAITS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit_assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        gpui_kit_assets::AllAssets.list(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bca_app_core::bots::{Appearance, Coat, Ears, Eyes, ResidentBot, Tail};

    fn bot(id: &str, coat: Option<Coat>) -> ResidentBot {
        ResidentBot {
            id: id.into(),
            name: "n".into(),
            purpose: "p".into(),
            appearance: coat.map(|coat| Appearance { coat, ears: Ears::Round, tail: Tail::Short, eyes: Eyes::Amber }),
            dir: String::new(),
            joined: true,
        }
    }

    #[test]
    fn portraits_for_companions_and_custom_cats() {
        assert_eq!(portrait(&bot("red-panda", None)), "bca/bots/red-panda.png");
        assert_eq!(portrait(&bot("calico", Some(Coat::Orange))), "bca/bots/calico.png");
        assert_eq!(portrait(&bot("cat-1", Some(Coat::Black))), "bca/bots/tuxedo.png");
        assert_eq!(portrait(&bot("cat-2", Some(Coat::Silver))), "bca/bots/tabby.png");
        assert!(PORTRAITS.iter().all(|(p, _)| Assets.load(p).unwrap().is_some()));
    }
}
