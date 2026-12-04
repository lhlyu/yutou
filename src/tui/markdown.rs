use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthChar;

use crate::tui::{ACCENT, TEXT, clean};

const CODE_BG: Color = Color::Rgb(26, 33, 46);
const CODE_TEXT: Color = Color::Rgb(171, 233, 196);

pub fn render(source: &str, width: usize, base: Color) -> Vec<Line<'static>> {
    let source = clean(source);
    let mut out = Vec::new();
    let mut line = Vec::new();
    let mut styles = vec![Style::default().fg(base)];
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut quote = 0usize;
    let mut code = false;
    let mut item_prefix = String::new();
    let mut link = Vec::new();
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(&source, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { .. } => {
                    flush(&mut line, &mut out);
                    styles.push(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));
                }
                Tag::Strong => {
                    styles.push(styles.last().copied().unwrap().add_modifier(Modifier::BOLD))
                }
                Tag::Emphasis => styles.push(
                    styles
                        .last()
                        .copied()
                        .unwrap()
                        .add_modifier(Modifier::ITALIC),
                ),
                Tag::Strikethrough => styles.push(
                    styles
                        .last()
                        .copied()
                        .unwrap()
                        .add_modifier(Modifier::CROSSED_OUT),
                ),
                Tag::Link { dest_url, .. } => {
                    link.push(dest_url.to_string());
                    styles.push(
                        Style::default()
                            .fg(ACCENT)
                            .add_modifier(Modifier::UNDERLINED),
                    );
                }
                Tag::List(start) => {
                    flush(&mut line, &mut out);
                    lists.push(start);
                }
                Tag::Item => {
                    flush(&mut line, &mut out);
                    item_prefix = "  ".repeat(lists.len().saturating_sub(1));
                    if let Some(Some(next)) = lists.last_mut() {
                        item_prefix.push_str(&format!("{next}. "));
                        *next += 1;
                    } else {
                        item_prefix.push_str("• ");
                    }
                }
                Tag::BlockQuote(_) => {
                    flush(&mut line, &mut out);
                    quote += 1;
                }
                Tag::CodeBlock(kind) => {
                    flush(&mut line, &mut out);
                    if let CodeBlockKind::Fenced(language) = kind
                        && !language.is_empty()
                    {
                        out.push(Line::from(Span::styled(
                            language.to_string(),
                            Style::default().fg(ACCENT),
                        )));
                    }
                    code = true;
                    styles.push(Style::default().fg(CODE_TEXT).bg(CODE_BG));
                }
                Tag::Table(_) | Tag::TableHead | Tag::TableRow => flush(&mut line, &mut out),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                    styles.pop();
                }
                TagEnd::Link => {
                    styles.pop();
                    if let Some(url) = link.pop() {
                        line.push(Span::styled(
                            format!(" ({url})"),
                            Style::default().fg(ACCENT),
                        ));
                    }
                }
                TagEnd::Heading(_) => {
                    styles.pop();
                    flush(&mut line, &mut out);
                    out.push(Line::default());
                }
                TagEnd::Paragraph => {
                    flush(&mut line, &mut out);
                    if lists.is_empty() {
                        out.push(Line::default());
                    }
                }
                TagEnd::CodeBlock => {
                    flush(&mut line, &mut out);
                    styles.pop();
                    code = false;
                    out.push(Line::default());
                }
                TagEnd::Item => {
                    flush(&mut line, &mut out);
                    item_prefix.clear();
                }
                TagEnd::List(_) => {
                    flush(&mut line, &mut out);
                    lists.pop();
                    if lists.is_empty() {
                        out.push(Line::default());
                    }
                }
                TagEnd::BlockQuote(_) => {
                    flush(&mut line, &mut out);
                    quote = quote.saturating_sub(1);
                }
                TagEnd::TableCell => line.push(Span::styled(" │ ", Style::default().fg(ACCENT))),
                TagEnd::TableHead | TagEnd::TableRow => flush(&mut line, &mut out),
                _ => {}
            },
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                let style = *styles.last().unwrap_or(&Style::default().fg(TEXT));
                for (index, part) in text.split('\n').enumerate() {
                    if index > 0 {
                        flush(&mut line, &mut out);
                    }
                    if part.is_empty() {
                        continue;
                    }
                    prefix(&mut line, quote, code, &mut item_prefix);
                    line.push(Span::styled(part.to_owned(), style));
                }
            }
            Event::Code(text) => {
                prefix(&mut line, quote, code, &mut item_prefix);
                line.push(Span::styled(
                    text.into_string(),
                    Style::default().fg(CODE_TEXT).bg(CODE_BG),
                ));
            }
            Event::SoftBreak => line.push(Span::raw(" ")),
            Event::HardBreak => flush(&mut line, &mut out),
            Event::Rule => {
                flush(&mut line, &mut out);
                out.push(Line::from(Span::styled(
                    "─".repeat(width.min(60)),
                    Style::default().fg(ACCENT),
                )));
            }
            Event::TaskListMarker(checked) => {
                prefix(&mut line, quote, code, &mut item_prefix);
                line.push(Span::styled(
                    if checked { "☑ " } else { "☐ " },
                    Style::default().fg(ACCENT),
                ));
            }
            _ => {}
        }
    }
    flush(&mut line, &mut out);
    while out.last().is_some_and(|line| line.spans.is_empty()) {
        out.pop();
    }
    wrap(&out, width.max(1))
}
fn prefix(line: &mut Vec<Span<'static>>, quote: usize, code: bool, item: &mut String) {
    if line.is_empty() {
        if quote > 0 {
            line.push(Span::styled(
                "│ ".repeat(quote),
                Style::default().fg(ACCENT),
            ));
        }
        if code {
            line.push(Span::styled(
                "│ ",
                Style::default().fg(CODE_TEXT).bg(CODE_BG),
            ));
        }
        if !item.is_empty() {
            line.push(Span::raw(std::mem::take(item)));
        }
    }
}
fn flush(line: &mut Vec<Span<'static>>, out: &mut Vec<Line<'static>>) {
    if !line.is_empty() {
        out.push(Line::from(std::mem::take(line)));
    }
}

pub fn plain(text: &str, width: usize, color: Color) -> Vec<Line<'static>> {
    let lines: Vec<_> = clean(text)
        .split('\n')
        .map(|line| Line::from(Span::styled(line.to_owned(), Style::default().fg(color))))
        .collect();
    wrap(&lines, width.max(1))
}
fn wrap(lines: &[Line<'static>], width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for original in lines {
        let mut spans = Vec::new();
        let mut column = 0;
        for span in &original.spans {
            let mut part = String::new();
            for ch in span.content.chars() {
                let size = ch.width().unwrap_or(0);
                if column + size > width && column > 0 {
                    if !part.is_empty() {
                        spans.push(Span::styled(std::mem::take(&mut part), span.style));
                    }
                    out.push(Line::from(std::mem::take(&mut spans)));
                    column = 0;
                }
                part.push(ch);
                column += size;
            }
            if !part.is_empty() {
                spans.push(Span::styled(part, span.style));
            }
        }
        out.push(Line::from(spans));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renders_markdown_styles_and_keeps_code_literal() {
        let rendered = render(
            "# Title\n\n**bold** and `inline`\n\n- one\n- two\n\n```rust\nlet x = \"**literal**\";\n```\n",
            80,
            TEXT,
        );
        let text = rendered
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains("# Title"));
        assert!(!text.contains("```"));
        assert!(text.contains("• one"));
        assert!(text.contains("**literal**"));
        assert!(
            rendered
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.content == "bold" && s.style.add_modifier.contains(Modifier::BOLD))
        );
        assert!(
            rendered
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.content == "inline" && s.style.bg == Some(CODE_BG))
        );
    }
    #[test]
    fn incomplete_streamed_markdown_and_unicode_wrap_are_safe() {
        for input in [
            "**还没结束",
            "```rust\nfn main() {",
            "> 引用\n\n1. 中文🦀文本",
            "[链接](https://example.test)",
        ] {
            let lines = render(input, 10, TEXT);
            assert!(lines.iter().all(|line| line.width() <= 10));
            assert!(
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .all(|s| !s.content.contains('\x1b'))
            );
        }
    }
}
