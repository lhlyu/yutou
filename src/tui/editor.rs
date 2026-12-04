use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Default)]
pub(super) struct Editor {
    pub text: String,
    pub cursor: usize,
    pub selected: bool,
}
impl Editor {
    pub fn selected(value: String) -> Self {
        Self {
            cursor: value.chars().count(),
            text: value,
            selected: true,
        }
    }
    pub fn insert(&mut self, text: &str) {
        if self.selected {
            self.text.clear();
            self.cursor = 0;
            self.selected = false;
        }
        let index = self
            .text
            .char_indices()
            .nth(self.cursor)
            .map_or(self.text.len(), |(i, _)| i);
        self.text.insert_str(index, text);
        self.cursor += text.chars().count();
    }
    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('a') if ctrl => {
                self.selected = true;
                self.cursor = self.text.chars().count();
            }
            KeyCode::Char('u') if ctrl => {
                self.text.clear();
                self.cursor = 0;
                self.selected = false;
            }
            KeyCode::Char(ch) if !ctrl => self.insert(&ch.to_string()),
            KeyCode::Left => {
                self.selected = false;
                self.cursor = self.cursor.saturating_sub(1);
            }
            KeyCode::Right => {
                self.selected = false;
                self.cursor = (self.cursor + 1).min(self.text.chars().count());
            }
            KeyCode::Home => {
                self.selected = false;
                self.cursor = 0;
            }
            KeyCode::End => {
                self.selected = false;
                self.cursor = self.text.chars().count();
            }
            KeyCode::Backspace | KeyCode::Delete if self.selected => {
                self.text.clear();
                self.cursor = 0;
                self.selected = false;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                let start = self.text.char_indices().nth(self.cursor - 1).unwrap().0;
                let end = self
                    .text
                    .char_indices()
                    .nth(self.cursor)
                    .map_or(self.text.len(), |(i, _)| i);
                self.text.replace_range(start..end, "");
                self.cursor -= 1;
            }
            KeyCode::Delete => {
                if let Some((start, ch)) = self.text.char_indices().nth(self.cursor) {
                    self.text.replace_range(start..start + ch.len_utf8(), "");
                }
            }
            _ => {}
        }
    }
}

pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('\t', "    ")
}

pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut col = 0;
    for ch in clean(text).chars() {
        let w = ch.width().unwrap_or(0);
        if ch == '\n' {
            lines.push(String::new());
            col = 0;
            continue;
        }
        if col + w > width {
            lines.push(String::new());
            col = 0;
        }
        lines.last_mut().unwrap().push(ch);
        col += w;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_fields_replace_and_unicode_edits_preserve_character_boundaries() {
        let mut editor = Editor::selected("old model".into());
        editor.insert("你好🦀");
        assert_eq!(editor.text, "你好🦀");
        editor.key(KeyCode::Left.into());
        editor.key(KeyCode::Backspace.into());
        assert_eq!(editor.text, "你🦀");
        editor.key(KeyCode::Delete.into());
        assert_eq!(editor.text, "你");
        editor.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        editor.key(KeyCode::Backspace.into());
        assert_eq!((editor.text.as_str(), editor.cursor), ("", 0));
    }
}
