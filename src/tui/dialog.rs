use anyhow::Result;
use clap::ValueEnum;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

use super::{editor::Editor, footer::shorten};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::{
    config::{Api, Config},
    session::Summary,
    tui::{ACCENT, BACKGROUND, SYSTEM, USER, clean},
};

pub enum Action {
    Settings {
        base_url: String,
        key: String,
        model: String,
        api: Api,
        thinking: String,
    },
    Model {
        model: String,
        thinking: String,
    },
    Resume(String),
}
struct Field {
    label: &'static str,
    secret: bool,
    editor: Editor,
}
impl Field {
    fn new(label: &'static str, value: String, secret: bool) -> Self {
        Self {
            label,
            secret,
            editor: Editor::selected(value),
        }
    }
}
enum Kind {
    Form {
        fields: Vec<Field>,
        selected: usize,
        settings: bool,
    },
    Sessions {
        items: Vec<Summary>,
        selected: usize,
    },
}
pub struct Dialog {
    kind: Kind,
    pub error: String,
}
impl Dialog {
    pub fn settings(cfg: &Config) -> Result<Self> {
        let api = match cfg.api {
            Api::Chat => "chat",
            Api::Responses => "responses",
            Api::Anthropic => "anthropic",
        };
        Ok(Self {
            kind: Kind::Form {
                fields: vec![
                    Field::new("网关地址", cfg.base_url.clone(), false),
                    Field::new("API key", cfg.api_key()?, true),
                    Field::new("模型", cfg.model.clone(), false),
                    Field::new("协议", api.into(), false),
                    Field::new("思考等级", cfg.thinking_label().into(), false),
                ],
                selected: 0,
                settings: true,
            },
            error: String::new(),
        })
    }
    pub fn model(cfg: &Config) -> Self {
        Self {
            kind: Kind::Form {
                fields: vec![
                    Field::new("模型", cfg.model.clone(), false),
                    Field::new("思考等级", cfg.thinking_label().into(), false),
                ],
                selected: 0,
                settings: false,
            },
            error: String::new(),
        }
    }
    pub fn sessions(items: Vec<Summary>) -> Self {
        Self {
            kind: Kind::Sessions { items, selected: 0 },
            error: String::new(),
        }
    }
    pub fn scroll(&mut self, up: bool) {
        if let Kind::Sessions { items, selected } = &mut self.kind {
            if up {
                *selected = selected.saturating_sub(1);
            } else {
                *selected = (*selected + 1).min(items.len().saturating_sub(1));
            }
        }
    }
    pub fn paste(&mut self, text: &str) {
        self.error.clear();
        if let Kind::Form {
            fields, selected, ..
        } = &mut self.kind
            && let Some(field) = fields.get_mut(*selected)
        {
            field.editor.insert(&clean(text).replace('\n', ""));
        }
    }
    pub fn key(&mut self, key: KeyEvent) -> Result<Option<Action>> {
        if key.code == KeyCode::Enter && key.kind != KeyEventKind::Press {
            return Ok(None);
        }
        self.error.clear();
        match &mut self.kind {
            Kind::Form {
                fields,
                selected,
                settings,
            } => match key.code {
                KeyCode::Tab | KeyCode::Down => {
                    *selected = (*selected + 1) % fields.len();
                    fields[*selected].editor.selected = true;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    *selected = (*selected + fields.len() - 1) % fields.len();
                    fields[*selected].editor.selected = true;
                }
                KeyCode::Enter => {
                    if !*settings {
                        let model = fields[0].editor.text.trim();
                        if model.is_empty() {
                            *selected = 0;
                            fields[0].editor.selected = true;
                            self.error = "请选择或输入模型".into();
                            return Ok(None);
                        }
                        return Ok(Some(Action::Model {
                            model: model.into(),
                            thinking: fields[1].editor.text.trim().into(),
                        }));
                    }
                    let model = fields[2].editor.text.trim();
                    if model.is_empty() {
                        *selected = 2;
                        fields[2].editor.selected = true;
                        self.error = "模型不能为空".into();
                        return Ok(None);
                    }
                    let base_url = fields[0].editor.text.trim();
                    if base_url.is_empty() {
                        *selected = 0;
                        fields[0].editor.selected = true;
                        self.error = "网关地址不能为空".into();
                        return Ok(None);
                    }
                    let api = match Api::from_str(fields[3].editor.text.trim(), true) {
                        Ok(api) => api,
                        Err(_) => {
                            *selected = 3;
                            fields[3].editor.selected = true;
                            self.error = "协议仅支持 chat / responses / anthropic".into();
                            return Ok(None);
                        }
                    };
                    return Ok(Some(Action::Settings {
                        base_url: base_url.into(),
                        key: fields[1].editor.text.trim().into(),
                        model: model.into(),
                        api,
                        thinking: fields[4].editor.text.trim().into(),
                    }));
                }
                _ => fields[*selected].editor.key(key),
            },
            Kind::Sessions { items, selected } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(items.len().saturating_sub(1)),
                KeyCode::Home => *selected = 0,
                KeyCode::End => *selected = items.len().saturating_sub(1),
                KeyCode::Enter => {
                    if let Some(item) = items.get(*selected) {
                        return Ok(Some(Action::Resume(item.id.clone())));
                    }
                }
                _ => {}
            },
        }
        Ok(None)
    }
    pub fn draw(&self, frame: &mut Frame) {
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(90);
        let height = match &self.kind {
            Kind::Form { settings: true, .. } => 12,
            Kind::Form { .. } => 8,
            Kind::Sessions { items, .. } => {
                items.len().saturating_mul(2).saturating_add(5).min(19) as u16
            }
        }
        .min(screen.height.saturating_sub(2));
        if width < 10 || height < 6 {
            return;
        }
        let area = Rect::new(
            (screen.width - width) / 2,
            (screen.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("").style(Style::default().bg(BACKGROUND)),
            area,
        );
        frame.render_widget(
            Block::default()
                .borders(Borders::ALL)
                .title(match &self.kind {
                    Kind::Form { settings: true, .. } => " 配置 · 保存后记住 ",
                    Kind::Form { .. } => " 切换模型 · 思考等级 ",
                    Kind::Sessions { .. } => " 恢复会话 · 当前目录 ",
                })
                .style(Style::default().bg(BACKGROUND).fg(SYSTEM))
                .border_style(Style::default().fg(ACCENT)),
            area,
        );
        let inside = Rect::new(
            area.x + 2,
            area.y + 2,
            area.width.saturating_sub(4),
            area.height.saturating_sub(5),
        );
        let mut lines = Vec::new();
        let hint = match &self.kind {
            Kind::Form {
                fields, selected, ..
            } => {
                let rows = inside.height as usize;
                let start = selected.saturating_sub(rows.saturating_sub(1));
                let label_width = (fields
                    .iter()
                    .map(|field| field.label.width())
                    .max()
                    .unwrap()
                    + 1)
                .min(inside.width.saturating_sub(3) as usize);
                for (index, field) in fields.iter().enumerate().skip(start).take(rows) {
                    let label = shorten(field.label, label_width.saturating_sub(1));
                    let label = format!("{}{}", label, " ".repeat(label_width - label.width()));
                    let text = if field.secret {
                        "*".repeat(field.editor.text.chars().count())
                    } else {
                        clean(&field.editor.text)
                    };
                    let available = inside.width as usize - label_width;
                    let (shown, column) = window(&text, field.editor.cursor, available);
                    let active = index == *selected;
                    let style = if active && field.editor.selected {
                        Style::default().bg(ACCENT).fg(Color::Black)
                    } else {
                        Style::default().fg(USER)
                    };
                    lines.push(Line::from(vec![
                        Span::styled(label, Style::default().fg(SYSTEM)),
                        Span::styled(shown, style),
                    ]));
                    if active {
                        let cursor_x = inside.x + label_width as u16 + column;
                        let cursor_y = inside.y + (index - start) as u16;
                        frame.set_cursor_position((cursor_x, cursor_y));
                    }
                }
                if inside.width < 50 {
                    "Tab 切换 · Enter 保存 · Esc 取消"
                } else {
                    "Tab / ↑↓ 切换 · 输入替换 · Enter 保存 · Esc 取消"
                }
            }
            Kind::Sessions { items, selected } => {
                let count = (inside.height as usize / 2).max(1);
                let start = selected.saturating_sub(count.saturating_sub(1));
                for (index, item) in items.iter().enumerate().skip(start).take(count) {
                    let style = if index == *selected {
                        Style::default().fg(SYSTEM).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(SYSTEM)
                    };
                    lines.push(Line::from(Span::styled(
                        format!(
                            "{} {}",
                            if index == *selected { "›" } else { " " },
                            clean(&item.title)
                        ),
                        style,
                    )));
                    lines.push(Line::from(Span::styled(
                        shorten(
                            &format!("  {} · {}", item.model, item.id),
                            inside.width as usize,
                        ),
                        Style::default().fg(SYSTEM),
                    )));
                }
                "↑↓ 选择 · Enter 恢复 · Esc 取消"
            }
        };
        frame.render_widget(Paragraph::new(lines), inside);
        let bottom = Rect::new(area.x + 2, area.bottom() - 2, area.width - 4, 1);
        frame.render_widget(
            Paragraph::new(shorten(
                if self.error.is_empty() {
                    hint
                } else {
                    &self.error
                },
                bottom.width as usize,
            ))
            .style(Style::default().fg(SYSTEM)),
            bottom,
        );
    }
}
fn window(text: &str, cursor: usize, width: usize) -> (String, u16) {
    let cursor_byte = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(byte, _)| byte);
    let mut start = 0;
    let mut prefix_width = text[..cursor_byte].width();
    for grapheme in text[..cursor_byte].graphemes(true) {
        if prefix_width < width {
            break;
        }
        start += grapheme.len();
        prefix_width -= grapheme.width();
    }
    let mut shown = String::new();
    let mut used = 0;
    for grapheme in text[start..].graphemes(true) {
        if used + grapheme.width() > width {
            break;
        }
        shown.push_str(grapheme);
        used += grapheme.width();
    }
    (shown, prefix_width as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn narrow_forms_scroll_the_active_field_above_the_hint() {
        let cfg = Config {
            model: "test-model".into(),
            reasoning_effort: Some("high".into()),
            api_key_env: "YUTOU_DIALOG_TEST_KEY_UNSET".into(),
            ..Config::default()
        };
        let mut dialog = Dialog::settings(&cfg).unwrap();
        dialog.key(KeyCode::BackTab.into()).unwrap();
        for (width, height) in [(24, 9), (40, 8), (80, 18)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| dialog.draw(frame)).unwrap();
            let screen = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(screen.contains("high"), "{screen}");
            let cursor = terminal.get_cursor_position().unwrap();
            assert_eq!(terminal.backend().buffer()[cursor].symbol(), " ");
            assert!(cursor.y < height - 2);
        }
    }

    #[test]
    fn invalid_fields_receive_focus_and_unicode_windows_preserve_clusters() {
        let cfg = Config {
            api_key_env: "YUTOU_DIALOG_TEST_KEY_UNSET".into(),
            ..Config::default()
        };
        let mut dialog = Dialog::settings(&cfg).unwrap();
        assert!(dialog.key(KeyCode::Enter.into()).unwrap().is_none());
        let Kind::Form {
            selected, fields, ..
        } = &dialog.kind
        else {
            unreachable!()
        };
        assert_eq!(*selected, 2);
        assert!(fields[2].editor.selected);
        let (shown, column) = window("e\u{301}👩‍💻xyz", 5, 3);
        assert!(shown.starts_with("👩‍💻"), "{shown}");
        assert_eq!(column, 2);
    }
}
