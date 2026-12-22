//! Reference-chain handling lives on the FFmpeg thread. A decoder may
//! advance only across contiguous frames or a self-contained keyframe.
use super::Shared;
use crate::{
    codec::{Decoder, Picture},
    proto::Msg,
};
use anyhow::Result;
use rc_proto::reorder::Delivered;
use std::{
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Default)]
struct Chain {
    decoder: Option<Decoder>,
    previous: Option<u32>,
    requested: Option<Instant>,
}

impl Chain {
    fn push(
        &mut self,
        index: u32,
        key: bool,
        bytes: &[u8],
        repair: &UnboundedSender<Msg>,
    ) -> Result<Option<Picture>> {
        if self.previous.is_some_and(|n| n.wrapping_add(1) != index) {
            self.decoder = None;
        }
        self.previous = Some(index);
        if key && self.decoder.is_none() {
            self.decoder = Some(Decoder::new()?);
        }
        if let Some(d) = self.decoder.as_mut() {
            match d.decode(bytes) {
                Ok(Some(pic)) => {
                    self.requested = None;
                    return Ok(Some(pic));
                }
                Ok(None) => {}
                Err(e) => {
                    crate::log!("Video decode failed: {e}");
                    self.decoder = None;
                }
            }
        }
        if self
            .requested
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
        {
            self.requested = Some(Instant::now());
            let _ = repair.send(Msg::NeedKey { epoch: 0 });
        }
        Ok(None)
    }
}

pub(super) fn run(
    frames: Receiver<Delivered>,
    ui: Shared,
    repair: UnboundedSender<Msg>,
    rx_events: UnboundedSender<rc_viewer::video_rx::RxEvent>,
) {
    let mut chain = Chain::default();
    while let Ok(frame) = frames.recv() {
        if frame.header.hevc || frame.header.yuv444 {
            ui.update(|s| s.notice = Some("Host sent an unsupported video codec".into()));
            break;
        }
        match chain.push(frame.frame, frame.header.key, &frame.data, &repair) {
            Ok(Some(pic)) => {
                if frame.header.key {
                    let _ = rx_events.send(rc_viewer::video_rx::RxEvent::KeyDecoded {
                        epoch: frame.epoch,
                        frame: frame.frame,
                    });
                }
                ui.update(|s| {
                    s.decoded += 1;
                    // The sole replaceable slot holds a decoded picture, never H.264.
                    if s.next.replace(pic).is_some() {
                        s.superseded += 1;
                    }
                });
            }
            Ok(None) => {}
            Err(e) => {
                ui.update(|s| s.notice = Some(e.to_string()));
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{codec::Encoder, host::Frame};
    #[test]
    fn lost_reference_waits_for_idr_and_recovers() -> Result<()> {
        let mut enc = Encoder::new(128, 72, 30, 800_000)?;
        let frame = Frame {
            width: 128,
            height: 72,
            stride: 512,
            bgra: vec![128; 512 * 72],
        };
        let mut chain = Chain::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let first = enc.encode(&frame)?;
        assert!(chain.push(u32::MAX, first.key, &first.data, &tx)?.is_some());
        let next = enc.encode(&frame)?;
        assert!(chain.push(0, next.key, &next.data, &tx)?.is_some());
        assert!(rx.try_recv().is_err());
        let _missing = enc.encode(&frame)?;
        let broken = enc.encode(&frame)?;
        assert!(!broken.key);
        assert!(chain.push(2, broken.key, &broken.data, &tx)?.is_none());
        assert!(matches!(rx.try_recv(), Ok(Msg::NeedKey { epoch: 0 })));
        enc.request_key();
        let recovery = enc.encode(&frame)?;
        assert!(chain.push(3, recovery.key, &recovery.data, &tx)?.is_some());
        Ok(())
    }
}
