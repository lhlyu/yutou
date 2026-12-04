use std::{
    io::{self, Write},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::{io::AsyncWriteExt, process::Command};

pub(super) async fn copy(text: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("pbcopy", &[])];
    #[cfg(not(target_os = "macos"))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (program, args) in candidates {
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            let mut child = Command::new(program)
                .args(*args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            let mut stdin = child.stdin.take().context("Clipboard input unavailable")?;
            stdin.write_all(text.as_bytes()).await?;
            drop(stdin);
            anyhow::ensure!(child.wait().await?.success(), "Clipboard command failed");
            Ok::<_, anyhow::Error>(())
        })
        .await;
        if matches!(result, Ok(Ok(()))) {
            return Ok(());
        }
    }
    // Remote terminals can handle clipboard writes without a local display server.
    let mut stdout = io::stdout().lock();
    write!(stdout, "\x1b]52;c;{}\x07", STANDARD.encode(text))?;
    stdout.flush()?;
    Ok(())
}
