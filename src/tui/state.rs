use std::collections::HashMap;

use ratatui::{
    layout::{Position, Rect},
    style::Color,
    text::Line,
};

use super::{ACCENT, TEXT, TOOL, dialog::Dialog, editor::Editor, selection::Selection};
use crate::{
    agent::Event,
    provider::{Message, Usage},
};

#[derive(Clone, Copy)]
pub(super) enum Content {
    Markdown,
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

pub(super) struct ToolHit {
    pub area: Rect,
    pub entry: usize,
    pub offset: isize,
}
pub(super) struct Ui {
    pub entries: Vec<Entry>,
    pub editor: Editor,
    pub scroll_back: u16,
    pub max_scroll: u16,
    pub assistant: Option<usize>,
    pub tool: Option<usize>,
    pub status: String,
    pub usage: Usage,
    pub dialog: Option<Dialog>,
    pub tool_hits: Vec<ToolHit>,
    pub scroll_anchor: Option<(usize, isize)>,
    pub selection: Selection,
}
impl Ui {
    pub fn new(messages: &[Message], usage: Usage) -> Self {
        let mut ui = Self {
            entries: Vec::new(),
            editor: Editor::default(),
            scroll_back: 0,
            max_scroll: 0,
            assistant: None,
            tool: None,
            status: "Ready".into(),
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
            if let Some(text) = message.content.as_ref().filter(|text| !text.is_empty()) {
                ui.push(
                    Content::Markdown,
                    if message.role == "user" { ACCENT } else { TEXT },
                    text.clone(),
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
        if messages.is_empty() {
            ui.push(
                Content::Markdown,
                ACCENT,
                "输入任务开始，使用 /help 查看指令。".into(),
            );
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
    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Status(status) => self.status = status,
            Event::AssistantStart => {
                if let Some(index) = self.assistant
                    && index + 1 == self.entries.len()
                    && self.status.contains("重试")
                {
                    self.entries[index].text.clear();
                    self.entries[index].dirty = true;
                } else {
                    self.assistant = Some(self.entries.len());
                    self.push(Content::Markdown, TEXT, String::new());
                }
            }
            Event::Text(text) => {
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
                self.status = "Running bash".into();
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
    pub fn scroll_up(&mut self, amount: u16) {
        self.selection.clear();
        self.scroll_back = self.scroll_back.saturating_add(amount).min(self.max_scroll);
    }
    pub fn scroll_down(&mut self, amount: u16) {
        self.selection.clear();
        self.scroll_back = self.scroll_back.saturating_sub(amount);
    }
}
