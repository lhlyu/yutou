mod clipboard;
mod commands;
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
use crate::{agent::Agent, provider::Message};
pub use editor::clean;

pub(crate) const BACKGROUND: Color = Color::Rgb(15, 17, 23);
pub(crate) const TEXT: Color = Color::Rgb(240, 244, 248);
pub(crate) const ACCENT: Color = Color::Rgb(0, 255, 255);
const USER: Color = Color::Rgb(241, 250, 140);
// Codex CLI shades submitted prompts by mixing 16% white into the dark background.
const USER_BG: Color = match BACKGROUND {
    Color::Rgb(r, g, b) => Color::Rgb(
        ((r as u16 * 84 + 255 * 16 + 50) / 100) as u8,
        ((g as u16 * 84 + 255 * 16 + 50) / 100) as u8,
        ((b as u16 * 84 + 255 * 16 + 50) / 100) as u8,
    ),
    _ => panic!("BACKGROUND must be an RGB color"),
};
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
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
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
            match paste_worker.take().unwrap().await {
                Ok(Ok(paste)) => ui.paste(paste),
                Ok(Err(err)) => ui.status = format!("粘贴失败：{err:#}"),
                Err(err) => ui.status = format!("粘贴失败：{err}"),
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
                ui.push(Content::Markdown, ERROR, format!("{err:#}"));
            }
            ui.finish_task();
            idle = Some(agent);
        }
        if quitting && worker.is_none() {
            break;
        }
        if let Some(agent) = &idle {
            footer.sync(&agent.cfg, &agent.session.meta.cwd);
        }
        redraw |= footer.poll().await;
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
                    Input::Paste(text) => {
                        if let Some(dialog) = &mut ui.dialog { dialog.paste(&text); }
                        else { ui.paste(clipboard::Paste::Text(text)); }
                    }
                    Input::Key(key) if key.kind != KeyEventKind::Release => {
                        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                        if ui.dialog.is_some() {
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
                        if ctrl && (key.code == KeyCode::Char('u') || (key.code == KeyCode::Char('c') && worker.is_none() && ui.selection.text().is_none()))
                            && let Some(task) = paste_worker.take()
                        {
                            task.abort();
                            if worker.is_none() { ui.status = "已取消".into(); }
                        }
                        match key.code {
                            KeyCode::Char('c') if ctrl && ui.selection.text().is_some() => {
                                let text = ui.selection.text().unwrap();
                                match clipboard::copy(&text).await {
                                    Ok(()) => ui.status = "已复制选中内容".into(),
                                    Err(_) => ui.status = "复制失败".into(),
                                }
                            }
                            KeyCode::Char('v') if ctrl && key.kind == KeyEventKind::Press => {
                                if paste_worker.is_none() {
                                    ui.status = "正在读取剪贴板…".into();
                                    paste_worker = Some(tokio::spawn(clipboard::paste()));
                                }
                            }
                            KeyCode::Esc if ui.selection.text().is_some() => ui.selection.clear(),
                            KeyCode::Char('c') if ctrl => {
                                if worker.is_some() { cancel.cancel(); ui.set_task_status("正在停止".into()); }
                                else { ui.editor = editor::Editor::default(); }
                            }
                            KeyCode::Char('d') if ctrl => { quitting = true; cancel.cancel(); }
                            KeyCode::Esc if worker.is_some() => { cancel.cancel(); ui.set_task_status("正在停止".into()); }
                            KeyCode::PageUp => ui.scroll_up(12),
                            KeyCode::PageDown => ui.scroll_down(12),
                            KeyCode::Enter if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => ui.editor.insert("\n"),
                            KeyCode::Enter if paste_worker.is_some() => ui.status = "图片或文本正在粘贴，请稍后发送".into(),
                            KeyCode::Enter if worker.is_none() && !ui.editor.text.trim().is_empty() => {
                                ui.selection.clear();
                                let (task, images) = ui.editor.take_content();
                                let trimmed = task.trim();
                                if trimmed.is_empty() && images.is_empty() {
                                    ui.status = "消息为空".into();
                                    continue;
                                }
                                let mut agent = idle.take().unwrap();
                                if trimmed.starts_with('/') && images.is_empty() {
                                    match command(&task, &mut agent, &home, &mut ui).await {
                                        Ok(true) => quitting = true,
                                        Ok(false) => {},
                                        Err(err) => {
                                            ui.scroll_back = 0;
                                            ui.push(Content::Markdown, ERROR, format!("{err:#}"));
                                        }
                                    }
                                    idle = Some(agent);
                                } else {
                                    ui.scroll_back = 0;
                                    let message = Message::user(task, images);
                                    ui.push(Content::User, TEXT, message.display_text());
                                    ui.start_task();
                                    cancel = CancellationToken::new();
                                    let tx = tx.clone(); let token = cancel.clone();
                                    worker = Some(tokio::spawn(async move {
                                        let result = agent.run_message(message, &tx, &token).await;
                                        (agent, result)
                                    }));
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
    Ok(())
}
