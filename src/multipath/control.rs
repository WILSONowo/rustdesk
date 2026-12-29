//! Transport opaque encrypted control copies. Only FramedStream can deliver a
//! record, using the original authentication, order and permission checks.
use super::Role;
use hbb_common::{
    anyhow::{anyhow, ensure},
    tcp::backup::{Port, Record, Sender, MAX_RECORD},
    tokio::{
        self,
        io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
        time::{timeout, Duration},
    },
    ResultType,
};

pub(super) const TAG: u32 = 1 << 30;
const PREFACE: &[u8; 8] = b"RDCTRL01";
const STALL: Duration = Duration::from_millis(1200);

pub(super) async fn write(tx: &mut (impl AsyncWrite + Unpin), record: Record) -> ResultType<()> {
    timeout(STALL, async {
        tx.write_all(&(TAG | record.bytes.len() as u32).to_be_bytes())
            .await?;
        tx.write_all(&record.number.to_be_bytes()).await?;
        tx.write_all(&record.bytes).await?;
        tx.flush().await
    })
    .await.map_err(|_| anyhow!("backup write deadline"))??;
    Ok(())
}

pub(super) async fn read(
    rx: &mut (impl AsyncRead + Unpin),
    tag: u32,
    port: &Sender,
) -> ResultType<()> {
    let size = (tag ^ TAG) as usize;
    ensure!(
        (16..=MAX_RECORD).contains(&size),
        "invalid encrypted record length"
    );
    timeout(STALL, async {
        let number = rx.read_u64().await?;
        let mut data = vec![0; size];
        rx.read_exact(&mut data).await?;
        port.submit(number, data.into())
    })
    .await.map_err(|_| anyhow!("backup write deadline"))??;
    Ok(())
}

pub(super) async fn run(
    conn: &quinn::Connection,
    role: Role,
    port: Option<Port>,
) -> ResultType<()> {
    let Some(port) = port else {
        return std::future::pending().await;
    };
    let (mut tx, mut rx) = timeout(Duration::from_secs(4), async {
        match role {
            Role::Viewer => {
                let (mut tx, rx) = conn.open_bi().await?;
                tx.write_all(PREFACE).await?;
                Ok::<_, hbb_common::anyhow::Error>((tx, rx))
            }
            Role::Host => {
                let (tx, mut rx) = conn.accept_bi().await?;
                let mut tag = [0; 8];
                rx.read_exact(&mut tag).await?;
                ensure!(&tag == PREFACE, "invalid control preface");
                Ok((tx, rx))
            }
        }
    })
    .await??;
    tx.set_priority(8)?;
    let (inbound, mut outbound) = port.split();
    tokio::select! {
        result = async {
            loop {
                let record = outbound.recv().await.ok_or_else(|| anyhow!("control closed"))?;
                write(&mut tx,record).await?;
            }
        } => result,
        result = async {
            loop {
                let mut header = [0;4];
                rx.read_exact(&mut header[..1]).await?;
                timeout(STALL, rx.read_exact(&mut header[1..])).await??;
                read(&mut rx,u32::from_be_bytes(header), &inbound).await?;
            }
        } => result,
    }
}
