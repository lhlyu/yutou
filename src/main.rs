use std::{
    io::{self, Read, Write},
    process::ExitCode,
};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use yutou::{
    agent::{Agent, Event},
    config::{self, Args, Config},
    session::{self, Session},
    tui,
};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("yutou: {err:#}");
            if err.to_string() == "Cancelled" {
                ExitCode::from(130)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

async fn run() -> Result<()> {
    let args = Args::parse();
    let cwd = args
        .cwd
        .canonicalize()
        .context("Cannot open working directory")?;
    session::ensure_workdir(&cwd)?;
    let home = config::home()?;
    let home = if home.is_absolute() {
        home
    } else {
        std::env::current_dir()?.join(home)
    };
    let mut cfg = Config::load(&args)?;
    let mut session = if let Some(id) = &args.resume {
        let session = Session::open(&home, id, &cwd)?;
        session::restore_config(&mut cfg, &session, &args);
        session
    } else {
        cfg.validate_settings()?;
        Session::create(&home, &cwd, &cfg)?
    };
    cfg.validate_settings()?;
    if args.prompt.is_some() {
        cfg.validate()?;
    }
    cfg.save(&home)?;
    session::ensure_workdir(&session.meta.cwd)?;
    session.sync_config(&cfg);
    session.save()?;
    let mut agent = Agent { cfg, session };
    let Some(mut prompt) = args.prompt else {
        return tui::run(agent, home).await;
    };
    if prompt == "-" {
        prompt.clear();
        io::stdin().read_to_string(&mut prompt)?;
    }
    ensure!(!prompt.trim().is_empty(), "Task is empty");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let printer = tokio::spawn(async move {
        let mut last_status = String::new();
        while let Some(event) = rx.recv().await {
            match event {
                Event::Text(text) => {
                    print!("{}", tui::clean(&text));
                    let _ = io::stdout().flush();
                }
                Event::AssistantEnd(_) => {
                    last_status.clear();
                    println!();
                }
                Event::ToolStart(command) => eprintln!("$ {}", tui::clean(&command)),
                Event::ToolEnd(output) => {
                    let preview: String = tui::clean(&output).chars().take(1500).collect();
                    eprintln!("{preview}");
                }
                Event::Status(text)
                    if text != "Thinking" && text != "Ready" && text != last_status =>
                {
                    eprintln!("{text}");
                    last_status = text;
                }
                _ => {}
            }
        }
    });
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let interrupt = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            token.cancel();
        }
    });
    let result = agent.run(prompt.trim(), &tx, &cancel).await;
    interrupt.abort();
    drop(tx);
    printer.await?;
    eprintln!("session: {}", agent.session.meta.id);
    eprintln!(
        "tokens: in {} · out {} · cached {}",
        agent.session.meta.usage.input,
        agent.session.meta.usage.output,
        agent.session.meta.usage.cached
    );
    result
}
