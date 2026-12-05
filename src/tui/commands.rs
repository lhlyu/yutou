use anyhow::{Context, Result, ensure};

use super::{
    SYSTEM, clipboard,
    dialog::{Action, Dialog},
    state::{Content, Ui},
};
use crate::{
    agent::Agent,
    session::{self, Session},
};

const KEYMAPS: &str = r#"# 快捷键

| 按键 | 功能 |
| --- | --- |
| Enter | 发送消息；运行中加入队列；队列暂停后继续 / 保存表单 / 恢复所选会话 |
| Alt-↑ | 输入为空时取回最近一条待发送消息 |
| Ctrl-↑ / Ctrl-↓ | 选择待发送消息 |
| Ctrl-Delete / 点击队列消息右侧 [×] | 取消待发送消息 |
| 点击队列消息 / 在队列上滚动鼠标滚轮 | 选择 / 浏览待发送消息 |
| Alt-Enter / Shift-Enter | 换行（Shift-Enter 需要终端支持） |
| Ctrl-V | 从系统剪贴板粘贴图片或文本；配置表单中粘贴文本 |
| F2 | 展开输入框内折叠的长粘贴文本 |
| Ctrl-C | 停止当前任务并暂停队列；空闲时清空输入；关闭表单 |
| Esc | 关闭文件候选 / 停止任务并暂停队列 / 关闭表单 |
| Ctrl-D | 停止任务并退出 |
| 鼠标滚轮 / PageUp / PageDown | 滚动对话 |
| 左键拖选并松开 | 复制选中内容 |
| Ctrl-C（有选区） | 复制选中内容 |
| Esc（有选区） | 清除选区 |
| 点击工具预览 | 展开 / 折叠工具记录 |
| ← / → | 左右移动输入光标 |
| ↑ / ↓ | 移动到输入框上一行 / 下一行（含自动换行） |
| Ctrl-A / Ctrl-E | 移动到当前行开头 / 结尾 |
| Home / End | 输入开头 / 结尾；选择首个 / 最后一个会话 |
| Backspace / Delete | 删除字符或整块粘贴、图片占位 |
| Tab | 文件候选中补全路径；否则输入缩进；表单中下一个字段 |
| @ | 搜索项目文件；候选中 ↑↓ 选择、Enter 接受，再按 Enter 发送 |
| Shift-Tab / ↑ / ↓ | 切换表单字段；↑↓ 选择会话 |
| Ctrl-U | 清空输入（含待发送图片）；表单中清空当前字段 |"#;

const HELP: &str = r#"# 指令

- /config：配置网关、密钥、模型和思考等级
- /model [NAME]：切换并记住模型
- /thinking [LEVEL]：设置思考等级，default 使用服务默认值
- /resume [ID]：恢复历史会话
- /new：新会话
- /copy：复制最近一条模型回复
- /keymaps：查看所有快捷键
- /exit：停止当前任务并退出"#;

pub(super) fn apply_action(
    action: Action,
    agent: &mut Agent,
    home: &std::path::Path,
    ui: &mut Ui,
) -> Result<()> {
    match action {
        Action::Settings {
            base_url,
            key,
            model,
            api,
            thinking,
        } => {
            let mut cfg = agent.cfg.clone();
            cfg.base_url = base_url;
            cfg.model = model;
            cfg.api = api;
            cfg.reasoning_effort = parse_thinking(&thinking);
            cfg.credentials_home = Some(home.to_path_buf());
            cfg.validate()?;
            cfg.save_api_key(home, &key)?;
            cfg.save(home)?;
            agent.session.sync_config(&cfg);
            agent.session.save()?;
            agent.cfg = cfg;
            ui.push(
                Content::Markdown,
                SYSTEM,
                "配置已保存，下次启动自动使用。".into(),
            );
        }
        Action::Model { model, thinking } => {
            let mut cfg = agent.cfg.clone();
            cfg.model = model;
            cfg.reasoning_effort = parse_thinking(&thinking);
            cfg.validate()?;
            cfg.save(home)?;
            agent.session.sync_config(&cfg);
            agent.session.save()?;
            agent.cfg = cfg;
            ui.push(
                Content::Markdown,
                SYSTEM,
                format!("已切换并记住模型：{}", agent.cfg.model),
            );
        }
        Action::Resume(id) => {
            if id == agent.session.meta.id {
                return Ok(());
            }
            let session = Session::open(home, &id, &agent.session.meta.cwd)?;
            session::ensure_workdir(&session.meta.cwd)?;
            let restored_ui = Ui::from_session(&session, true)?;
            let mut cfg = agent.cfg.clone();
            cfg.api = session.meta.api;
            cfg.model.clone_from(&session.meta.model);
            cfg.reasoning_effort
                .clone_from(&session.meta.reasoning_effort);
            cfg.base_url.clone_from(&session.meta.base_url);
            cfg.api_key_env.clone_from(&session.meta.api_key_env);
            cfg.validate_settings()?;
            cfg.save(home)?;
            agent.session = session;
            agent.cfg = cfg;
            *ui = restored_ui;
        }
    }
    Ok(())
}

fn parse_thinking(value: &str) -> Option<String> {
    if value.is_empty() || value == "default" {
        None
    } else {
        Some(value.into())
    }
}

pub(super) async fn command(
    task: &str,
    agent: &mut Agent,
    home: &std::path::Path,
    ui: &mut Ui,
) -> Result<bool> {
    let (name, arg) = task.trim().split_once(' ').unwrap_or((task.trim(), ""));
    let entry_count = ui.entries.len();
    match name {
        "/exit" => return Ok(true),
        "/config" => ui.dialog = Some(Dialog::settings(&agent.cfg)?),
        "/new" => {
            agent.cfg.save(home)?;
            let session = Session::create(home, &agent.session.meta.cwd, &agent.cfg)?;
            let new_ui = Ui::from_session(&session, false)?;
            agent.session = session;
            *ui = new_ui;
        }
        "/model" if arg.trim().is_empty() => ui.dialog = Some(Dialog::model(&agent.cfg)),
        "/model" => apply_action(
            Action::Model {
                model: arg.trim().into(),
                thinking: agent.cfg.thinking_label().into(),
            },
            agent,
            home,
            ui,
        )?,
        "/thinking" if arg.trim().is_empty() => ui.dialog = Some(Dialog::model(&agent.cfg)),
        "/thinking" => apply_action(
            Action::Model {
                model: agent.cfg.model.clone(),
                thinking: arg.trim().into(),
            },
            agent,
            home,
            ui,
        )?,
        "/resume" if arg.trim().is_empty() || arg.trim() == "latest" => {
            let items = session::list(home, &agent.session.meta.cwd, Some(&agent.session.meta.id))?;
            if items.is_empty() {
                ui.push(
                    Content::Markdown,
                    SYSTEM,
                    "当前目录没有其他历史会话。".into(),
                );
            } else if arg.trim() == "latest" {
                apply_action(Action::Resume(items[0].id.clone()), agent, home, ui)?;
            } else {
                ui.dialog = Some(Dialog::sessions(items));
            }
        }
        "/resume" => apply_action(Action::Resume(arg.trim().into()), agent, home, ui)?,
        "/copy" => {
            ensure!(arg.trim().is_empty(), "用法：/copy");
            let reply = agent
                .session
                .messages
                .iter()
                .rev()
                .filter(|message| message.role == "assistant")
                .filter_map(|message| message.content.as_deref())
                .find(|text| !text.trim().is_empty())
                .context("当前会话还没有可复制的模型回复")?;
            clipboard::copy(reply).await.context("复制模型回复失败")?;
            ui.status = "已复制最后一条模型回复".into();
        }
        "/keymaps" => ui.push(Content::Markdown, SYSTEM, KEYMAPS.into()),
        "/help" => ui.push(Content::Markdown, SYSTEM, HELP.into()),
        _ => ui.push(
            Content::Markdown,
            SYSTEM,
            "未知指令，输入 /help 查看。".into(),
        ),
    }
    if ui.entries.len() > entry_count {
        ui.scroll_back = 0;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, provider::Usage};

    #[tokio::test]
    async fn new_and_resumed_sessions_show_instruction_paths_without_changing_history() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let cwd = temp.path().join("project");
        std::fs::create_dir(&cwd).unwrap();
        let cfg = Config::default();
        let session = Session::create(&home, &cwd, &cfg).unwrap();
        std::fs::write(home.join("AGENTS.md"), "global rules").unwrap();
        std::fs::write(cwd.join("AGENTS.md"), "project rules").unwrap();
        let id = session.meta.id.clone();
        let expected = session.instruction_summary().unwrap().unwrap();
        let mut agent = Agent { cfg, session };
        let mut ui = Ui::new(&[], Usage::default());
        command("/new", &mut agent, &home, &mut ui).await.unwrap();
        assert_ne!(agent.session.meta.id, id);
        let startup = &ui.entries.last().unwrap().text;
        assert!(startup.starts_with(concat!("芋头 yutou v", env!("CARGO_PKG_VERSION"))));
        assert!(startup.contains("/help 指令 · /keymaps 快捷键 · /config 配置"));
        assert!(startup.ends_with(&expected));
        assert!(agent.session.messages.is_empty());
        apply_action(Action::Resume(id.clone()), &mut agent, &home, &mut ui).unwrap();
        assert_eq!(agent.session.meta.id, id);
        let restored = &ui.entries.last().unwrap().text;
        assert!(restored.starts_with("已恢复会话"));
        assert!(!restored.contains("/help"));
        assert!(restored.ends_with(&expected));
        assert!(agent.session.messages.is_empty());
    }

    #[tokio::test]
    async fn copy_without_reply_or_with_arguments_does_not_change_the_session() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = Config::default();
        let session = Session::create(temp.path(), temp.path(), &cfg).unwrap();
        let mut agent = Agent { cfg, session };
        let mut ui = Ui::new(&[], Usage::default());
        let error = command("/copy", &mut agent, temp.path(), &mut ui)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("还没有可复制的模型回复"));
        assert!(agent.session.messages.is_empty());
        agent.session.messages = vec![
            crate::provider::Message::text("user", "user text"),
            crate::provider::Message::text("assistant", " \n"),
        ];
        let before = serde_json::to_value(&agent.session.messages).unwrap();
        let error = command("/copy", &mut agent, temp.path(), &mut ui)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("还没有可复制的模型回复"));
        let error = command("/copy extra", &mut agent, temp.path(), &mut ui)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("用法：/copy"));
        assert_eq!(
            serde_json::to_value(&agent.session.messages).unwrap(),
            before
        );
        assert_eq!(ui.status, "Ready");
    }

    #[tokio::test]
    async fn exit_command_quits_without_changing_the_session() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = Config::default();
        let session = Session::create(temp.path(), temp.path(), &cfg).unwrap();
        let mut agent = Agent { cfg, session };
        let mut ui = Ui::new(&[], Usage::default());
        assert!(
            command("/exit", &mut agent, temp.path(), &mut ui)
                .await
                .unwrap()
        );
        assert!(agent.session.messages.is_empty());
        assert!(HELP.contains("/exit"));
        assert!(!HELP.contains("/quit"));
    }
}
