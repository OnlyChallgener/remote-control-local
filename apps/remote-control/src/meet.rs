//! Meeting: the small talk between the cores of two computers on their own
//! ALPN, before and besides any desktop session. Each side keeps a
//! connection to each device it shows a card for and says hello on it
//! (`Msg::MeetHi`); the answer says whether the other side knows it
//! (`MeetWelcome`) or not (`MeetRefuse`). A hello also redeems a connection
//! code (its token) and carries changes to the device lists, as does a
//! welcome: "let us remember each other" (asked, then agreed or refused on
//! the other side), "I added you" and "I deleted you" (the other side
//! deletes this computer too).

use std::time::Duration;

use anyhow::{Result, bail};
use iroh::endpoint::{Connection, RecvStream, SendStream};

use crate::proto::{Msg, read_msg};

pub use rc_proto::proto::{
    EVENT_ASK, EVENT_FILES_PENDING, EVENT_FORGET, EVENT_NO, EVENT_NONE, EVENT_REMEMBER, MEET_ALPN as ALPN, REFUSE_BATCH_EXPIRED,
    REFUSE_BATCH_FULL, REFUSE_BATCH_INVALID, REFUSE_CODE_EXPIRED, REFUSE_CODE_UNKNOWN, REFUSE_CODE_USED,
    REFUSE_FORGOTTEN, REFUSE_UNKNOWN,
};

pub fn refusal_text(reason: u8) -> &'static str {
    match reason {
        REFUSE_FORGOTTEN => crate::i18n::tr(
            "对方已把这台电脑从设备列表里删除",
            "The other device has removed this computer from its device list",
        ),
        REFUSE_CODE_EXPIRED => crate::i18n::tr(
            "连接码已过期（超过 1 小时没人用），请对方重新复制一个",
            "Connection code expired (unused for over 1 hour); ask them to copy a new one",
        ),
        REFUSE_CODE_USED => crate::i18n::tr(
            "连接码已被别的设备用过了，请对方重新复制一个",
            "Connection code was already used by another device; ask them to copy a new one",
        ),
        REFUSE_CODE_UNKNOWN => crate::i18n::tr(
            "连接码已失效（对方可能关闭了大厅或重启了软件），请对方重新复制一个",
            "Connection code is no longer valid (the other device may have closed the lobby or restarted); ask them to copy a new one",
        ),
        REFUSE_BATCH_EXPIRED => crate::i18n::tr(
            "批量注册码已过期，请在控制端重新生成",
            "Batch enrollment code has expired; generate a new one on the controller",
        ),
        REFUSE_BATCH_FULL => crate::i18n::tr(
            "批量注册码已达到设备上限，请在控制端重新生成",
            "Batch enrollment code reached its device limit; generate a new one on the controller",
        ),
        REFUSE_BATCH_INVALID => crate::i18n::tr(
            "批量注册码无效或已被撤销，请在控制端重新生成",
            "Batch enrollment code is invalid or revoked; generate a new one on the controller",
        ),
        _ => crate::i18n::tr(
            "对方不认识这台电脑",
            "The other device does not recognize this computer",
        ),
    }
}

const ASK_WAIT: Duration = Duration::from_secs(5);

/// Sends one hello on its own stream and waits for the answer.
pub async fn ask(conn: &Connection, hi: &Msg) -> Result<Msg> {
    ask_within(conn, hi, ASK_WAIT).await
}

/// Sends one hello on its own stream and waits up to `wait` for the answer.
pub async fn ask_within(conn: &Connection, hi: &Msg, wait: Duration) -> Result<Msg> {
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(&hi.encode()).await?;
    let _ = send.finish();
    let m = tokio::time::timeout(wait, read_msg(&mut recv)).await;
    match m {
        Ok(Ok(m @ (Msg::MeetWelcome { .. } | Msg::MeetRefuse { .. }))) => Ok(m),
        Ok(Ok(_)) => bail!("unexpected answer message type"),
        Ok(Err(e)) => Err(e),
        Err(_) => bail!("no answer within {} s", wait.as_secs()),
    }
}

// The request was written, but the peer's answer did not reach us.
#[derive(Debug)]
pub struct AdminAnswerUnknown(anyhow::Error);

impl std::fmt::Display for AdminAnswerUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for AdminAnswerUnknown {}

/// Sends an authenticated remote management request on a meet connection.
pub async fn ask_admin(conn: &Connection, kind: u8, payload: String, wait: Duration) -> Result<(bool, String)> {
    let (mut send, mut recv) = conn.open_bi().await?;
    send.write_all(&Msg::AdminReq { kind, payload }.encode()).await?;
    let _ = send.finish();
    let m = tokio::time::timeout(wait, read_msg(&mut recv)).await;
    match m {
        Ok(Ok(Msg::AdminResp { ok, payload })) => Ok((ok, payload)),
        Ok(Ok(_)) => Err(AdminAnswerUnknown(anyhow::anyhow!("unexpected admin answer message type")).into()),
        Ok(Err(e)) => Err(AdminAnswerUnknown(e.into()).into()),
        Err(_) => Err(AdminAnswerUnknown(anyhow::anyhow!("no admin answer within {} s", wait.as_secs())).into()),
    }
}

/// The next hello or admin request on an incoming meet connection.
pub async fn next_hi(conn: &Connection) -> Result<Option<(Msg, SendStream)>> {
    let (send, mut recv): (SendStream, RecvStream) = match conn.accept_bi().await {
        Ok(s) => s,
        Err(_) => return Ok(None),
    };
    let m = tokio::time::timeout(Duration::from_secs(5), read_msg(&mut recv)).await;
    match m {
        Ok(Ok(m @ (Msg::MeetHi { .. } | Msg::AdminReq { .. } | Msg::BatchEnroll { .. }))) => Ok(Some((m, send))),
        Ok(Ok(_)) => bail!("expected a hello, batch enroll, or admin request"),
        Ok(Err(e)) => Err(e),
        Err(_) => bail!("no hello within 5 s"),
    }
}

pub async fn answer(mut send: SendStream, m: &Msg) -> Result<()> {
    send.write_all(&m.encode()).await?;
    let _ = send.finish();
    Ok(())
}
