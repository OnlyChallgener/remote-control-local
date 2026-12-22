//! Unidirectional QUIC stream demultiplexer for clipboard transfers, lossless audio, and recovery keyframes.

use std::sync::Weak;

use bytes::Bytes;
use iroh::endpoint::Connection;
use rc_proto::proto::{STREAM_AUDIO, STREAM_CLIPBOARD, STREAM_KEYFRAME};
use rc_viewer::video_rx::{RxEvent, read_keyframe_stream};
use tokio::sync::mpsc;

use crate::{
    clipsync::ClipSync,
    log,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamKind {
    Clipboard,
    Audio,
    Keyframe,
    Unknown(u8),
}

pub(crate) fn classify_stream(tag: u8) -> StreamKind {
    match tag {
        STREAM_CLIPBOARD => StreamKind::Clipboard,
        STREAM_AUDIO => StreamKind::Audio,
        STREAM_KEYFRAME => StreamKind::Keyframe,
        other => StreamKind::Unknown(other),
    }
}

/// Accepts incoming unidirectional streams on `conn`, dispatching clipboard
/// transfers to `clip` (when alive) and lossless audio frames to `audio_tx`.
pub async fn accept_uni_loop(
    conn: Connection,
    clip: Option<Weak<ClipSync>>,
    audio_tx: Option<mpsc::UnboundedSender<Bytes>>,
) {
    dispatch(conn, ClipTarget::Active(clip), audio_tx, None).await;
}

#[derive(Clone)]
pub(crate) enum ClipTarget {
    Active(Option<Weak<ClipSync>>),
    Viewer(Option<std::sync::Weak<crate::clipsync::PendingClip>>),
}

pub(crate) async fn dispatch(
    conn: Connection,
    clip: ClipTarget,
    audio_tx: Option<mpsc::UnboundedSender<Bytes>>,
    keyframe_tx: Option<mpsc::UnboundedSender<RxEvent>>,
) {
    loop {
        let mut recv = tokio::select! {
            _ = conn.closed() => break,
            r = conn.accept_uni() => match r {
                Ok(r) => r,
                Err(_) => break,
            },
        };
        let (clip, conn, audio_tx, keyframe_tx) = (clip.clone(), conn.clone(), audio_tx.clone(), keyframe_tx.clone());
        tokio::spawn(crate::session_log::task(async move {
            let mut kind = [0u8; 1];
            if recv.read_exact(&mut kind).await.is_err() {
                return;
            }
            match classify_stream(kind[0]) {
                StreamKind::Clipboard => {
                    let binding = match clip {
                        ClipTarget::Active(clip) => clip,
                        ClipTarget::Viewer(clip) => match clip.and_then(|w| w.upgrade()) {
                            Some(pending) => tokio::select! { _ = conn.closed() => return, c = pending.binding() => c },
                            None => None,
                        },
                    };
                    crate::clipsync::handle_incoming_stream(recv, binding, conn).await;
                }
                StreamKind::Audio => {
                    if let Some(tx) = audio_tx {
                        crate::audio::wasapi::recv_lossless_stream(recv, tx).await;
                    } else {
                        let _ = recv.stop(0u32.into());
                    }
                }
                StreamKind::Keyframe => {
                    let Some(tx) = keyframe_tx else {
                        let _ = recv.stop(0u32.into());
                        return;
                    };
                    match read_keyframe_stream(&mut recv).await {
                        Ok((header, payload)) => {
                            let _ = tx.send(RxEvent::Keyframe { header, payload });
                        }
                        Err(epoch) => {
                            let _ = recv.stop(0u32.into());
                            if let Some(epoch) = epoch && conn.close_reason().is_none() {
                                let _ = tx.send(RxEvent::RestartEpoch(Some(epoch)));
                            }
                        }
                    }
                }
                StreamKind::Unknown(other) => {
                    let _ = recv.stop(0u32.into());
                    log!("uni stream: unknown kind {other}");
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_stream_kinds() {
        assert_eq!(classify_stream(STREAM_CLIPBOARD), StreamKind::Clipboard);
        assert_eq!(classify_stream(STREAM_AUDIO), StreamKind::Audio);
        assert_eq!(classify_stream(STREAM_KEYFRAME), StreamKind::Keyframe);
        assert_eq!(classify_stream(0xFF), StreamKind::Unknown(0xFF));
    }
}
