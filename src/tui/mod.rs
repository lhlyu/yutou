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
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event as Input, EventStream, KeyCode, KeyEventKind, KeyModifiers, MouseButton,
        MouseEventKind,
    },
    execute,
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

pub(crate) const BACKGROUND: Color = Color::Rgb(15, 17, 23);
pub(crate) const TEXT: Color = Color::Rgb(240, 244, 248);
pub(crate) const ACCENT: Color = Color::Rgb(125, 183, 255);
const TOOL: Color = Color::Rgb(101, 224, 161);
pub(crate) const ERROR: Color = Color::Rgb(255, 139, 139);

struct Guard;
fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        DisableBracketedPaste,
        crossterm::cursor::Show
    );
}
impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

type Worker = JoinHandle<(Agent, Result<()>)>;

pub async fn run(agent: Agent, home: std::path::PathBuf) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("Use yutou -p 'task' outside a terminal");
    }
    enable_raw_mode()?;
    let _guard = Guard;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        hook(info);
    }));
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut ui = Ui::new(&agent.session.messages, agent.session.meta.usage.clone());
    if agent.cfg.model.trim().is_empty() {
        ui.dialog = Some(Dialog::settings(&agent.cfg)?);
    }
    let mut footer = Footer::new(&agent.cfg, &agent.session.meta.cwd);
    let mut idle = Some(agent);
    let mut worker: Option<Worker> = None;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut cancel = CancellationToken::new();
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(33));
    let mut quitting = false;
    let mut last_draw: Option<Instant> = None;
    loop {
        if worker.as_ref().is_some_and(|task| task.is_finished()) {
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
            ui.status = "Ready".into();
            idle = Some(agent);
        }
        if quitting && worker.is_none() {
            break;
        }
        if let Some(agent) = &idle {
            footer.sync(&agent.cfg, &agent.session.meta.cwd);
        }
        footer.poll().await;
        if last_draw.is_none_or(|time| time.elapsed() >= Duration::from_millis(16)) {
            draw(&mut terminal, &mut ui, &footer, worker.is_some())?;
            last_draw = Some(Instant::now());
        }
        tokio::select! {
            Some(event) = rx.recv() => ui.apply(event),
            _ = tick.tick() => {},
            event = input.next() => {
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
                        else { ui.editor.insert(&clean(&text.replace("\r\n", "\n").replace('\r', "\n"))); }
                    }
                    Input::Key(key) if key.kind != KeyEventKind::Release => {
                        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                        if ui.dialog.is_some() {
                            if key.code == KeyCode::Char('d') && ctrl { quitting = true; ui.dialog = None; }
                            else if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && ctrl) {
                                ui.dialog = None;
                            } else {
                                let action = ui.dialog.as_mut().unwrap().key(key);
                                let result = match action {
                                    Ok(Some(action)) => apply_action(action, idle.as_mut().unwrap(), &home, &mut ui),
                                    Ok(None) => continue,
                                    Err(err) => Err(err),
                                };
                                if let Err(err) = result { ui.dialog.as_mut().unwrap().error = format!("{err:#}"); }
                                else {
                                    ui.dialog = None;
                                }
                            }
                            continue;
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
                                if worker.is_some() { cancel.cancel(); ui.status = "Stopping".into(); }
                                else { ui.editor.text.clear(); ui.editor.cursor = 0; }
                            }
                            KeyCode::Char('d') if ctrl => { quitting = true; cancel.cancel(); }
                            KeyCode::Esc if worker.is_some() => { cancel.cancel(); ui.status = "Stopping".into(); }
                            KeyCode::PageUp => ui.scroll_up(12),
                            KeyCode::PageDown => ui.scroll_down(12),
                            KeyCode::Enter if key.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => ui.editor.insert("\n"),
                            KeyCode::Enter if worker.is_none() && !ui.editor.text.trim().is_empty() => {
                                ui.selection.clear();
                                let task = std::mem::take(&mut ui.editor.text);
                                ui.editor.cursor = 0; ui.scroll_back = 0;
                                let mut agent = idle.take().unwrap();
                                if task.trim().starts_with('/') {
                                    match command(&task, &mut agent, &home, &mut ui) {
                                        Ok(true) => quitting = true,
                                        Ok(false) => {},
                                        Err(err) => ui.push(Content::Markdown, ERROR, format!("{err:#}")),
                                    }
                                    idle = Some(agent);
                                } else {
                                    ui.push(Content::Markdown, ACCENT, task.clone());
                                    cancel = CancellationToken::new();
                                    let tx = tx.clone(); let token = cancel.clone();
                                    worker = Some(tokio::spawn(async move {
                                        let result = agent.run(&task, &tx, &token).await;
                                        (agent, result)
                                    }));
                                }
                            }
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
