pub mod shell;

use anyhow::{Result, bail};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::{
    agent::shell::BashArgs,
    config::Config,
    provider::{Message, Provider, Usage},
    session::Session,
};

#[derive(Debug)]
pub enum Event {
    Status(String),
    AssistantStart,
    Text(String),
    AssistantEnd(String),
    ToolStart(String),
    ToolEnd(String),
    Usage(Usage),
}

pub struct Agent {
    pub cfg: Config,
    pub session: Session,
}
impl Agent {
    pub async fn run(
        &mut self,
        task: &str,
        events: &UnboundedSender<Event>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.run_message(Message::text("user", task), events, cancel)
            .await
    }
    pub async fn run_message(
        &mut self,
        message: Message,
        events: &UnboundedSender<Event>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        anyhow::ensure!(message.role == "user", "Expected a user message");
        self.cfg.validate()?;
        self.session.reload()?;
        self.session
            .repair_pending("[yutou] Previous tool execution was interrupted.")?;
        self.session.sync_config(&self.cfg);
        if self.session.meta.title.is_empty() {
            self.session.meta.title = message
                .display_text()
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("")
                .chars()
                .take(60)
                .collect();
        }
        self.session.messages.push(message);
        self.session.save()?;
        let provider = Provider::new(&self.cfg)?;
        for _ in 0..self.cfg.max_steps {
            if cancel.is_cancelled() {
                bail!("Cancelled");
            }
            self.session.reload()?;
            let prompt = self.session.prompt()?;
            let _ = events.send(Event::Status("Thinking".into()));
            let _ = events.send(Event::AssistantStart);
            let reply = provider
                .complete(&prompt, &self.session.messages, events, cancel)
                .await?;
            self.session.meta.steps += 1;
            self.session.meta.usage.add(&reply.usage);
            let calls = reply.message.tool_calls.clone();
            let text = reply.message.content.clone().unwrap_or_default();
            self.session.messages.push(reply.message);
            crate::session::validate(&self.session.messages)?;
            self.session.save()?;
            let _ = events.send(Event::Usage(self.session.meta.usage.clone()));
            let _ = events.send(Event::AssistantEnd(text));
            if calls.is_empty() {
                if reply.truncated {
                    bail!(
                        "Reply reached the output limit; raise max_tokens in request_extra and resume"
                    );
                }
                let _ = events.send(Event::Status("Ready".into()));
                return Ok(());
            }
            for (index, call) in calls.iter().enumerate() {
                if cancel.is_cancelled() {
                    self.session
                        .repair_pending("[yutou] Cancelled before execution.")?;
                    self.session.save()?;
                    bail!("Cancelled");
                }
                let args = serde_json::from_str::<BashArgs>(&call.function.arguments);
                let label = args
                    .as_ref()
                    .map(|a| a.command.clone())
                    .unwrap_or_else(|_| call.function.arguments.clone());
                let _ = events.send(Event::ToolStart(label));
                let result = if reply.truncated {
                    "Tool was not run: the model response was truncated.".into()
                } else if call.function.name != "bash" {
                    format!(
                        "Unknown tool: {}. Available tool: bash.",
                        call.function.name
                    )
                } else {
                    match args {
                        Err(err) => format!("Invalid bash arguments: {err}"),
                        Ok(args) => {
                            let path = self
                                .session
                                .dir
                                .join("outputs")
                                .join(format!("{}-{index}.log", self.session.meta.steps));
                            match shell::run(
                                &args,
                                &self.session.meta.cwd,
                                &self.session.dir,
                                &path,
                                self.cfg.bash_timeout,
                                self.cfg.max_output_chars,
                                cancel,
                            )
                            .await
                            {
                                Ok(output) => output.text,
                                Err(err) => format!("bash failed: {err:#}"),
                            }
                        }
                    }
                };
                let _ = events.send(Event::ToolEnd(result.clone()));
                // A command can edit the transcript; load that edit before appending its result.
                self.session.reload()?;
                self.session.append_tool(&call.id, result)?;
                if cancel.is_cancelled() {
                    self.session
                        .repair_pending("[yutou] Cancelled before execution.")?;
                    self.session.save()?;
                    bail!("Cancelled");
                }
            }
        }
        bail!(
            "Stopped after {} model steps; resume to continue, or raise max_steps",
            self.cfg.max_steps
        )
    }
}
