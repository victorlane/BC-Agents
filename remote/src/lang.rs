//! The gateway speaks the language the `bca` CLI chose (`bca::lang`, which writes down the precedence): the
//! choice made in the app (BC Agents → Language), else the Mac's language, else Chinese. `run` calls
//! `bca::bridge::default_to_app` before anything is said, so with BCA_HOME unset the app's home decides, as it
//! does for `bca` itself. The language is decided when the gateway starts: a running one keeps it until it restarts.
//!
//! Only what people read is translated; JSON keys, status codes and protocol values stay as they are. Unit tests
//! here always get Chinese, the language their expectations are written in: `cfg!(test)` in `bca::lang` covers
//! that crate's own tests only, not this one's.

pub fn english() -> bool {
    !cfg!(test) && bca::lang::english()
}

/// A fixed text in the chosen language.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { zh }
}

/// `format!` in the chosen language: `trf!("中文 {x}", "English {x}")`.
macro_rules! trf {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::english() { format!($en $(, $arg)*) } else { format!($zh $(, $arg)*) }
    };
}
pub(crate) use trf;
