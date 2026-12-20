//! Semantic colour roles, copied from Trellis's board (`rust/src/ui.rs`) so both tools
//! look alike. Visual decisions go through roles, never raw colours at call sites.

use ratatui::style::{Color, Modifier, Style};

use crate::discovery::Health;
use crate::protocol::Phase;

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub text: Color,
    pub muted: Color,
    pub border: Color,
    pub focus: Color,
    pub attention: Color,
    pub error: Color,
    pub success: Color,
    pub link: Color,
    /// No colour at all (`NO_COLOR`): muted text is dimmed instead of grey.
    pub mono: bool,
}

/// Text uses the terminal's own foreground, so it reads on light and dark backgrounds.
pub const DARK: Theme = Theme {
    text: Color::Reset,
    muted: Color::Rgb(160, 164, 184),
    border: Color::DarkGray,
    focus: Color::Cyan,
    attention: Color::Yellow,
    error: Color::Red,
    success: Color::Green,
    link: Color::Rgb(137, 180, 250),
    mono: false,
};

/// For `NO_COLOR` (https://no-color.org): every role is the terminal's default colour;
/// state still shows through glyphs, words, bold, dim and reverse video.
pub const MONO: Theme = Theme {
    text: Color::Reset,
    muted: Color::Reset,
    border: Color::Reset,
    focus: Color::Reset,
    attention: Color::Reset,
    error: Color::Reset,
    success: Color::Reset,
    link: Color::Reset,
    mono: true,
};

impl Theme {
    /// `MONO` when `NO_COLOR` is set to anything non-empty, else `DARK`.
    pub fn from_env() -> Theme {
        if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            MONO
        } else {
            DARK
        }
    }

    pub fn fg(&self, c: Color) -> Style {
        Style::new().fg(c)
    }
    pub fn muted(&self) -> Style {
        if self.mono {
            Style::new().add_modifier(Modifier::DIM)
        } else {
            self.fg(self.muted)
        }
    }
    pub fn bold(&self, c: Color) -> Style {
        self.fg(c).add_modifier(Modifier::BOLD)
    }
    pub fn border(&self, focused: bool) -> Style {
        self.fg(if focused { self.focus } else { self.border })
    }
    /// The selected row: reverse video, which stands out on any background and without
    /// colour. Only the focused pane's selection is drawn this way.
    pub fn selected(&self) -> Style {
        Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    }

    /// A label on a coloured background (the title badge, the selected stack tab);
    /// reverse video without colour.
    pub fn badge(&self, bg: Color) -> Style {
        if self.mono {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new()
                .fg(Color::Black)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// A selection in a pane: reverse video when the pane has focus, bold (with the `▸`
    /// marker) when it doesn't, so the focused pane is the one that stands out.
    pub fn selected_in(&self, focused: bool) -> Style {
        if focused {
            self.selected()
        } else {
            Style::new().add_modifier(Modifier::BOLD)
        }
    }

    pub fn phase(&self, phase: Phase) -> (&'static str, Color) {
        match phase {
            Phase::Ready => ("●", self.success),
            Phase::Starting | Phase::Waiting | Phase::Stopping => ("◐", self.attention),
            Phase::GaveUp => ("✕", self.error),
            // Could be a one-shot job that finished cleanly; the socket has no exit code.
            Phase::Exited => ("■", self.attention),
            Phase::Stopped | Phase::NotStarted => ("○", self.muted),
            Phase::Unknown => ("?", self.attention),
        }
    }

    pub fn health(&self, health: Health) -> (&'static str, Color) {
        match health {
            Health::Ready => ("●", self.success),
            Health::Partial => ("◐", self.attention),
            Health::Failing => ("✕", self.error),
            Health::Stopped => ("○", self.muted),
        }
    }
}
