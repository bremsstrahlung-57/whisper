use std::{env, fmt::Write};

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};

const CANVAS: Color = Color::Rgb(20, 20, 28);
const PANEL: Color = Color::Rgb(33, 33, 46);
const SELECTED: Color = Color::Rgb(49, 45, 72);
const INK: Color = Color::Rgb(231, 230, 242);
const MUTED: Color = Color::Rgb(170, 169, 191);
const ACCENT: Color = Color::Rgb(190, 176, 255);
const WARNING: Color = Color::Rgb(255, 200, 151);

const WORDMARK: [&str; 5] = [
    "██    ██ ██  ██ ██████ ▄█████ █████▄ ██████ █████▄",
    "██    ██ ██  ██   ██   ██     ██  ██ ██     ██  ██",
    "██ ██ ██ ██████   ██   ▀████▄ █████▀ █████  █████▀",
    "██▟██▙██ ██  ██   ██       ██ ██     ██     ██ ▀█▄",
    "▀██▀▀██▀ ██  ██ ██████ █████▀ ██     ██████ ██  ██",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Home,
    Menu,
    Form,
    Info,
}

pub struct Choice<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub detail: &'a str,
}

pub struct Field<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub placeholder: &'a str,
    pub cursor: usize,
}

pub struct Page<'a> {
    pub kind: Kind,
    pub title: &'a str,
    pub description: &'a str,
    pub lines: &'a [String],
    pub choices: &'a [Choice<'a>],
    pub selected: usize,
    pub field: Option<Field<'a>>,
    pub notice: Option<&'a str>,
}

pub struct Dashboard {
    previous: Option<Buffer>,
    color: bool,
}

impl Dashboard {
    pub fn new() -> Self {
        Self {
            previous: None,
            color: env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()),
        }
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }

    pub fn draw(&mut self, size: (u16, u16), page: &Page<'_>) -> Vec<u8> {
        let area = Rect::new(0, 0, size.0.min(300), size.1.min(120));
        let mut frame = Buffer::empty(area);
        let cursor = render_page(&mut frame, page);
        let mut output = String::from("\x1b[?25l");
        let previous = self
            .previous
            .take()
            .filter(|previous| previous.area == area)
            .unwrap_or_else(|| {
                output.push_str("\x1b[0m\x1b[2J");
                Buffer::empty(area)
            });
        let mut position = None;
        let mut style = None;

        for (x, y, cell) in previous.diff(&frame) {
            // fixed: writing at the terminal's bottom-right corner can scroll the frame.
            if (x + 1, y + 1) == size {
                continue;
            }
            if position != Some((x, y)) {
                write!(output, "\x1b[{};{}H", y + 1, x + 1).unwrap();
            }
            let current_style = (cell.fg, cell.bg, cell.modifier);
            if style != Some(current_style) {
                write_style(&mut output, current_style, self.color);
                style = Some(current_style);
            }
            output.push_str(cell.symbol());
            position = Some((x + Span::raw(cell.symbol()).width() as u16, y));
        }
        output.push_str("\x1b[0m");
        if let Some((x, y)) = cursor {
            write!(output, "\x1b[{};{}H\x1b[?25h", y + 1, x + 1).unwrap();
        }
        self.previous = Some(frame);
        output.into_bytes()
    }
}

fn render_page(frame: &mut Buffer, page: &Page<'_>) -> Option<(u16, u16)> {
    let area = frame.area;
    frame.set_style(area, Style::new().fg(INK).bg(CANVAS));
    if area.width < 18 || area.height < 8 {
        paragraph("Enlarge the terminal to use Whisper.")
            .style(Style::new().fg(INK))
            .render(area, frame);
        return None;
    }

    let home = page.kind == Kind::Home;
    let mut body = centered(
        area,
        (area.width - 4).min(if home { 54 } else { 80 }),
        (area.height - 2).min(if home { 17 } else { 28 }),
    );
    let footer = match page.kind {
        Kind::Home if body.width < 35 => "↑↓  Enter Open",
        Kind::Menu if body.width < 40 => "↑↓  Enter Open  Esc Back",
        Kind::Home => "↑↓  Move     Enter  Open     q  Quit",
        Kind::Menu => "↑ ↓  Move     Enter  Open     Esc  Back",
        Kind::Form => "Enter  Confirm     Esc  Back",
        Kind::Info => "Enter / Esc  Back",
    };
    let footer = paragraph(footer)
        .alignment(if home {
            Alignment::Center
        } else {
            Alignment::Left
        })
        .style(Style::new().fg(MUTED));
    let footer_height = rows_for(&footer, body.width).min(2).min(body.height);
    body.height -= footer_height;
    footer.render(
        Rect::new(body.x, body.bottom(), body.width, footer_height),
        frame,
    );

    if let Some(notice) = page.notice {
        let notice = paragraph(notice).style(strong(WARNING));
        let lines = rows_for(&notice, body.width)
            .min(2)
            .min(body.height.saturating_sub(1));
        body.height -= lines;
        notice.render(Rect::new(body.x, body.bottom(), body.width, lines), frame);
    }

    if home {
        draw_home(frame, page, body);
        return None;
    }
    draw_body(frame, page, body)
}

fn draw_home(frame: &mut Buffer, page: &Page<'_>, mut body: Rect) {
    let tall = body.height >= 11 && body.width >= Line::raw(WORDMARK[0]).width() as u16;
    let mark_height = if tall { WORDMARK.len() as u16 } else { 1 };
    let description = paragraph(page.description)
        .alignment(Alignment::Center)
        .style(Style::new().fg(MUTED));
    let description_height = if body.height >= mark_height + 8 && !page.description.is_empty() {
        rows_for(&description, body.width).min(2)
    } else {
        0
    };
    let menu_height = page.choices.len().min(u16::MAX as usize) as u16;
    let space = body
        .height
        .saturating_sub(mark_height + description_height + menu_height);
    let gap = (space / 2).min(2);

    let mark_area = take_rows(&mut body, mark_height);
    if tall {
        let mark = WORDMARK
            .into_iter()
            .map(|line| Line::styled(line, strong(ACCENT)))
            .collect::<Vec<_>>();
        Paragraph::new(mark)
            .alignment(Alignment::Center)
            .render(mark_area, frame);
    } else {
        Line::styled("W H I S P E R", strong(ACCENT))
            .centered()
            .render(mark_area, frame);
    }
    if space >= 5 {
        take_rows(&mut body, 1);
    }
    description.render(take_rows(&mut body, description_height), frame);
    take_rows(&mut body, gap);
    draw_choices(frame, page, take_rows(&mut body, menu_height));
}

fn draw_body(frame: &mut Buffer, page: &Page<'_>, mut area: Rect) -> Option<(u16, u16)> {
    if area.height >= 12 {
        take_rows(&mut area, 1);
    }
    let title = take_rows(&mut area, 1);
    let mut heading = vec![];
    if Line::raw(page.title).width() + 11 <= title.width as usize {
        heading.push(Span::styled("Whisper  / ", Style::new().fg(MUTED)));
    }
    heading.push(Span::styled(page.title, strong(ACCENT)));
    Line::from(heading).render(title, frame);

    let choice_count = page.choices.len().min(u16::MAX as usize) as u16;
    let minimum = if page.field.is_some() {
        3
    } else {
        choice_count
    };
    if !page.description.is_empty() {
        let description = paragraph(page.description).style(Style::new().fg(MUTED));
        let height = rows_for(&description, area.width)
            .min(3)
            .min(area.height.saturating_sub(minimum));
        description.render(take_rows(&mut area, height), frame);
    }
    if area.height > minimum + 3 {
        take_rows(&mut area, 1);
    }

    if !page.lines.is_empty() {
        let details = page
            .lines
            .iter()
            .map(|line| Line::raw(line.as_str()))
            .collect::<Vec<_>>();
        let details = Paragraph::new(details).wrap(Wrap { trim: false });
        let height = rows_for(&details, area.width).min(area.height.saturating_sub(minimum));
        details.render(take_rows(&mut area, height), frame);
        if choice_count > 0 && area.height > minimum + 3 {
            take_rows(&mut area, 1);
        }
    }

    if let Some(field) = &page.field {
        return draw_field(frame, field, take_rows(&mut area, 3));
    }
    draw_choices(frame, page, area);
    None
}

fn draw_choices(frame: &mut Buffer, page: &Page<'_>, mut area: Rect) {
    let row_height = if area.height as usize >= page.choices.len().saturating_mul(2) {
        2
    } else {
        1
    };
    let limit = area.height as usize / row_height as usize;
    if limit == 0 {
        return;
    }
    let first = page.selected.saturating_sub(limit - 1);
    for (index, choice) in page.choices.iter().enumerate().skip(first).take(limit) {
        let row = take_rows(&mut area, row_height);
        let selected = index == page.selected;
        if selected {
            frame.set_style(row, Style::new().bg(SELECTED));
        }
        let marker = if selected { " ▸ " } else { "   " };
        let style = if selected {
            strong(ACCENT)
        } else {
            Style::new().fg(INK)
        };
        let label = Line::from(vec![
            Span::styled(marker, style),
            Span::styled(choice.label, style),
        ]);
        if page.kind == Kind::Home && row.width >= 40 {
            Line::styled(choice.detail, Style::new().fg(MUTED))
                .render(Rect::new(row.x + 14, row.y, row.width - 18, 1), frame);
        }
        label.render(Rect::new(row.x, row.y, row.width - 4, 1), frame);
        Line::styled(choice.key, style).render(Rect::new(row.right() - 3, row.y, 3, 1), frame);
        if row_height == 2 && row.width > 7 {
            Line::styled(choice.detail, Style::new().fg(MUTED))
                .render(Rect::new(row.x + 3, row.y + 1, row.width - 3, 1), frame);
        }
    }
}

fn draw_field(frame: &mut Buffer, field: &Field<'_>, area: Rect) -> Option<(u16, u16)> {
    if area.height < 3 || area.width < 3 {
        return None;
    }
    let input = Block::new()
        .borders(Borders::LEFT)
        .padding(ratatui::widgets::Padding::new(2, 1, 0, 1))
        .title(Span::styled(format!("  {}", field.label), strong(ACCENT)))
        .style(Style::new().bg(PANEL))
        .border_style(strong(ACCENT));
    let inner = input.inner(area);
    input.render(area, frame);

    let Some(before) = field.value.get(..field.cursor) else {
        return None;
    };
    let span = Span::raw(before);
    let mut col = span.width();
    let mut start = 0;
    for grapheme in span.styled_graphemes(Style::default()) {
        if col < inner.width as usize {
            break;
        }
        start += grapheme.symbol.len();
        col = col.saturating_sub(Span::raw(grapheme.symbol).width());
    }
    let display = if field.value.is_empty() {
        Span::styled(field.placeholder, Style::new().fg(MUTED))
    } else {
        Span::raw(&field.value[start..])
    };
    Line::from(display).render(inner, frame);
    Some((inner.x + (col as u16).min(inner.width - 1), inner.y))
}

fn paragraph(text: &str) -> Paragraph<'_> {
    Paragraph::new(text).wrap(Wrap { trim: true })
}

fn rows_for(paragraph: &Paragraph<'_>, width: u16) -> u16 {
    paragraph.line_count(width).min(u16::MAX as usize) as u16
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

fn take_rows(area: &mut Rect, height: u16) -> Rect {
    let height = height.min(area.height);
    let result = Rect::new(area.x, area.y, area.width, height);
    area.y += height;
    area.height -= height;
    result
}

fn strong(color: Color) -> Style {
    Style::new().fg(color).add_modifier(Modifier::BOLD)
}

fn write_style(output: &mut String, style: (Color, Color, Modifier), color: bool) {
    output.push_str("\x1b[0");
    if style.2.contains(Modifier::BOLD) {
        output.push_str(";1");
    }
    if color {
        if let Color::Rgb(red, green, blue) = style.0 {
            write!(output, ";38;2;{red};{green};{blue}").unwrap();
        }
        if let Color::Rgb(red, green, blue) = style.1 {
            write!(output, ";48;2;{red};{green};{blue}").unwrap();
        }
    }
    output.push('m');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(frame: &Buffer) -> Vec<String> {
        (0..frame.area.height)
            .map(|y| {
                (0..frame.area.width)
                    .filter_map(|x| frame.cell((x, y)))
                    .map(|cell| cell.symbol())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn home_fits_the_wordmark_and_highlights_the_current_action() {
        let choices = [
            Choice {
                key: "h",
                label: "Host",
                detail: "Start a server",
            },
            Choice {
                key: "o",
                label: "Join",
                detail: "Connect to a server",
            },
            Choice {
                key: "s",
                label: "Settings",
                detail: "Configure Whisper",
            },
            Choice {
                key: "q",
                label: "Quit",
                detail: "",
            },
        ];
        let page = Page {
            kind: Kind::Home,
            title: "Home",
            description: "Private chat over SSH",
            lines: &[],
            choices: &choices,
            selected: 1,
            field: None,
            notice: None,
        };
        let mut frame = Buffer::empty(Rect::new(0, 0, 96, 26));
        assert_eq!(render_page(&mut frame, &page), None);
        let screen = lines(&frame).join("\n");
        for row in WORDMARK {
            assert!(screen.contains(row));
        }
        let selected = screen.lines().find(|line| line.contains("▸ Join")).unwrap();
        assert!(selected.contains("Connect to a server"));
        assert!(selected.trim_end().ends_with('o'));
        assert!(screen.contains("Settings"));
        assert!(screen.contains("Enter  Open"));

        let mut frame = Buffer::empty(Rect::new(0, 0, 32, 10));
        render_page(&mut frame, &page);
        let screen = lines(&frame).join("\n");
        assert!(screen.contains("W H I S P E R"));
        assert!(screen.contains("▸ Join"));
        assert!(screen.contains("Quit"));
    }

    #[test]
    fn long_form_values_keep_the_cursor_and_error_visible() {
        let value = "a folder name longer than the panel/你好/id_ed25519";
        let page = Page {
            kind: Kind::Form,
            title: "Settings",
            description: "Choose the key used to connect.",
            lines: &[],
            choices: &[],
            selected: 0,
            field: Some(Field {
                label: "SSH key",
                value,
                placeholder: "",
                cursor: value.len(),
            }),
            notice: Some("File not found"),
        };
        let mut frame = Buffer::empty(Rect::new(0, 0, 36, 12));
        let (x, y) = render_page(&mut frame, &page).unwrap();
        let screen = lines(&frame);
        assert!(screen[y as usize].contains("id_ed25519"));
        assert_ne!(frame.cell((x, y)).unwrap().symbol(), "│");
        assert!(screen.iter().any(|line| line.contains("File not found")));
    }
}
