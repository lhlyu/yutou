use std::{
    io::{self, Write},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::{io::AsyncWriteExt, process::Command};

pub(super) enum Paste {
    Image(crate::provider::Image),
    Text(String),
}

pub(super) async fn paste() -> Result<Paste> {
    tokio::task::spawn_blocking(|| {
        let mut clipboard = arboard::Clipboard::new().context("无法打开系统剪贴板")?;
        if let Ok(image) = clipboard.get_image() {
            return Ok(Paste::Image(encode_image(image)?));
        }
        Ok(Paste::Text(
            clipboard.get_text().context("剪贴板没有图片或文本")?,
        ))
    })
    .await?
}

fn encode_image(image: arboard::ImageData<'_>) -> Result<crate::provider::Image> {
    anyhow::ensure!(image.width > 0 && image.height > 0, "剪贴板图片为空");
    let width = u32::try_from(image.width)?;
    let height = u32::try_from(image.height)?;
    let mut bytes = Vec::new();
    use image::ImageEncoder;
    image::codecs::png::PngEncoder::new(&mut bytes).write_image(
        &image.bytes,
        width,
        height,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(crate::provider::Image::png(&bytes))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_rgba_pixels_become_valid_base64_png() {
        let pixels = vec![255, 0, 0, 255, 0, 255, 0, 128];
        let attachment = encode_image(arboard::ImageData {
            width: 2,
            height: 1,
            bytes: pixels.clone().into(),
        })
        .unwrap();
        assert_eq!(attachment.media_type, "image/png");
        let bytes = STANDARD.decode(&attachment.data).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.into_raw(), pixels);
        assert!(
            encode_image(arboard::ImageData {
                width: 0,
                height: 0,
                bytes: Vec::new().into()
            })
            .is_err()
        );
    }
}
