//! The game-client simulator: paces upstream traffic like the real game, tells the server how
//! to shape the downstream, and measures everything that comes back.

use crate::games::{Game, Plan, Scenario, Transport};
use crate::protocol::{self, Control, FinalStats, Header, PktType, ServerStatus, Writer, flags};
use crate::stats::{Jitter, SeqEvent, SeqTracker};
use crate::ui::LiveView;
use crate::util::{Rng, now_us};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::sleep_until;

pub const DEFAULT_PORT: u16 = 47777;

pub struct ClientConfig {
    pub addr: SocketAddr,
    pub server_label: String,
    pub game: Game,
    pub scenario: Scenario,
    pub plan: Plan,
    pub interval: Duration,
}

#[derive(Clone, Debug, Serialize)]
pub struct IntervalRecord {
    pub t_s: f64,
    pub phase: String,
    pub rtt_avg_ms: f64,
    pub rtt_min_ms: f64,
    pub rtt_max_ms: f64,
    pub rtt_samples: u32,
    pub jitter_down_ms: f64,
    pub jitter_up_ms: f64,
    pub loss_up_pct: f64,
    pub loss_down_pct: f64,
    pub up_pps: f64,
    pub down_pps: f64,
    pub up_bps: f64,
    pub down_bps: f64,
    pub freezes: u32,
    pub late: u32,
}

#[derive(Clone, Debug, Default)]
pub struct PhaseMark {
    pub index: usize,
    pub t_start: f64,
    pub t_end: f64,
    pub srv_recv_start: u32,
    pub srv_recv_end: u32,
    pub srv_max_start: i64,
    pub srv_max_end: i64,
    pub down_recv_start: u64,
    pub down_recv_end: u64,
    pub down_max_start: i64,
    pub down_max_end: i64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct RttSample {
    pub t_s: f64,
    pub rtt_ms: f64,
    pub phase: usize,
}

pub struct RawResults {
    pub server_name: String,
    pub server_impairment: String,
    pub started_unix: u64,
    pub elapsed_s: f64,
    pub interrupted: bool,
    pub up_sent: u32,
    pub up_bytes: u64,
    pub down_bytes: u64,
    /// Downstream traffic received while the test was running (excludes the final drain).
    pub down_bytes_active: u64,
    pub down_pkts_active: u64,
    pub down: SeqTracker,
    pub down_jitter_ms: f64,
    pub final_stats: Option<FinalStats>,
    pub last_status: ServerStatus,
    pub rtt: Vec<RttSample>,
    pub freezes: Vec<(f64, f64)>,
    pub intervals: Vec<IntervalRecord>,
    pub phases: Vec<PhaseMark>,
    pub handshake_ms: f64,
}

enum Conn {
    Udp(Arc<UdpSocket>),
    Tcp(mpsc::UnboundedSender<Vec<u8>>),
}

impl Conn {
    async fn send(&self, pkt: &[u8]) {
        match self {
            Conn::Udp(s) => {
                let _ = s.send(pkt).await;
            }
            Conn::Tcp(tx) => {
                let _ = tx.send(pkt.to_vec());
            }
        }
    }
}

type Rx = mpsc::UnboundedReceiver<(u64, Vec<u8>)>;

async fn connect(cfg: &ClientConfig) -> Result<(Conn, Rx)> {
    let (tx, rx) = mpsc::unbounded_channel();
    match cfg.game.transport {
        Transport::Udp => {
            let bind: SocketAddr = if cfg.addr.is_ipv4() { "0.0.0.0:0".parse()? } else { "[::]:0".parse()? };
            let sock = UdpSocket::bind(bind).await?;
            sock.connect(cfg.addr).await.with_context(|| format!("connecting UDP socket to {}", cfg.addr))?;
            let sock = Arc::new(sock);
            let rs = sock.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    match rs.recv(&mut buf).await {
                        Ok(n) => {
                            if tx.send((now_us(), buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(_) => {
                            // ICMP unreachable etc. Keep listening; the handshake timeout reports it.
                            tokio::time::sleep(Duration::from_millis(5)).await;
                            if tx.is_closed() {
                                break;
                            }
                        }
                    }
                }
            });
            Ok((Conn::Udp(sock), rx))
        }
        Transport::Tcp => {
            let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(cfg.addr))
                .await
                .map_err(|_| anyhow!("TCP connect to {} timed out", cfg.addr))?
                .with_context(|| format!("TCP connect to {}", cfg.addr))?;
            stream.set_nodelay(true)?;
            let (mut rd, mut wr) = stream.into_split();
            tokio::spawn(async move {
                while let Ok(f) = protocol::read_frame(&mut rd).await {
                    if tx.send((now_us(), f)).is_err() {
                        break;
                    }
                }
            });
            let (wtx, mut wrx) = mpsc::unbounded_channel::<Vec<u8>>();
            tokio::spawn(async move {
                while let Some(b) = wrx.recv().await {
                    if wr.write_all(&protocol::frame(&b)).await.is_err() {
                        break;
                    }
                }
            });
            Ok((Conn::Tcp(wtx), rx))
        }
    }
}

struct Interval {
    rtts: Vec<f64>,
    up_pkts: u32,
    up_bytes: u64,
    down_pkts: u32,
    down_bytes: u64,
    freezes: u32,
    late: u32,
    down_recv_start: u64,
    down_max_start: i64,
    srv_recv_start: u32,
    srv_max_start: i64,
}

pub async fn run(cfg: ClientConfig, live: &mut LiveView) -> Result<RawResults> {
    let mut rng = Rng::from_entropy();
    let session = rng.next_u32() | 1;
    let wire = cfg.game.wire;
    let started_unix =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);

    live.status(&format!("Connecting to {} ({}) …", cfg.server_label, cfg.game.transport.label()));
    let (conn, mut rx) = connect(&cfg).await?;

    // ---- handshake -------------------------------------------------------------------
    let hello_pkt = |rng: &mut Rng| {
        let h = Header { ptype: PktType::Hello, flags: 0, session, seq: 0, ts_us: now_us() };
        let mut w = Writer::new(wire, &h, session, rng);
        w.u8(protocol::PROTO_VERSION)
            .str(cfg.game.id)
            .str(cfg.scenario.id)
            .str(concat!("gnc/", env!("CARGO_PKG_VERSION")))
            .u32(cfg.plan.duration_s.ceil() as u32);
        w.finish(cfg.game.up_size as usize, rng)
    };
    let hs_start = now_us();
    let mut welcome = None;
    'hs: for attempt in 0..8 {
        conn.send(&hello_pkt(&mut rng)).await;
        let wait = Duration::from_millis(if attempt < 2 { 400 } else { 800 });
        let deadline = Instant::now() + wait;
        loop {
            let r = tokio::time::timeout_at(deadline.into(), rx.recv()).await;
            match r {
                Err(_) => break,
                Ok(None) => bail!("connection to {} closed during handshake", cfg.server_label),
                Ok(Some((rt, data))) => {
                    let Ok((h, mut r)) = protocol::parse(&data) else { continue };
                    if h.session != session {
                        continue;
                    }
                    match h.ptype {
                        PktType::Welcome => {
                            welcome = Some((protocol::read_welcome(&mut r)?, (rt - hs_start) as f64 / 1000.0));
                            break 'hs;
                        }
                        PktType::Reject => bail!("server rejected the session: {}", r.str().unwrap_or_default()),
                        _ => {}
                    }
                }
            }
        }
        live.status(&format!("No answer from {} yet, retrying ({}/8) …", cfg.server_label, attempt + 1));
    }
    let Some((welcome, handshake_ms)) = welcome else {
        bail!(
            "no response from {} over {}.\n    • Is `gnc server` running there (and the same gnc version)?\n    • Is {} port {} open in the server's firewall / cloud security group / router port-forward?\n    • Some networks block uncommon UDP ports: try --native-port with a server started using --game-ports.",
            cfg.server_label,
            cfg.game.transport.label(),
            cfg.game.transport.label(),
            cfg.addr.port()
        );
    };
    live.connected(&welcome.server, &welcome.impairment, handshake_ms);

    // ---- main loop -------------------------------------------------------------------
    let plan = &cfg.plan;
    let t0 = Instant::now();
    let t0_us = now_us();
    let end_at = t0 + Duration::from_secs_f64(plan.duration_s);
    let mut phase_idx = 0usize;
    let mut ph = &plan.phases[0];

    let mut up_seq: u32 = 0;
    let mut up_bytes: u64 = 0;
    let mut send_us: Vec<u64> = Vec::with_capacity((plan.duration_s * 200.0) as usize);
    let mut down = SeqTracker::default();
    let mut down_jitter = Jitter::default();
    let mut down_bytes = 0u64;
    let mut last_down_us: Option<u64> = None;
    let mut down_bytes_active = 0u64;
    let mut down_pkts_active = 0u64;
    // Freeze detection uses the slower of the old/new snapshot rate right after a rate change
    // (the server starts at a default 10 Hz until our first control packet arrives).
    let mut slow_hz = 10.0f64.min(ph.down_hz);
    let mut grace_until_us = now_us() + 1_500_000;
    let mut status = ServerStatus { up_max_seq: protocol::NO_SEQ, ..Default::default() };
    let mut final_stats: Option<FinalStats> = None;
    let mut rtts: Vec<RttSample> = Vec::new();
    let mut freezes: Vec<(f64, f64)> = Vec::new();
    let mut intervals: Vec<IntervalRecord> = Vec::new();
    let mut marks: Vec<PhaseMark> = Vec::new();

    let mut ctrl = control_for(ph);
    let mut burst_id: u16 = 0;
    let mut next_burst = ph.burst.map(|b| Instant::now() + jittered(b.every_s, &mut rng));

    let srv_max = |s: &ServerStatus| if s.up_max_seq == protocol::NO_SEQ { -1i64 } else { s.up_max_seq as i64 };
    let down_max = |d: &SeqTracker| d.max_seq.map(|v| v as i64).unwrap_or(-1);

    marks.push(PhaseMark { index: 0, t_start: 0.0, srv_max_start: -1, down_max_start: -1, ..Default::default() });

    let new_interval = |down: &SeqTracker, status: &ServerStatus| Interval {
        rtts: Vec::new(),
        up_pkts: 0,
        up_bytes: 0,
        down_pkts: 0,
        down_bytes: 0,
        freezes: 0,
        late: 0,
        down_recv_start: down.received,
        down_max_start: down_max(down),
        srv_recv_start: status.up_received,
        srv_max_start: srv_max(status),
    };
    let mut iv = new_interval(&down, &status);
    let mut iv_start = Instant::now();

    let mut next_send = Instant::now();
    let mut next_voice = Instant::now();
    let mut next_load = Instant::now();
    let mut next_report = Instant::now() + cfg.interval;
    let mut next_ui = Instant::now() + Duration::from_millis(100);
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let mut interrupted = false;

    // Closure-free helper macros keep borrowck simple inside the select loop.
    macro_rules! send_data {
        ($flags:expr, $size:expr) => {{
            let h = Header { ptype: PktType::ClientData, flags: $flags, session, seq: up_seq, ts_us: now_us() };
            let mut w = Writer::new(wire, &h, session, &mut rng);
            w.control(&ctrl);
            let pkt = w.finish($size, &mut rng);
            send_us.push(h.ts_us);
            up_seq += 1;
            up_bytes += pkt.len() as u64;
            iv.up_pkts += 1;
            iv.up_bytes += pkt.len() as u64;
            conn.send(&pkt).await;
        }};
    }

    macro_rules! handle_packet {
        ($rt:expr, $data:expr, $active:expr) => {{
            if let Ok((h, mut r)) = protocol::parse(&$data) {
                if h.session == session {
                    match h.ptype {
                        PktType::ServerData => {
                            let ev = down.record(h.seq);
                            if !matches!(ev, SeqEvent::Duplicate) {
                                down_bytes += $data.len() as u64;
                                iv.down_pkts += 1;
                                iv.down_bytes += $data.len() as u64;
                                down_jitter.update(h.ts_us, $rt);
                                if matches!(ev, SeqEvent::Late) {
                                    iv.late += 1;
                                }
                                if $active {
                                    down_bytes_active += $data.len() as u64;
                                    down_pkts_active += 1;
                                    if let Some(prev) = last_down_us {
                                        let gap_ms = ($rt.saturating_sub(prev)) as f64 / 1000.0;
                                        let hz =
                                            if $rt < grace_until_us { slow_hz.min(ph.down_hz) } else { ph.down_hz };
                                        let expect = 1000.0 / hz;
                                        if gap_ms > (4.0 * expect).max(100.0) {
                                            freezes.push((($rt - t0_us) as f64 / 1e6, gap_ms));
                                            iv.freezes += 1;
                                        }
                                    }
                                }
                                last_down_us = Some(last_down_us.map_or($rt, |p: u64| p.max($rt)));
                                if let Ok(st) = protocol::read_status(&mut r) {
                                    for (seq, hold) in &st.acks {
                                        if let Some(&sent) = send_us.get(*seq as usize) {
                                            let rtt = ($rt as i64 - sent as i64 - *hold as i64) as f64 / 1000.0;
                                            if rtt >= 0.0 {
                                                let t_s = (sent.saturating_sub(t0_us)) as f64 / 1e6;
                                                let phase = plan.phase_at(t_s);
                                                rtts.push(RttSample { t_s, rtt_ms: rtt, phase });
                                                iv.rtts.push(rtt);
                                            }
                                        }
                                    }
                                    if st.up_max_seq == protocol::NO_SEQ
                                        || status.up_max_seq == protocol::NO_SEQ
                                        || st.up_received >= status.up_received
                                    {
                                        status = ServerStatus { acks: Vec::new(), ..st };
                                    }
                                }
                            }
                        }
                        PktType::Final => {
                            if let Ok(f) = protocol::read_final(&mut r) {
                                final_stats = Some(f);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }};
    }

    loop {
        let voice_on = ph.voice;
        let up_load = ph.up_load;
        tokio::select! {
            biased;
            m = rx.recv() => {
                let Some((rt, data)) = m else { bail!("connection to server lost") };
                handle_packet!(rt, data, true);
            }
            _ = sleep_until(end_at.into()) => break,
            _ = &mut ctrl_c => { interrupted = true; break; }
            _ = sleep_until(next_send.into()) => {
                // Phase transitions happen on the game tick.
                let t = t0.elapsed().as_secs_f64();
                let idx = plan.phase_at(t);
                if idx != phase_idx {
                    let m = marks.last_mut().unwrap();
                    m.t_end = t;
                    m.srv_recv_end = status.up_received;
                    m.srv_max_end = srv_max(&status);
                    m.down_recv_end = down.received;
                    m.down_max_end = down_max(&down);
                    marks.push(PhaseMark {
                        index: idx,
                        t_start: t,
                        srv_recv_start: status.up_received,
                        srv_max_start: srv_max(&status),
                        down_recv_start: down.received,
                        down_max_start: down_max(&down),
                        ..Default::default()
                    });
                    phase_idx = idx;
                    slow_hz = ph.down_hz;
                    grace_until_us = now_us() + 1_500_000;
                    ph = &plan.phases[idx];
                    let keep_burst = ctrl.burst_id;
                    ctrl = control_for(ph);
                    ctrl.burst_id = keep_burst;
                    next_burst = ph.burst.map(|b| Instant::now() + jittered(b.every_s, &mut rng));
                    live.phase_change(idx, ph);
                }
                if let (Some(at), Some(b)) = (next_burst, ph.burst)
                    && Instant::now() >= at {
                        burst_id = burst_id.wrapping_add(1);
                        ctrl.burst_id = burst_id;
                        ctrl.burst_count = b.count;
                        ctrl.burst_size = b.size;
                        next_burst = Some(Instant::now() + jittered(b.every_s, &mut rng));
                    }
                let size = (ph.up_size + rng.normal() * ph.up_spread * 0.5).clamp(40.0, protocol::MAX_PACKET as f64) as usize;
                send_data!(0, size);
                advance(&mut next_send, Duration::from_secs_f64(1.0 / ph.up_hz));
            }
            _ = sleep_until(next_voice.into()), if voice_on => {
                let size = (110.0 + rng.normal() * 15.0).clamp(60.0, 200.0) as usize;
                send_data!(flags::VOICE, size);
                advance(&mut next_voice, Duration::from_millis(20));
            }
            _ = sleep_until(next_load.into()), if up_load.is_some() => {
                let l = up_load.unwrap();
                send_data!(flags::LOAD, l.size as usize);
                advance(&mut next_load, Duration::from_secs_f64(1.0 / l.pps));
            }
            _ = sleep_until(next_ui.into()) => {
                live.tick(t0.elapsed().as_secs_f64(), phase_idx);
                next_ui = Instant::now() + Duration::from_millis(100);
            }
            _ = sleep_until(next_report.into()) => {
                let secs = iv_start.elapsed().as_secs_f64().max(1e-3);
                let rec = finish_interval(&iv, secs, t0.elapsed().as_secs_f64(), &ph.name, &down, &status, down_jitter.value_us);
                live.interval(&rec);
                intervals.push(rec);
                iv = new_interval(&down, &status);
                iv_start = Instant::now();
                next_report += cfg.interval;
                // Detect a dead path: no downstream for 3s.
                if let Some(last) = last_down_us {
                    let silent = (now_us() - last) as f64 / 1e6;
                    if silent > 3.0 {
                        live.warn(&format!("no data from server for {silent:.0}s — connection may be down"));
                    }
                }
            }
        }
    }

    let elapsed = t0.elapsed().as_secs_f64();
    // Trailing freeze: silence at the end of the test.
    if let Some(last) = last_down_us {
        let gap_ms = (now_us() - last) as f64 / 1000.0;
        if gap_ms > (4.0 * 1000.0 / ph.down_hz).max(100.0) {
            freezes.push(((last - t0_us) as f64 / 1e6, gap_ms));
        }
    }
    if iv_start.elapsed() > Duration::from_millis(300) {
        let secs = iv_start.elapsed().as_secs_f64();
        let rec = finish_interval(&iv, secs, elapsed, &ph.name, &down, &status, down_jitter.value_us);
        live.interval(&rec);
        intervals.push(rec);
    }
    {
        let m = marks.last_mut().unwrap();
        m.t_end = elapsed;
        m.srv_recv_end = status.up_received;
        m.srv_max_end = srv_max(&status);
        m.down_recv_end = down.received;
        m.down_max_end = down_max(&down);
    }

    // ---- drain + goodbye --------------------------------------------------------------
    live.status("Collecting in-flight packets and final server statistics …");
    // Wait for in-flight upstream packets to reach the server before saying goodbye.
    let recent: Vec<f64> = rtts.iter().rev().take(200).map(|s| s.rtt_ms).collect();
    let worst_recent = recent.iter().cloned().fold(0.0, f64::max);
    let drain_ms = (worst_recent * 1.5 + 50.0).clamp(150.0, 1500.0);
    let drain_until = Instant::now() + Duration::from_secs_f64(drain_ms / 1000.0);
    while let Ok(Some((rt, data))) = tokio::time::timeout_at(drain_until.into(), rx.recv()).await {
        handle_packet!(rt, data, false);
    }
    for _ in 0..12 {
        let h = Header { ptype: PktType::Bye, flags: 0, session, seq: 0, ts_us: now_us() };
        let mut w = Writer::new(wire, &h, session, &mut rng);
        w.u32(up_seq);
        let pkt = w.finish(0, &mut rng);
        conn.send(&pkt).await;
        let deadline = Instant::now() + Duration::from_millis(300);
        while let Ok(Some((rt, data))) = tokio::time::timeout_at(deadline.into(), rx.recv()).await {
            handle_packet!(rt, data, false);
            if final_stats.is_some() {
                break;
            }
        }
        if final_stats.is_some() {
            break;
        }
    }
    // Packets sent just before the server's final report may still be in flight.
    let tail = Instant::now() + Duration::from_millis(250);
    while let Ok(Some((rt, data))) = tokio::time::timeout_at(tail.into(), rx.recv()).await {
        handle_packet!(rt, data, false);
    }

    Ok(RawResults {
        server_name: welcome.server,
        server_impairment: welcome.impairment,
        started_unix,
        elapsed_s: elapsed,
        interrupted,
        up_sent: up_seq,
        up_bytes,
        down_bytes,
        down_bytes_active,
        down_pkts_active,
        down,
        down_jitter_ms: down_jitter.value_us / 1000.0,
        final_stats,
        last_status: status,
        rtt: rtts,
        freezes,
        intervals,
        phases: marks,
        handshake_ms,
    })
}

fn control_for(ph: &crate::games::PlanPhase) -> Control {
    Control {
        down_rate_x10: (ph.down_hz * 10.0).round().clamp(1.0, 65535.0) as u16,
        down_size: ph.down_size.round() as u16,
        down_spread: ph.down_spread.round() as u16,
        voice: ph.voice,
        load_rate_x10: ph.down_load.map(|l| (l.pps * 10.0).round().clamp(0.0, 65535.0) as u16).unwrap_or(0),
        load_size: ph.down_load.map(|l| l.size).unwrap_or(0),
        burst_id: 0,
        burst_count: 0,
        burst_size: 0,
    }
}

fn jittered(every_s: f64, rng: &mut Rng) -> Duration {
    Duration::from_secs_f64(every_s * (0.5 + rng.f64()))
}

fn advance(next: &mut Instant, p: Duration) {
    *next += p;
    let now = Instant::now();
    if *next + Duration::from_millis(250) < now {
        *next = now;
    }
}

fn finish_interval(
    iv: &Interval,
    secs: f64,
    t: f64,
    phase: &str,
    down: &SeqTracker,
    status: &ServerStatus,
    jitter_us: f64,
) -> IntervalRecord {
    let (mut mn, mut mx, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
    for &r in &iv.rtts {
        mn = mn.min(r);
        mx = mx.max(r);
        sum += r;
    }
    let n = iv.rtts.len();
    let down_max = down.max_seq.map(|v| v as i64).unwrap_or(-1);
    let d_exp = (down_max - iv.down_max_start).max(0) as f64;
    let d_got = (down.received - iv.down_recv_start) as f64;
    let srv_max = if status.up_max_seq == protocol::NO_SEQ { -1 } else { status.up_max_seq as i64 };
    let u_exp = (srv_max - iv.srv_max_start).max(0) as f64;
    let u_got = status.up_received.saturating_sub(iv.srv_recv_start) as f64;
    let loss = |exp: f64, got: f64| if exp > 0.0 { ((exp - got) / exp * 100.0).clamp(0.0, 100.0) } else { 0.0 };
    IntervalRecord {
        t_s: t,
        phase: phase.to_string(),
        rtt_avg_ms: if n > 0 { sum / n as f64 } else { f64::NAN },
        rtt_min_ms: if n > 0 { mn } else { f64::NAN },
        rtt_max_ms: if n > 0 { mx } else { f64::NAN },
        rtt_samples: n as u32,
        jitter_down_ms: jitter_us / 1000.0,
        jitter_up_ms: status.up_jitter_us as f64 / 1000.0,
        loss_up_pct: loss(u_exp, u_got),
        loss_down_pct: loss(d_exp, d_got),
        up_pps: iv.up_pkts as f64 / secs,
        down_pps: iv.down_pkts as f64 / secs,
        up_bps: (iv.up_bytes + 28 * iv.up_pkts as u64) as f64 * 8.0 / secs,
        down_bps: (iv.down_bytes + 28 * iv.down_pkts as u64) as f64 * 8.0 / secs,
        freezes: iv.freezes,
        late: iv.late,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games;
    use crate::impair::Impairment;
    use crate::server::{self, ServerConfig};

    async fn session(game: &str, scenario: &str, impair: &str, secs: f64) -> crate::report::Report {
        crate::util::init_timer_resolution();
        let cfg = ServerConfig {
            bind: "127.0.0.1".parse().unwrap(),
            ports: vec![0],
            impair: Impairment::parse(impair).unwrap(),
            name: "test".into(),
            quiet: true,
            max_sessions: 8,
            udp: true,
            tcp: true,
        };
        let (addrs, _h) = server::start(cfg).await.unwrap();
        let game = games::find_game(game).unwrap();
        let scenario = games::find_scenario(&game, scenario).unwrap();
        let plan = games::Plan::build(&game, &scenario, secs, None, false, 1.0);
        let mut live = LiveView::new(&plan, &game, crate::ui::LiveMode::Quiet);
        let cfg = ClientConfig {
            addr: addrs[0],
            server_label: "test".into(),
            game: game.clone(),
            scenario: scenario.clone(),
            plan: plan.clone(),
            interval: Duration::from_millis(500),
        };
        let raw = run(cfg, &mut live).await.unwrap();
        crate::report::build(raw, &game, &scenario, &plan, "test")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn udp_clean_path_has_no_loss() {
        let r = session("cs2", "gameplay", "", 2.0).await;
        assert!(r.loss.exact, "final stats should arrive");
        assert_eq!(r.loss.up.lost, 0);
        assert_eq!(r.loss.down.lost, 0);
        assert!(r.latency.samples > 50);
        assert!(r.loss.up.sent > 100);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn udp_emulated_loss_and_delay_are_measured() {
        let r = session("valorant", "gameplay", "loss=10%,delay=20ms", 3.0).await;
        assert!(r.loss.exact);
        // 10% each way, generous bounds for a short run.
        assert!(r.loss.up.loss_pct > 4.0 && r.loss.up.loss_pct < 18.0, "up {}", r.loss.up.loss_pct);
        assert!(r.loss.down.loss_pct > 4.0 && r.loss.down.loss_pct < 18.0, "down {}", r.loss.down.loss_pct);
        assert!(r.latency.median_ms >= 38.0, "rtt {}", r.latency.median_ms);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tcp_minecraft_session() {
        let r = session("minecraft", "gameplay", "", 2.0).await;
        assert_eq!(r.transport, "TCP");
        assert!(r.loss.exact);
        assert_eq!(r.loss.down.lost, 0);
        assert!(r.latency.samples > 10);
    }
}
