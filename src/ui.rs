use std::{collections::VecDeque, fmt::Write, sync::Arc};

use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Layout, Margin, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Padding, Paragraph, Widget, Wrap},
};

use crate::chat::{HISTORY_LIMIT, Message};

const DRAFT_LIMIT: usize = 1024;
const ACCENT: Style = Style::new().fg(Color::LightMagenta);
const MUTED: Style = Style::new().fg(Color::Gray);
const BORDER: Style = Style::new().fg(Color::DarkGray);

pub enum Edit {
    Insert(char),
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
    Clear,
    PageUp,
    PageDown,
}

pub struct ChatView {
    username: String,
    partner: Option<String>,
    messages: VecDeque<Arc<Message>>,
    draft: String,
    cursor: usize,
    first_row: Option<usize>,
    notice: Option<&'static str>,
    area: Rect,
    previous: Option<Buffer>,
}

impl ChatView {
    pub fn new(username: String, partner: Option<String>, messages: Vec<Arc<Message>>) -> Self {
        let skip = messages.len().saturating_sub(HISTORY_LIMIT);
        Self {
            username,
            partner,
            messages: messages.into_iter().skip(skip).collect(),
            draft: String::new(),
            cursor: 0,
            first_row: None,
            notice: None,
            area: Rect::new(0, 0, 80, 24),
            previous: None,
        }
    }

    pub fn resize(&mut self, cols: u32, rows: u32) {
        let cols = if cols == 0 { 80 } else { cols.min(240) };
        let rows = if rows == 0 { 24 } else { rows.min(90) };
        let area = Rect::new(0, 0, cols as u16, rows as u16);
        if area != self.area {
            self.previous = None;
            self.area = area;
        }
    }

    pub fn receive(&mut self, message: Arc<Message>) {
        if self.messages.len() == HISTORY_LIMIT
            && let Some(oldest) = self.messages.pop_front()
            && let Some(first_row) = self.first_row
        {
            let [_, history, _, _] = self.layout();
            let removed_rows = wrapped(vec![self.message_line(&oldest)])
                .line_count(history.width.saturating_sub(2));
            self.first_row = Some(first_row.saturating_sub(removed_rows));
        }
        self.messages.push_back(message);
    }

    pub fn edit(&mut self, key: Edit) {
        match key {
            Edit::PageUp | Edit::PageDown => self.scroll(key),
            Edit::Left => self.cursor = self.cursor_before(),
            Edit::Right => self.cursor = self.cursor_after(),
            Edit::Home => self.cursor = 0,
            Edit::End => self.cursor = self.draft.len(),
            Edit::Clear => {
                self.draft.clear();
                self.cursor = 0;
                self.notice = None;
            }
            Edit::Insert(character) if !character.is_control() => {
                if self.draft.len() + character.len_utf8() > DRAFT_LIMIT {
                    self.notice("Draft is full.");
                    return;
                }
                self.draft.insert(self.cursor, character);
                self.finish_edit(self.cursor + character.len_utf8());
            }
            Edit::Backspace => {
                let start = self.cursor_before();
                self.draft.drain(start..self.cursor);
                self.finish_edit(start);
            }
            Edit::Delete => {
                self.draft.drain(self.cursor..self.cursor_after());
                self.finish_edit(self.cursor);
            }
            Edit::Insert(_) => {}
        }
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    pub fn sent(&mut self) {
        self.edit(Edit::Clear);
        self.first_row = None;
    }

    pub fn notice(&mut self, notice: &'static str) {
        self.notice = Some(notice);
    }

    pub fn render(&mut self) -> Vec<u8> {
        let mut frame = Buffer::empty(self.area);
        let cursor = if self.area.width < 20 || self.area.height < 8 {
            Paragraph::new("Enlarge the terminal to chat. Ctrl+C quits.")
                .wrap(Wrap { trim: true })
                .render(self.area, &mut frame);
            None
        } else {
            let [header, history, input, footer] = self.layout();
            self.draw_header(header, &mut frame);
            self.draw_history(history, &mut frame);
            self.draw_footer(footer, &mut frame);
            Some(self.draw_input(input, &mut frame))
        };

        let mut output = String::from("\x1b[?25l\x1b[0m");
        let previous = self.previous.take().unwrap_or_else(|| {
            output.push_str("\x1b[2J");
            Buffer::empty(self.area)
        });
        let mut current = None;
        let mut color = Color::Reset;
        for (x, y, cell) in previous.diff(&frame) {
            if current != Some((x, y)) {
                write!(output, "\x1b[{};{}H", y + 1, x + 1).unwrap();
            }
            if cell.fg != color {
                color = cell.fg;
                let code = match color {
                    Color::DarkGray => 90,
                    Color::Gray => 37,
                    Color::LightMagenta => 95,
                    Color::LightCyan => 96,
                    Color::LightYellow => 93,
                    _ => 39,
                };
                write!(output, "\x1b[{code}m").unwrap();
            }
            output.push_str(cell.symbol());
            let width = Span::raw(cell.symbol()).width() as u16;
            current = Some((x + width, y));
        }
        if let Some((x, y)) = cursor {
            write!(output, "\x1b[{};{}H\x1b[?25h", y + 1, x + 1).unwrap();
        }
        self.previous = Some(frame);
        output.into_bytes()
    }

    fn layout(&self) -> [Rect; 4] {
        Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(self.area.inner(Margin {
            horizontal: 1,
            vertical: 0,
        }))
    }

    fn draw_header(&self, area: Rect, frame: &mut Buffer) {
        Line::from(vec![
            Span::styled("Whisper", ACCENT),
            Span::styled("  /  ", MUTED),
            Span::raw(self.username.as_str()),
        ])
        .render(area, frame);
    }

    fn message_line<'a>(&'a self, message: &'a Message) -> Line<'a> {
        let (name, style) = if message.sender == self.username {
            ("You", ACCENT)
        } else {
            (message.sender.as_str(), Style::new().fg(Color::LightCyan))
        };
        Line::from(vec![
            Span::styled(name, style),
            Span::styled(": ", MUTED),
            Span::raw(message.body.as_str()),
        ])
    }

    fn history(&self) -> Paragraph<'_> {
        if self.messages.is_empty() {
            let text = if self.partner.is_some() {
                "No messages yet."
            } else {
                "This account has no conversation partner."
            };
            return wrapped(vec![Line::styled(text, MUTED)]);
        }
        wrapped(
            self.messages
                .iter()
                .map(|message| self.message_line(message))
                .collect(),
        )
    }

    fn draw_history(&mut self, area: Rect, frame: &mut Buffer) {
        let title = match &self.partner {
            Some(partner) => format!(" Chat with {partner} "),
            None => String::from(" Conversation "),
        };
        let inner = history_area(area);
        Line::styled(title, Style::new().fg(Color::LightCyan)).render(area, frame);
        let paragraph = self.history();
        let latest = paragraph
            .line_count(inner.width)
            .saturating_sub(inner.height as usize);
        let first = self.first_row.unwrap_or(latest).min(latest);
        if first < latest {
            Line::styled(" Reading history ", ACCENT)
                .render(Rect::new(area.x, inner.bottom(), area.width, 1), frame);
        }
        paragraph.scroll((first as u16, 0)).render(inner, frame);
        self.first_row = (first < latest).then_some(first);
    }

    fn draw_input(&self, area: Rect, frame: &mut Buffer) -> (u16, u16) {
        let block = Block::new()
            .borders(Borders::TOP | Borders::BOTTOM)
            .border_style(BORDER)
            .padding(Padding::new(3, 1, 0, 0));
        let inner = block.inner(area);
        block.render(area, frame);
        frame.set_string(area.x, inner.y, " ❯ ", ACCENT);
        let before_cursor = &self.draft[..self.cursor];
        let span = Span::raw(before_cursor);
        let mut column = span.width();
        let mut start = 0;
        for grapheme in span.styled_graphemes(Style::default()) {
            if column < inner.width as usize {
                break;
            }
            start += grapheme.symbol.len();
            column = column.saturating_sub(Span::raw(grapheme.symbol).width());
        }
        Paragraph::new(&self.draft[start..]).render(inner, frame);
        (inner.x + (column as u16).min(inner.width - 1), inner.y)
    }

    fn draw_footer(&self, area: Rect, frame: &mut Buffer) {
        let line = match self.notice {
            Some(notice) => Line::styled(notice, Style::new().fg(Color::LightYellow)),
            None if area.width < 44 => Line::styled("Enter send ^C quit", MUTED),
            None => Line::from(vec![
                Span::styled("Enter", ACCENT),
                Span::styled(" send   ", MUTED),
                Span::styled("PgUp/PgDn", ACCENT),
                Span::styled(" history   ", MUTED),
                Span::styled("Ctrl+C", ACCENT),
                Span::styled(" quit", MUTED),
            ]),
        };
        line.render(area, frame);
    }

    fn scroll(&mut self, key: Edit) {
        if self.area.width < 20 || self.area.height < 8 {
            return;
        }
        let [_, history, _, _] = self.layout();
        let inner = history_area(history);
        let latest = self
            .history()
            .line_count(inner.width)
            .saturating_sub(inner.height as usize);
        let current = self.first_row.unwrap_or(latest).min(latest);
        let page = usize::from(inner.height.saturating_sub(1).max(1));
        let first = match key {
            Edit::PageUp => current.saturating_sub(page),
            _ => current.saturating_add(page).min(latest),
        };
        self.first_row = (first < latest).then_some(first);
    }

    fn cursor_before(&self) -> usize {
        grapheme_ends(&Span::raw(self.draft.as_str()))
            .take_while(|end| *end < self.cursor)
            .last()
            .unwrap_or(0)
    }

    fn cursor_after(&self) -> usize {
        grapheme_ends(&Span::raw(self.draft.as_str()))
            .find(|end| *end > self.cursor)
            .unwrap_or(self.draft.len())
    }

    fn finish_edit(&mut self, cursor: usize) {
        // fixed: inserting a combining character can join text on both sides of the cursor.
        self.cursor = if cursor == 0 {
            0
        } else {
            grapheme_ends(&Span::raw(self.draft.as_str()))
                .find(|end| *end >= cursor)
                .unwrap_or(self.draft.len())
        };
        self.notice = None;
    }
}

fn history_area(area: Rect) -> Rect {
    area.inner(Margin {
        horizontal: 1,
        vertical: 1,
    })
}

fn wrapped(lines: Vec<Line<'_>>) -> Paragraph<'_> {
    Paragraph::new(lines).wrap(Wrap { trim: false })
}

fn grapheme_ends<'a>(span: &'a Span<'a>) -> impl Iterator<Item = usize> + 'a {
    span.styled_graphemes(Style::default())
        .scan(0, |offset, grapheme| {
            *offset += grapheme.symbol.len();
            Some(*offset)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_edits_whole_visible_characters() {
        let mut view = ChatView::new("alice".into(), Some("bob".into()), Vec::new());
        for character in "e\u{301}🦀!".chars() {
            view.edit(Edit::Insert(character));
        }
        view.edit(Edit::Left);
        view.edit(Edit::Backspace);
        assert_eq!(view.draft(), "e\u{301}!");
        view.edit(Edit::Home);
        view.edit(Edit::Delete);
        assert_eq!(view.draft(), "!");
    }

    #[test]
    fn resize_redraws_the_draft_and_repositions_its_cursor() {
        let mut view = ChatView::new("alice".into(), Some("bob".into()), Vec::new());
        for character in "ok".chars() {
            view.edit(Edit::Insert(character));
        }
        view.edit(Edit::Left);
        view.render();
        view.resize(30, 10);
        let screen = String::from_utf8(view.render()).unwrap();
        assert!(screen.contains("Chat with bob"));
        assert!(screen.contains("ok"));
        assert!(screen.contains("❯"));
        assert!(screen.ends_with("\x1b[8;6H\x1b[?25h"));
    }
}
