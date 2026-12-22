use anyhow::bail;
use rc_proto::proto::{MAX_MSG, Msg};

/// Reads one message from the control stream.
pub async fn read_msg(recv: &mut iroh::endpoint::RecvStream) -> anyhow::Result<rc_proto::proto::Msg> {
    read_msg_into(recv, &mut Vec::new()).await
}

/// Reads one message, retaining the payload buffer for the next read.
pub async fn read_msg_into(recv: &mut iroh::endpoint::RecvStream, buf: &mut Vec<u8>) -> anyhow::Result<Msg> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MSG {
        bail!("control message of {len} bytes is too large");
    }
    buf.resize(len, 0);
    if buf.capacity() > 64 * 1024 && len <= 16 * 1024 {
        buf.shrink_to(64 * 1024);
    }
    recv.read_exact(buf).await?;
    Msg::decode(buf)
}
