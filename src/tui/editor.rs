use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::provider::Image;

enum InlineContent {
    Text(String),
    Image(Image),
}

struct InlineBlock {
    range: Range<usize>,
    content: InlineContent,
}

#[derive(Default)]
pub(super) struct Editor {
    pub text: String,
    pub cursor: usize,
    pub selected: bool,
    blocks: Vec<InlineBlock>,
    paste_counter: usize,
    image_counter: usize,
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
        self.insert_block(&marker, InlineContent::Text(content));
    }
    pub fn paste_image(&mut self, image: Image) {
        self.replace_selection();
        self.image_counter += 1;
        let marker = format!("[图片 #{}]", self.image_counter);
        self.insert_block(&marker, InlineContent::Image(image));
    }
    fn insert_block(&mut self, marker: &str, content: InlineContent) {
        let start = self.cursor;
        self.insert(marker);
        self.blocks.push(InlineBlock {
            range: start..self.cursor,
            content,
        });
        self.blocks.sort_by_key(|block| block.range.start);
    }
    pub fn image_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|block| matches!(block.content, InlineContent::Image(_)))
            .count()
    }
    pub fn wrapped(&self, width: usize, cursor_only: bool) -> Vec<String> {
        let end = if cursor_only {
            self.cursor
        } else {
            self.text.chars().count()
        };
        let text = &self.text[..self.byte_index(end)];
        if self.blocks.is_empty() {
            return wrap(text, width);
        }
        let mut lines = vec![String::new()];
        let mut position = 0;
        let mut column = 0;
        let mut graphemes = text.graphemes(true);
        while let Some(grapheme) = graphemes.next() {
            let mut segment = grapheme.to_owned();
            if let Some(block) = self
                .blocks
                .iter()
                .find(|block| block.range.start == position && block.range.end <= end)
            {
                segment = self.text
                    [self.byte_index(block.range.start)..self.byte_index(block.range.end)]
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
                    *lines.last_mut().unwrap() = part;
                }
                column = lines.last().unwrap().width();
            } else {
                column += segment.width();
                lines.last_mut().unwrap().push_str(&segment);
            }
        }
        lines
    }
    pub fn has_pastes(&self) -> bool {
        self.blocks
            .iter()
            .any(|block| matches!(block.content, InlineContent::Text(_)))
    }
    pub fn expanded_text(&self) -> String {
        let mut text = String::new();
        let mut start = 0;
        for block in &self.blocks {
            let from = self.byte_index(block.range.start);
            text.push_str(&self.text[start..from]);
            if let InlineContent::Text(content) = &block.content {
                text.push_str(content);
            }
            start = self.byte_index(block.range.end);
        }
        text.push_str(&self.text[start..]);
        text
    }
    pub fn take_content(&mut self) -> (String, Vec<Image>) {
        let text = self.expanded_text();
        let images = std::mem::take(&mut self.blocks)
            .into_iter()
            .filter_map(|block| match block.content {
                InlineContent::Image(image) => Some(image),
                InlineContent::Text(_) => None,
            })
            .collect();
        self.clear();
        (text, images)
    }
    fn expand_pastes(&mut self) {
        if !self.has_pastes() {
            return;
        }
        let mut text = String::new();
        let mut cursor = self.cursor;
        let mut start = 0;
        for block in std::mem::take(&mut self.blocks) {
            let from = self.byte_index(block.range.start);
            let to = self.byte_index(block.range.end);
            text.push_str(&self.text[start..from]);
            match block.content {
                InlineContent::Text(content) => {
                    if block.range.end <= self.cursor {
                        cursor = cursor - block.range.len() + content.chars().count();
                    }
                    text.push_str(&content);
                }
                InlineContent::Image(image) => {
                    let position = text.chars().count();
                    text.push_str(&self.text[from..to]);
                    self.blocks.push(InlineBlock {
                        range: position..position + block.range.len(),
                        content: InlineContent::Image(image),
                    });
                }
            }
            start = to;
        }
        text.push_str(&self.text[start..]);
        self.text = text;
        self.cursor = cursor;
        self.selected = false;
        self.paste_counter = 0;
    }
    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selected = false;
        self.blocks.clear();
        self.paste_counter = 0;
        self.image_counter = 0;
    }
    fn replace_selection(&mut self) {
        if self.selected {
            self.clear();
        }
    }
    fn byte_index(&self, position: usize) -> usize {
        self.text
            .char_indices()
            .nth(position)
            .map_or(self.text.len(), |(index, _)| index)
    }
    fn previous_position(&self) -> usize {
        if let Some(block) = self
            .blocks
            .iter()
            .find(|block| block.range.start < self.cursor && self.cursor <= block.range.end)
        {
            return block.range.start;
        }
        self.cursor.saturating_sub(
            self.text[..self.byte_index(self.cursor)]
                .graphemes(true)
                .next_back()
                .map_or(0, |text| text.chars().count()),
        )
    }
    fn next_position(&self) -> usize {
        if let Some(block) = self
            .blocks
            .iter()
            .find(|block| block.range.start <= self.cursor && self.cursor < block.range.end)
        {
            return block.range.end;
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
        self.blocks.retain_mut(|block| {
            if block.range.end <= range.start {
                true
            } else if block.range.start >= range.end {
                block.range.start -= range.len();
                block.range.end -= range.len();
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
        for block in &mut self.blocks {
            if block.range.start >= self.cursor {
                block.range.start += count;
                block.range.end += count;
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
            KeyCode::Char('u') if ctrl => self.clear(),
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
            KeyCode::Backspace | KeyCode::Delete if self.selected => self.clear(),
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
            assert_eq!(editor.take_content().0, text);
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
        assert_eq!(editor.take_content().0, format!("{content} trailing"));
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
        assert_eq!(editor.take_content().0, "replaced");
        editor.paste(&"b".repeat(1001));
        editor.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        editor.insert(literal);
        assert_eq!(editor.take_content().0, literal);
    }

    #[test]
    fn image_placeholders_are_atomic_and_keep_image_data_out_of_the_text() {
        let first = Image::png(b"first-image");
        let second = Image::png(b"second-image");
        let expected = [first.data.clone(), second.data.clone()];
        let mut editor = Editor::default();
        editor.insert("分析 ");
        editor.paste_image(first);
        let end = editor.cursor;
        editor.key(KeyCode::Left.into());
        assert_eq!(editor.cursor, 3);
        editor.key(KeyCode::Right.into());
        assert_eq!(editor.cursor, end);
        editor.insert(" 与 ");
        editor.paste_image(second);
        editor.insert("[图片 #3]");
        assert_eq!(editor.image_count(), 2);
        assert!(editor.text.contains("[图片 #1]"));
        assert!(editor.text.contains("[图片 #2]"));
        let (text, images) = editor.take_content();
        assert_eq!(text, "分析  与 [图片 #3]");
        assert_eq!(
            images.iter().map(|image| &image.data).collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
        assert!(editor.text.is_empty());
        assert_eq!(editor.image_count(), 0);
        editor.paste_image(Image::png(b"image-only"));
        let (text, images) = editor.take_content();
        assert!(text.is_empty());
        assert_eq!(images.len(), 1);
    }

    #[test]
    fn deleting_or_replacing_image_markers_removes_the_attachments() {
        let mut editor = Editor::default();
        editor.insert("before ");
        editor.paste_image(Image::png(b"delete"));
        editor.insert(" after");
        editor.key(KeyCode::Home.into());
        for _ in 0..7 {
            editor.key(KeyCode::Right.into());
        }
        editor.key(KeyCode::Delete.into());
        assert_eq!(editor.text, "before  after");
        assert_eq!(editor.image_count(), 0);
        for key in [
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        ] {
            editor.paste_image(Image::png(b"clear"));
            editor.key(key);
            editor.insert("replacement");
            assert_eq!(editor.image_count(), 0);
        }
        editor.paste_image(Image::png(b"backspace"));
        editor.key(KeyCode::Backspace.into());
        assert_eq!(editor.image_count(), 0);
    }

    #[test]
    fn expanding_text_pastes_preserves_image_markers_and_cursor_positions() {
        let first = "中文👩‍💻\n".repeat(12);
        let second = "\n".repeat(11);
        let mut editor = Editor::default();
        editor.paste(&first);
        editor.paste_image(Image::png(b"keep"));
        editor.paste(&second);
        editor.insert(" after");
        editor.key(KeyCode::Home.into());
        editor.key(KeyCode::Right.into());
        editor.key(KeyCode::Right.into());
        editor.key(KeyCode::F(2).into());
        assert_eq!(editor.text, format!("{first}[图片 #1]{second} after"));
        assert_eq!(
            editor.cursor,
            first.chars().count() + "[图片 #1]".chars().count()
        );
        assert_eq!(editor.image_count(), 1);
        assert!(!editor.has_pastes());
        editor.key(KeyCode::Backspace.into());
        let (text, images) = editor.take_content();
        assert_eq!(text, format!("{first}{second} after"));
        assert!(images.is_empty());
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
