use std::path::PathBuf;
use tokio::sync::mpsc;

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct FileTransferHandle(mpsc::UnboundedSender<FileCommand>);

impl FileTransferHandle {
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<FileCommand>) {
        let (send, recv) = mpsc::unbounded_channel();
        (Self(send), recv)
    }

    pub fn request(&self, command: FileCommand) -> anyhow::Result<()> {
        self.0.send(command).map_err(|_| anyhow::anyhow!("file transfer worker stopped"))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FileCommand {
    Send { peer: EndpointId, sources: Vec<PathBuf> },
    SendText { peer: EndpointId, text: String },
    Refresh { peer: EndpointId },
    Cancel { peer: EndpointId, job: u128 },
}

impl FileCommand {
    pub(crate) fn peer(&self) -> EndpointId {
        match *self {
            Self::Send { peer, .. } | Self::SendText { peer, .. } | Self::Refresh { peer } | Self::Cancel { peer, .. } => peer,
        }
    }
}

#[derive(Debug)]
pub enum FileUiEvent {
    Jobs { peer: EndpointId, jobs: Vec<TransferSnapshot> },
    Text { from: String, text: String },
    Error { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferSnapshot {
    pub id: u128,
    pub label: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub state: TransferState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TransferState {
    Pending,
    Queued,
    Running,
    Interrupted,
    Complete,
    #[cfg(windows)]
    Partial,
    Cancelled,
    Failed,
}
