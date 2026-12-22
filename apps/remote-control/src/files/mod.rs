//! One authenticated peer per connection, one file or metadata operation per stream.
#[cfg(any(feature = "desktop", test))]
pub mod api;
#[cfg(any(feature = "desktop", test))]
pub(crate) mod client;
mod host;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use host::IncomingFiles;
#[cfg(windows)]
pub(crate) mod progress;
#[cfg(windows)]
pub(crate) use progress::IncomingProgress;
mod platform;
#[cfg(linux_desktop)]
pub(crate) use platform::{clip_child, clip_fd_path, clip_parent};

pub(crate) use host::Host;
#[cfg(feature = "desktop")]
pub(crate) use platform::default_dir as default_download_dir;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use platform::public_download_dir;

use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use bytes::{Bytes, BytesMut};
use iroh::{EndpointId, endpoint::{Connection, RecvStream, SendStream}};
use rc_proto::files::*;
use tokio::time::timeout;
use platform::{Dir, Part};

fn nonce() -> Result<u128> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("{e}"))?;
    Ok(u128::from_be_bytes(bytes))
}

#[cfg(any(feature = "desktop", test))]
pub(crate) fn child(base: &FilePath, name: &str) -> Result<FilePath> {
    platform::validate(name)?;
    let relative = if base.relative.is_empty() { name.to_owned() } else { format!("{}/{name}", base.relative) };
    ensure!(relative.len() <= MAX_PATH, "path too long");
    Ok(FilePath { relative })
}

const IO_WAIT: Duration = Duration::from_secs(45);

async fn send(out: &mut SendStream, frame: Frame) -> Result<()> {
    timeout(IO_WAIT, out.write_all(&frame.encode()?)).await??;
    Ok(())
}

async fn read(input: &mut RecvStream) -> Result<Frame> {
    timeout(IO_WAIT, async {
        let mut header = [0u8; 5];
        input.read_exact(&mut header).await?;
        let mut buf = BytesMut::from(header.as_slice());
        if let Some(frame) = Frame::decode(&mut buf)? { return Ok(frame); }
        let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        buf.resize(4 + size, 0);
        input.read_exact(&mut buf[5..]).await?;
        Frame::decode(&mut buf)?.context("incomplete frame")
    }).await?
}

async fn reply(out: &mut SendStream, value: Reply) -> Result<()> {
    send(out, value.encode()?).await
}

pub(crate) async fn receive_text(
    conn: &Connection, receive: impl AsyncFnOnce(String) -> Result<(), u16>,
) -> Result<()> {
    let (mut out, mut input) = timeout(IO_WAIT, conn.accept_bi()).await??;
    let Request::PutText { text, .. } = Request::decode(read(&mut input).await?)? else {
        bail!("expected one text message");
    };
    let result = match receive(text).await {
        Ok(()) => Reply::Done,
        Err(code) => Reply::Error { code, message: "对方未接受文字".into() },
    };
    reply(&mut out, result).await?;
    out.finish()?;
    timeout(IO_WAIT, out.stopped()).await??;
    Ok(())
}

async fn send_file(
    out: &mut SendStream, source: &mut std::fs::File, stamp: &platform::Identity, mut offset: u64,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    source.seek(SeekFrom::Start(offset))?;
    while offset < stamp.len {
        let mut data = vec![0u8; (stamp.len - offset).min(MAX_CHUNK as u64) as usize];
        source.read_exact(&mut data)?;
        offset += data.len() as u64;
        send(out, Frame { kind: Kind::Data, payload: data.into() }).await?;
        progress(offset);
    }
    ensure!(&platform::identity(source)? == stamp, "source changed during transfer");
    send(out, Frame { kind: Kind::Finish, payload: Bytes::new() }).await
}

async fn receive_file(
    input: &mut RecvStream, mut part: Option<&mut Part>, len: u64, mut offset: u64,
    mut progress: impl FnMut(u64),
) -> Result<()> {
    loop {
        let frame = read(input).await?;
        match frame.kind {
            Kind::Finish if frame.payload.is_empty() && offset == len => return Ok(()),
            Kind::Data if !frame.payload.is_empty() && frame.payload.len() as u64 <= len - offset => {
                part.as_mut().context("data for a directory")?.file.write_all(&frame.payload)?;
                offset += frame.payload.len() as u64;
                progress(offset);
            }
            Kind::Error => bail!("remote error: {:?}", Reply::decode(frame)?),
            _ => bail!("invalid data or incomplete transfer"),
        }
    }
}
