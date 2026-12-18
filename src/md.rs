//! Markdown to styled terminal lines, for the preview pane.
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

const CODE_BG: Color = Color::Indexed(236);
const CODE_FG: Color = Color::Indexed(223);

struct Out {
    width: usize,
    lines: Vec<Line<'static>>,
    /// Inline pieces of the block being built.
    cur: Vec<(String, Style)>,
    styles: Vec<Style>,
    /// One entry per open list: None for bullets, Some(next number) for numbered.
    lists: Vec<Option<u64>>,
    quote: usize,
    /// Marker waiting for the first line of the current list item.
    marker: Option<String>,
    in_code: bool,
    code: String,
    table: Option<Vec<Vec<String>>>,
    cell: String,
    in_cell: bool,
    in_head: bool,
}

pub fn render(text: &str, width: usize) -> Vec<Line<'static>> {
    let mut o = Out {
        width: width.max(20),
        lines: Vec::new(),
        cur: Vec::new(),
        styles: vec![Style::default()],
        lists: Vec::new(),
        quote: 0,
        marker: None,
        in_code: false,
        code: String::new(),
        table: None,
        cell: String::new(),
        in_cell: false,
        in_head: false,
    };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for ev in Parser::new_ext(text, opts) {
        o.event(ev);
    }
    o.flush();
    while o.lines.last().map(|l| l.spans.is_empty() || l.spans.iter().all(|s| s.content.is_empty())).unwrap_or(false) {
        o.lines.pop();
    }
    o.lines
}

impl Out {
    fn style(&self) -> Style {
        *self.styles.last().unwrap()
    }

    fn push_style(&mut self, f: impl FnOnce(Style) -> Style) {
        let s = f(self.style());
        self.styles.push(s);
    }

    fn pop_style(&mut self) {
        if self.styles.len() > 1 {
            self.styles.pop();
        }
    }

    fn blank(&mut self) {
        if !self.lines.is_empty() && !self.lines.last().map(|l| l.spans.is_empty()).unwrap_or(false) {
            self.lines.push(Line::raw(""));
        }
    }

    /// Prefix for lines of the current block: quote bars and list indentation.
    fn prefix(&self, first: bool) -> Vec<Span<'static>> {
        let mut v = Vec::new();
        for _ in 0..self.quote {
            v.push(Span::styled("│ ", Style::default().fg(Color::DarkGray)));
        }
        let depth = self.lists.len();
        if depth > 0 {
            let indent = "  ".repeat(depth - 1);
            match (&self.marker, first) {
                (Some(m), true) => {
                    v.push(Span::raw(indent));
                    v.push(Span::styled(m.clone(), Style::default().fg(Color::Cyan)));
                }
                (Some(m), false) => v.push(Span::raw(format!("{}{}", indent, " ".repeat(m.chars().count())))),
                (None, _) => v.push(Span::raw(format!("{}  ", indent))),
            }
        }
        v
    }

    fn prefix_width(&self) -> usize {
        self.prefix(false).iter().map(|s| s.content.chars().count()).sum()
    }

    /// Word-wrap the pending inline pieces into lines.
    fn flush(&mut self) {
        if self.cur.is_empty() {
            return;
        }
        let pieces = std::mem::take(&mut self.cur);
        let avail = self.width.saturating_sub(self.prefix_width()).max(10);
        let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
        let mut used = 0usize;
        for (text, style) in pieces {
            // split into words and the spaces between them, honouring explicit breaks
            for (li, part) in text.split('\n').enumerate() {
                if li > 0 {
                    rows.push(Vec::new());
                    used = 0;
                }
                let mut word = String::new();
                let mut chars = part.chars().peekable();
                while let Some(c) = chars.next() {
                    word.push(c);
                    let end = c == ' ' || chars.peek().is_none();
                    if !end {
                        continue;
                    }
                    let w = word.chars().count();
                    if used + word.trim_end().chars().count() > avail && used > 0 {
                        rows.push(Vec::new());
                        used = 0;
                    }
                    // a single token longer than the line is cut
                    let mut rest = word.clone();
                    while rest.chars().count() > avail {
                        let head: String = rest.chars().take(avail).collect();
                        rest = rest.chars().skip(avail).collect();
                        rows.last_mut().unwrap().push(Span::styled(head, style));
                        rows.push(Vec::new());
                        used = 0;
                    }
                    used += rest.chars().count().min(w);
                    rows.last_mut().unwrap().push(Span::styled(rest, style));
                    word.clear();
                }
            }
        }
        for (i, mut row) in rows.into_iter().enumerate() {
            let mut line = self.prefix(i == 0);
            // trim the trailing space a wrap leaves behind
            if let Some(last) = row.last_mut() {
                let t = last.content.trim_end().to_string();
                *last = Span::styled(t, last.style);
            }
            line.append(&mut row);
            self.lines.push(Line::from(line));
        }
        self.marker = None;
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if self.in_code {
                    self.code.push_str(&t);
                } else if self.in_cell {
                    self.cell.push_str(&t);
                } else {
                    let st = self.style();
                    self.cur.push((t.to_string(), st));
                }
            }
            Event::Code(t) => {
                if self.in_cell {
                    self.cell.push_str(&t);
                } else {
                    self.cur.push((t.to_string(), Style::default().fg(CODE_FG).bg(CODE_BG)));
                }
            }
            Event::SoftBreak => {
                let st = self.style();
                self.cur.push((" ".into(), st));
            }
            Event::HardBreak => {
                let st = self.style();
                self.cur.push(("\n".into(), st));
            }
            Event::Rule => {
                self.flush();
                self.lines.push(Line::styled("─".repeat(self.width.min(40)), Style::default().fg(Color::DarkGray)));
                self.blank();
            }
            Event::TaskListMarker(done) => {
                self.cur.push((if done { "[x] " } else { "[ ] " }.into(), Style::default().fg(Color::Cyan)));
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                let st = self.style();
                self.cur.push((t.to_string(), st));
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.flush();
                let color = match level as usize {
                    1 => Color::Magenta,
                    2 => Color::Cyan,
                    _ => Color::Yellow,
                };
                self.push_style(|s| s.fg(color).add_modifier(Modifier::BOLD));
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quote += 1;
                self.push_style(|s| s.add_modifier(Modifier::DIM));
            }
            Tag::CodeBlock(_) => {
                self.flush();
                self.in_code = true;
                self.code.clear();
            }
            Tag::List(first) => {
                self.flush();
                self.lists.push(first);
            }
            Tag::Item => {
                self.flush();
                let m = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{}. ", n);
                        *n += 1;
                        s
                    }
                    _ => "• ".to_string(),
                };
                self.marker = Some(m);
            }
            Tag::Emphasis => self.push_style(|s| s.add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.push_style(|s| s.add_modifier(Modifier::BOLD)),
            Tag::Strikethrough => self.push_style(|s| s.add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { .. } => self.push_style(|s| s.fg(Color::Cyan).add_modifier(Modifier::UNDERLINED)),
            Tag::Table(_) => {
                self.flush();
                self.table = Some(Vec::new());
            }
            Tag::TableHead => {
                self.in_head = true;
                if let Some(t) = self.table.as_mut() {
                    t.push(Vec::new());
                }
            }
            Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.push(Vec::new());
                }
            }
            Tag::TableCell => {
                self.in_cell = true;
                self.cell.clear();
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.pop_style();
                self.blank();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
                self.pop_style();
                self.blank();
            }
            TagEnd::CodeBlock => {
                self.in_code = false;
                let code = std::mem::take(&mut self.code);
                let pad = self.prefix(false);
                for l in code.trim_end_matches('\n').lines() {
                    let clipped: String = l.chars().take(self.width.saturating_sub(self.prefix_width() + 2)).collect();
                    let mut line = pad.clone();
                    line.push(Span::styled(format!(" {} ", clipped), Style::default().fg(CODE_FG).bg(CODE_BG)));
                    self.lines.push(Line::from(line));
                }
                self.blank();
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.blank();
                }
            }
            TagEnd::Item => self.flush(),
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link => self.pop_style(),
            TagEnd::TableCell => {
                self.in_cell = false;
                let c = std::mem::take(&mut self.cell);
                if let Some(row) = self.table.as_mut().and_then(|t| t.last_mut()) {
                    row.push(c);
                }
            }
            TagEnd::TableHead => self.in_head = false,
            TagEnd::Table => {
                if let Some(rows) = self.table.take() {
                    self.render_table(rows);
                }
                self.blank();
            }
            _ => {}
        }
    }

    fn render_table(&mut self, rows: Vec<Vec<String>>) {
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let avail = self.width.saturating_sub(self.prefix_width());
        let cap = (avail.saturating_sub(3 * cols) / cols).clamp(6, 40);
        let widths: Vec<usize> = (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|s| s.chars().count().min(cap)).max().unwrap_or(1)).collect();
        for (ri, row) in rows.iter().enumerate() {
            let mut spans = self.prefix(false);
            for (c, w) in widths.iter().enumerate() {
                let cell: String = row.get(c).map(|s| s.chars().take(*w).collect()).unwrap_or_default();
                let st = if ri == 0 { Style::default().add_modifier(Modifier::BOLD) } else { Style::default() };
                spans.push(Span::styled(format!("{:<w$}", cell, w = *w), st));
                if c + 1 < cols {
                    spans.push(Span::styled(" │ ", Style::default().fg(Color::DarkGray)));
                }
            }
            self.lines.push(Line::from(spans));
            if ri == 0 {
                let sep: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
                let mut sp = self.prefix(false);
                sp.push(Span::styled(sep.join("─┼─"), Style::default().fg(Color::DarkGray)));
                self.lines.push(Line::from(sp));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect()
    }

    #[test]
    fn renders_blocks() {
        let md = "# Title\n\nSome **bold** and `code` text.\n\n- one\n- two\n\n1. first\n2. second\n\n```\nlet x = 1;\n```\n";
        let t = text(&render(md, 60));
        assert_eq!(t[0], "Title");
        assert!(t.contains(&"Some bold and code text.".to_string()), "{:?}", t);
        assert!(t.contains(&"• one".to_string()));
        assert!(t.contains(&"1. first".to_string()));
        assert!(t.iter().any(|l| l.trim() == "let x = 1;"));
        assert!(!t.iter().any(|l| l.contains("**") || l.contains('`')), "markup left over: {:?}", t);
    }

    #[test]
    fn wraps_to_width_and_indents_nested_lists() {
        let t = text(&render("- a long item that has to wrap onto the next line nicely\n  - child", 24));
        assert!(t.iter().all(|l| l.chars().count() <= 24), "{:?}", t);
        assert!(t[0].starts_with("• "));
        assert!(t.last().unwrap().trim_start().starts_with("• child"));
        assert!(t.last().unwrap().starts_with("  "));
    }

    #[test]
    fn renders_table() {
        let t = text(&render("| a | b |\n|---|---|\n| 1 | 2 |\n", 40));
        assert!(t[0].contains('│') && t[1].contains('┼') && t[2].contains('│'), "{:?}", t);
    }

    #[test]
    fn styles_bold_and_code() {
        let ls = render("x **b** `c`", 40);
        let spans = &ls[0].spans;
        assert!(spans.iter().any(|s| s.content == "b" && s.style.add_modifier.contains(Modifier::BOLD)));
        assert!(spans.iter().any(|s| s.content == "c" && s.style.bg == Some(CODE_BG)));
    }
}
