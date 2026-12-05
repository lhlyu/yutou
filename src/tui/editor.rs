use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::provider::Image;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Reference {
    pub range: Range<usize>,
    pub query: String,
}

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
    preferred_column: Option<usize>,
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
        self.cursor = start + marker.chars().count();
        self.blocks.push(InlineBlock {
            range: start..self.cursor,
            content,
        });
        self.blocks.sort_by_key(|block| block.range.start);
    }
    pub fn reference(&self) -> Option<Reference> {
        if self.selected {
            return None;
        }
        let chars: Vec<_> = self.text.chars().collect();
        let mut start = self.cursor;
        while start > 0 {
            start -= 1;
            if chars[start] == '@' && (start == 0 || chars[start - 1].is_whitespace()) {
                let quoted = chars.get(start + 1) == Some(&'"');
                let content_start = start + 1 + usize::from(quoted);
                if self.cursor < content_start {
                    return None;
                }
                let mut end = content_start;
                while end < chars.len()
                    && if quoted {
                        chars[end] != '"' && chars[end] != '\n'
                    } else {
                        !chars[end].is_whitespace()
                    }
                {
                    end += 1;
                }
                if self.cursor > end {
                    return None;
                }
                let token_end = end + usize::from(quoted && chars.get(end) == Some(&'"'));
                if self
                    .blocks
                    .iter()
                    .any(|block| block.range.start < token_end && block.range.end > start)
                {
                    return None;
                }
                return Some(Reference {
                    range: start..token_end,
                    query: chars[content_start..self.cursor].iter().collect(),
                });
            }
            if chars[start] == '\n' {
                break;
            }
        }
        None
    }
    pub fn complete_reference(&mut self, reference: &Reference, path: &str, directory: bool) {
        self.delete(reference.range.clone());
        let quoted = path.chars().any(char::is_whitespace);
        if quoted {
            self.insert(&format!("@\"{path}\""));
        } else {
            self.insert(&format!("@{path}"));
        }
        if directory {
            if quoted {
                self.cursor -= 1;
            }
        } else if self.text[self.byte_index(self.cursor)..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
        {
            self.cursor = self.next_position();
        } else {
            self.insert(" ");
        }
    }
    pub fn image_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|block| matches!(block.content, InlineContent::Image(_)))
            .count()
    }
    fn segments(&self) -> impl Iterator<Item = &str> {
        let mut offset = 0;
        let mut blocks = self
            .blocks
            .iter()
            .map(|block| self.byte_index(block.range.start)..self.byte_index(block.range.end))
            .peekable();
        std::iter::from_fn(move || {
            if offset == self.text.len() {
                return None;
            }
            let end = match blocks.peek() {
                Some(range) if range.start == offset => {
                    let end = range.end;
                    blocks.next();
                    end
                }
                next => {
                    let limit = next.map_or(self.text.len(), |range| range.start);
                    offset
                        + self.text[offset..limit]
                            .graphemes(true)
                            .next()
                            .unwrap()
                            .len()
                }
            };
            let segment = &self.text[offset..end];
            offset = end;
            Some(segment)
        })
    }
    fn positions(&self) -> impl Iterator<Item = usize> {
        std::iter::once(0).chain(self.segments().scan(0, |position, segment| {
            *position += segment.chars().count();
            Some(*position)
        }))
    }
    fn normalize_cursor(&mut self) {
        let cursor = self
            .positions()
            .find(|position| *position >= self.cursor)
            .unwrap();
        self.cursor = cursor;
    }
    pub fn layout(&self, width: usize) -> EditorLayout {
        let mut layout = EditorLayout {
            lines: vec![String::new()],
            stops: vec![(0, 0, 0)],
        };
        let mut position = 0;
        let mut column = 0;
        for segment in self.segments() {
            if segment == "\n" {
                layout.lines.push(String::new());
                column = 0;
            } else {
                if column > 0 && column + segment.width() > width {
                    layout.lines.push(String::new());
                    column = 0;
                    *layout.stops.last_mut().unwrap() = (position, layout.lines.len() - 1, 0);
                }
                for part in segment.graphemes(true) {
                    if column > 0 && column + part.width() > width {
                        layout.lines.push(String::new());
                        column = 0;
                    }
                    layout.lines.last_mut().unwrap().push_str(part);
                    column += part.width();
                }
            }
            position += segment.chars().count();
            layout
                .stops
                .push((position, layout.lines.len() - 1, column));
        }
        layout
    }
    pub fn move_vertical(&mut self, down: bool, width: usize) {
        self.selected = false;
        let layout = self.layout(width);
        let (row, column) = layout.cursor(self.cursor);
        let target_column = *self.preferred_column.get_or_insert(column);
        // Folded blocks can span rows without an editable position inside them.
        let target_row = layout
            .stops
            .iter()
            .map(|(_, row, _)| *row)
            .filter(|candidate| {
                if down {
                    *candidate > row
                } else {
                    *candidate < row
                }
            })
            .min_by_key(|candidate| candidate.abs_diff(row));
        let Some(target_row) = target_row else {
            return;
        };
        if let Some(&(position, _, _)) = layout
            .stops
            .iter()
            .filter(|(_, row, _)| *row == target_row)
            .min_by_key(|(_, _, column)| column.abs_diff(target_column))
        {
            self.cursor = position;
        }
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
        self.normalize_cursor();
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
        self.preferred_column = None;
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
        self.positions()
            .take_while(|position| *position < self.cursor)
            .last()
            .unwrap_or(0)
    }
    fn next_position(&self) -> usize {
        self.positions()
            .find(|position| *position > self.cursor)
            .unwrap_or(self.cursor)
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
        self.normalize_cursor();
    }
    pub fn insert(&mut self, text: &str) {
        self.preferred_column = None;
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
        self.normalize_cursor();
    }
    pub fn key(&mut self, key: KeyEvent) {
        self.preferred_column = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('a') if ctrl => {
                self.selected = false;
                self.cursor = self.text[..self.byte_index(self.cursor)]
                    .rfind('\n')
                    .map_or(0, |index| self.text[..=index].chars().count());
            }
            KeyCode::Char('e') if ctrl => {
                self.selected = false;
                self.cursor += self.text[self.byte_index(self.cursor)..]
                    .chars()
                    .take_while(|ch| *ch != '\n')
                    .count();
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

pub(super) struct EditorLayout {
    pub lines: Vec<String>,
    stops: Vec<(usize, usize, usize)>,
}

impl EditorLayout {
    pub fn cursor(&self, position: usize) -> (usize, usize) {
        let &(_, row, column) = self
            .stops
            .iter()
            .find(|(index, _, _)| *index == position)
            .unwrap();
        (row, column)
    }
}

pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>()
        .replace('\t', "    ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composing_clusters_and_editing_next_to_inline_blocks_keeps_the_cursor_renderable() {
        let mut editor = Editor::default();
        editor.insert("👩💻");
        editor.key(KeyCode::Left.into());
        editor.insert("\u{200d}");
        assert_eq!(editor.text, "👩‍💻");
        assert_eq!(editor.layout(20).cursor(editor.cursor), (0, 2));
        editor.key(KeyCode::Backspace.into());
        assert!(editor.text.is_empty());

        editor.insert("a\n\u{301}b");
        editor.cursor = 2;
        editor.key(KeyCode::Backspace.into());
        assert_eq!(editor.text, "a\u{301}b");
        assert_eq!(editor.layout(20).cursor(editor.cursor), (0, 1));

        editor = Editor::default();
        editor.paste_image(Image::png(b"image"));
        editor.insert("\u{301}tail");
        editor.layout(20).cursor(editor.cursor);
        editor.key(KeyCode::Home.into());
        editor.key(KeyCode::Right.into());
        assert_eq!(editor.cursor, "[图片 #1]".chars().count());
        editor.layout(20).cursor(editor.cursor);
        assert_eq!(editor.image_count(), 1);
    }

    #[test]
    fn completion_reuses_existing_separators_without_splitting_graphemes() {
        for separator in [" ", "\n", " \u{301}"] {
            let mut editor = Editor::default();
            editor.insert(&format!("@cl{separator}suffix"));
            editor.cursor = 3;
            let reference = editor.reference().unwrap();
            editor.complete_reference(&reference, "client.rs", false);
            assert_eq!(editor.text, format!("@client.rs{separator}suffix"));
            assert!(editor.reference().is_none());
            editor.layout(40).cursor(editor.cursor);
        }
    }

    #[test]
    fn file_reference_only_targets_the_active_token_and_preserves_inline_blocks() {
        let mut editor = Editor::default();
        editor.insert("检查 @cliOLD 后面 ");
        let pasted = "@hidden\n".repeat(20);
        editor.paste(&pasted);
        editor.paste_image(Image::png(b"fixture"));
        editor.cursor = "检查 @cli".chars().count();
        let reference = editor.reference().unwrap();
        assert_eq!(reference.query, "cli");
        editor.complete_reference(&reference, "src/中文 文件.rs", false);
        assert!(editor.text.starts_with("检查 @\"src/中文 文件.rs\" 后面 "));
        let (text, images) = editor.take_content();
        assert_eq!(text, format!("检查 @\"src/中文 文件.rs\" 后面 {pasted}"));
        assert_eq!(images.len(), 1);
    }

    #[test]
    fn file_references_handle_quotes_multiple_tokens_and_email_boundaries() {
        let mut editor = Editor::default();
        for text in [
            "mail@example.com",
            "@first done",
            "@\"quoted file\"",
            "prefix@file",
        ] {
            editor = Editor::default();
            editor.insert(text);
            assert!(editor.reference().is_none(), "{text}");
        }
        editor.insert(" @one @two");
        assert_eq!(editor.reference().unwrap().query, "two");
        editor = Editor::default();
        editor.insert("@\"中文 目录/文");
        assert_eq!(editor.reference().unwrap().query, "中文 目录/文");
        editor = Editor::default();
        editor.insert("@");
        editor.paste(&"folded\n".repeat(20));
        assert!(editor.reference().is_none());
    }

    #[test]
    fn control_a_and_e_move_to_line_boundaries_without_selecting_or_deleting() {
        let mut editor = Editor::selected("first\n中文👩‍💻 last\nend".into());
        editor.cursor = "first\n中文👩‍💻".chars().count();
        editor.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert_eq!(editor.cursor, 6);
        assert!(!editor.selected);
        editor.insert("X");
        editor.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert_eq!(editor.cursor, "first\nX中文👩‍💻 last".chars().count());
        editor.insert("Y");
        assert_eq!(editor.text, "first\nX中文👩‍💻 lastY\nend");
    }

    #[test]
    fn vertical_movement_preserves_column_across_short_and_empty_lines() {
        let mut editor = Editor::default();
        editor.insert("abcdef\nx\n\nabcdef");
        editor.key(KeyCode::Home.into());
        for _ in 0..4 {
            editor.key(KeyCode::Right.into());
        }
        for position in [8, 9, 14] {
            editor.move_vertical(true, 20);
            assert_eq!(editor.cursor, position);
        }
        for position in [9, 8, 4] {
            editor.move_vertical(false, 20);
            assert_eq!(editor.cursor, position);
        }
        editor.move_vertical(false, 20);
        assert_eq!(editor.cursor, 4);
        editor.key(KeyCode::Left.into());
        editor.move_vertical(true, 20);
        editor.move_vertical(true, 20);
        editor.move_vertical(true, 20);
        assert_eq!(editor.cursor, 13);
    }

    #[test]
    fn vertical_movement_uses_wrapped_rows_and_unicode_display_columns() {
        let mut editor = Editor::default();
        editor.insert("ab中👩‍💻cdef");
        let layout = editor.layout(6);
        assert_eq!(layout.lines, ["ab中👩‍💻", "cdef"]);
        assert_eq!(layout.cursor(6), (1, 0));
        editor.cursor = 3;
        editor.move_vertical(true, 6);
        assert_eq!(editor.cursor, 10);
        editor.move_vertical(false, 6);
        assert_eq!(editor.cursor, 3);

        editor = Editor::default();
        editor.insert("e\u{301}中\nabc");
        editor.cursor = 2;
        editor.move_vertical(true, 10);
        assert_eq!(editor.cursor, 5);
        editor.move_vertical(false, 10);
        assert_eq!(editor.cursor, 2);
    }

    #[test]
    fn vertical_movement_keeps_inline_blocks_atomic() {
        let mut editor = Editor::default();
        editor.insert("before\n");
        editor.paste_image(Image::png(b"image"));
        let end = editor.cursor;
        editor.insert("\nafter");
        editor.move_vertical(false, 30);
        assert!([7, end].contains(&editor.cursor));
        editor.move_vertical(false, 30);
        assert_eq!(editor.cursor, 5);
        let layout = editor.layout(8);
        assert!(
            layout
                .stops
                .iter()
                .all(|(position, _, _)| *position <= 7 || *position >= end)
        );
    }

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
        editor.selected = true;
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
        for selected in [false, true] {
            editor.paste_image(Image::png(b"clear"));
            if selected {
                editor.selected = true;
            } else {
                editor.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
            }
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
        let mut editor = Editor::default();
        editor.insert("ab👩‍💻cd");
        assert_eq!(editor.layout(4).lines, ["ab👩‍💻", "cd"]);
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
        editor.selected = true;
        editor.key(KeyCode::Backspace.into());
        assert_eq!((editor.text.as_str(), editor.cursor), ("", 0));
    }
}
