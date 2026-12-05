mod clipboard;
mod commands;
mod completion;
mod dialog;
mod editor;
mod footer;
mod markdown;
mod render;
mod selection;
mod state;
#[cfg(test)]
mod tests;

use std::{
    io::{self, IsTerminal},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event as Input, EventStream, KeyCode, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
        MouseButton, MouseEventKind, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    style::{Attribute, ResetColor, SetAttribute},
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures_util::StreamExt;
use ratatui::{Terminal, backend::CrosstermBackend, style::Color};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use self::{
    commands::{apply_action, command},
    dialog::Dialog,
    footer::Footer,
    render::draw,
    state::{Content, Ui},
};
use crate::agent::Agent;
pub use editor::clean;

pub(crate) const BACKGROUND: Color = Color::Reset;
pub(crate) const TEXT: Color = Color::Rgb(240, 244, 248);
pub(crate) const ACCENT: Color = Color::Rgb(0, 255, 255);
const USER: Color = Color::Rgb(241, 250, 140);
const USER_BG: Color = Color::Rgb(53, 55, 60);
pub(crate) const SYSTEM: Color = Color::Rgb(139, 233, 253);
const TOOL: Color = TEXT;
const MUTED: Color = Color::Rgb(148, 148, 148);
pub(crate) const ERROR: Color = SYSTEM;

struct Guard(Arc<AtomicBool>);
fn restore(active: &AtomicBool) {
    if !active.swap(false, Ordering::AcqRel) {
        return;
    }
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste,
        SetAttribute(Attribute::Reset),
        ResetColor,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = disable_raw_mode();
}
impl Drop for Guard {
    fn drop(&mut self) {
        restore(&self.0);
    }
}

type Worker = JoinHandle<(Agent, Result<()>)>;

pub async fn run(agent: Agent, home: std::path::PathBuf) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("Use yutou -p 'task' outside a terminal");
    }
    let mut ui = Ui::from_session(&agent.session, !agent.session.messages.is_empty())?;
    enable_raw_mode()?;
    let guard = Guard(Arc::new(AtomicBool::new(true)));
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
        )
    )?;
    let hook = std::panic::take_hook();
    let active = Arc::clone(&guard.0);
    std::panic::set_hook(Box::new(move |info| {
        restore(&active);
        hook(info);
    }));
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    if agent.cfg.model.trim().is_empty() {
        ui.dialog = Some(Dialog::settings(&agent.cfg)?);
    }
    let mut footer = Footer::new(&agent.cfg, &agent.session.meta.cwd);
    let mut idle = Some(agent);
    let mut worker: Option<Worker> = None;
    let mut paste_worker: Option<JoinHandle<Result<clipboard::Paste>>> = None;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cancel = CancellationToken::new();
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    let mut quitting = false;
    let mut last_draw: Option<Instant> = None;
    let mut redraw = true;
    loop {
        if paste_worker.as_ref().is_some_and(|task| task.is_finished()) {
            redraw = true;
            let result = paste_worker
                .take()
                .unwrap()
                .await
                .context("Clipboard worker stopped unexpectedly")
                .and_then(|result| result);
            match result {
                Ok(paste) => ui.paste(paste),
                Err(err) => {
                    let message = format!("粘贴失败：{err:#}");
                    if let Some(dialog) = &mut ui.dialog {
                        dialog.error = message;
                    } else {
                        ui.status = message;
                    }
                }
            }
        }
        if worker.as_ref().is_some_and(|task| task.is_finished()) {
            redraw = true;
            let (agent, result) = worker
                .take()
                .unwrap()
                .await
                .context("Agent worker stopped unexpectedly")?;
            while let Ok(event) = rx.try_recv() {
                ui.apply(event);
            }
            if let Err(err) = result {
                ui.queue_paused = true;
                ui.push(Content::Markdown, ERROR, format!("{err:#}"));
            }
            ui.finish_task();
            idle = Some(agent);
        }
        if quitting && worker.is_none() {
            break;
        }
        if !quitting
            && worker.is_none()
            && let Some(message) = ui.take_pending_message()
        {
            let mut agent = idle.take().unwrap();
            ui.scroll_back = 0;
            ui.push(Content::User, TEXT, message.display_text());
            ui.start_task();
            cancel = CancellationToken::new();
            let tx = tx.clone();
            let token = cancel.clone();
            worker = Some(tokio::spawn(async move {
                let result = agent.run_message(message, &tx, &token).await;
                (agent, result)
            }));
            redraw = true;
        }
        if let Some(agent) = &idle {
            footer.sync(&agent.cfg, &agent.session.meta.cwd);
        }
        redraw |= footer.poll().await;
        redraw |= ui
            .completion
            .sync(&footer.cwd, &ui.editor, ui.dialog.is_none());
        redraw |= ui.activity.is_some()
            && last_draw.is_some_and(|time| time.elapsed() >= Duration::from_millis(100));
        if redraw && last_draw.is_none_or(|time| time.elapsed() >= Duration::from_millis(16)) {
            draw(&mut terminal, &mut ui, &footer)?;
            last_draw = Some(Instant::now());
            redraw = false;
        }
        tokio::select! {
            Some(event) = rx.recv() => {
                ui.apply(event);
                redraw = true;
            },
            _ = tick.tick() => {},
            event = input.next() => {
                redraw = true;
                match event.context("Terminal input closed")?? {
                    Input::Mouse(mouse) if ui.dialog.is_none() && ui.pending_mouse(mouse) => {},
                    Input::Mouse(mouse) => match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) if ui.dialog.is_none() => {
                            ui.selection.begin(mouse.column, mouse.row);
                        }
                        MouseEventKind::Drag(MouseButton::Left) if ui.dialog.is_none() => {
                            ui.selection.drag(mouse.column, mouse.row);
                        }
                        MouseEventKind::Up(MouseButton::Left) if ui.dialog.is_none() => {
                            if let Some(text) = ui.selection.release(mouse.column, mouse.row) {
                                match clipboard::copy(&text).await {
                                    Ok(()) => ui.status = "已复制选中内容".into(),
                                    Err(_) => ui.status = "复制失败".into(),
                                }
                            } else {
                                ui.selection.clear();
                                ui.toggle_tool(mouse.column, mouse.row);
                            }
                        }
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                            let up = mouse.kind == MouseEventKind::ScrollUp;
                            if let Some(dialog) = &mut ui.dialog { dialog.scroll(up); }
                            else if up { ui.scroll_up(3); }
                            else { ui.scroll_down(3); }
                        }
                        _ => {}
                    },
                    Input::Paste(text) => ui.paste(clipboard::Paste::Text(text)),
                    Input::Key(key) if key.kind != KeyEventKind::Release => {
                        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                        if ctrl && key.code == KeyCode::Char('v') && key.kind == KeyEventKind::Press {
                            if paste_worker.is_none() {
                                let message = "正在读取剪贴板…".into();
                                if let Some(dialog) = &mut ui.dialog { dialog.error = message; }
                                else { ui.status = message; }
                                paste_worker = Some(tokio::spawn(clipboard::paste()));
                            }
                            continue;
                        }
                        if ui.dialog.is_some() {
                            if (key.code == KeyCode::Esc || (ctrl && matches!(key.code, KeyCode::Char('c' | 'd' | 'u'))))
                                && let Some(task) = paste_worker.take()
                            { task.abort(); }
                            if key.code == KeyCode::Enter && paste_worker.is_some() {
                                ui.dialog.as_mut().unwrap().error = "正在读取剪贴板，请稍后保存".into();
                                continue;
                            }
                            if key.code == KeyCode::Char('d') && ctrl { quitting = true; ui.dialog = None; }
                            else if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && ctrl) {
                                ui.dialog = None;
                            } else if let Some(dialog) = ui.dialog.as_mut() {
                                let action = dialog.key(key);
                                let result = match action {
                                    Ok(Some(action)) => apply_action(action, idle.as_mut().unwrap(), &home, &mut ui),
                                    Ok(None) => continue,
                                    Err(err) => Err(err),
                                };
                                if let Err(err) = result {
                                    if let Some(dialog) = ui.dialog.as_mut() {
                                        dialog.error = format!("{err:#}");
                                    }
                                } else {
                                    ui.dialog = None;
                                }
                            }
                            continue;
                        }
                        if key.code == KeyCode::Enter && key.kind == KeyEventKind::Repeat
                            && !key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
                        {
                            continue;
                        }
                        if ctrl && matches!(key.code, KeyCode::Up | KeyCode::Down) {
                            ui.select_pending(key.code == KeyCode::Down);
                            continue;
                        }
                        if ctrl && key.code == KeyCode::Delete {
                            if key.kind == KeyEventKind::Press { ui.cancel_pending(); }
                            continue;
                        }
                        if key.code == KeyCode::Up && key.modifiers.contains(KeyModifiers::ALT) {
                            if key.kind == KeyEventKind::Press {
                                if paste_worker.is_some() {
                                    ui.status = "图片或文本正在粘贴，请稍后取回消息".into();
                                } else {
                                    ui.restore_pending();
                                }
                            }
                            continue;
                        }
                        if ui.completion.key(key, &mut ui.editor) {
                            continue;
                        }
                        if ctrl && (key.code == KeyCode::Char('u') || (key.code == KeyCode::Char('c') && worker.is_none() && ui.selection.text().is_none()))
                            && let Some(task) = paste_worker.take()
                        {
                            task.abort();
                            ui.status = "已取消粘贴".into();
                        }
                        match key.code {
                            KeyCode::Char('c') if ctrl && ui.selection.text().is_some() => {
                                let text = ui.selection.text().unwrap();
                                match clipboard::copy(&text).await {
                                    Ok(()) => ui.status = "已复制选中内容".into(),
                                    Err(_) => ui.status = "复制失败".into(),
                                }
                            }
                            KeyCode::Esc if ui.selection.text().is_some() => ui.selection.clear(),
                            KeyCode::Char('c') if ctrl => {
                                if worker.is_some() { ui.queue_paused = true; cancel.cancel(); ui.set_task_status("正在停止".into()); }
                                else { ui.editor = editor::Editor::default(); }
                            }
                            KeyCode::Char('d') if ctrl => { quitting = true; cancel.cancel(); }
                            KeyCode::Esc if worker.is_some() => { ui.queue_paused = true; cancel.cancel(); ui.set_task_status("正在停止".into()); }
                            KeyCode::PageUp => ui.scroll_up(12),
                            KeyCode::PageDown => ui.scroll_down(12),
                            KeyCode::Enter if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => ui.editor.insert("\n"),
                            KeyCode::Enter if paste_worker.is_some() => ui.status = "图片或文本正在粘贴，请稍后发送".into(),
                            KeyCode::Enter => {
                                let task = ui.editor.expanded_text();
                                if task.trim().starts_with('/') && ui.editor.image_count() == 0 {
                                    if task.trim() == "/exit" {
                                        quitting = true;
                                        cancel.cancel();
                                        continue;
                                    }
                                    if worker.is_some() || !ui.pending.is_empty() {
                                        ui.status = "任务结束且队列为空后才能执行指令；可用 Ctrl-Del 取消待发送消息".into();
                                        continue;
                                    }
                                    ui.editor.take_content();
                                    let agent = idle.as_mut().unwrap();
                                    match command(&task, agent, &home, &mut ui).await {
                                        Ok(true) => quitting = true,
                                        Ok(false) => {},
                                        Err(err) => {
                                            ui.scroll_back = 0;
                                            ui.push(Content::Markdown, ERROR, format!("{err:#}"));
                                        }
                                    }
                                } else {
                                    ui.selection.clear();
                                    ui.enqueue_input();
                                    ui.queue_paused = false;
                                }
                            }
                            KeyCode::Up | KeyCode::Down => ui.editor.move_vertical(
                                key.code == KeyCode::Down,
                                terminal.size()?.width.saturating_sub(4).max(1) as usize,
                            ),
                            KeyCode::Tab => ui.editor.insert("    "),
                            _ => ui.editor.key(key),
                        }
                    }
                    _ => {},
                }
            }
        }
    }
    if let Some(task) = paste_worker {
        task.abort();
    }
    Ok(())
}
