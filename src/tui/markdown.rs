use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::tui::{TEXT, clean};

const CODE_BG: Color = Color::Rgb(26, 33, 46);
const STRONG: Color = Color::Rgb(255, 121, 198);
const HEADING: Color = Color::Rgb(189, 147, 249);
const LINK: Color = Color::Rgb(139, 233, 253);
const CODE: Color = Color::Rgb(80, 250, 123);

fn highlight(base: Color, color: Color) -> Color {
    // Keep notices in their own colors; ordinary messages use Markdown highlights.
    if base == TEXT { color } else { base }
}

fn inline_style(style: Style, base: Color, color: Color) -> Style {
    if style.fg == Some(STRONG) {
        style
    } else {
        style.fg(highlight(base, color))
    }
}

pub fn render(source: &str, width: usize, base: Color) -> Vec<Line<'static>> {
    let source = clean(source);
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    render_events(Parser::new_ext(&source, options), width.max(1), base)
}

fn render_events<'a>(
    mut events: impl Iterator<Item = Event<'a>>,
    width: usize,
    base: Color,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut line = Vec::new();
    let normal = Style::default().fg(base);
    let mut styles = vec![normal];
    let mut links: Vec<(String, String)> = Vec::new();
    while let Some(event) = events.next() {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { level, .. } => {
                    flush(&mut line, &mut out, width);
                    blank(&mut out);
                    let mut style = normal
                        .fg(highlight(base, HEADING))
                        .add_modifier(Modifier::BOLD);
                    if level == pulldown_cmark::HeadingLevel::H1 {
                        style = style.add_modifier(Modifier::UNDERLINED);
                    }
                    styles.push(style);
                }
                Tag::Strong => styles.push(
                    styles
                        .last()
                        .copied()
                        .unwrap()
                        .fg(highlight(base, STRONG))
                        .add_modifier(Modifier::BOLD),
                ),
                Tag::Emphasis => styles.push(
                    inline_style(*styles.last().unwrap(), base, HEADING)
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
                    links.push((dest_url.to_string(), String::new()));
                    styles.push(
                        inline_style(*styles.last().unwrap(), base, LINK)
                            .add_modifier(Modifier::UNDERLINED),
                    );
                }
                Tag::Image { .. } => {
                    let alt = take_block(&mut events, TagEnd::Image)
                        .into_iter()
                        .filter_map(|event| match event {
                            Event::Text(text) | Event::Code(text) => Some(text.into_string()),
                            _ => None,
                        })
                        .collect::<String>();
                    line.push(Span::styled(
                        if alt.is_empty() {
                            "[图片]".into()
                        } else {
                            format!("[图片：{alt}]")
                        },
                        normal,
                    ));
                }
                Tag::List(start) => {
                    flush(&mut line, &mut out, width);
                    let items = take_block(&mut events, TagEnd::List(start.is_some()));
                    out.extend(render_list(items, start, width, base));
                    blank(&mut out);
                }
                Tag::BlockQuote(kind) => {
                    flush(&mut line, &mut out, width);
                    blank(&mut out);
                    let content = take_block(&mut events, TagEnd::BlockQuote(kind));
                    let marker = if width > 2 { "│ " } else { "" };
                    let lines = render_events(content.into_iter(), width - marker.width(), base);
                    out.extend(indent(lines, marker, marker, base));
                    blank(&mut out);
                }
                Tag::CodeBlock(kind) => {
                    flush(&mut line, &mut out, width);
                    blank(&mut out);
                    let content = take_block(&mut events, TagEnd::CodeBlock)
                        .into_iter()
                        .filter_map(|event| match event {
                            Event::Text(text) => Some(text.into_string()),
                            _ => None,
                        })
                        .collect::<String>();
                    let language = match kind {
                        CodeBlockKind::Fenced(language) => language.into_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    out.extend(render_code(&content, &language, width, base));
                    blank(&mut out);
                }
                Tag::Table(alignments) => {
                    flush(&mut line, &mut out, width);
                    blank(&mut out);
                    out.extend(render_table(&mut events, &alignments, width, base));
                    blank(&mut out);
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                    styles.pop();
                }
                TagEnd::Link => {
                    styles.pop();
                    if let Some((url, label)) = links.pop()
                        && !url.is_empty()
                        && url != label
                    {
                        line.push(Span::styled(
                            format!(" ({url})"),
                            inline_style(*styles.last().unwrap(), base, LINK),
                        ));
                    }
                }
                TagEnd::Heading(_) => {
                    styles.pop();
                    flush(&mut line, &mut out, width);
                    blank(&mut out);
                }
                TagEnd::Paragraph => {
                    flush(&mut line, &mut out, width);
                    blank(&mut out);
                }
                _ => {}
            },
            Event::InlineHtml(ref text)
                if matches!(
                    text.trim().to_ascii_lowercase().as_str(),
                    "<br>" | "<br/>" | "<br />"
                ) =>
            {
                flush(&mut line, &mut out, width);
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                if let Some((_, label)) = links.last_mut() {
                    label.push_str(&text);
                }
                let style = *styles.last().unwrap();
                for (index, part) in text.split('\n').enumerate() {
                    if index > 0 {
                        flush(&mut line, &mut out, width);
                    }
                    if !part.is_empty() {
                        line.push(Span::styled(part.to_owned(), style));
                    }
                }
            }
            Event::Code(text) => {
                if let Some((_, label)) = links.last_mut() {
                    label.push_str(&text);
                }
                line.push(Span::styled(
                    text.into_string(),
                    inline_style(*styles.last().unwrap(), base, CODE).bg(CODE_BG),
                ));
            }
            Event::SoftBreak => line.push(Span::styled(" ", normal)),
            Event::HardBreak => flush(&mut line, &mut out, width),
            Event::Rule => {
                flush(&mut line, &mut out, width);
                blank(&mut out);
                out.push(Line::from(Span::styled("─".repeat(width.min(60)), normal)));
                blank(&mut out);
            }
            Event::TaskListMarker(checked) => {
                line.push(Span::styled(if checked { "☑ " } else { "☐ " }, normal))
            }
            _ => {}
        }
    }
    flush(&mut line, &mut out, width);
    while out.last().is_some_and(|line| line.spans.is_empty()) {
        out.pop();
    }
    out
}

// Consume a complete block, including nested blocks of the same kind.
fn take_block<'a>(events: &mut impl Iterator<Item = Event<'a>>, end: TagEnd) -> Vec<Event<'a>> {
    let mut content = Vec::new();
    let mut depth = 1;
    for event in events.by_ref() {
        match &event {
            Event::Start(tag) if tag.to_end() == end => depth += 1,
            Event::End(tag) if *tag == end => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        content.push(event);
    }
    content
}

fn render_list(
    events: Vec<Event<'_>>,
    mut number: Option<u64>,
    width: usize,
    base: Color,
) -> Vec<Line<'static>> {
    let mut events = events.into_iter();
    let mut out = Vec::new();
    while let Some(event) = events.next() {
        if event != Event::Start(Tag::Item) {
            continue;
        }
        let mut content = take_block(&mut events, TagEnd::Item);
        let task = content
            .iter()
            .position(|event| !matches!(event, Event::Start(Tag::Paragraph)))
            .filter(|&index| matches!(content[index], Event::TaskListMarker(_)));
        let marker = if let Some(index) = task {
            match content.remove(index) {
                Event::TaskListMarker(true) => "☑ ".into(),
                _ => "☐ ".into(),
            }
        } else if let Some(next) = &mut number {
            let marker = format!("{next}. ");
            *next = next.saturating_add(1);
            marker
        } else {
            "• ".into()
        };
        let marker = if marker.width() < width {
            marker
        } else {
            String::new()
        };
        let padding = " ".repeat(marker.width());
        let lines = render_events(content.into_iter(), width - marker.width(), base);
        out.extend(indent(
            if lines.is_empty() {
                vec![Line::default()]
            } else {
                lines
            },
            &marker,
            &padding,
            base,
        ));
    }
    out
}

fn indent(lines: Vec<Line<'static>>, first: &str, rest: &str, base: Color) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .enumerate()
        .map(|(index, mut line)| {
            line.spans.insert(
                0,
                Span::styled(
                    if index == 0 { first } else { rest }.to_owned(),
                    Style::default().fg(base),
                ),
            );
            line
        })
        .collect()
}

fn render_code(source: &str, language: &str, width: usize, base: Color) -> Vec<Line<'static>> {
    let style = Style::default().fg(highlight(base, CODE)).bg(CODE_BG);
    // The parser includes a final line terminator; interior empty lines belong to the code.
    let source = source.strip_suffix('\n').unwrap_or(source);
    let lines: Vec<_> = source
        .split('\n')
        .map(|line| Line::from(Span::styled(line.to_owned(), style)))
        .collect();
    if width <= 2 {
        return wrap_literal(&lines, width);
    }
    let inner = width - 2;
    let mut out = wrap_literal(
        &[Line::from(Span::styled(format!("╭─ {language}"), style))],
        width,
    );
    // A long info string should not add extra header rows.
    out.truncate(1);
    for mut line in wrap_literal(&lines, inner) {
        let padding = inner.saturating_sub(line.width());
        line.spans.insert(0, Span::styled("│ ", style));
        line.spans.push(Span::styled(" ".repeat(padding), style));
        out.push(line);
    }
    out.push(Line::from(Span::styled(
        format!("╰{}", "─".repeat(width - 1)),
        style,
    )));
    out
}

fn blank(out: &mut Vec<Line<'static>>) {
    if out.last().is_some_and(|line| !line.spans.is_empty()) {
        out.push(Line::default());
    }
}

fn render_table<'a>(
    events: &mut impl Iterator<Item = Event<'a>>,
    alignments: &[Alignment],
    width: usize,
    base: Color,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = Vec::new();
    for event in events.by_ref() {
        match event {
            Event::Start(Tag::TableCell) => cell.clear(),
            Event::End(TagEnd::TableCell) => {
                row.push(render_events(cell.drain(..), usize::MAX, base));
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                rows.push(std::mem::take(&mut row));
            }
            Event::End(TagEnd::Table) => break,
            Event::Start(Tag::TableHead | Tag::TableRow) => {}
            event => cell.push(event),
        }
    }
    let columns = alignments.len();
    if columns == 0 || rows.is_empty() {
        return Vec::new();
    }
    let style = Style::default().fg(base);
    // Keep each cell wide enough for its widest character, including CJK and emoji.
    let mut minimums = vec![1; columns];
    let mut widths = vec![1; columns];
    for row in &rows {
        for (column, cell) in row.iter().enumerate().take(columns) {
            for line in cell {
                widths[column] = widths[column].max(line.width());
                for span in &line.spans {
                    for grapheme in span.content.graphemes(true) {
                        minimums[column] = minimums[column].max(grapheme.width());
                    }
                }
            }
        }
    }
    // Avoid turning narrow columns into a vertical stream of individual letters.
    for (column, minimum) in minimums.iter_mut().enumerate() {
        *minimum = (*minimum).max(widths[column].min(4));
    }
    let overhead = columns * 3 + 1;
    if overhead + minimums.iter().sum::<usize>() > width {
        // A grid cannot fit: show labeled cells vertically without losing columns.
        let mut out = Vec::new();
        for row in rows.iter().skip(1) {
            for (column, cell) in row.iter().enumerate().take(columns) {
                let mut spans = Vec::new();
                for line in rows[0].get(column).into_iter().flatten() {
                    spans.extend(line.spans.iter().cloned().map(|mut span| {
                        span.style = span
                            .style
                            .fg(highlight(base, STRONG))
                            .add_modifier(Modifier::BOLD);
                        span
                    }));
                }
                spans.push(Span::styled(": ", style));
                for (index, line) in cell.iter().enumerate() {
                    if index > 0 {
                        spans.push(Span::styled(" ", style));
                    }
                    spans.extend(line.spans.iter().cloned());
                }
                out.extend(wrap(&[Line::from(spans)], width));
            }
            out.push(Line::default());
        }
        if rows.len() == 1 {
            for cell in &rows[0] {
                out.extend(wrap(cell, width));
            }
        }
        return out;
    }
    let budget = width - overhead;
    if widths.iter().sum::<usize>() > budget {
        // Find a shared cap instead of removing one column cell per iteration.
        let mut low = 0;
        let mut high = *widths.iter().max().unwrap();
        while low < high {
            let cap = low + (high - low).div_ceil(2);
            let total: usize = widths
                .iter()
                .zip(&minimums)
                .map(|(&natural, &minimum)| natural.min(cap).max(minimum))
                .sum();
            if total <= budget {
                low = cap;
            } else {
                high = cap - 1;
            }
        }
        let natural = widths.clone();
        for (column, size) in widths.iter_mut().enumerate() {
            *size = (*size).min(low).max(minimums[column]);
        }
        let mut remaining = budget - widths.iter().sum::<usize>();
        for (column, size) in widths.iter_mut().enumerate() {
            if remaining > 0 && *size < natural[column] {
                *size += 1;
                remaining -= 1;
            }
        }
    }
    let border = |left: char, middle: char, right: char| {
        let segments = widths
            .iter()
            .map(|width| "─".repeat(width + 2))
            .collect::<Vec<_>>();
        Line::from(Span::styled(
            format!("{left}{}{right}", segments.join(&middle.to_string())),
            style,
        ))
    };
    let mut out = vec![border('┌', '┬', '┐')];
    let mut previous_height = 1;
    for (index, row) in rows.iter().enumerate() {
        let cells: Vec<_> = (0..columns)
            .map(|column| wrap(row.get(column).map_or(&[], Vec::as_slice), widths[column]))
            .collect();
        let height = cells.iter().map(Vec::len).max().unwrap_or(1);
        if index > 1 && (height > 1 || previous_height > 1) {
            out.push(border('├', '┼', '┤'));
        }
        previous_height = height;
        for row_line in 0..height {
            let mut spans = vec![Span::styled("│", style)];
            for column in 0..columns {
                let line = cells[column].get(row_line).cloned().unwrap_or_default();
                let padding = widths[column].saturating_sub(line.width());
                let left = match alignments[column] {
                    Alignment::Right => padding,
                    Alignment::Center => padding / 2,
                    _ => 0,
                };
                spans.push(Span::styled(" ".repeat(left + 1), style));
                spans.extend(line.spans.into_iter().map(|mut span| {
                    if index == 0 {
                        span.style = span
                            .style
                            .fg(highlight(base, STRONG))
                            .add_modifier(Modifier::BOLD);
                    }
                    span
                }));
                spans.push(Span::styled(" ".repeat(padding - left + 1), style));
                spans.push(Span::styled("│", style));
            }
            out.push(Line::from(spans));
        }
        if index == 0 {
            out.push(border('├', '┼', '┤'));
        }
    }
    out.push(border('└', '┴', '┘'));
    out
}

fn flush(line: &mut Vec<Span<'static>>, out: &mut Vec<Line<'static>>, width: usize) {
    if !line.is_empty() {
        out.extend(wrap(&[Line::from(std::mem::take(line))], width));
    }
}

pub fn plain(text: &str, width: usize, color: Color) -> Vec<Line<'static>> {
    let lines: Vec<_> = clean(text)
        .split('\n')
        .map(|line| Line::from(Span::styled(line.to_owned(), Style::default().fg(color))))
        .collect();
    wrap_literal(&lines, width.max(1))
}

fn wrap(lines: &[Line<'static>], width: usize) -> Vec<Line<'static>> {
    wrap_lines(lines, width, true)
}

fn wrap_literal(lines: &[Line<'static>], width: usize) -> Vec<Line<'static>> {
    wrap_lines(lines, width, false)
}

fn wrap_lines(lines: &[Line<'static>], width: usize, words: bool) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut out = Vec::new();
    for original in lines {
        if original.width() <= width {
            out.push(original.clone());
            continue;
        }
        // Work in grapheme clusters so ZWJ emoji and combining accents stay intact.
        let units: Vec<_> = original
            .spans
            .iter()
            .flat_map(|span| {
                span.content
                    .graphemes(true)
                    .map(move |text| (text, span.style))
            })
            .collect();
        let mut start = 0;
        while start < units.len() {
            let mut end = start;
            let mut column = 0;
            let mut last_space = None;
            while end < units.len() {
                let text = units[end].0;
                let size = text.width().min(width);
                if column + size > width {
                    break;
                }
                if text.chars().all(char::is_whitespace) && end > start {
                    last_space = Some(end);
                }
                column += size;
                end += 1;
            }
            if words
                && end < units.len()
                && !units[end].0.chars().all(char::is_whitespace)
                && let Some(space) = last_space
            {
                end = space;
            }
            let mut line = Line::default().style(original.style);
            for &(text, style) in &units[start..end] {
                let text = if text.width() > width { "�" } else { text };
                if let Some(last) = line.spans.last_mut().filter(|span| span.style == style) {
                    last.content.to_mut().push_str(text);
                } else {
                    line.spans.push(Span::styled(text.to_owned(), style));
                }
            }
            out.push(line);
            start = end;
            if words {
                while start < units.len() && units[start].0.chars().all(char::is_whitespace) {
                    start += 1;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::TEXT;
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
    fn tables_align_unicode_cells_and_preserve_inline_styles() {
        let lines = render(
            "| 项目 | 状态 | 数量 |\n| :--- | :---: | ---: |\n| **中文** | ok | 2 |\n| a | `好` | 100 |",
            80,
            TEXT,
        );
        let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(
            text,
            vec![
                "┌──────┬──────┬──────┐",
                "│ 项目 │ 状态 │ 数量 │",
                "├──────┼──────┼──────┤",
                "│ 中文 │  ok  │    2 │",
                "│ a    │  好  │  100 │",
                "└──────┴──────┴──────┘",
            ]
        );
        assert!(lines.iter().all(|line| line.width() == lines[0].width()));
        assert!(
            lines[3]
                .spans
                .iter()
                .any(|span| span.content == "中文"
                    && span.style.add_modifier.contains(Modifier::BOLD))
        );
        assert!(
            lines[4]
                .spans
                .iter()
                .any(|span| span.content == "好" && span.style.bg == Some(CODE_BG))
        );
    }

    #[test]
    fn narrow_tables_wrap_inside_cells_or_use_labeled_rows() {
        let source =
            "| 名称 | 说明 |\n| --- | --- |\n| 中文🦀 | abcdefghijklmnopqrstuvwxyz |\n| a | |";
        for width in 2..60 {
            let lines = render(source, width, TEXT);
            assert!(
                lines.iter().all(|line| line.width() <= width),
                "width {width}: {lines:?}"
            );
            let text = lines.iter().map(ToString::to_string).collect::<String>();
            assert!(text.contains('🦀'));
            if width >= 15 {
                let widths: Vec<_> = lines
                    .iter()
                    .filter(|line| !line.spans.is_empty())
                    .map(Line::width)
                    .collect();
                assert!(widths.iter().all(|width| *width == widths[0]));
            } else {
                assert!(text.contains("名称: ") || width < 7);
            }
        }
        for end in source.char_indices().map(|(index, _)| index) {
            render(&source[..end], 24, TEXT);
        }
    }

    #[test]
    fn non_body_markdown_keeps_its_base_color() {
        let source = "# 标题\n\n**粗体** *斜体* ~~删除~~ `代码` [链接](https://example.test)\n\n> 引用\n\n- [x] 完成\n\n---\n\n```rust\nlet a = 1;\n```\n\n| 表头 |\n| --- |\n| 值 |";
        for color in [crate::tui::USER, crate::tui::SYSTEM] {
            let lines = render(source, 80, color);
            assert!(
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .all(|span| span.style.fg == Some(color))
            );
        }
    }

    #[test]
    fn model_markdown_highlights_syntax_without_recoloring_plain_text() {
        let lines = render(
            "plain **bold *nested* [strong-link](https://bold.test) `strong-code`** after *emphasis* [link](https://example.test) `code`\n\n# Heading\n\n| column |\n| --- |\n| value |",
            120,
            TEXT,
        );
        for (text, color) in [
            ("plain", TEXT),
            ("bold", STRONG),
            ("nested", STRONG),
            ("strong-link", STRONG),
            ("strong-code", STRONG),
            ("after", TEXT),
            ("emphasis", HEADING),
            ("link", LINK),
            ("code", CODE),
            ("Heading", HEADING),
            ("column", STRONG),
            ("value", TEXT),
        ] {
            assert!(
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .any(|span| span.content.contains(text) && span.style.fg == Some(color)),
                "missing color for {text}"
            );
        }
    }

    #[test]
    fn prose_wraps_at_word_boundaries_across_inline_styles() {
        let text: Vec<_> = render("alpha **bravo** charlie delta", 13, TEXT)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(text, ["alpha bravo", "charlie delta"]);
        let lines = render("你好 👩‍💻 e\u{301} 🇨🇳 结束", 5, TEXT);
        assert!(lines.iter().all(|line| line.width() <= 5));
        let text = lines.iter().map(ToString::to_string).collect::<String>();
        for grapheme in ["👩‍💻", "e\u{301}", "🇨🇳"] {
            assert!(text.contains(grapheme));
        }
        assert!(
            render("中文👩‍💻", 1, TEXT)
                .iter()
                .all(|line| line.width() <= 1)
        );
    }

    #[test]
    fn list_continuations_and_nested_lists_keep_their_indentation() {
        let text: Vec<_> = render(
            "- alpha bravo charlie delta\n  - nested item\n- [x] done\n- [ ] pending",
            16,
            TEXT,
        )
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(
            text,
            [
                "• alpha bravo",
                "  charlie delta",
                "  • nested item",
                "☑ done",
                "☐ pending"
            ]
        );
        let numbered = render("9. alpha bravo charlie\n10. delta", 14, TEXT)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        assert_eq!(numbered, ["9. alpha bravo", "   charlie", "10. delta"]);
    }

    #[test]
    fn code_preserves_blank_lines_indentation_and_literal_spacing() {
        let lines = render("```rust\nfn main() {\n\n    a  b\n}\n```", 24, TEXT);
        let text: Vec<_> = lines
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        assert_eq!(
            text[..5],
            ["╭─ rust", "│ fn main() {", "│", "│     a  b", "│ }"]
        );
        assert!(text.last().unwrap().starts_with('╰'));
        assert!(lines.iter().all(|line| line.width() <= 24));
        assert_eq!(
            plain("  a  b\n\n c", 4, TEXT)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            ["  a ", " b", "", " c"]
        );
    }

    #[test]
    fn quotes_keep_their_rail_through_wrapped_lines_and_nested_blocks() {
        let lines = render(
            "> alpha bravo charlie delta\n>\n> > nested quote\n>\n> - list item",
            16,
            TEXT,
        );
        let text: Vec<_> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(text[0], "│ alpha bravo");
        assert_eq!(text[1], "│ charlie delta");
        assert!(text.iter().all(|line| line.starts_with("│ ")));
        assert!(text.iter().any(|line| line.starts_with("│ │ ")));
        assert!(text.iter().any(|line| line == "│ • list item"));
        assert!(lines.iter().all(|line| line.width() <= 16));
    }

    #[test]
    fn autolinks_are_not_duplicated_and_images_have_readable_labels() {
        let lines = render(
            "<https://example.test> **[docs](https://docs.test)** ![架构图](diagram.png)",
            120,
            TEXT,
        );
        let text = lines.iter().map(ToString::to_string).collect::<String>();
        assert_eq!(text.matches("https://example.test").count(), 1);
        assert!(text.contains("docs (https://docs.test)"));
        assert!(text.contains("[图片：架构图]"));
        assert!(lines.iter().flat_map(|line| &line.spans).any(|span| {
            span.content.contains("docs")
                && span
                    .style
                    .add_modifier
                    .contains(Modifier::BOLD | Modifier::UNDERLINED)
        }));
    }

    #[test]
    fn nested_tables_and_cell_line_breaks_stay_inside_their_container() {
        let lines = render(
            "> | 名称 | 说明 |\n> | --- | --- |\n> | 👩‍💻 | first<br>second |",
            24,
            TEXT,
        );
        assert!(lines.iter().all(|line| line.width() <= 24));
        assert!(lines.iter().all(|line| line.to_string().starts_with("│ ")));
        let text = lines.iter().map(ToString::to_string).collect::<String>();
        assert!(text.contains("first"));
        assert!(text.contains("second"));
        assert!(!text.contains("<br>"));
    }

    #[test]
    fn streamed_nested_markdown_is_safe_at_every_prefix_and_small_width() {
        let source = "# 标题\n\n> 1. **加粗** and 👩‍💻\n>    - [x] nested\n>\n> ```rust\n> fn main() {\n>\n> }\n> ```\n\n| 中文 | value |\n| --- | ---: |\n| 🦀 | first<br>second |";
        for end in source
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(source.len()))
        {
            for width in [1, 2, 3, 8, 24, 80] {
                let lines = render(&source[..end], width, TEXT);
                assert!(
                    lines.iter().all(|line| line.width() <= width),
                    "prefix {end}, width {width}: {lines:?}"
                );
            }
        }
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
