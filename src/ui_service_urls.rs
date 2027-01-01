//! The selected stack's service URLs (`u`). Selecting a row never opens it.

use super::*;
use crate::service_urls::{self, ServiceUrl, ServiceUrls};

pub(super) struct Urls {
    key: PathBuf,
    id: String,
    loaded: Result<ServiceUrls, &'static str>,
    sel: usize,
}

impl Urls {
    fn rows(&self) -> &[ServiceUrl] {
        self.loaded.as_ref().map_or(&[], |urls| &urls.rows)
    }

    fn step(&mut self, delta: isize) {
        self.sel = self
            .sel
            .saturating_add_signed(delta)
            .min(self.rows().len().saturating_sub(1));
    }

    pub(super) fn hints(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if !self.rows().is_empty() {
            out.push(("o", "open URL".into()));
            out.push(("j/k", "select".into()));
        }
        out.push(("esc", "close".into()));
        out
    }
}

fn has_demo_urls(stack: &Stack) -> bool {
    stack.root.ends_with("billing")
}

const DEMO_URLS: &str = r#"
[[targets]]
label = "Backend"
url = "http://localhost:9000/api"

[[targets]]
label = "Sign-in"
url = "https://login.example.test/sign-in"
"#;

impl App {
    pub(super) fn refresh_target_hint(&mut self) {
        self.has_target_file = self.mode == Mode::Dashboard
            && self.stack().is_some_and(|s| {
                !s.orphan
                    && if self.demo {
                        has_demo_urls(s)
                    } else {
                        service_urls::present(&s.root)
                    }
            });
    }

    pub(super) fn open_service_urls(&mut self) {
        let Some(s) = self.stack() else {
            return self.set_status("no stack selected", true);
        };
        if s.orphan {
            return self.set_status("this stack's folder is gone, so it has no URLs", true);
        }
        let urls = Urls {
            key: s.key(),
            id: s.id(),
            loaded: if self.demo {
                if has_demo_urls(s) {
                    service_urls::parse(DEMO_URLS)
                } else {
                    Ok(ServiceUrls::default())
                }
            } else {
                service_urls::read(&s.root)
            },
            sel: 0,
        };
        self.status = None;
        self.panel = Some(panels::Panel::ServiceUrls(urls));
    }

    fn open_service_url(&mut self, urls: &Urls) {
        let Some(row) = urls.rows().get(urls.sel) else {
            return;
        };
        if self.demo || cfg!(test) || actions::READ_ONLY.load(std::sync::atomic::Ordering::Relaxed)
        {
            return self.set_status("preview: URL not opened", false);
        }
        if !self
            .stack()
            .is_some_and(|s| s.key() == urls.key && !s.orphan)
        {
            return self.set_status("stack went away; URL not opened", true);
        }
        match actions::open_url(row.url.as_str()) {
            Ok(_) => self.set_status("URL sent", false),
            Err(e) => self.set_status(format!("could not open URL: {e}"), true),
        }
    }

    pub(super) fn service_urls_key(&mut self, mut urls: Urls, key: KeyEvent) -> Option<Exit> {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'u') => return None,
            KeyCode::Char('j') | KeyCode::Down => urls.step(1),
            KeyCode::Char('k') | KeyCode::Up => urls.step(-1),
            KeyCode::Char('o') if key.modifiers.is_empty() => self.open_service_url(&urls),
            _ => {}
        }
        self.panel = Some(panels::Panel::ServiceUrls(urls));
        None
    }

    pub(super) fn hit_url_footer(&self, line: &Line, area: Rect, url_panel: bool) {
        let mut x = area.x;
        let mut hits = self.hits.borrow_mut();
        // Use the rendered hints, not the whole list: some may not fit.
        for (key, label) in line.spans.iter().zip(line.spans.iter().skip(1)) {
            let hit = |width| Some(Rect::new(x, area.y, width, 1));
            match (url_panel, key.content.as_ref()) {
                (false, "u") | (true, "o") => {
                    hits.url_action = hit((key.width() + label.width() - 2) as u16);
                }
                (true, "esc") => hits.url_close = hit((key.width() + label.width() - 2) as u16),
                _ => {}
            }
            x += key.width() as u16;
        }
    }

    pub(super) fn service_url_mouse(&mut self, m: MouseEvent) {
        if !matches!(self.panel, Some(panels::Panel::ServiceUrls(_))) {
            return;
        }
        let Some(panels::Panel::ServiceUrls(mut urls)) = self.panel.take() else {
            unreachable!();
        };
        let (rows, action, close) = {
            let hits = self.hits.borrow();
            (hits.url_rows, hits.url_action, hits.url_close)
        };
        let (x, y) = (m.column, m.row);
        let left = m.kind == MouseEventKind::Down(MouseButton::Left);
        if left && inside(close, x, y) {
            return;
        }
        if left && inside(action, x, y) {
            self.open_service_url(&urls);
        } else if let Some((rect, first)) = rows
            && inside(Some(rect), x, y)
        {
            match m.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    urls.sel = first + usize::from((y - rect.y) / 2);
                }
                MouseEventKind::ScrollUp => urls.step(-1),
                MouseEventKind::ScrollDown => urls.step(1),
                _ => {}
            }
        }
        self.panel = Some(panels::Panel::ServiceUrls(urls));
    }

    pub(super) fn draw_service_urls(&self, f: &mut Frame, area: Rect, urls: &Urls) {
        let th = &self.theme;
        let rows = urls.rows();
        let height = (3 + rows.len() * 2).clamp(6, u16::MAX as usize) as u16;
        let rect = centered(
            area,
            area.width.saturating_sub(4).min(100),
            height.min(area.height.saturating_sub(2)),
        );
        f.render_widget(Clear, rect);
        let block = Block::bordered()
            .title(Span::styled(
                truncate(
                    &format!(" Service URLs · {} ", urls.id),
                    rect.width.saturating_sub(2) as usize,
                ),
                th.bold(th.focus),
            ))
            .border_style(th.fg(th.focus));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        let (text, style) = match &urls.loaded {
            Err(error) => (format!("{}: {error}", service_urls::FILE), th.fg(th.error)),
            Ok(loaded) if rows.is_empty() && loaded.skipped == 0 => (
                format!(
                    "No service URLs. Add [[targets]] to {}.",
                    service_urls::FILE
                ),
                th.muted(),
            ),
            Ok(loaded) => {
                let capacity = usize::from(inner.height.saturating_sub(1) / 2);
                let first = (urls.sel + 1).saturating_sub(capacity);
                let end = (first + capacity).min(rows.len());
                let mut summary = if rows.is_empty() {
                    "No valid URLs".to_string()
                } else if first == 0 && end == rows.len() {
                    plural(rows.len(), "URL")
                } else {
                    format!("{}–{end} of {} URLs", first + 1, rows.len())
                };
                if loaded.skipped > 0 {
                    let noun = if loaded.skipped == 1 {
                        "entry"
                    } else {
                        "entries"
                    };
                    summary.push_str(&format!(" · {} invalid {noun} skipped", loaded.skipped));
                }
                f.render_widget(
                    Line::styled(summary, th.muted()),
                    Rect::new(inner.x, inner.y, inner.width, inner.height.min(1)),
                );
                if first < end {
                    self.draw_url_rows(f, inner, first, &rows[first..end], urls.sel);
                }
                return;
            }
        };
        f.render_widget(
            Paragraph::new(text).style(style).wrap(Wrap { trim: true }),
            inner,
        );
    }

    fn draw_url_rows(
        &self,
        f: &mut Frame,
        inner: Rect,
        first: usize,
        rows: &[ServiceUrl],
        sel: usize,
    ) {
        let th = &self.theme;
        let list = Rect::new(inner.x, inner.y + 1, inner.width, (rows.len() * 2) as u16);
        let width = usize::from(list.width).saturating_sub(2);
        let lines: Vec<_> = rows
            .iter()
            .enumerate()
            .flat_map(|(i, row)| {
                let selected = first + i == sel;
                [
                    Line::styled(
                        format!(
                            "{}{}",
                            if selected { "▸ " } else { "  " },
                            truncate(&row.label, width)
                        ),
                        if selected {
                            th.bold(th.focus)
                        } else {
                            th.fg(th.text)
                        },
                    ),
                    Line::styled(
                        format!("  {}", truncate(row.url.as_str(), width)),
                        th.muted(),
                    ),
                ]
            })
            .collect();
        f.render_widget(Paragraph::new(lines), list);
        self.hits.borrow_mut().url_rows = Some((list, first));
    }
}
