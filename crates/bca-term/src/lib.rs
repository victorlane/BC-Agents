//! BC Agents' native terminal view.
//!
//! One conversation's terminal: a `tmux attach` client (psmux on Windows) runs in a PTY ([`Session`]), its bytes go
//! straight into an `alacritty_terminal::Term` on a reader thread, and a gpui view ([`TerminalView`]) paints the grid
//! with a custom element. No web view and no IPC hop.
//!
//! The host creates a view with `cx.new(|cx| TerminalView::new(session, window, cx))`, sets colours with
//! [`TerminalView::set_theme`], a link handler with [`TerminalView::set_on_open`], and subscribes to
//! [`TerminalEvent`]s (title, bell, exit). Keys the terminal doesn't use (Ctrl+Shift+letter other than C/V, Ctrl+Tab,
//! the platform key) are left unhandled so the host's key bindings and parent views get them.

mod element;
pub mod keys;
pub mod layout;
pub mod links;
pub mod mouse;
mod session;
mod theme;
mod view;

pub use alacritty_terminal;
pub use alacritty_terminal::vte::ansi::Rgb;
pub use element::TerminalElement;
pub use portable_pty::CommandBuilder;
pub use session::{GridSize, Listener, SCROLLBACK_LINES, Session, Signal};
pub use theme::{DEFAULT_ANSI, TermTheme, dim, rgb_hex};
pub use view::PaintHook;
pub use view::{CellMetrics, FrameTiming, TerminalEvent, TerminalView, paste_bytes};
