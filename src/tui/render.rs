use std::time::Instant;

use anyhow::Result;
use ratatui::{
    Terminal,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph},
};

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::{
    BACKGROUND, MUTED, TEXT, USER_BG,
    editor::clean,
    footer::{Footer, shorten},
    markdown,
    state::{Content, PendingHit, ToolHit, Ui},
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
        ui.pending_hits.clear();
        ui.pending_area = Rect::default();
        if area.width < 24 || area.height < 9 {
            ui.selection.clear();
            frame.render_widget(Paragraph::new("yutou · enlarge terminal"), area);
            if let Some(dialog) = &ui.dialog {
                dialog.draw(frame);
            }
            return;
        }
        let completing = ui.completion.visible && ui.dialog.is_none();
        let width = area.width.saturating_sub(4).max(1) as usize;
        let input_layout = ui.editor.layout(width);
        let input_lines = &input_layout.lines;
        let activity = ui.activity_line(Instant::now());
        let queue_height = if ui.pending.is_empty() {
            0
        } else {
            (ui.pending.len() + 1)
                .min(4)
                .min(usize::from(area.height) - if completing { 9 } else { 7 }) as u16
        };
        let input_height = input_lines.len().saturating_add(2).clamp(3, 15).min(
            usize::from(area.height) - if completing { 6 } else { 4 } - usize::from(queue_height),
        ) as u16;
        let areas = Layout::vertical([
            Constraint::Min(2),
            Constraint::Length(input_height),
            Constraint::Length(2),
        ])
        .split(area);
        let transcript = Layout::vertical([Constraint::Min(2), Constraint::Length(queue_height)])
            .split(areas[0]);
        let content_area = transcript[0];
        let queue_area = transcript[1];
        ui.pending_area = queue_area;
        if queue_height > 0 {
            let header = if area.width < 60 {
                if ui.queue_paused {
                    format!("暂停 {} 条 · Enter 继续", ui.pending.len())
                } else {
                    format!("待发送 {} 条 · 完成后一起发送", ui.pending.len())
                }
            } else {
                let hint = if ui.queue_paused {
                    "队列已暂停 · Enter 继续"
                } else {
                    "任务完成后一起发送"
                };
                format!(
                    "待发送 {} 条 · {hint} · Ctrl-↑↓ 选择 · Ctrl-Del / × 取消",
                    ui.pending.len()
                )
            };
            let mut lines = vec![Line::from(shorten(&header, area.width as usize))];
            let rows = queue_height as usize - 1;
            let offset = ui.pending_selected.saturating_sub(rows.saturating_sub(1));
            for (index, editor) in ui.pending.iter().enumerate().skip(offset).take(rows) {
                let preview = editor.text.split_whitespace().collect::<Vec<_>>().join(" ");
                let selected = index == ui.pending_selected;
                let label = shorten(
                    &format!(
                        "{} {}. {preview}",
                        if selected { "›" } else { " " },
                        index + 1
                    ),
                    area.width.saturating_sub(4) as usize,
                );
                let padding = area.width as usize - 3 - label.width();
                ui.pending_hits.push(PendingHit {
                    area: Rect::new(
                        queue_area.x,
                        queue_area.y + lines.len() as u16,
                        queue_area.width,
                        1,
                    ),
                    index,
                });
                lines.push(Line::from(vec![
                    Span::styled(
                        label,
                        Style::default().fg(if selected { super::ACCENT } else { MUTED }),
                    ),
                    Span::raw(" ".repeat(padding)),
                    Span::styled("[×]", Style::default().fg(MUTED)),
                ]));
            }
            frame.render_widget(
                Paragraph::new(lines).style(Style::default().fg(MUTED)),
                queue_area,
            );
        }
        let completion_area = completing.then(|| {
            let height = (ui.completion.items.len().min(6) as u16 + 3).min(content_area.height);
            Rect::new(area.x, content_area.bottom() - height, area.width, height)
        });
        let content_width = area.width.saturating_sub(2).max(1) as usize;
        for entry in &mut ui.entries {
            if entry.dirty || entry.render_width != content_width {
                entry.rendered = match entry.content {
                    Content::User | Content::Markdown => {
                        let mut lines = markdown::render(&entry.text, content_width, entry.color);
                        if matches!(entry.content, Content::User) {
                            lines.insert(0, Line::default());
                            lines.push(Line::default());
                            for line in &mut lines {
                                line.style = line.style.bg(USER_BG);
                                for span in &mut line.spans {
                                    span.style = span.style.bg(USER_BG);
                                }
                                // Include the right margin; the viewport adds the left margin.
                                line.spans.push(Span::styled(
                                    " ".repeat(content_width + 1 - line.width()),
                                    Style::default().fg(entry.color).bg(USER_BG),
                                ));
                            }
                        }
                        lines
                    }
                    Content::Startup => markdown::plain(&entry.text, content_width, entry.color),
                    Content::Tool => {
                        let text = clean(&entry.text);
                        let label = format!(
                            "{} 工具 · bash · {} 行",
                            if entry.expanded { "▾" } else { "▸" },
                            text.lines().count().max(1),
                        );
                        let label = if entry.expanded {
                            label
                        } else {
                            format!("{label} · ")
                        };
                        let mut summary = Line::from(Span::styled(
                            shorten(&label, content_width),
                            Style::default().fg(MUTED),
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
        let total: usize = ui.entries.iter().map(|entry| entry.height()).sum();
        let end = total.saturating_sub(content_area.height as usize);
        if ui.scroll_back > 0 {
            ui.scroll_back = ui
                .scroll_back
                .saturating_add(end)
                .saturating_sub(ui.max_scroll);
        }
        ui.max_scroll = end;
        ui.scroll_back = ui.scroll_back.min(end);
        if let Some((index, offset)) = ui.scroll_anchor.take() {
            let top: usize = ui
                .entries
                .iter()
                .take(index)
                .map(|entry| entry.height())
                .sum();
            let start = (top as isize - offset).clamp(0, end as isize) as usize;
            ui.scroll_back = end - start;
        }
        let start = end.saturating_sub(ui.scroll_back);
        let mut top = 0;
        let mut lines = Vec::with_capacity(content_area.height as usize);
        let viewport_end = start + content_area.height as usize;
        for (index, entry) in ui.entries.iter().enumerate() {
            let bottom = top + entry.height();
            if bottom <= start {
                top = bottom;
                continue;
            }
            if top >= viewport_end {
                break;
            }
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
            lines.extend(
                entry
                    .rendered
                    .iter()
                    .chain(std::iter::once(&EMPTY_LINE))
                    .take(entry.height())
                    .skip(start.saturating_sub(top))
                    .take(viewport_end - top.max(start))
                    .cloned()
                    .map(|mut line| {
                        line.spans.insert(0, Span::raw(" "));
                        line
                    }),
            );
            top = bottom;
        }
        let selection_area = Rect {
            height: completion_area.map_or(content_area.height, |popup| {
                (popup.y - content_area.y).min(content_area.height)
            }),
            ..content_area
        };
        let lines = ui.selection.viewport(selection_area, lines);
        frame.render_widget(Paragraph::new(lines), content_area);
        ui.selection.highlight(frame.buffer_mut());
        let (row, column) = input_layout.cursor(ui.editor.cursor);
        let row = row.min(u16::MAX as usize) as u16;
        let column = column.min(u16::MAX as usize) as u16;
        let input_scroll = row.saturating_sub(areas[1].height.saturating_sub(3));
        let input_title = activity
            .map(|activity| {
                if ui.status == "Ready" {
                    activity
                } else {
                    format!("{} · {activity}", ui.status)
                }
            })
            .unwrap_or_else(|| {
                let images = ui.editor.image_count();
                if ui.status == "Ready" && images > 0 {
                    format!("待发送图片 · 共 {images} 张")
                } else {
                    ui.status.clone()
                }
            });
        let input_title = if !ui.pending.is_empty() && queue_height == 0 {
            let queue_status = if ui.queue_paused {
                format!("暂停 {} 条 · Enter 继续", ui.pending.len())
            } else {
                format!("待发送 {} 条", ui.pending.len())
            };
            format!("{queue_status} · {input_title}")
        } else {
            input_title
        };
        let border_style = Style::default().fg(MUTED);
        let input_title = Line::from(vec![
            Span::styled("─── ", border_style),
            Span::styled(
                format!(
                    "{} ",
                    shorten(&input_title, areas[1].width.saturating_sub(6) as usize)
                ),
                border_style,
            ),
        ]);
        let block = Block::default()
            .borders(Borders::TOP | Borders::BOTTOM)
            .padding(Padding::horizontal(1))
            .border_style(border_style)
            .title(input_title);
        frame.render_widget(
            Paragraph::new(input_lines.join("\n"))
                .style(Style::default().fg(TEXT))
                .block(block)
                .scroll((input_scroll, 0)),
            areas[1],
        );
        if ui.dialog.is_none() {
            frame.set_cursor_position((
                areas[1].x + 1 + column.min(areas[1].width - 3),
                areas[1].y + 1 + row.saturating_sub(input_scroll).min(areas[1].height - 3),
            ));
        }
        let path = shorten(&footer.path_line(), area.width.saturating_sub(2) as usize);
        let stats = footer.stats_line(&ui.usage, area.width.saturating_sub(2) as usize);
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(format!(" {path}")),
                Line::from(format!(" {stats}")),
            ])
            .style(Style::default().fg(MUTED)),
            areas[2],
        );
        if let Some(popup) = completion_area {
            let rows = popup.height.saturating_sub(3) as usize;
            let offset = ui
                .completion
                .selected
                .saturating_sub(rows.saturating_sub(1));
            let mut lines: Vec<Line<'static>> = ui
                .completion
                .items
                .iter()
                .enumerate()
                .skip(offset)
                .take(rows)
                .map(|(index, item)| {
                    let selected = index == ui.completion.selected;
                    let detail = if item.deferred {
                        " · 按需浏览"
                    } else {
                        ""
                    };
                    let path_width = popup.width.saturating_sub(4) as usize;
                    let path = if item.path.width() + detail.width() <= path_width {
                        format!("{}{detail}", item.path)
                    } else {
                        completion_path(&item.path, path_width)
                    };
                    let label = format!("{} {path}", if selected { "›" } else { " " });
                    let style = if selected {
                        Style::default().fg(super::ACCENT)
                    } else {
                        Style::default().fg(TEXT)
                    };
                    Line::from(Span::styled(label, style))
                })
                .collect();
            lines.push(Line::from(Span::styled(
                shorten(
                    &ui.completion.notice,
                    popup.width.saturating_sub(2) as usize,
                ),
                Style::default().fg(MUTED),
            )));
            frame.render_widget(Clear, popup);
            frame.render_widget(
                Paragraph::new(lines).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" @ 文件 ")
                        .style(Style::default().bg(BACKGROUND).fg(MUTED)),
                ),
                popup,
            );
            ui.tool_hits.retain(|hit| hit.area.bottom() <= popup.y);
        }
        if let Some(dialog) = &ui.dialog {
            dialog.draw(frame);
        }
    })?;
    Ok(())
}

// Keep the filename visible when parent directories consume the popup width.
fn completion_path(path: &str, width: usize) -> String {
    if path.width() <= width {
        return path.into();
    }
    if width == 0 {
        return String::new();
    }
    let mut tail = Vec::new();
    let mut used = 1;
    for grapheme in path.graphemes(true).rev() {
        if used + grapheme.width() > width {
            break;
        }
        tail.push(grapheme);
        used += grapheme.width();
    }
    tail.reverse();
    format!("…{}", tail.concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_file_candidates_keep_the_filename_and_graphemes_intact() {
        assert_eq!(
            completion_path("very/long/parent/client.rs", 12),
            "…t/client.rs"
        );
        let path = completion_path("long/目录/e\u{301}文件.rs", 11);
        assert!(path.ends_with("e\u{301}文件.rs"), "{path}");
        assert!(path.width() <= 11);
        assert_eq!(completion_path("abc", 0), "");
        assert_eq!(completion_path("abc", 1), "…");
    }
}
