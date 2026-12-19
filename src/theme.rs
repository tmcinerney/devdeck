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
    pub selection: Color,
}

pub const DARK: Theme = Theme {
    text: Color::White,
    muted: Color::Rgb(160, 164, 184),
    border: Color::DarkGray,
    focus: Color::Cyan,
    attention: Color::Yellow,
    error: Color::Red,
    success: Color::Green,
    link: Color::Rgb(137, 180, 250),
    selection: Color::Rgb(49, 50, 68),
};

impl Theme {
    pub fn fg(&self, c: Color) -> Style {
        Style::new().fg(c)
    }
    pub fn muted(&self) -> Style {
        self.fg(self.muted)
    }
    pub fn bold(&self, c: Color) -> Style {
        self.fg(c).add_modifier(Modifier::BOLD)
    }
    pub fn border(&self, focused: bool) -> Style {
        self.fg(if focused { self.focus } else { self.border })
    }
    pub fn selected(&self) -> Style {
        Style::new().bg(self.selection).add_modifier(Modifier::BOLD)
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
