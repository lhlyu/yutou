use anyhow::Result;
use clap::ValueEnum;
use crossterm::event::{KeyCode, KeyEvent};

use super::editor::Editor;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    config::{Api, Config},
    session::Summary,
    tui::{ACCENT, BACKGROUND, ERROR, TEXT, clean},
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
        if let Kind::Form {
            fields, selected, ..
        } = &mut self.kind
            && let Some(field) = fields.get_mut(*selected)
        {
            field.editor.insert(&clean(text).replace('\n', ""));
        }
    }
    pub fn key(&mut self, key: KeyEvent) -> Result<Option<Action>> {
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
                        self.error = "模型不能为空".into();
                        return Ok(None);
                    }
                    let base_url = fields[0].editor.text.trim();
                    if base_url.is_empty() {
                        self.error = "网关地址不能为空".into();
                        return Ok(None);
                    }
                    let api = Api::from_str(fields[3].editor.text.trim(), true)
                        .map_err(anyhow::Error::msg)?;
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
            Kind::Sessions { items, .. } => (items.len() as u16 * 2 + 4).min(18),
        }
        .min(screen.height.saturating_sub(2));
        if width < 10 || height < 4 {
            return;
        }
        let area = Rect::new(
            (screen.width - width) / 2,
            (screen.height - height) / 2,
            width,
            height,
        );
        // Render in correct order: Clear -> Background -> Border -> Content -> Hints
        // This ensures the dialog is fully opaque and not covered by background text.
        frame.render_widget(Clear, area);
        // Fill the entire dialog area with background color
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
                .style(Style::default().bg(BACKGROUND).fg(TEXT))
                .border_style(Style::default().fg(ACCENT)),
            area,
        );
        let inside = Rect::new(
            area.x + 2,
            area.y + 2,
            area.width.saturating_sub(4),
            area.height.saturating_sub(3),
        );
        let mut lines = Vec::new();
        let hint = match &self.kind {
            Kind::Form {
                fields, selected, ..
            } => {
                for (index, field) in fields.iter().enumerate() {
                    let label = format!(
                        "{}{}",
                        field.label,
                        " ".repeat(12usize.saturating_sub(field.label.width()))
                    );
                    let text = if field.secret {
                        "*".repeat(field.editor.text.chars().count())
                    } else {
                        clean(&field.editor.text)
                    };
                    let available = inside.width.saturating_sub(14).max(1) as usize;
                    let (shown, column) = window(&text, field.editor.cursor, available);
                    let active = index == *selected;
                    let style = if active && field.editor.selected {
                        Style::default().bg(ACCENT).fg(BACKGROUND)
                    } else {
                        Style::default().fg(TEXT)
                    };
                    lines.push(Line::from(vec![
                        Span::styled(
                            label,
                            Style::default().fg(if active { ACCENT } else { TEXT }),
                        ),
                        Span::styled(shown, style),
                    ]));
                    if active && (index as u16) < inside.height {
                        let cursor_x =
                            (inside.x + 12 + column).min(inside.right().saturating_sub(1));
                        let cursor_y = inside.y + index as u16;
                        frame.set_cursor_position((cursor_x, cursor_y));
                    }
                }
                "Tab / ↑↓ 切换 · 输入替换 · Enter 保存 · Esc 取消"
            }
            Kind::Sessions { items, selected } => {
                let count = inside.height.saturating_sub(1) as usize / 2;
                let start = selected.saturating_sub(count.saturating_sub(1));
                for (index, item) in items.iter().enumerate().skip(start).take(count) {
                    let style = if index == *selected {
                        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(TEXT)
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
                        format!("  {} · {}", item.model, item.id),
                        Style::default().fg(TEXT),
                    )));
                }
                "↑↓ 选择 · Enter 恢复 · Esc 取消"
            }
        };
        frame.render_widget(Paragraph::new(lines), inside);
        // Bottom hint in the last row of the dialog content area
        let bottom = Rect::new(area.x + 2, area.bottom() - 2, area.width - 4, 1);
        frame.render_widget(
            Paragraph::new(if self.error.is_empty() {
                hint
            } else {
                &self.error
            })
            .style(Style::default().fg(if self.error.is_empty() {
                TEXT
            } else {
                ERROR
            })),
            bottom,
        );
    }
}
fn window(text: &str, cursor: usize, width: usize) -> (String, u16) {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let mut start = 0;
    while chars[start..cursor].iter().collect::<String>().width() >= width && start < cursor {
        start += 1;
    }
    let prefix = chars[start..cursor].iter().collect::<String>();
    let mut shown = String::new();
    for ch in &chars[start..] {
        if format!("{shown}{ch}").width() > width {
            break;
        }
        shown.push(*ch);
    }
    (shown, prefix.width() as u16)
}
