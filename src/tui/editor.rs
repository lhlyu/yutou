use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

struct PasteBlock {
    range: Range<usize>,
    content: String,
}

#[derive(Default)]
pub(super) struct Editor {
    pub text: String,
    pub cursor: usize,
    pub selected: bool,
    pub images: Vec<crate::provider::Image>,
    pastes: Vec<PasteBlock>,
    paste_counter: usize,
}
impl Editor {
    pub fn selected(value: String) -> Self {
        Self {
            cursor: value.chars().count(),
            text: value,
            selected: true,
            ..Self::default()
        }
    }
    pub fn paste(&mut self, text: &str) {
        let content = clean(&text.replace("\r\n", "\n").replace('\r', "\n"));
        let lines = content.split('\n').count();
        let chars = content.chars().count();
        if lines <= 10 && chars <= 1000 {
            self.insert(&content);
            return;
        }
        self.replace_selection();
        self.paste_counter += 1;
        let detail = if lines > 10 {
            format!("{lines}行")
        } else {
            format!("{chars}字")
        };
        let marker = format!("[粘贴 #{} · {detail}]", self.paste_counter);
        let start = self.cursor;
        self.insert(&marker);
        self.pastes.push(PasteBlock {
            range: start..self.cursor,
            content,
        });
        self.pastes.sort_by_key(|paste| paste.range.start);
    }
    pub fn wrapped(&self, width: usize, cursor_only: bool) -> Vec<String> {
        let end = if cursor_only {
            self.cursor
        } else {
            self.text.chars().count()
        };
        let text = &self.text[..self.byte_index(end)];
        if self.pastes.is_empty() {
            return wrap(text, width);
        }
        let mut lines = vec![String::new()];
        let mut position = 0;
        let mut column = 0;
        let mut graphemes = text.graphemes(true);
        while let Some(grapheme) = graphemes.next() {
            let mut segment = grapheme.to_owned();
            if let Some(paste) = self
                .pastes
                .iter()
                .find(|paste| paste.range.start == position && paste.range.end <= end)
            {
                segment = self.text
                    [self.byte_index(paste.range.start)..self.byte_index(paste.range.end)]
                    .to_owned();
                for _ in 1..segment.graphemes(true).count() {
                    graphemes.next();
                }
            }
            position += segment.chars().count();
            if segment == "\n" {
                lines.push(String::new());
                column = 0;
                continue;
            }
            if column > 0 && column + segment.width() > width {
                lines.push(String::new());
                column = 0;
            }
            if segment.width() > width {
                let parts = wrap(&segment, width);
                for (index, part) in parts.into_iter().enumerate() {
                    if index > 0 {
                        lines.push(String::new());
                    }
                    if let Some(last) = lines.last_mut() {
                        *last = part;
                    }
                }
                column = lines.last().map(|l| l.width()).unwrap_or(0);
            } else {
                column += segment.width();
                if let Some(last) = lines.last_mut() {
                    last.push_str(&segment);
                }
            }
        }
        lines
    }
    pub fn has_pastes(&self) -> bool {
        !self.pastes.is_empty()
    }
    pub fn expanded_text(&self) -> String {
        let mut text = String::new();
        let mut start = 0;
        for paste in &self.pastes {
            let from = self.byte_index(paste.range.start);
            text.push_str(&self.text[start..from]);
            text.push_str(&paste.content);
            start = self.byte_index(paste.range.end);
        }
        text.push_str(&self.text[start..]);
        text
    }
    pub fn take_text(&mut self) -> String {
        let text = if self.pastes.is_empty() {
            std::mem::take(&mut self.text)
        } else {
            self.expanded_text()
        };
        self.clear_text();
        text
    }
    fn expand_pastes(&mut self) {
        if self.pastes.is_empty() {
            return;
        }
        let text = self.expanded_text();
        let mut cursor = self.cursor;
        for paste in &self.pastes {
            if paste.range.end <= self.cursor {
                cursor = cursor - paste.range.len() + paste.content.chars().count();
            }
        }
        self.clear_text();
        self.text = text;
        self.cursor = cursor;
    }
    fn clear_text(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selected = false;
        self.pastes.clear();
        self.paste_counter = 0;
    }
    fn replace_selection(&mut self) {
        if self.selected {
            self.clear_text();
        }
    }
    fn byte_index(&self, position: usize) -> usize {
        self.text
            .char_indices()
            .nth(position)
            .map_or(self.text.len(), |(index, _)| index)
    }
    fn previous_position(&self) -> usize {
        if let Some(paste) = self
            .pastes
            .iter()
            .find(|paste| paste.range.start < self.cursor && self.cursor <= paste.range.end)
        {
            return paste.range.start;
        }
        self.cursor.saturating_sub(
            self.text[..self.byte_index(self.cursor)]
                .graphemes(true)
                .next_back()
                .map_or(0, |text| text.chars().count()),
        )
    }
    fn next_position(&self) -> usize {
        if let Some(paste) = self
            .pastes
            .iter()
            .find(|paste| paste.range.start <= self.cursor && self.cursor < paste.range.end)
        {
            return paste.range.end;
        }
        self.cursor
            + self.text[self.byte_index(self.cursor)..]
                .graphemes(true)
                .next()
                .map_or(0, |text| text.chars().count())
    }
    fn delete(&mut self, range: Range<usize>) {
        let from = self.byte_index(range.start);
        let to = self.byte_index(range.end);
        self.text.replace_range(from..to, "");
        self.pastes.retain_mut(|paste| {
            if paste.range.end <= range.start {
                true
            } else if paste.range.start >= range.end {
                paste.range.start -= range.len();
                paste.range.end -= range.len();
                true
            } else {
                false
            }
        });
        self.cursor = range.start;
    }
    pub fn insert(&mut self, text: &str) {
        self.replace_selection();
        let count = text.chars().count();
        let index = self.byte_index(self.cursor);
        self.text.insert_str(index, text);
        for paste in &mut self.pastes {
            if paste.range.start >= self.cursor {
                paste.range.start += count;
                paste.range.end += count;
            }
        }
        self.cursor += count;
    }
    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('a') if ctrl => {
                self.selected = true;
                self.cursor = self.text.chars().count();
            }
            KeyCode::Char('u') if ctrl => {
                self.images.clear();
                self.clear_text();
            }
            KeyCode::F(2) => self.expand_pastes(),
            KeyCode::Char(ch) if !ctrl => self.insert(&ch.to_string()),
            KeyCode::Left => {
                self.selected = false;
                self.cursor = self.previous_position();
            }
            KeyCode::Right => {
                self.selected = false;
                self.cursor = self.next_position();
            }
            KeyCode::Home => {
                self.selected = false;
                self.cursor = 0;
            }
            KeyCode::End => {
                self.selected = false;
                self.cursor = self.text.chars().count();
            }
            KeyCode::Backspace | KeyCode::Delete if self.selected => self.clear_text(),
            KeyCode::Backspace if self.text.is_empty() && !self.images.is_empty() => {
                self.images.pop();
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.delete(self.previous_position()..self.cursor);
            }
            KeyCode::Delete => self.delete(self.cursor..self.next_position()),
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
    for grapheme in clean(text).graphemes(true) {
        if grapheme == "\n" {
            lines.push(String::new());
            col = 0;
            continue;
        }
        let w = grapheme.width();
        if col + w > width && col > 0 {
            lines.push(String::new());
            col = 0;
        }
        if let Some(last) = lines.last_mut() {
            last.push_str(grapheme);
        }
        col += w;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_and_terminal_paste_normalize_newlines_and_filter_controls() {
        let mut editor = Editor::selected("old".into());
        editor.paste("a\r\nb\rc\x1b[2J\t中");
        assert_eq!(editor.text, "a\nb\nc[2J    中");
        assert_eq!(editor.cursor, editor.text.chars().count());
    }

    #[test]
    fn short_pastes_stay_literal_and_large_pastes_use_line_or_character_markers() {
        let ten_lines = (0..10)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        for text in ["short".into(), "中".repeat(1000), ten_lines] {
            let mut editor = Editor::default();
            editor.paste(&text);
            assert_eq!(editor.text, text);
            assert!(!editor.has_pastes());
        }
        for (text, marker) in [
            ("中".repeat(1001), "[粘贴 #1 · 1001字]"),
            (
                (0..11)
                    .map(|line| format!("line {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
                "[粘贴 #1 · 11行]",
            ),
        ] {
            let mut editor = Editor::default();
            editor.paste(&text);
            assert_eq!(editor.text, marker);
            assert_eq!(editor.expanded_text(), text);
            assert_eq!(editor.take_text(), text);
            assert!(editor.text.is_empty());
            assert!(!editor.has_pastes());
        }
    }

    #[test]
    fn folded_pastes_expand_in_order_after_insertions_and_marker_deletions() {
        let first = "first\n".repeat(12);
        let second = "second".repeat(200);
        let mut editor = Editor::default();
        editor.insert("before ");
        editor.paste(&first);
        editor.insert(" between ");
        editor.paste(&second);
        editor.insert(" after");
        editor.key(KeyCode::Home.into());
        editor.insert("prefix ");
        assert_eq!(
            editor.expanded_text(),
            format!("prefix before {first} between {second} after")
        );
        editor.key(KeyCode::End.into());
        for _ in 0..6 {
            editor.key(KeyCode::Left.into());
        }
        editor.key(KeyCode::Backspace.into());
        assert_eq!(
            editor.expanded_text(),
            format!("prefix before {first} between  after")
        );
        editor.key(KeyCode::Home.into());
        for _ in 0..14 {
            editor.key(KeyCode::Right.into());
        }
        editor.key(KeyCode::Delete.into());
        assert_eq!(editor.expanded_text(), "prefix before  between  after");
        assert!(!editor.has_pastes());
    }

    #[test]
    fn paste_markers_are_atomic_and_f2_expands_them_without_changing_the_text() {
        let mut editor = Editor::default();
        let content = "中文👩‍💻\n".repeat(12);
        editor.paste(&content);
        let end = editor.cursor;
        editor.key(KeyCode::Left.into());
        assert_eq!(editor.cursor, 0);
        editor.key(KeyCode::Right.into());
        assert_eq!(editor.cursor, end);
        editor.insert(" trailing");
        editor.key(KeyCode::F(2).into());
        assert_eq!(editor.text, format!("{content} trailing"));
        assert_eq!(editor.cursor, editor.text.chars().count());
        assert!(!editor.has_pastes());
        assert_eq!(editor.take_text(), format!("{content} trailing"));
    }

    #[test]
    fn marker_lookalikes_are_literal_and_clear_does_not_leave_stale_content() {
        let literal = "[粘贴 #1 · 1001字]";
        let mut editor = Editor::default();
        editor.insert(literal);
        editor.paste(&"a".repeat(1001));
        assert_eq!(
            editor.expanded_text(),
            format!("{literal}{}", "a".repeat(1001))
        );
        editor.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        editor.insert("replaced");
        assert_eq!(editor.take_text(), "replaced");
        editor.paste(&"b".repeat(1001));
        editor.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        editor.insert(literal);
        assert_eq!(editor.take_text(), literal);
    }

    #[test]
    fn cursor_and_deletion_preserve_combining_characters_and_zwj_emoji() {
        let mut editor = Editor::default();
        editor.insert("e\u{301}👩‍💻");
        editor.key(KeyCode::Left.into());
        assert_eq!(editor.cursor, 2);
        editor.key(KeyCode::Delete.into());
        assert_eq!(editor.text, "e\u{301}");
        editor.key(KeyCode::Backspace.into());
        assert_eq!(editor.text, "");
        assert_eq!(wrap("ab👩‍💻cd", 4), ["ab👩‍💻", "cd"]);
    }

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
