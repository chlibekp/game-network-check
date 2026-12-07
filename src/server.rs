//! The game-server simulator. Accepts many concurrent sessions over UDP and TCP, replays the
//! downstream half of each game's traffic profile and reports what it saw upstream.

use crate::games::{self, Transport};
use crate::impair::{Impairer, Impairment, Verdict};
use crate::protocol::{self, Control, FinalStats, Header, PktType, ServerStatus, WireStyle, Writer, flags};
use crate::stats::{Jitter, SeqEvent, SeqTracker};
use crate::util::{Rng, instant_at, now_us};
use anyhow::{Context, Result};
use console::style;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::sleep_until;

#[derive(Clone)]
pub struct ServerConfig {
    pub bind: IpAddr,
    pub ports: Vec<u16>,
    pub impair: Impairment,
    pub name: String,
    pub quiet: bool,
    pub max_sessions: usize,
    pub udp: bool,
    pub tcp: bool,
}

struct Ctx {
    cfg: ServerConfig,
    active: AtomicUsize,
    total: AtomicU64,
    seed: AtomicU64,
}

impl Ctx {
    fn log(&self, line: String) {
        if !self.cfg.quiet {
            println!("{line}");
        }
    }
    fn seed(&self) -> u64 {
        self.seed.fetch_add(0x9E37_79B9, Ordering::Relaxed)
    }
}

struct Inbound {
    data: Vec<u8>,
    recv_us: u64,
    from: SocketAddr,
}

#[derive(Clone)]
enum Out {
    Udp(Arc<UdpSocket>),
    Tcp(mpsc::UnboundedSender<(u64, Vec<u8>)>),
}

/// Start all listeners. Returns the bound local addresses (useful when port 0 was requested)
/// and a future that runs the server forever.
pub async fn start(cfg: ServerConfig) -> Result<(Vec<SocketAddr>, tokio::task::JoinHandle<()>)> {
    let ctx = Arc::new(Ctx {
        cfg: cfg.clone(),
        active: AtomicUsize::new(0),
        total: AtomicU64::new(0),
        seed: AtomicU64::new(Rng::from_entropy().next_u64()),
    });
    let mut addrs = Vec::new();
    let mut handles = Vec::new();
    for &port in &cfg.ports {
        // Bind UDP first; with port 0 the TCP listener reuses the same number.
        let mut port = port;
        if cfg.udp {
            let sock = UdpSocket::bind(SocketAddr::new(cfg.bind, port))
                .await
                .with_context(|| format!("binding UDP {}:{port}", cfg.bind))?;
            let local = sock.local_addr()?;
            port = local.port();
            addrs.push(local);
            handles.push(tokio::spawn(udp_listener(Arc::new(sock), ctx.clone())));
        }
        if cfg.tcp {
            let listener = TcpListener::bind(SocketAddr::new(cfg.bind, port))
                .await
                .with_context(|| format!("binding TCP {}:{port}", cfg.bind))?;
            if !cfg.udp {
                addrs.push(listener.local_addr()?);
            }
            handles.push(tokio::spawn(tcp_listener(listener, ctx.clone())));
        }
    }
    let join = tokio::spawn(async move {
        for h in handles {
            let _ = h.await;
        }
    });
    Ok((addrs, join))
}

async fn udp_listener(sock: Arc<UdpSocket>, ctx: Arc<Ctx>) {
    let mut sessions: HashMap<u32, mpsc::Sender<Inbound>> = HashMap::new();
    let mut buf = vec![0u8; 65536];
    let port = sock.local_addr().map(|a| a.port()).unwrap_or(0);
    let mut since_purge = 0u32;
    loop {
        let (n, from) = match sock.recv_from(&mut buf).await {
            Ok(v) => v,
            // Windows reports ICMP port-unreachable as WSAECONNRESET on the next recv.
            Err(_) => continue,
        };
        let recv_us = now_us();
        let data = buf[..n].to_vec();
        let Ok((h, _)) = protocol::parse(&data) else { continue };
        since_purge += 1;
        if since_purge > 4096 {
            sessions.retain(|_, tx| !tx.is_closed());
            since_purge = 0;
        }
        if let Some(tx) = sessions.get(&h.session) {
            match tx.try_send(Inbound { data, recv_us, from }) {
                Ok(()) => continue,
                Err(mpsc::error::TrySendError::Full(_)) => continue,
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    sessions.remove(&h.session);
                }
            }
        }
        if h.ptype != PktType::Hello {
            continue;
        }
        let Ok((_, mut r)) = protocol::parse(&buf[..n]) else { continue };
        let Ok(hello) = protocol::read_hello(&mut r) else { continue };
        if let Some(reason) = admission(&ctx, &hello) {
            let mut rng = Rng::new(ctx.seed());
            let pkt = reject_packet(&h, &reason, &mut rng);
            let _ = sock.send_to(&pkt, from).await;
            continue;
        }
        let (tx, rx) = mpsc::channel(4096);
        let _ = tx.try_send(Inbound { data: buf[..n].to_vec(), recv_us, from });
        sessions.insert(h.session, tx);
        let label = format!("udp/{port}");
        tokio::spawn(session_task(h, hello, from, Out::Udp(sock.clone()), rx, ctx.clone(), label));
    }
}

async fn tcp_listener(listener: TcpListener, ctx: Arc<Ctx>) {
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    loop {
        let Ok((stream, from)) = listener.accept().await else { continue };
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let _ = tcp_conn(stream, from, ctx, port).await;
        });
    }
}

async fn tcp_conn(stream: TcpStream, from: SocketAddr, ctx: Arc<Ctx>, port: u16) -> Result<()> {
    stream.set_nodelay(true)?;
    let (mut rd, mut wr) = stream.into_split();
    let first = tokio::time::timeout(Duration::from_secs(10), protocol::read_frame(&mut rd)).await??;
    let recv_us = now_us();
    let (h, mut r) = protocol::parse(&first)?;
    if h.ptype != PktType::Hello {
        anyhow::bail!("expected hello");
    }
    let hello = protocol::read_hello(&mut r)?;
    if let Some(reason) = admission(&ctx, &hello) {
        let mut rng = Rng::new(ctx.seed());
        let pkt = reject_packet(&h, &reason, &mut rng);
        wr.write_all(&protocol::frame(&pkt)).await?;
        return Ok(());
    }
    let (wtx, mut wrx) = mpsc::unbounded_channel::<(u64, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((release_us, body)) = wrx.recv().await {
            if release_us > now_us() {
                sleep_until(instant_at(release_us).into()).await;
            }
            if wr.write_all(&protocol::frame(&body)).await.is_err() {
                break;
            }
        }
    });
    let (tx, rx) = mpsc::channel(4096);
    let _ = tx.send(Inbound { data: first.clone(), recv_us, from }).await;
    tokio::spawn(session_task(h, hello, from, Out::Tcp(wtx), rx, ctx, format!("tcp/{port}")));
    loop {
        let frame = match protocol::read_frame(&mut rd).await {
            Ok(f) => f,
            Err(_) => break,
        };
        if tx.send(Inbound { data: frame, recv_us: now_us(), from }).await.is_err() {
            break;
        }
    }
    Ok(())
}

fn admission(ctx: &Ctx, hello: &protocol::Hello) -> Option<String> {
    if hello.version != protocol::PROTO_VERSION {
        return Some(format!(
            "protocol version mismatch (server {}, client {})",
            protocol::PROTO_VERSION,
            hello.version
        ));
    }
    if ctx.active.load(Ordering::Relaxed) >= ctx.cfg.max_sessions {
        return Some(format!("server full ({} sessions)", ctx.cfg.max_sessions));
    }
    None
}

fn reject_packet(h: &Header, reason: &str, rng: &mut Rng) -> Vec<u8> {
    let hdr = Header { ptype: PktType::Reject, flags: 0, session: h.session, seq: 0, ts_us: now_us() };
    let mut w = Writer::new(WireStyle::Opaque, &hdr, 0, rng);
    w.str(reason);
    w.finish(0, rng)
}

/// FIFO delay line: items are released in order at (monotonic) release times.
fn delay_line<T: Send + 'static>(mut deliver: impl FnMut(T) + Send + 'static) -> mpsc::UnboundedSender<(u64, T)> {
    let (tx, mut rx) = mpsc::unbounded_channel::<(u64, T)>();
    tokio::spawn(async move {
        while let Some((release_us, item)) = rx.recv().await {
            if release_us > now_us() {
                sleep_until(instant_at(release_us).into()).await;
            }
            deliver(item);
        }
    });
    tx
}

type UdpLine = mpsc::UnboundedSender<(u64, (Vec<u8>, SocketAddr, bool))>;

fn udp_delay_line(sock: Arc<UdpSocket>) -> UdpLine {
    delay_line(move |(pkt, addr, dup): (Vec<u8>, SocketAddr, bool)| {
        let _ = sock.try_send_to(&pkt, addr);
        if dup {
            let _ = sock.try_send_to(&pkt, addr);
        }
    })
}

struct Session {
    id: u32,
    down_line: Option<UdpLine>,
    out: Out,
    addr: SocketAddr,
    wire: WireStyle,
    rng: Rng,
    down_imp: Impairer,
    up_imp: Impairer,
    tcp_release_us: u64,
    up: SeqTracker,
    up_jitter: Jitter,
    pending: VecDeque<(u32, u64)>,
    ctrl: Control,
    last_burst: u16,
    down_seq: u32,
    down_bytes: u64,
    rebinds: u32,
    finished: Option<Vec<u8>>,
}

impl Session {
    fn is_tcp(&self) -> bool {
        matches!(self.out, Out::Tcp(_))
    }

    /// Send a packet, optionally through the impairment emulator.
    fn send(&mut self, pkt: Vec<u8>, impair: bool) {
        self.down_bytes += pkt.len() as u64;
        let verdict = if impair && self.down_imp.active() {
            self.down_imp.decide()
        } else {
            Verdict::Deliver(Duration::ZERO, false)
        };
        match (&self.out, verdict) {
            (Out::Udp(_), Verdict::Drop) => {}
            (Out::Udp(sock), Verdict::Overtake(d)) => {
                let (sock, addr) = (sock.clone(), self.addr);
                tokio::spawn(async move {
                    tokio::time::sleep(d).await;
                    let _ = sock.send_to(&pkt, addr).await;
                });
            }
            (Out::Udp(sock), Verdict::Deliver(d, dup)) => {
                let sock = sock.clone();
                let addr = self.addr;
                if impair && self.down_imp.active() {
                    let line = self.down_line.get_or_insert_with(|| udp_delay_line(sock));
                    let _ = line.send((now_us() + d.as_micros() as u64, (pkt, addr, dup)));
                } else if d.is_zero() && !dup {
                    if let Err(e) = sock.try_send_to(&pkt, addr)
                        && e.kind() == std::io::ErrorKind::WouldBlock
                    {
                        tokio::spawn(async move {
                            let _ = sock.send_to(&pkt, addr).await;
                        });
                    }
                } else {
                    tokio::spawn(async move {
                        tokio::time::sleep(d).await;
                        let _ = sock.send_to(&pkt, addr).await;
                        if dup {
                            let _ = sock.send_to(&pkt, addr).await;
                        }
                    });
                }
            }
            (Out::Tcp(tx), v) => {
                // TCP never loses data: a "lost" segment costs a retransmission timeout instead.
                let d = match v {
                    Verdict::Drop => Duration::from_millis(200),
                    Verdict::Deliver(d, _) | Verdict::Overtake(d) => d,
                };
                let release = (now_us() + d.as_micros() as u64).max(self.tcp_release_us);
                self.tcp_release_us = release;
                let _ = tx.send((release, pkt));
            }
        }
    }

    fn header(&mut self, ptype: PktType, flags: u8) -> Header {
        let seq = if ptype == PktType::ServerData {
            let s = self.down_seq;
            self.down_seq += 1;
            s
        } else {
            0
        };
        Header { ptype, flags, session: self.id, seq, ts_us: now_us() }
    }

    fn send_data(&mut self, flags: u8, size: usize) {
        let h = self.header(PktType::ServerData, flags);
        let now = now_us();
        let mut acks = Vec::new();
        while acks.len() < 40 {
            let Some((seq, rx)) = self.pending.pop_front() else { break };
            acks.push((seq, now.saturating_sub(rx).min(u32::MAX as u64) as u32));
        }
        let status = ServerStatus {
            up_received: self.up.received as u32,
            up_max_seq: self.up.max_seq.unwrap_or(protocol::NO_SEQ),
            up_jitter_us: self.up_jitter.value_us as u32,
            acks,
        };
        let mut w = Writer::new(self.wire, &h, self.id, &mut self.rng);
        protocol::write_status(&mut w, &status);
        let pkt = w.finish(size, &mut self.rng);
        self.send(pkt, true);
    }

    fn sample_size(&mut self, mean: f64, spread: f64) -> usize {
        (mean + self.rng.normal() * spread * 0.5).clamp(24.0, protocol::MAX_PACKET as f64) as usize
    }

    fn final_stats(&self, up_sent: u32) -> FinalStats {
        let runs = self.up.loss_runs(up_sent);
        FinalStats {
            up_received: self.up.received as u32,
            up_duplicates: self.up.duplicates as u32,
            up_out_of_order: self.up.out_of_order as u32,
            up_loss_events: runs.events,
            up_max_burst: runs.max_burst,
            up_jitter_us: self.up_jitter.value_us as u32,
            down_sent: self.down_seq,
            nat_rebinds: self.rebinds,
        }
    }
}

fn period(rate_x10: u16) -> Option<Duration> {
    if rate_x10 == 0 { None } else { Some(Duration::from_secs_f64(10.0 / rate_x10 as f64)) }
}

fn advance(next: &mut Instant, p: Duration) {
    *next += p;
    let now = Instant::now();
    if *next + Duration::from_millis(250) < now {
        *next = now;
    }
}

async fn session_task(
    hello_h: Header,
    hello: protocol::Hello,
    from: SocketAddr,
    out: Out,
    mut rx: mpsc::Receiver<Inbound>,
    ctx: Arc<Ctx>,
    label: String,
) {
    ctx.active.fetch_add(1, Ordering::Relaxed);
    let n = ctx.total.fetch_add(1, Ordering::Relaxed) + 1;
    let game = games::find_game(&hello.game);
    let game_name = game.as_ref().map(|g| g.name).unwrap_or(hello.game.as_str()).to_string();
    let is_tcp = matches!(out, Out::Tcp(_));
    let wire = match (&game, is_tcp) {
        (Some(g), _) if (g.transport == Transport::Tcp) == is_tcp => g.wire,
        (_, true) => WireStyle::MinecraftTcp,
        _ => WireStyle::Opaque,
    };
    let start = Instant::now();
    ctx.log(format!(
        "{} {}  {} #{n} {}  {}  {}  {}  {}",
        style(chrono_now()).dim(),
        style("▶").green().bold(),
        style("session").dim(),
        style(format!("{:08x}", hello_h.session)).cyan(),
        style(from).bold(),
        style(format!("{game_name} · {} · {}s", hello.scenario, hello.duration_s)).yellow(),
        style(&label).dim(),
        style(&hello.client).dim(),
    ));

    let seed = ctx.seed();
    let mut s = Session {
        id: hello_h.session,
        down_line: None,
        out,
        addr: from,
        wire,
        rng: Rng::new(seed),
        down_imp: Impairer::new(ctx.cfg.impair.clone(), seed ^ 1),
        up_imp: Impairer::new(ctx.cfg.impair.clone(), seed ^ 2),
        tcp_release_us: 0,
        up: SeqTracker::default(),
        up_jitter: Jitter::default(),
        pending: VecDeque::new(),
        ctrl: Control { down_rate_x10: 100, down_size: 200, down_spread: 50, ..Default::default() },
        last_burst: 0,
        down_seq: 0,
        down_bytes: 0,
        rebinds: 0,
        finished: None,
    };

    let (delay_tx, mut delay_rx) = mpsc::unbounded_channel::<Inbound>();
    let up_line = {
        let tx = delay_tx.clone();
        delay_line(move |m: Inbound| {
            let _ = tx.send(Inbound { recv_us: now_us(), ..m });
        })
    };
    let mut up_release_us = 0u64;
    let mut next_tick = Instant::now();
    let mut next_voice = Instant::now();
    let mut next_load = Instant::now();
    let mut last_rx = Instant::now();
    let mut linger_until: Option<Instant> = None;
    let mut up_sent_final = 0u32;

    loop {
        let idle_deadline = linger_until.unwrap_or(last_rx + Duration::from_secs(15));
        let active = s.finished.is_none();
        let tick_p = period(s.ctrl.down_rate_x10);
        let voice_on = s.ctrl.voice;
        let load_p = period(s.ctrl.load_rate_x10);
        tokio::select! {
            biased;
            m = rx.recv() => {
                let Some(m) = m else { break };
                last_rx = Instant::now();
                // Upstream impairment: drop or delay before the "server" sees the packet.
                // Session control (hello/bye) is exempt so tests always start and finish cleanly.
                let is_data = protocol::parse(&m.data).map(|(h, _)| h.ptype == PktType::ClientData).unwrap_or(false);
                if is_data && s.up_imp.active() {
                    let tcp = s.is_tcp();
                    match s.up_imp.decide() {
                        Verdict::Drop if !tcp => continue,
                        Verdict::Overtake(d) if !tcp => {
                            let tx = delay_tx.clone();
                            tokio::spawn(async move {
                                tokio::time::sleep(d).await;
                                let _ = tx.send(Inbound { recv_us: now_us(), ..m });
                            });
                            continue;
                        }
                        v => {
                            let d = match v { Verdict::Drop => Duration::from_millis(200), Verdict::Deliver(d, _) | Verdict::Overtake(d) => d };
                            // Keep TCP strictly ordered (retransmission delays hold back later data).
                            let release = (now_us() + d.as_micros() as u64).max(up_release_us);
                            up_release_us = release;
                            let _ = up_line.send((release, m));
                            continue;
                        }
                    }
                }
                handle_inbound(&mut s, m, &ctx, &mut linger_until, &mut up_sent_final);
            }
            Some(m) = delay_rx.recv() => {
                handle_inbound(&mut s, m, &ctx, &mut linger_until, &mut up_sent_final);
            }
            _ = sleep_until(next_tick.into()), if active && tick_p.is_some() => {
                let size = s.sample_size(s.ctrl.down_size as f64, s.ctrl.down_spread as f64);
                s.send_data(0, size);
                advance(&mut next_tick, tick_p.unwrap());
            }
            _ = sleep_until(next_voice.into()), if active && voice_on => {
                let size = s.sample_size(110.0, 30.0);
                s.send_data(flags::VOICE, size);
                advance(&mut next_voice, Duration::from_millis(20));
            }
            _ = sleep_until(next_load.into()), if active && load_p.is_some() => {
                let size = s.ctrl.load_size as usize;
                s.send_data(flags::LOAD, size);
                advance(&mut next_load, load_p.unwrap());
            }
            _ = sleep_until(idle_deadline.into()) => break,
        }
    }

    ctx.active.fetch_sub(1, Ordering::Relaxed);
    let secs = start.elapsed().as_secs_f64();
    let (mark, what) = if s.finished.is_some() {
        let lost = up_sent_final.saturating_sub(s.up.received as u32);
        let pct = if up_sent_final > 0 { lost as f64 * 100.0 / up_sent_final as f64 } else { 0.0 };
        (
            style("■").blue().bold(),
            format!(
                "finished in {secs:.1}s · upstream loss {pct:.2}% ({lost}/{up_sent_final}) · sent {} pkts / {}",
                s.down_seq,
                crate::util::fmt_bytes(s.down_bytes)
            ),
        )
    } else {
        (
            style("✖").red().bold(),
            format!("timed out after {secs:.1}s (client vanished) · received {} pkts", s.up.received),
        )
    };
    ctx.log(format!(
        "{} {}  {} {}  {}",
        style(chrono_now()).dim(),
        mark,
        style("session").dim(),
        style(format!("{:08x}", s.id)).cyan(),
        what
    ));
}

fn handle_inbound(s: &mut Session, m: Inbound, ctx: &Ctx, linger_until: &mut Option<Instant>, up_sent_final: &mut u32) {
    let Ok((h, mut r)) = protocol::parse(&m.data) else { return };
    if h.session != s.id {
        return;
    }
    if !s.is_tcp() && m.from != s.addr {
        s.addr = m.from;
        s.rebinds += 1;
    }
    match h.ptype {
        PktType::Hello => {
            let hdr = s.header(PktType::Welcome, 0);
            let mut w = Writer::new(s.wire, &hdr, s.id, &mut s.rng);
            w.str(&ctx.cfg.name).str(&ctx.cfg.impair.describe());
            let pkt = w.finish(0, &mut s.rng);
            s.send(pkt, false);
        }
        PktType::ClientData => {
            if s.finished.is_some() {
                return;
            }
            match s.up.record(h.seq) {
                SeqEvent::Duplicate => return,
                SeqEvent::New | SeqEvent::Late => {}
            }
            s.up_jitter.update(h.ts_us, m.recv_us);
            s.pending.push_back((h.seq, m.recv_us));
            if s.pending.len() > 2048 {
                s.pending.pop_front();
            }
            if let Ok(c) = r.control() {
                if c.burst_id != s.last_burst && c.burst_count > 0 {
                    s.last_burst = c.burst_id;
                    for _ in 0..c.burst_count.min(64) {
                        s.send_data(flags::BURST, c.burst_size as usize);
                    }
                }
                s.ctrl = c;
            }
        }
        PktType::Bye => {
            let up_sent = r.u32().unwrap_or(0);
            if s.finished.is_none() {
                *up_sent_final = up_sent;
                let f = s.final_stats(up_sent);
                let hdr = s.header(PktType::Final, 0);
                let mut w = Writer::new(s.wire, &hdr, s.id, &mut s.rng);
                protocol::write_final(&mut w, &f);
                s.finished = Some(w.finish(0, &mut s.rng));
                *linger_until = Some(Instant::now() + Duration::from_secs(3));
            }
            let pkt = s.finished.clone().unwrap();
            s.send(pkt, false);
        }
        _ => {}
    }
}

fn chrono_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60, secs % 60)
}
