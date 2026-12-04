use std::time::Instant;

use anyhow::Result;
use ratatui::{
    Terminal,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use super::{
    ACCENT, BACKGROUND, MUTED, TEXT, USER,
    editor::clean,
    footer::{Footer, shorten},
    markdown,
    state::{Content, ToolHit, Ui},
};

static EMPTY_LINE: Line<'static> = Line {
    spans: Vec::new(),
    style: Style::new(),
    alignment: None,
};

pub(super) fn draw<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    ui: &mut Ui,
    footer: &Footer,
) -> Result<()> {
    terminal.draw(|frame| {
        let area = frame.area();
        frame.render_widget(
            Block::default().style(Style::default().bg(BACKGROUND).fg(TEXT)),
            area,
        );
        ui.tool_hits.clear();
        if area.width < 24 || area.height < 9 {
            ui.selection.clear();
            frame.render_widget(Paragraph::new("yutou · enlarge terminal"), area);
            return;
        }
        let width = area.width.saturating_sub(4).max(1) as usize;
        let input_lines = ui.editor.wrapped(width, false);
        let activity = ui.activity_line(Instant::now());
        let activity_height = u16::from(activity.is_some());
        let input_height = input_lines
            .len()
            .saturating_add(2)
            .clamp(3, 15)
            .min(usize::from(area.height - activity_height) - 5) as u16;
        let areas = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(input_height),
            Constraint::Length(2),
        ])
        .split(area);
        let conversation =
            Layout::vertical([Constraint::Min(0), Constraint::Length(activity_height)])
                .split(areas[1]);
        let content_area = conversation[0];
        let title = if activity.is_some() && ui.status == "Ready" {
            " 芋头".into()
        } else {
            format!(" 芋头 · {}", ui.status)
        };
        if let Some(activity) = activity {
            frame.render_widget(
                Paragraph::new(format!(
                    " {}",
                    shorten(&activity, area.width.saturating_sub(2) as usize)
                ))
                .style(Style::default().fg(ACCENT)),
                conversation[1],
            );
        }
        frame.render_widget(
            Paragraph::new(title).style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)),
            areas[0],
        );
        let content_width = area.width.saturating_sub(2).max(1) as usize;
        for entry in &mut ui.entries {
            if entry.dirty || entry.render_width != content_width {
                entry.rendered = match entry.content {
                    Content::Markdown => markdown::render(&entry.text, content_width, entry.color),
                    Content::Tool => {
                        let text = clean(&entry.text);
                        let label = format!(
                            "{} {} lines · {}",
                            if entry.expanded { "▾" } else { "▸" },
                            text.lines().count().max(1),
                            if entry.expanded { "折叠" } else { "展开" }
                        );
                        let label = if entry.expanded {
                            label
                        } else {
                            format!("{label} · ")
                        };
                        let mut summary = Line::from(Span::styled(
                            shorten(&label, content_width),
                            Style::default().fg(entry.color),
                        ));
                        if !entry.expanded {
                            summary.spans.push(Span::styled(
                                shorten(
                                    text.lines().next().unwrap_or(""),
                                    content_width.saturating_sub(summary.width()),
                                ),
                                Style::default().fg(MUTED),
                            ));
                        }
                        let mut lines = vec![summary];
                        if entry.expanded {
                            lines.extend(markdown::plain(&text, content_width, MUTED));
                        }
                        lines
                    }
                };
                entry.render_width = content_width;
                entry.dirty = false;
            }
        }
        let total: usize = ui
            .entries
            .iter()
            .map(|entry| entry.rendered.len() + 1)
            .sum();
        let end = total
            .saturating_sub(content_area.height as usize)
            .min(u16::MAX as usize) as u16;
        ui.max_scroll = end;
        ui.scroll_back = ui.scroll_back.min(end);
        if let Some((index, offset)) = ui.scroll_anchor.take() {
            let top: usize = ui
                .entries
                .iter()
                .take(index)
                .map(|entry| entry.rendered.len() + 1)
                .sum();
            let start = (top as isize - offset).clamp(0, end as isize) as u16;
            ui.scroll_back = end - start;
        }
        let start = end.saturating_sub(ui.scroll_back) as usize;
        let mut top = 0;
        for (index, entry) in ui.entries.iter().enumerate() {
            if matches!(entry.content, Content::Tool) {
                let first = top.max(start);
                let last = (top + 1).min(start + content_area.height as usize);
                if first < last {
                    ui.tool_hits.push(ToolHit {
                        area: Rect::new(
                            content_area.x,
                            content_area.y + (first - start) as u16,
                            content_area.width,
                            (last - first) as u16,
                        ),
                        entry: index,
                        offset: top as isize - start as isize,
                    });
                }
            }
            top += entry.rendered.len() + 1;
        }
        let lines: Vec<_> = ui
            .entries
            .iter()
            .flat_map(|entry| entry.rendered.iter().chain(std::iter::once(&EMPTY_LINE)))
            .skip(end.saturating_sub(ui.scroll_back) as usize)
            .take(content_area.height as usize)
            .cloned()
            .map(|mut line| {
                line.spans.insert(0, ratatui::text::Span::raw(" "));
                line
            })
            .collect();
        let lines = ui.selection.viewport(content_area, lines);
        frame.render_widget(Paragraph::new(lines), content_area);
        ui.selection.highlight(frame.buffer_mut());
        let before_lines = ui.editor.wrapped(width, true);
        let row = before_lines.len().saturating_sub(1).min(u16::MAX as usize) as u16;
        let column = before_lines.last().map_or(0, |s| s.width()) as u16;
        let input_scroll = row.saturating_sub(areas[2].height.saturating_sub(3));
        let input_title = if let Some(activity_text) = ui.activity_line(std::time::Instant::now()) {
            if !ui.editor.images.is_empty() {
                format!(" {} · 图片 × {} ", activity_text, ui.editor.images.len())
            } else {
                format!(" {} ", activity_text)
            }
        } else if !ui.editor.images.is_empty() {
            format!(" {} · 图片 × {} ", ui.status, ui.editor.images.len())
        } else {
            format!(" {} ", ui.status)
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(ACCENT))
            .title(input_title);
        let block = if ui.editor.has_pastes() {
            block.title_bottom(if area.width >= 46 {
                " F2 展开粘贴内容 · Ctrl-U 清空 "
            } else {
                " F2 展开 "
            })
        } else if !ui.editor.images.is_empty() {
            block.title_bottom(if area.width >= 48 {
                " 空输入时 Backspace 移除 · Ctrl-U 清空 "
            } else {
                " Ctrl-U 清空 "
            })
        } else {
            block
        };
        frame.render_widget(
            Paragraph::new(input_lines.join("\n"))
                .style(Style::default().fg(USER))
                .block(block)
                .scroll((input_scroll, 0)),
            areas[2],
        );
        frame.set_cursor_position((
            areas[2].x + 1 + column.min(areas[2].width - 3),
            areas[2].y + 1 + row.saturating_sub(input_scroll).min(areas[2].height - 3),
        ));
        let path = shorten(&footer.path_line(), area.width.saturating_sub(2) as usize);
        let stats = footer.stats_line(&ui.usage, area.width.saturating_sub(2) as usize);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(format!(" {path}")),
                Line::from(format!(" {stats}")),
            ])
            .style(Style::default().fg(TEXT)),
            areas[3],
        );
        if let Some(dialog) = &ui.dialog {
            dialog.draw(frame);
        }
    })?;
    Ok(())
}
