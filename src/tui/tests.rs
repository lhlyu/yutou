use super::*;
use super::{
    render::draw,
    state::{Content, Ui},
};
use crate::provider::Usage;
use ratatui::style::Modifier;

fn row_text(cells: &[ratatui::buffer::Cell]) -> String {
    let mut text = String::new();
    let mut column = 0;
    // TestBackend retains hidden continuation cells when a wide glyph replaces old text.
    while column < cells.len() {
        let symbol = cells[column].symbol();
        text.push_str(symbol);
        column += unicode_width::UnicodeWidthStr::width(symbol).max(1);
    }
    text
}
#[test]
fn queued_input_is_drained_as_one_message_with_ordered_text_and_images() {
    use crate::provider::Image;

    let mut ui = Ui::new(&[], Usage::default());
    ui.editor.insert("first");
    let first_image = Image::png(b"first-image");
    ui.editor.paste_image(first_image.clone());
    ui.enqueue_input();
    let pasted = "折叠内容\n".repeat(12);
    ui.editor.paste(&pasted);
    let image = Image::png(b"queued-image");
    ui.editor.paste_image(image.clone());
    ui.enqueue_input();
    assert!(ui.editor.text.is_empty());
    assert!(ui.entries.is_empty());
    ui.queue_paused = true;
    assert!(ui.take_pending_message().is_none());
    ui.restore_pending();
    assert!(ui.editor.text.contains("[粘贴 #1"));
    assert_eq!(ui.editor.expanded_text(), pasted);
    assert_eq!(ui.editor.image_count(), 1);
    ui.enqueue_input();
    assert_eq!(ui.pending.len(), 2);
    ui.queue_paused = false;
    let message = ui.take_pending_message().unwrap();
    assert_eq!(
        message.content.as_deref(),
        Some(format!("first\n\n{pasted}").as_str())
    );
    assert_eq!(message.images.len(), 2);
    assert_eq!(message.images[0].data, first_image.data);
    assert_eq!(message.images[1].data, image.data);
    assert!(ui.pending.is_empty());
    assert!(ui.take_pending_message().is_none());

    ui.editor.insert(" \n ");
    ui.enqueue_input();
    assert!(ui.pending.is_empty());
    ui.editor.paste_image(image);
    ui.enqueue_input();
    assert_eq!(ui.take_pending_message().unwrap().images.len(), 1);
}

#[test]
fn cancelling_selected_pending_input_excludes_its_text_and_attachments() {
    use crate::provider::Image;

    let mut ui = Ui::new(&[], Usage::default());
    for text in ["first", "cancelled", "last"] {
        ui.editor.insert(text);
        if text == "cancelled" {
            ui.editor.paste_image(Image::png(b"cancelled-image"));
        }
        ui.enqueue_input();
    }
    ui.editor.insert("unsent draft");
    ui.start_task();
    ui.select_pending(false);
    assert_eq!(ui.pending_selected, 0);
    ui.select_pending(true);
    ui.cancel_pending();
    assert_eq!(ui.pending.len(), 2);
    assert_eq!(ui.pending_selected, 1);
    assert_eq!(ui.editor.text, "unsent draft");
    assert!(ui.activity.is_some());
    ui.queue_paused = true;
    ui.select_pending(true);
    ui.cancel_pending();
    assert_eq!(ui.pending_selected, 0);
    assert!(ui.queue_paused);
    ui.queue_paused = false;
    let message = ui.take_pending_message().unwrap();
    assert_eq!(message.content.as_deref(), Some("first"));
    assert!(message.images.is_empty());
    assert_eq!(ui.pending_selected, 0);
    ui.cancel_pending();
    ui.select_pending(true);
    assert_eq!(ui.pending_selected, 0);
    ui.enqueue_input();
    ui.cancel_pending();
    assert!(ui.pending.is_empty());
    assert!(ui.take_pending_message().is_none());
}

#[test]
fn retrieving_pending_input_keeps_an_existing_draft_untouched() {
    let mut ui = Ui::new(&[], Usage::default());
    ui.editor.insert("queued");
    ui.enqueue_input();
    ui.editor.insert("draft");
    ui.restore_pending();
    assert_eq!(ui.editor.text, "draft");
    assert_eq!(ui.pending.len(), 1);
    assert!(ui.status.contains("请先清空输入"));
    ui.editor = editor::Editor::default();
    ui.restore_pending();
    assert_eq!(ui.editor.text, "queued");
    assert!(ui.pending.is_empty());
}

#[test]
fn pending_preview_stays_visible_with_multiline_input_and_small_terminals() {
    use ratatui::backend::TestBackend;

    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    for (width, height) in [(100, 24), (24, 9)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut ui = Ui::new(&[], Usage::default());
        ui.editor.insert("queued-first");
        ui.enqueue_input();
        ui.editor.insert("queued-second");
        ui.enqueue_input();
        ui.editor.insert(&["draft"; 12].join("\n"));
        ui.start_task();
        for paused in [false, true] {
            ui.queue_paused = paused;
            draw(&mut terminal, &mut ui, &footer).unwrap();
            let screen = terminal
                .backend()
                .buffer()
                .content
                .chunks(width as usize)
                .map(row_text)
                .collect::<Vec<_>>()
                .join("\n");
            if paused && width == 24 {
                assert!(screen.contains("暂停 2 条 · Enter 继续"), "{screen}");
            } else {
                assert!(screen.contains("待发送 2 条"), "{screen}");
            }
            assert!(screen.contains("queued-first"), "{screen}");
            if width == 100 {
                assert!(screen.contains(if paused {
                    "队列已暂停"
                } else {
                    "任务完成后一起发送"
                }));
                assert!(screen.contains("queued-second"));
            }
            assert!(screen.contains("draft"));
        }
    }
}

#[test]
fn queue_preview_follows_selection_beyond_the_visible_rows() {
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(100, 18)).unwrap();
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let mut ui = Ui::new(&[], Usage::default());
    for index in 1..=5 {
        ui.editor.insert(&format!("queued-{index}"));
        ui.enqueue_input();
    }
    for _ in 0..10 {
        ui.select_pending(true);
    }
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let screen = terminal
        .backend()
        .buffer()
        .content
        .chunks(100)
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(screen.contains("› 5. queued-5"));
    assert!(!screen.contains("queued-1"));
    ui.cancel_pending();
    assert_eq!(ui.pending_selected, 3);
    ui.restore_pending();
    assert_eq!(ui.pending_selected, 2);
    assert_eq!(ui.editor.text, "queued-4");
}

#[test]
fn file_completion_keeps_the_queue_and_its_cancel_buttons_visible() {
    use ratatui::backend::TestBackend;

    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let mut ui = Ui::new(&[], Usage::default());
    for text in ["queued-first", "queued-second"] {
        ui.editor.insert(text);
        ui.enqueue_input();
    }
    ui.editor.insert("@");
    ui.completion.visible = true;
    for (width, height) in [(80, 18), (30, 12)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        draw(&mut terminal, &mut ui, &footer).unwrap();
        let lines = terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(row_text)
            .collect::<Vec<_>>();
        assert!(lines.iter().any(|line| line.contains("@ 文件")));
        for hit in &ui.pending_hits {
            assert!(lines[hit.area.y as usize].contains("[×]"));
            assert!(lines[hit.area.y as usize].contains(if hit.index == 0 {
                "queued-first"
            } else {
                "queued-second"
            }));
        }
        assert_eq!(ui.pending_hits.len(), 2);
        assert_eq!(ui.editor.text, "@");
    }
}

#[test]
fn queue_mouse_selection_cancellation_and_scrolling_leave_the_draft_and_transcript_alone() {
    use crossterm::event::MouseEvent;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let mut ui = Ui::new(&[], Usage::default());
    for text in ["first", "middle", "last"] {
        ui.editor.insert(text);
        ui.enqueue_input();
    }
    ui.editor.insert("unsent draft");
    ui.push(Content::Markdown, TEXT, "history\n".repeat(30));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let mouse = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let row = ui.pending_hits[1].area;
    assert!(ui.pending_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 3, row.y)));
    assert!(ui.pending_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 3, row.y)));
    assert_eq!(ui.pending_selected, 1);
    assert!(ui.pending_mouse(mouse(MouseEventKind::ScrollUp, 3, ui.pending_area.y)));
    assert_eq!(ui.pending_selected, 0);
    assert_eq!(ui.scroll_back, 0);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    // Releasing outside the cancellation control must not cancel a message.
    assert!(ui.pending_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 78, row.y)));
    assert!(ui.pending_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), 3, row.y)));
    assert!(ui.pending_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 3, row.y)));
    assert_eq!(ui.pending.len(), 3);
    assert!(ui.pending_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 78, row.y)));
    assert!(ui.pending_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 78, row.y)));
    assert_eq!(ui.pending.len(), 2);
    assert_eq!(ui.pending[1].text, "last");
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let row = ui.pending_hits[1].area;
    // A keyboard mutation invalidates an in-flight click on the old list.
    assert!(ui.pending_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 78, row.y)));
    ui.cancel_pending();
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(!ui.pending_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 78, row.y)));
    assert_eq!(ui.pending.len(), 1);
    assert_eq!(ui.editor.text, "unsent draft");
    assert_eq!(ui.scroll_back, 0);
}

#[test]
fn streamed_output_keeps_the_history_viewport_fixed_until_scrolling_back_to_the_bottom() {
    use crate::agent::Event;
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let mut ui = Ui::new(&[], Usage::default());
    ui.push(
        Content::Markdown,
        TEXT,
        (0..60)
            .map(|index| format!("history-{index:02}\n\n"))
            .collect(),
    );
    ui.start_task();
    ui.apply(Event::AssistantStart);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    ui.scroll_up(20);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let first = row_text(&terminal.backend().buffer().content[..80]);
    ui.apply(Event::Text("new reply\n\n".repeat(15)));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(row_text(&terminal.backend().buffer().content[..80]), first);
    ui.scroll_down(usize::MAX);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    ui.apply(Event::Text("latest reply".into()));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.scroll_back, 0);
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(row_text)
            .any(|row| row.contains("latest reply"))
    );
}

#[test]
fn small_terminal_dialogs_remain_visible_and_pastes_stay_in_the_active_form() {
    use crate::{config::Config, provider::Image};
    use ratatui::backend::TestBackend;
    let cfg = Config {
        model: "old-model".into(),
        ..Config::default()
    };
    let footer = Footer::new(&cfg, std::path::Path::new("/tmp"));
    let mut ui = Ui::new(&[], Usage::default());
    ui.editor.insert("unsent draft");
    ui.dialog = Some(Dialog::model(&cfg));
    ui.paste(clipboard::Paste::Text("new-model".into()));
    let action = ui
        .dialog
        .as_mut()
        .unwrap()
        .key(KeyCode::Enter.into())
        .unwrap()
        .unwrap();
    assert!(matches!(action, dialog::Action::Model { model, .. } if model == "new-model"));
    ui.paste(clipboard::Paste::Image(Image::png(b"form-image")));
    assert!(ui.dialog.as_ref().unwrap().error.contains("文本"));
    assert_eq!(ui.editor.text, "unsent draft");
    assert_eq!(ui.editor.image_count(), 0);
    let mut terminal = Terminal::new(TestBackend::new(24, 8)).unwrap();
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .chunks(24)
            .map(row_text)
            .any(|row| row.contains("model"))
    );
}

#[test]
fn scrolling_is_bounded_and_keeps_input_fixed() {
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
    let mut ui = Ui::new(&[], Usage::default());
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    ui.editor.text = "draft stays here".into();
    ui.push(
        Content::Markdown,
        TEXT,
        (0..200)
            .map(|i| format!("line-{i:03}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let screen = |terminal: &Terminal<TestBackend>| {
        terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
    };
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let bottom = screen(&terminal);
    assert!(bottom.join("\n").contains("line-199"));
    ui.scroll_up(usize::MAX);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let top = screen(&terminal);
    assert!(top.join("\n").contains("line-000"));
    assert!(!top.join("\n").contains("line-199"));
    assert!(top[0].contains("line-000"));
    assert_eq!(bottom[14], top[14]);
    assert!(top[14].contains("draft stays here"));
    ui.scroll_up(100);
    assert_eq!(ui.scroll_back, ui.max_scroll);
    ui.scroll_down(usize::MAX);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(screen(&terminal).join("\n").contains("line-199"));
    ui.scroll_up(usize::MAX);
    ui.entries.clear();
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.scroll_back, 0);
}

#[test]
fn input_shows_up_to_thirteen_lines_and_scrolls_with_the_cursor() {
    use ratatui::backend::TestBackend;
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    for height in [9, 18, 30] {
        for count in [1, 13, 14, 30] {
            let mut terminal = Terminal::new(TestBackend::new(80, height)).unwrap();
            let mut ui = Ui::new(&[], Usage::default());
            ui.editor.insert(
                &(0..count)
                    .map(|index| format!("draft-line-{index:02}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            draw(&mut terminal, &mut ui, &footer).unwrap();
            let lines: Vec<_> = terminal
                .backend()
                .buffer()
                .content
                .chunks(80)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .collect();
            let visible = count.min(13).min(usize::from(height) - 6);
            let input: Vec<_> = lines
                .iter()
                .filter(|line| line.contains("draft-line-"))
                .collect();
            assert_eq!(input.len(), visible, "height {height}, count {count}");
            for (line, index) in input.iter().zip(count - visible..count) {
                assert!(line.contains(&format!("draft-line-{index:02}")));
            }
            assert!(lines[0].trim().is_empty());
            assert!(lines[usize::from(height) - 2].contains("/tmp"));
        }
    }
}

#[test]
fn task_activity_animates_reports_silence_and_clears_after_completion() {
    use crate::agent::Event;
    use ratatui::backend::TestBackend;
    use std::time::Duration;

    let mut ui = Ui::new(&[], Usage::default());
    assert!(ui.activity_line(Instant::now()).is_none());
    ui.start_task();
    let started = ui.activity.as_ref().unwrap().started;
    let first = ui.activity_line(started).unwrap();
    assert!(first.contains("等待模型响应"));
    assert!(first.contains("0s"));
    assert_ne!(
        first,
        ui.activity_line(started + Duration::from_millis(100))
            .unwrap()
    );
    let waiting = ui.activity_line(started + Duration::from_secs(60)).unwrap();
    assert!(waiting.contains("60s 未收到新内容"));
    assert!(waiting.contains("Esc 停止"));

    for (event, stage) in [
        (Event::Status("模型正在思考".into()), "模型正在思考"),
        (Event::Status("正在生成工具命令".into()), "正在生成工具命令"),
        (Event::ToolStart("sleep 30".into()), "正在执行命令"),
        (Event::Text("结果".into()), "正在回复"),
    ] {
        ui.apply(event);
        let activity = ui.activity_line(Instant::now()).unwrap();
        assert!(activity.contains(stage));
        assert!(!activity.contains("未收到新内容"));
    }
    ui.apply(Event::Status("模型正在思考".into()));
    ui.status = "已复制选中内容".into();
    let activity = ui.activity_line(Instant::now()).unwrap();
    assert!(activity.contains("模型正在思考"));
    assert!(!activity.contains("已复制选中内容"));
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    for height in [9, 18, 30] {
        let mut terminal = Terminal::new(TestBackend::new(80, height)).unwrap();
        ui.editor.text = "draft\n".repeat(20);
        ui.editor.cursor = ui.editor.text.chars().count();
        draw(&mut terminal, &mut ui, &footer).unwrap();
        let screen: Vec<_> = terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect();
        let input_height = 15usize.min(usize::from(height) - 4);
        let title_row = usize::from(height) - 2 - input_height;
        let title = screen[title_row].replace([' ', '─'], "");
        assert!(screen[title_row].starts_with("─── "));
        assert!(screen[title_row].ends_with('─'));
        for line in &screen[title_row + 1..usize::from(height) - 3] {
            assert!(line.starts_with(' ') && line.ends_with(' '));
        }
        assert!(title.contains("模型正在思考"));
        assert!(title.contains("Esc停止"));
        let visible = screen.join("\n").replace([' ', '─'], "");
        assert_eq!(visible.matches("模型正在思考").count(), 1);
        assert_eq!(visible.matches("Esc停止").count(), 1);
        assert!(screen[usize::from(height) - 2].contains("/tmp"));
    }
    ui.finish_task();
    assert!(ui.activity_line(Instant::now()).is_none());
    assert_eq!(ui.status, "Ready");
}

#[test]
fn activity_in_input_title_keeps_the_full_conversation_height() {
    use crate::agent::Event;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
    let mut ui = Ui::new(&[], Usage::default());
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    ui.entries.clear();
    ui.push(Content::Markdown, TEXT, "history\n".repeat(100));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let idle_scroll = ui.max_scroll;
    ui.start_task();
    ui.apply(Event::Status("正在生成工具命令".into()));
    ui.editor.paste_image(crate::provider::Image::png(b"test"));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.max_scroll, idle_scroll);
    let title = row_text(&terminal.backend().buffer().content[13 * 80..14 * 80]);
    let title = title.replace([' ', '─'], "");
    assert!(title.contains("正在生成工具命令"), "{title}");
    assert!(!title.contains("图片×1"));
    let input: String = terminal.backend().buffer().content[14 * 80..15 * 80]
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(input.replace(' ', "").contains("[图片#1]"));
    assert_eq!(terminal.backend().buffer().content[13 * 80].fg, MUTED);
    let border = &terminal.backend().buffer().content[13 * 80];
    let title = &terminal.backend().buffer().content[13 * 80 + 4];
    assert_eq!(title.fg, border.fg);
    assert_eq!(title.modifier, border.modifier);
    assert!(
        terminal.backend().buffer().content[15 * 80..16 * 80]
            .iter()
            .all(|cell| cell.symbol() == "─")
    );
    ui.finish_task();
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.max_scroll, idle_scroll);
    let title = row_text(&terminal.backend().buffer().content[13 * 80..14 * 80]);
    assert!(
        title.replace([' ', '─'], "").contains("待发送图片·共1张"),
        "{title}"
    );
    assert!(!title.contains("Esc"));
}

#[test]
fn input_title_tracks_images_after_deletion_and_clearing() {
    use crate::provider::Image;
    use ratatui::backend::TestBackend;

    let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
    let mut ui = Ui::new(&[], Usage::default());
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let title = |terminal: &Terminal<TestBackend>| {
        row_text(&terminal.backend().buffer().content[13 * 80..14 * 80]).replace([' ', '─'], "")
    };
    ui.status = "正在读取剪贴板…".into();
    ui.paste(clipboard::Paste::Image(Image::png(b"first")));
    ui.paste(clipboard::Paste::Image(Image::png(b"second")));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(title(&terminal).contains("待发送图片·共2张"));
    ui.editor.key(KeyCode::Backspace.into());
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(title(&terminal).contains("待发送图片·共1张"));
    ui.editor.key(KeyCode::Backspace.into());
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(title(&terminal).contains("Ready"));
    assert!(!title(&terminal).contains("图片"));
    for selected in [false, true] {
        ui.paste(clipboard::Paste::Image(Image::png(b"clear")));
        if selected {
            ui.editor.selected = true;
        } else {
            ui.editor.key(crossterm::event::KeyEvent::new(
                KeyCode::Char('u'),
                KeyModifiers::CONTROL,
            ));
        }
        ui.editor.insert("replacement");
        draw(&mut terminal, &mut ui, &footer).unwrap();
        assert!(title(&terminal).contains("Ready"));
        assert!(!title(&terminal).contains("图片"));
    }
    ui.status = "正在读取剪贴板…".into();
    ui.paste(clipboard::Paste::Text("pasted text".into()));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(title(&terminal).contains("Ready"));
    ui.start_task();
    ui.set_task_status("正在执行命令".into());
    ui.paste(clipboard::Paste::Image(Image::png(b"busy")));
    ui.editor.key(KeyCode::Backspace.into());
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(title(&terminal).contains("正在执行命令"));
    assert!(!title(&terminal).contains("待发送图片"));
}

#[test]
fn task_retry_clears_partial_output_without_losing_notifications() {
    use crate::agent::Event;

    let mut ui = Ui::new(&[], Usage::default());
    ui.start_task();
    ui.apply(Event::AssistantStart);
    ui.apply(Event::Text("partial reply".into()));
    let index = ui.assistant.unwrap();
    let entries = ui.entries.len();
    ui.status = "已复制选中内容".into();
    ui.apply(Event::Status("上游连接异常，1 秒后重试 (1/2)".into()));
    ui.apply(Event::AssistantStart);
    assert_eq!(ui.entries.len(), entries);
    assert!(ui.entries[index].text.is_empty());
    assert_eq!(ui.status, "已复制选中内容");
    ui.apply(Event::Text("recovered reply".into()));
    assert_eq!(ui.entries[index].text, "recovered reply");
    assert!(
        ui.activity_line(Instant::now())
            .unwrap()
            .contains("正在回复")
    );
}

#[test]
fn markdown_preview_and_two_line_footer_have_no_role_or_shortcut_labels() {
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    let cfg = crate::config::Config {
        model: "test-model".into(),
        reasoning_effort: Some("high".into()),
        ..crate::config::Config::default()
    };
    let mut footer = Footer::new(&cfg, std::path::Path::new("/tmp/project"));
    footer.branch = Some("main".into());
    footer.info.context_window = Some(1_000_000);
    let mut ui = Ui::new(
        &[],
        Usage {
            input: 1000,
            output: 50,
            cached: 900,
            last_input: 1000,
            last_cached: 900,
            context_tokens: 1050,
            cost_usd: Some(0.002),
            ..Usage::default()
        },
    );
    ui.entries.clear();
    ui.push(
        Content::Markdown,
        TEXT,
        "# Hello\n\n**bold** and `code`\n\n- first\n\n```rust\nfn main() {}\n```".into(),
    );
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let lines: Vec<_> = terminal
        .backend()
        .buffer()
        .content
        .chunks(120)
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect();
    let text = lines.join("\n");
    for raw in [
        "YOU",
        "YUTOU",
        "# Hello",
        "**bold**",
        "```",
        "Enter send",
        "Ctrl-D quit",
    ] {
        assert!(!text.contains(raw), "unrendered UI text: {raw}");
    }
    assert!(lines[0].contains("Hello"));
    assert!(text.contains("• first"));
    assert!(lines[28].contains("/tmp/project (main)"));
    assert!(lines[29].contains("↑100 ↓50 R900 CH90.0% $0.002 0.1%/1.0M"));
    assert!(lines[29].trim_end().ends_with("test-model · high"));
    assert!(
        terminal.backend().buffer().content[28 * 120..]
            .iter()
            .all(|cell| cell.fg == MUTED)
    );
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .any(|cell| cell.symbol() == "b" && cell.modifier.contains(Modifier::BOLD))
    );
}

#[test]
fn empty_assistant_replies_do_not_add_gaps_between_tools() {
    use crate::agent::Event;
    use ratatui::backend::TestBackend;

    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    for count in [3usize, 30] {
        for reply in ["", " \n\n"] {
            let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
            let mut ui = Ui::new(&[], Usage::default());
            ui.entries.clear();
            for index in 0..count {
                ui.apply(Event::AssistantStart);
                ui.apply(Event::Text(reply.into()));
                ui.apply(Event::AssistantEnd(reply.into()));
                ui.apply(Event::ToolStart(format!("tool-{index}")));
                ui.apply(Event::ToolEnd("output".into()));
            }
            ui.apply(Event::AssistantStart);
            draw(&mut terminal, &mut ui, &footer).unwrap();
            assert_eq!(ui.max_scroll, (count * 2).saturating_sub(13));
            assert_eq!(ui.tool_hits.len(), count.min(6));
            let positions: Vec<_> = ui.tool_hits.iter().map(|hit| hit.area.y).collect();
            assert_eq!(
                positions,
                (0..count.min(6))
                    .map(|index| u16::from(count > 6) + index as u16 * 2)
                    .collect::<Vec<_>>()
            );
            for &row in &positions {
                let blank: String = terminal.backend().buffer().content
                    [(usize::from(row) + 1) * 80..(usize::from(row) + 2) * 80]
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect();
                assert!(blank.trim().is_empty());
            }
            let area = ui.tool_hits[1].area;
            let entry = ui.tool_hits[1].entry;
            ui.toggle_tool(area.x, area.y);
            draw(&mut terminal, &mut ui, &footer).unwrap();
            assert!(ui.entries[entry].expanded);
            let area = ui
                .tool_hits
                .iter()
                .find(|hit| hit.entry == entry)
                .unwrap()
                .area;
            ui.toggle_tool(area.x, area.y);
            draw(&mut terminal, &mut ui, &footer).unwrap();
            assert!(!ui.entries[entry].expanded);
            assert_eq!(
                ui.tool_hits
                    .iter()
                    .map(|hit| hit.area.y)
                    .collect::<Vec<_>>(),
                positions
            );
            ui.scroll_up(usize::MAX);
            draw(&mut terminal, &mut ui, &footer).unwrap();
            assert_eq!(ui.tool_hits[0].entry, 1);
            assert_eq!(ui.tool_hits[0].area.y, 0);
        }
    }
}

#[test]
fn tool_cards_collapse_expand_and_restore_as_one_record() {
    use crate::agent::Event;
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let mut ui = Ui::new(&[], Usage::default());
    ui.entries.clear();
    ui.apply(Event::ToolStart("echo test".into()));
    ui.apply(Event::ToolEnd(
        "first\nsecond\nthird\nfourth\n[exit 0]".into(),
    ));
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let text = |terminal: &Terminal<TestBackend>| {
        terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(row_text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(text(&terminal).contains("▸ 工具 · bash · 6 行"));
    assert!(text(&terminal).contains("$ echo test"));
    assert!(!text(&terminal).contains("first"));
    assert!(!text(&terminal).contains("second"));
    assert_eq!(ui.entries[0].rendered.len(), 1);
    assert_eq!(ui.entries[0].rendered[0].spans[0].style.fg, Some(MUTED));
    assert_eq!(ui.entries[0].rendered[0].spans[1].style.fg, Some(MUTED));
    let area = ui.tool_hits[0].area;
    assert_eq!(area.height, 1);
    ui.toggle_tool(area.x, area.y);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(text(&terminal).contains("first"));
    assert!(text(&terminal).contains("second"));
    assert!(text(&terminal).contains("▾ 工具 · bash · 6 行"));
    assert_eq!(ui.entries[0].rendered.len(), 7);
    assert_eq!(ui.entries[0].rendered[0].spans[0].style.fg, Some(MUTED));
    assert!(
        ui.entries[0]
            .rendered
            .iter()
            .skip(1)
            .flat_map(|line| &line.spans)
            .all(|span| span.style.fg == Some(MUTED))
    );
    let area = ui.tool_hits[0].area;
    ui.toggle_tool(area.right() - 1, area.y);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(!text(&terminal).contains("first"));
    assert!(!text(&terminal).contains("second"));
    assert_eq!(ui.entries[0].rendered.len(), 1);
    let call = serde_json::from_value(serde_json::json!({"role":"assistant", "content":null,
        "tool_calls":[{"id":"c1","type":"function","function":{"name":"bash","arguments":"{\"command\":\"echo test\"}"}}]})).unwrap();
    let mut restored = Ui::new(
        &[
            call,
            crate::provider::Message::tool("c1", "first\nsecond".into()),
        ],
        Usage::default(),
    );
    assert_eq!(restored.entries.len(), 1);
    assert!(
        restored.entries[0]
            .text
            .contains("$ echo test\nfirst\nsecond")
    );
    assert!(!restored.entries[0].expanded);
    draw(&mut terminal, &mut restored, &footer).unwrap();
    assert!(text(&terminal).contains("▸ 工具 · bash · 3 行 · $ echo test"));
    assert!(
        restored.entries[0].rendered[0]
            .spans
            .iter()
            .all(|span| span.style.fg == Some(MUTED))
    );
}

#[test]
fn long_tool_previews_stay_on_one_line_without_losing_the_expanded_content() {
    use crate::agent::Event;
    use ratatui::backend::TestBackend;
    use unicode_width::UnicodeWidthStr;

    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    for width in [24, 40, 80] {
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
        let mut ui = Ui::new(&[], Usage::default());
        ui.entries.clear();
        let command = format!(
            "cat > /tmp/{}.py <<'PY'\n{}\nPY",
            "工具".repeat(40),
            "中文👩‍💻".repeat(40)
        );
        ui.apply(Event::ToolStart(command));
        ui.apply(Event::ToolEnd("hidden-output".into()));
        let original = ui.entries[0].text.clone();
        draw(&mut terminal, &mut ui, &footer).unwrap();
        assert_eq!(ui.entries[0].rendered.len(), 1);
        let preview = ui.entries[0].rendered[0].to_string();
        assert!(preview.starts_with("▸ 工具 · bash · 4 行"));
        assert!(preview.ends_with('…'));
        assert!(preview.width() <= usize::from(width) - 2);
        let area = ui.tool_hits[0].area;
        ui.toggle_tool(area.x, area.y);
        draw(&mut terminal, &mut ui, &footer).unwrap();
        assert!(ui.entries[0].expanded);
        assert!(
            ui.entries[0]
                .rendered
                .iter()
                .any(|line| line.to_string().contains("hidden-output"))
        );
        assert_eq!(ui.entries[0].text, original);
    }
}

#[test]
fn restored_images_and_role_colors_match_live_messages() {
    use crate::provider::{Image, Message};
    use ratatui::backend::TestBackend;
    let messages = vec![
        Message::user(
            "用户普通正文\n\n# 用户 **正文** `代码`",
            vec![Image::png(b"test")],
        ),
        Message::text("assistant", "模型普通正文\n\n# 模型 **正文** `代码`"),
        Message::tool("orphan", "工具输出".into()),
    ];
    let mut ui = Ui::new(&messages, Usage::default());
    ui.editor.insert("输入");
    ui.editor.paste_image(Image::png(b"draft"));
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.entries[0].color, TEXT);
    assert!(
        ui.entries[0]
            .rendered
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.content.contains("用户")
                && span.style.fg == Some(Color::Rgb(189, 147, 249)))
    );
    assert!(
        ui.entries[0]
            .rendered
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.content.contains("用户普通正文") && span.style.fg == Some(TEXT))
    );
    assert_eq!(ui.entries[1].color, TEXT);
    assert!(
        ui.entries[1]
            .rendered
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.content.contains("模型普通正文") && span.style.fg == Some(TEXT))
    );
    assert!(
        ui.entries[1]
            .rendered
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.content == "正文" && span.style.fg == Some(Color::Rgb(255, 121, 198)))
    );
    assert_eq!(ui.entries[2].color, TOOL);
    assert_eq!(ui.entries[2].rendered[0].spans[0].style.fg, Some(MUTED));
    assert_eq!(ui.entries[2].rendered[0].spans[1].style.fg, Some(MUTED));
    assert!(ui.entries[0].text.contains("[图片 × 1]"));
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .any(|cell| cell.symbol() == "输" && cell.fg == TEXT)
    );
    ui.editor.key(KeyCode::End.into());
    ui.editor.key(KeyCode::Backspace.into());
    assert_eq!(ui.editor.text, "输入");
    assert!(ui.editor.image_count() == 0);
    ui.editor.paste_image(Image::png(b"draft"));
    ui.editor.key(crossterm::event::KeyEvent::new(
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    ));
    assert!(ui.editor.image_count() == 0);
}

#[test]
fn user_background_covers_wrapped_markdown_and_stays_correct_when_scrolling() {
    use crate::provider::{Image, Message};
    use ratatui::backend::TestBackend;

    let message = Message::user(
        "# 用户内容\n\n这是一段需要自动换行的长消息，包含中文和 emoji 🦀。\n\n\
         ```rust\nlet value = 42;\n```\n\n\
         | 列一 | 列二 |\n| --- | --- |\n| 内容 | 内容 |\n\n最后一段。",
        vec![Image::png(b"image")],
    );
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    for restored in [false, true] {
        let mut ui = if restored {
            Ui::new(std::slice::from_ref(&message), Usage::default())
        } else {
            let mut ui = Ui::new(&[], Usage::default());
            ui.push(Content::User, TEXT, message.display_text());
            ui
        };
        ui.push(Content::Markdown, TEXT, "模型回复".into());
        ui.push(Content::Tool, TOOL, "$ echo output\noutput".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
        for width in [80, 24, 40] {
            terminal.backend_mut().resize(width, 18);
            draw(&mut terminal, &mut ui, &footer).unwrap();
            for scroll in [0, ui.max_scroll / 2, ui.max_scroll] {
                ui.scroll_back = scroll;
                draw(&mut terminal, &mut ui, &footer).unwrap();
                let first = ui.max_scroll - ui.scroll_back;
                let user_lines = ui.entries[0].rendered.len();
                for padding in [0, user_lines - 1] {
                    let line = &ui.entries[0].rendered[padding];
                    assert_eq!(line.width(), usize::from(width) - 1);
                    assert!(line.spans.iter().all(|span| span.content.trim().is_empty()));
                }
                for (row, cells) in terminal
                    .backend()
                    .buffer()
                    .content
                    .chunks(usize::from(width))
                    .take(13)
                    .enumerate()
                {
                    let is_user = first + row < user_lines;
                    let mut column = 0;
                    while column < cells.len() {
                        let cell = &cells[column];
                        assert_eq!(
                            cell.bg == USER_BG,
                            is_user,
                            "restored {restored}, width {width}, scroll {scroll}, row {row}, column {column}"
                        );
                        if !is_user && column == cells.len() - 1 {
                            assert_eq!(cell.bg, Color::Reset);
                        }
                        column += unicode_width::UnicodeWidthStr::width(cell.symbol()).max(1);
                    }
                }
            }
            ui.scroll_up(usize::MAX);
            draw(&mut terminal, &mut ui, &footer).unwrap();
            let visible = terminal.backend().buffer().content[..usize::from(width) * 13]
                .chunks(usize::from(width))
                .map(row_text)
                .collect::<Vec<_>>();
            assert!(visible[0].trim().is_empty());
            assert!(visible[1].starts_with(" 用户内容"));
            ui.selection.begin(1, 1);
            assert_eq!(ui.selection.release(8, 1).as_deref(), Some("用户内容"));
            draw(&mut terminal, &mut ui, &footer).unwrap();
            assert_ne!(terminal.backend().buffer()[(1, 1)].bg, USER_BG);
            ui.selection.clear();
            draw(&mut terminal, &mut ui, &footer).unwrap();
            assert_eq!(terminal.backend().buffer()[(1, 1)].bg, USER_BG);
        }
    }
}

#[test]
fn large_pastes_stay_compact_in_the_input_and_expand_for_submission() {
    use ratatui::backend::TestBackend;
    let content = (0..80)
        .map(|index| format!("source-line-{index:03} 中文👩‍💻"))
        .collect::<Vec<_>>()
        .join("\n");
    for width in [24, 40, 80, 120] {
        let mut ui = Ui::new(&[], Usage::default());
        ui.editor.insert("分析：");
        ui.editor.paste(&content);
        ui.editor.insert("，指出问题");
        let mut terminal = Terminal::new(TestBackend::new(width, 18)).unwrap();
        let footer = Footer::new(
            &crate::config::Config::default(),
            std::path::Path::new("/tmp"),
        );
        draw(&mut terminal, &mut ui, &footer).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .filter(|cell| cell.symbol() != " ")
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(text.contains("粘贴#1"), "width {width}: {text}");
        assert!(!text.contains("source-line-"));
        assert!(!text.contains("F2"));
        assert!(!text.contains("Ctrl-U"));
        assert!(
            terminal
                .backend()
                .buffer()
                .content
                .chunks(usize::from(width))
                .nth(15)
                .unwrap()
                .iter()
                .all(|cell| cell.symbol() == "─")
        );
        assert_eq!(
            ui.editor.take_content().0,
            format!("分析：{content}，指出问题")
        );
        assert!(!ui.editor.has_pastes());
    }
}

#[test]
fn unicode_editing_and_paste_cannot_inject_terminal_controls() {
    let mut ui = Ui::new(&[], Usage::default());
    ui.editor.insert("你好🦀");
    ui.editor.cursor = 1;
    ui.editor.insert("a");
    ui.editor.key(crossterm::event::KeyEvent::from(
        crossterm::event::KeyCode::Delete,
    ));
    ui.editor.key(crossterm::event::KeyEvent::from(
        crossterm::event::KeyCode::Backspace,
    ));
    assert_eq!(ui.editor.text, "你🦀");
    assert_eq!(clean("a\x1b[2J\x07\t中\n"), "a[2J    中\n");
    let mut editor = editor::Editor::default();
    editor.insert("你好ab");
    assert_eq!(editor.layout(4).lines, vec!["你好", "ab"]);
}

#[test]
fn input_cursor_tracks_wrapped_rows_when_moving_vertically() {
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(24, 18)).unwrap();
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    let mut ui = Ui::new(&[], Usage::default());
    ui.editor.insert(&"a".repeat(40));
    ui.editor.cursor = 20;
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let (x, y) = terminal.get_cursor_position().unwrap().into();
    assert_eq!(x, 1);
    ui.editor.move_vertical(false, 20);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(terminal.get_cursor_position().unwrap(), (1, y - 1).into());
    ui.editor.move_vertical(true, 20);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(terminal.get_cursor_position().unwrap(), (1, y).into());
}

#[test]
fn long_conversations_reach_the_latest_message_and_keep_tool_anchors() {
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
    let mut ui = Ui::new(&[], Usage::default());
    let footer = Footer::new(
        &crate::config::Config::default(),
        std::path::Path::new("/tmp"),
    );
    ui.push(Content::Startup, TEXT, "old history\n".repeat(70_000));
    ui.push(
        Content::Tool,
        TOOL,
        "$ latest-command\nlatest-output".into(),
    );
    let screen = |terminal: &Terminal<TestBackend>| {
        terminal
            .backend()
            .buffer()
            .content
            .chunks(80)
            .map(row_text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(screen(&terminal).contains("latest-command"));
    let area = ui.tool_hits[0].area;
    ui.toggle_tool(area.x, area.y);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.tool_hits[0].area.y, area.y);
    ui.scroll_down(usize::MAX);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(screen(&terminal).contains("latest-output"));
    ui.scroll_up(usize::MAX);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert_eq!(ui.scroll_back, ui.max_scroll);
    assert!(!screen(&terminal).contains("latest-command"));
    terminal.backend_mut().resize(60, 14);
    ui.scroll_down(usize::MAX);
    draw(&mut terminal, &mut ui, &footer).unwrap();
    assert!(
        terminal
            .backend()
            .buffer()
            .content
            .chunks(60)
            .map(row_text)
            .collect::<Vec<_>>()
            .join("\n")
            .contains("latest-output")
    );
}

#[test]
fn file_candidates_stay_above_the_input_when_resizing_and_scrolling_selection() {
    use ratatui::backend::TestBackend;
    use std::{fs, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    for i in 0..25 {
        fs::write(dir.path().join(format!("candidate-{i:02}.rs")), "fixture").unwrap();
    }
    let footer = Footer::new(&crate::config::Config::default(), dir.path());
    let mut ui = Ui::new(&[], Usage::default());
    ui.editor.insert("@");
    ui.push(
        Content::Markdown,
        TEXT,
        (0..30)
            .map(|i| format!("hidden-line-{i:02}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        ui.completion.sync(dir.path(), &ui.editor, true);
        if ui.completion.items.len() == 20 && !ui.completion.notice.contains("正在") {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..12 {
        ui.completion.key(KeyCode::Down.into(), &mut ui.editor);
    }
    for (width, height) in [(80, 18), (24, 9)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        draw(&mut terminal, &mut ui, &footer).unwrap();
        let lines: Vec<_> = terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(row_text)
            .collect();
        assert!(lines.iter().any(|line| line.contains("@ 文件")));
        assert!(lines.iter().any(|line| line.contains("› candidate-12.rs")));
        assert_eq!(lines[height as usize - 4].trim(), "@");
        let popup_row = lines
            .iter()
            .position(|line| line.contains("@ 文件"))
            .unwrap() as u16;
        ui.selection.begin(2, popup_row + 1);
        assert!(
            ui.selection.release(12, popup_row + 1).is_none(),
            "popup copied obscured conversation text"
        );
    }
    ui.editor = editor::Editor::default();
    ui.editor.insert(&format!("{}@", "line\n".repeat(20)));
    ui.completion.sync(dir.path(), &ui.editor, true);
    let mut terminal = Terminal::new(TestBackend::new(40, 9)).unwrap();
    draw(&mut terminal, &mut ui, &footer).unwrap();
    let lines: Vec<_> = terminal
        .backend()
        .buffer()
        .content
        .chunks(40)
        .map(row_text)
        .collect();
    assert_eq!(lines[5].trim(), "@");
    assert!(lines.iter().any(|line| line.contains("› candidate-00.rs")));
    assert!(
        lines[4].starts_with("───"),
        "popup covered the input border: {lines:?}"
    );
}
