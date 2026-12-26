//! What the nodes say to each other, over plain TCP on the cluster port.
//!
//! A connection opens with `FSC1`, a kind, and proof of the shared secret:
//!  - `R`: requests one after another, `[u32 len][name \n body]` → `[u32 len][0|1 body]`;
//!  - `S`: one copy of the database;
//!  - `T`: a visitor's connection that reached another node, passed on byte for byte. The
//!    visitor's address comes first, so access rules and rate limits see who it really is.
//!
//! The traffic is not encrypted: the cluster port belongs on a private network.

use super::{Cluster, Snap, Snapshot, SnapshotMeta, Vote, C, FIND_LEADER};
use anyhow::{anyhow, bail, Result};
use openraft::error::{NetworkError, RPCError, ReplicationClosed, StreamingError, Unreachable};
use openraft::network::{RPCOption, RaftNetworkFactory, RaftNetworkV2};
use openraft::raft::{AppendEntriesRequest, AppendError, AppendResult, SnapshotResponse, StreamAppendError, TransferLeaderRequest, TransferLeaderResponse, VoteRequest, VoteResponse};
use openraft::type_config::async_runtime::WatchReceiver;
use openraft::BasicNode;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value as J};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAGIC: &[u8; 4] = b"FSC1";
const MAX_MESSAGE: usize = 256 << 20;
const CONNECT: Duration = Duration::from_millis(1000);

fn proof(c: &Cluster) -> [u8; 32] {
    Sha256::digest(format!("featherstat cluster\n{}", c.args.cluster_secret.as_deref().unwrap_or(""))).into()
}

async fn open(c: &Cluster, addr: &str, kind: u8) -> Result<TcpStream> {
    let mut s = tokio::time::timeout(CONNECT, TcpStream::connect(addr)).await.map_err(|_| anyhow!("no answer"))??;
    s.set_nodelay(true).ok();
    let mut hello = MAGIC.to_vec();
    hello.push(kind);
    hello.extend_from_slice(&proof(c));
    s.write_all(&hello).await?;
    Ok(s)
}

async fn send(s: &mut TcpStream, parts: &[&[u8]]) -> std::io::Result<()> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut b = Vec::with_capacity(4 + len);
    b.extend_from_slice(&(len as u32).to_le_bytes());
    for p in parts {
        b.extend_from_slice(p);
    }
    s.write_all(&b).await
}

async fn recv(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let n = s.read_u32_le().await? as usize;
    if n > MAX_MESSAGE {
        return Err(std::io::Error::other("message too large"));
    }
    let mut b = vec![0u8; n];
    s.read_exact(&mut b).await?;
    Ok(b)
}

async fn ask(s: &mut TcpStream, name: &str, body: &[u8]) -> Result<Vec<u8>> {
    send(s, &[name.as_bytes(), b"\n", body]).await?;
    let mut b = recv(s).await?;
    if b.is_empty() {
        bail!("an empty answer");
    }
    let ok = b.remove(0) == 0;
    if !ok {
        bail!("{}", String::from_utf8_lossy(&b));
    }
    Ok(b)
}

/// One JSON question to another node.
pub async fn call(c: &Cluster, addr: &str, name: &str, body: &J) -> Result<J> {
    let work = async {
        let mut s = open(c, addr, b'R').await?;
        Ok(serde_json::from_slice(&ask(&mut s, name, body.to_string().as_bytes()).await?)?)
    };
    tokio::time::timeout(Duration::from_secs(3), work).await.map_err(|_| anyhow!("no answer"))?
}

// ---------------------------------------------------------------- raft's client

pub struct Factory(Arc<Cluster>);
impl Factory {
    pub fn new(c: Arc<Cluster>) -> Factory {
        Factory(c)
    }
}

pub struct Client {
    c: Arc<Cluster>,
    addr: String,
    conn: Option<TcpStream>,
}

impl RaftNetworkFactory<C> for Factory {
    type Network = Client;
    async fn new_client(&mut self, _target: u64, node: &BasicNode) -> Client {
        Client { c: self.0.clone(), addr: node.addr.clone(), conn: None }
    }
}

impl Client {
    async fn rpc<Q: Serialize, A: DeserializeOwned>(&mut self, name: &str, q: &Q, option: &RPCOption) -> Result<A, RPCError<C>> {
        let body = postcard::to_allocvec(q).map_err(|e| NetworkError::new(&e))?;
        // (taken out while in use: if this future is dropped half-way, so is the connection)
        let conn = self.conn.take();
        let kept = conn.is_some();
        let work = async {
            let mut s = match conn {
                Some(s) => s,
                None => open(&self.c, &self.addr, b'R').await.map_err(|e| (true, e))?,
            };
            let a = ask(&mut s, name, &body).await.map_err(|e| (false, e))?;
            Ok::<_, (bool, anyhow::Error)>((s, a))
        };
        // an entry can be large (a day's worth of settings, a burst of events): give the bytes time
        let ttl = option.hard_ttl() + Duration::from_millis((body.len() >> 14) as u64);
        match tokio::time::timeout(ttl, work).await {
            Ok(Ok((s, a))) => {
                self.conn = Some(s);
                postcard::from_bytes(&a).map_err(|e| NetworkError::new(&e).into())
            }
            // a kept connection may simply have been closed since: worth another try at once
            Ok(Err((refused, e))) if !refused && kept => Err(NetworkError::from_string(e).into()),
            Ok(Err((_, e))) => Err(Unreachable::from_string(e).into()),
            Err(_) => Err(Unreachable::from_string(format!("{} did not answer in {} ms", self.addr, ttl.as_millis())).into()),
        }
    }

    async fn send_copy(&self, vote: Vote, meta: SnapshotMeta) -> Result<SnapshotResponse<C>> {
        let path = self.c.dir.join(format!("out-{:08x}.duckdb", rand::random::<u32>()));
        let res = async {
            self.c.settle(Some(path.clone())).await?;
            let mut f = tokio::fs::File::open(&path).await?;
            let len = f.metadata().await?.len();
            tracing::info!("cluster: sending the database to {} ({:.0} MB)", self.addr, len as f64 / 1e6);
            let mut s = open(&self.c, &self.addr, b'S').await?;
            send(&mut s, &[&serde_json::to_vec(&json!({"vote": vote, "meta": meta, "len": len}))?]).await?;
            let mut hash = xxhash_rust::xxh3::Xxh3::new();
            let mut buf = vec![0u8; 1 << 20];
            let mut left = len;
            while left > 0 {
                let n = f.read(&mut buf).await?;
                if n == 0 {
                    bail!("the copy is shorter than it was");
                }
                hash.update(&buf[..n]);
                tokio::time::timeout(Duration::from_secs(30), s.write_all(&buf[..n])).await.map_err(|_| anyhow!("the transfer stalled"))??;
                left -= n as u64;
            }
            s.write_all(&hash.digest().to_le_bytes()).await?;
            let a = tokio::time::timeout(Duration::from_secs(300), recv(&mut s)).await.map_err(|_| anyhow!("no answer after the transfer"))??;
            match a.split_first() {
                Some((0, b)) => Ok(postcard::from_bytes(b)?),
                Some((_, b)) => bail!("{}", String::from_utf8_lossy(b)),
                None => bail!("an empty answer"),
            }
        }
        .await;
        std::fs::remove_file(&path).ok();
        res
    }
}

impl RaftNetworkV2<C> for Client {
    type SnapshotData = Snap;

    async fn append_entries(&mut self, rpc: AppendEntriesRequest<C>, option: RPCOption) -> Result<AppendResult<C>, RPCError<C>> {
        // (sent without the conflict hint: a node whose log differs is probed a few times more)
        let r: Result<Option<super::LogId>, StreamAppendError<C>> = self.rpc("append", &rpc, &option).await?;
        Ok(r.map_err(AppendError::from))
    }
    async fn vote(&mut self, rpc: VoteRequest<C>, option: RPCOption) -> Result<VoteResponse<C>, RPCError<C>> {
        self.rpc("vote", &rpc, &option).await
    }
    async fn pre_vote(&mut self, rpc: VoteRequest<C>, option: RPCOption) -> Result<VoteResponse<C>, RPCError<C>> {
        self.rpc("pre_vote", &rpc, &option).await
    }
    async fn transfer_leader(&mut self, rpc: TransferLeaderRequest<C>, option: RPCOption) -> Result<TransferLeaderResponse<C>, RPCError<C>> {
        self.rpc("transfer", &rpc, &option).await
    }
    async fn full_snapshot(&mut self, vote: Vote, snapshot: Snapshot, cancel: impl std::future::Future<Output = ReplicationClosed> + Send + 'static, _option: RPCOption) -> Result<SnapshotResponse<C>, StreamingError<C>> {
        tokio::select! {
            closed = cancel => Err(closed.into()),
            res = self.send_copy(vote, snapshot.meta) => res.map_err(|e| {
                tracing::warn!("cluster: sending the database to {} failed: {e:#}", self.addr);
                StreamingError::Unreachable(Unreachable::from_string(format!("{e:#}")))
            }),
        }
    }
}

// ---------------------------------------------------------------- the server side

/// Connections for the web server: visitors of this node, and those other nodes pass on.
pub struct Front {
    rx: tokio::sync::mpsc::Receiver<(TcpStream, SocketAddr)>,
    addr: SocketAddr,
}

impl axum::serve::Listener for Front {
    type Io = TcpStream;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        match self.rx.recv().await {
            Some(x) => x,
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.addr)
    }
}

pub async fn listen(c: Arc<Cluster>) -> Result<Front> {
    let app = c.app();
    let (tx, rx) = tokio::sync::mpsc::channel(1024);
    let addr: SocketAddr = format!("{}:{}", app.cfg.bind, app.cfg.port).parse()?;
    let public = TcpListener::bind(addr).await?;
    let port = c.addr().rsplit_once(':').map(|x| x.1).unwrap_or("7710");
    let inner = c.args.cluster_bind.clone().unwrap_or_else(|| format!("0.0.0.0:{port}"));
    let nodes = TcpListener::bind(&inner).await.map_err(|e| anyhow!("the cluster port {inner}: {e}"))?;

    let (c2, tx2) = (c.clone(), tx.clone());
    c.rt.get().unwrap().spawn(async move {
        loop {
            match nodes.accept().await {
                Ok((s, _)) => {
                    s.set_nodelay(true).ok();
                    let (c, tx) = (c2.clone(), tx2.clone());
                    tokio::spawn(async move {
                        if let Err(e) = node(c, s, tx).await {
                            tracing::debug!("cluster connection: {e:#}");
                        }
                    });
                }
                Err(e) => {
                    tracing::warn!("cluster port: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
    // on the main runtime: the web server's connections live where its handlers run
    tokio::spawn(async move {
        loop {
            match public.accept().await {
                Ok((s, from)) => {
                    s.set_nodelay(true).ok();
                    tokio::spawn(visitor(c.clone(), s, from, tx.clone()));
                }
                Err(e) => {
                    tracing::warn!("listener: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    });
    Ok(Front { rx, addr })
}

/// A connection to the public port: answered here when this node leads, passed on when not.
async fn visitor(c: Arc<Cluster>, mut s: TcpStream, from: SocketAddr, tx: tokio::sync::mpsc::Sender<(TcpStream, SocketAddr)>) {
    let t0 = tokio::time::Instant::now();
    loop {
        if c.active() {
            tx.send((s, from)).await.ok();
            return;
        }
        let leader = c.leader.borrow().clone().filter(|l| l != c.addr());
        if let Some(l) = leader {
            if let Ok(mut up) = open(&c, &l, b'T').await {
                // the other side says when it is ready to answer (a leader may have just been elected)
                let ready = async {
                    send(&mut up, &[from.to_string().as_bytes()]).await?;
                    up.read_u8().await
                };
                if matches!(tokio::time::timeout(Duration::from_secs(4), ready).await, Ok(Ok(1))) {
                    tokio::io::copy_bidirectional(&mut s, &mut up).await.ok();
                    return;
                }
            }
        }
        if t0.elapsed() > FIND_LEADER {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut buf = [0u8; 4096];
    tokio::time::timeout(Duration::from_secs(1), s.read(&mut buf)).await.ok();
    let body = r#"{"error":"no_leader","message":"The cluster has no leader at the moment: fewer than half of its nodes can reach each other. Try again shortly."}"#;
    let text = format!("HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nRetry-After: 2\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    s.write_all(text.as_bytes()).await.ok();
    s.shutdown().await.ok();
    // let the answer arrive before the connection is torn down with unread request bytes in it
    let _ = tokio::time::timeout(Duration::from_secs(1), async { while matches!(s.read(&mut buf).await, Ok(n) if n > 0) {} }).await;
}

async fn node(c: Arc<Cluster>, mut s: TcpStream, tx: tokio::sync::mpsc::Sender<(TcpStream, SocketAddr)>) -> Result<()> {
    let mut hello = [0u8; 37];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut hello)).await??;
    let same = hello[5..].iter().zip(proof(&c)).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    if &hello[..4] != MAGIC || !same {
        tracing::warn!("cluster port: refused a connection from {} (wrong secret?)", s.peer_addr().map(|a| a.to_string()).unwrap_or_default());
        bail!("refused");
    }
    match hello[4] {
        b'T' => {
            let from: SocketAddr = String::from_utf8(recv(&mut s).await?)?.parse()?;
            let t0 = tokio::time::Instant::now();
            while !c.active() {
                if t0.elapsed() > Duration::from_secs(3) {
                    s.write_u8(0).await?;
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            s.write_u8(1).await?;
            // from here on it belongs to the web server's runtime
            let std = s.into_std()?;
            let main = c.main.get().ok_or_else(|| anyhow!("starting"))?.clone();
            let s = {
                let _in = main.enter();
                TcpStream::from_std(std)?
            };
            tx.send((s, from)).await.ok();
            Ok(())
        }
        b'S' => {
            let res = receive(&c, &mut s).await;
            match res {
                Ok(r) => send(&mut s, &[&[0], &postcard::to_allocvec(&r)?]).await?,
                Err(e) => send(&mut s, &[&[1], format!("{e:#}").as_bytes()]).await?,
            }
            Ok(())
        }
        b'R' => loop {
            let msg = recv(&mut s).await?;
            let at = msg.iter().position(|b| *b == b'\n').ok_or_else(|| anyhow!("malformed"))?;
            let name = std::str::from_utf8(&msg[..at])?;
            match answer(&c, name, &msg[at + 1..]).await {
                Ok(b) => send(&mut s, &[&[0], &b]).await?,
                Err(e) => send(&mut s, &[&[1], format!("{e:#}").as_bytes()]).await?,
            }
        },
        k => bail!("unknown kind {k}"),
    }
}

async fn answer(c: &Arc<Cluster>, name: &str, body: &[u8]) -> Result<Vec<u8>> {
    let raft = c.raft.get().ok_or_else(|| anyhow!("starting"))?;
    if c.stopping.load(Ordering::SeqCst) && name != "transfer" {
        bail!("stopping");
    }
    Ok(match name {
        "append" => postcard::to_allocvec(&raft.append_entries(postcard::from_bytes(body)?).await?.map_err(StreamAppendError::from))?,
        "vote" => postcard::to_allocvec(&raft.vote(postcard::from_bytes(body)?).await?)?,
        "pre_vote" => postcard::to_allocvec(&raft.pre_vote(postcard::from_bytes(body)?).await?)?,
        "transfer" => postcard::to_allocvec(&raft.handle_transfer_leader(postcard::from_bytes(body)?).await?)?,
        "/state" => {
            let m = raft.metrics().borrow_watched().clone();
            let member = m.membership_config.voter_ids().next().is_some();
            serde_json::to_vec(&json!({"member": member, "leader": c.leader.borrow().clone()}))?
        }
        "/salt" => {
            let j: J = serde_json::from_slice(body)?;
            let salt: Vec<u8> = serde_json::from_value(j["salt"].clone())?;
            let day = j["day"].as_i64().ok_or_else(|| anyhow!("no day"))?;
            c.app().set_salt(day, salt.try_into().map_err(|_| anyhow!("a salt has 16 bytes"))?)?;
            b"{}".to_vec()
        }
        "/join" => serde_json::to_vec(&super::asked_to_join(c, &serde_json::from_slice(body)?)?)?,
        _ => bail!("unknown request {name}"),
    })
}

async fn receive(c: &Arc<Cluster>, s: &mut TcpStream) -> Result<SnapshotResponse<C>> {
    #[derive(serde::Deserialize)]
    struct Head {
        vote: Vote,
        meta: SnapshotMeta,
        len: u64,
    }
    let raft = c.raft.get().ok_or_else(|| anyhow!("starting"))?;
    let h: Head = serde_json::from_slice(&recv(s).await?)?;
    tracing::info!("cluster: receiving a copy of the database ({:.0} MB)", h.len as f64 / 1e6);
    let path = c.dir.join(format!("in-{:08x}.duckdb", rand::random::<u32>()));
    let res = async {
        let mut f = tokio::fs::File::create(&path).await?;
        let mut hash = xxhash_rust::xxh3::Xxh3::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut left = h.len;
        while left > 0 {
            let want = buf.len().min(left as usize);
            let n = tokio::time::timeout(Duration::from_secs(30), s.read(&mut buf[..want])).await.map_err(|_| anyhow!("the transfer stalled"))??;
            if n == 0 {
                bail!("the transfer was cut off");
            }
            hash.update(&buf[..n]);
            f.write_all(&buf[..n]).await?;
            left -= n as u64;
        }
        if s.read_u64_le().await? != hash.digest() {
            bail!("the copy arrived damaged");
        }
        f.sync_all().await?;
        Ok(raft.install_full_snapshot(h.vote, Snapshot { meta: h.meta, snapshot: Snap::File(path.clone()) }).await?)
    }
    .await;
    // (installed = moved away)
    std::fs::remove_file(&path).ok();
    res
}
