use std::{collections::HashMap, time::Instant};

use ratatui::{
    layout::{Position, Rect},
    style::Color,
    text::Line,
};

use super::{MUTED, TEXT, TOOL, clipboard, dialog::Dialog, editor::Editor, selection::Selection};
use crate::{
    agent::Event,
    provider::{Message, Usage},
    session::Session,
};

#[derive(Clone, Copy)]
pub(super) enum Content {
    User,
    Markdown,
    Startup,
    Tool,
}

pub(super) struct Entry {
    pub content: Content,
    pub color: Color,
    pub text: String,
    pub rendered: Vec<Line<'static>>,
    pub render_width: usize,
    pub dirty: bool,
    pub expanded: bool,
}

impl Entry {
    pub fn height(&self) -> usize {
        self.rendered.len() + usize::from(!self.rendered.is_empty())
    }
}

pub(super) struct ToolHit {
    pub area: Rect,
    pub entry: usize,
    pub offset: isize,
}
pub(super) struct Activity {
    pub started: Instant,
    updated: Instant,
    status: String,
}

pub(super) struct Ui {
    pub entries: Vec<Entry>,
    pub editor: Editor,
    pub scroll_back: usize,
    pub max_scroll: usize,
    pub assistant: Option<usize>,
    pub tool: Option<usize>,
    pub status: String,
    pub activity: Option<Activity>,
    pub usage: Usage,
    pub dialog: Option<Dialog>,
    pub tool_hits: Vec<ToolHit>,
    pub scroll_anchor: Option<(usize, isize)>,
    pub selection: Selection,
}
impl Ui {
    pub fn from_session(session: &Session, resumed: bool) -> anyhow::Result<Self> {
        let mut text = if resumed {
            "已恢复会话，可以继续发送消息。".into()
        } else {
            format!(
                "芋头 yutou v{}\nEnter 发送 · Alt-Enter 换行 · Esc 停止 · Ctrl-D 退出\n/help 指令 · /keymaps 快捷键 · /config 配置",
                env!("CARGO_PKG_VERSION")
            )
        };
        if let Some(instructions) = session.instruction_summary()? {
            text.push_str("\n\n");
            text.push_str(&instructions);
        }
        let mut ui = Self::new(&session.messages, session.meta.usage.clone());
        ui.push(Content::Startup, MUTED, text);
        Ok(ui)
    }

    pub fn new(messages: &[Message], usage: Usage) -> Self {
        let mut ui = Self {
            entries: Vec::new(),
            editor: Editor::default(),
            scroll_back: 0,
            max_scroll: 0,
            assistant: None,
            tool: None,
            status: "Ready".into(),
            activity: None,
            usage,
            dialog: None,
            tool_hits: Vec::new(),
            scroll_anchor: None,
            selection: Selection::default(),
        };
        let mut tools = HashMap::new();
        for message in messages {
            if message.role == "tool" {
                let text = message.content.as_deref().unwrap_or("");
                if let Some(index) = message
                    .tool_call_id
                    .as_ref()
                    .and_then(|id| tools.get(id))
                    .copied()
                {
                    let entry: &mut Entry = &mut ui.entries[index];
                    entry.text.push('\n');
                    entry.text.push_str(text);
                    entry.dirty = true;
                } else {
                    ui.push(Content::Tool, TOOL, text.into());
                }
                continue;
            }
            let text = message.display_text();
            if !text.is_empty() {
                ui.push(
                    if message.role == "user" {
                        Content::User
                    } else {
                        Content::Markdown
                    },
                    TEXT,
                    text,
                );
            }
            for call in &message.tool_calls {
                let command = serde_json::from_str::<serde_json::Value>(&call.function.arguments)
                    .ok()
                    .and_then(|value| value["command"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| call.function.arguments.clone());
                tools.insert(call.id.clone(), ui.entries.len());
                ui.push(Content::Tool, TOOL, format!("$ {command}"));
            }
        }
        ui
    }
    pub fn push(&mut self, content: Content, color: Color, text: String) {
        self.entries.push(Entry {
            content,
            color,
            text,
            rendered: Vec::new(),
            render_width: 0,
            dirty: true,
            expanded: false,
        });
    }
    pub fn paste(&mut self, paste: clipboard::Paste) {
        match paste {
            clipboard::Paste::Image(image) => self.editor.paste_image(image),
            clipboard::Paste::Text(text) => self.editor.paste(&text),
        }
        self.status = "Ready".into();
    }
    pub fn start_task(&mut self) {
        let now = Instant::now();
        self.activity = Some(Activity {
            started: now,
            updated: now,
            status: "等待模型响应".into(),
        });
        self.status = "Ready".into();
    }
    pub fn finish_task(&mut self) {
        self.activity = None;
        self.status = "Ready".into();
    }
    pub fn set_task_status(&mut self, status: String) {
        if let Some(activity) = &mut self.activity {
            activity.status = status;
        } else {
            self.status = status;
        }
    }
    pub fn activity_line(&self, now: Instant) -> Option<String> {
        let activity = self.activity.as_ref()?;
        let elapsed = now.duration_since(activity.started);
        let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let spinner = frames[(elapsed.as_millis() / 100 % frames.len() as u128) as usize];
        let quiet = now.duration_since(activity.updated).as_secs();
        let waiting = if quiet >= 10 {
            format!(" · {quiet}s 未收到新内容")
        } else {
            String::new()
        };
        Some(format!(
            "{spinner} {}s · {}{waiting} · Esc 停止",
            elapsed.as_secs(),
            activity.status
        ))
    }
    pub fn apply(&mut self, event: Event) {
        if let Some(activity) = &mut self.activity {
            activity.updated = Instant::now();
        }
        match event {
            Event::Status(status) => {
                self.set_task_status(if status == "Thinking" {
                    "等待模型响应".into()
                } else {
                    status
                });
            }
            Event::AssistantStart => {
                if let Some(index) = self.assistant
                    && index + 1 == self.entries.len()
                    && self
                        .activity
                        .as_ref()
                        .map_or(self.status.as_str(), |activity| activity.status.as_str())
                        .contains("重试")
                {
                    self.entries[index].text.clear();
                    self.entries[index].dirty = true;
                } else {
                    self.assistant = Some(self.entries.len());
                    self.push(Content::Markdown, TEXT, String::new());
                }
            }
            Event::Text(text) => {
                self.set_task_status("正在回复".into());
                if let Some(index) = self.assistant {
                    self.entries[index].text.push_str(&text);
                    self.entries[index].dirty = true;
                }
            }
            Event::AssistantEnd(text) => {
                if let Some(index) = self.assistant {
                    self.entries[index].text = text;
                    self.entries[index].dirty = true;
                }
            }
            Event::ToolStart(command) => {
                self.tool = Some(self.entries.len());
                self.push(Content::Tool, TOOL, format!("$ {command}"));
                self.set_task_status("正在执行命令".into());
            }
            Event::ToolEnd(text) => {
                if let Some(index) = self.tool {
                    self.entries[index].text.push('\n');
                    self.entries[index].text.push_str(&text);
                    self.entries[index].dirty = true;
                }
            }
            Event::Usage(usage) => self.usage = usage,
        }
    }
    pub fn toggle_tool(&mut self, column: u16, row: u16) {
        if self.dialog.is_some() {
            return;
        }
        if let Some(hit) = self
            .tool_hits
            .iter()
            .find(|hit| hit.area.contains(Position::new(column, row)))
        {
            let entry = &mut self.entries[hit.entry];
            entry.expanded = !entry.expanded;
            entry.dirty = true;
            self.scroll_anchor = Some((hit.entry, hit.offset));
        }
    }
    pub fn scroll_up(&mut self, amount: usize) {
        self.selection.clear();
        self.scroll_back = self.scroll_back.saturating_add(amount).min(self.max_scroll);
    }
    pub fn scroll_down(&mut self, amount: usize) {
        self.selection.clear();
        self.scroll_back = self.scroll_back.saturating_sub(amount);
    }
}
