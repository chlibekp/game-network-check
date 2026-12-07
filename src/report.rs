//! Turns raw measurements into the final report: statistics, scores and a diagnosis.

use crate::client::{IntervalRecord, RawResults};
use crate::games::{Game, Plan, Scenario, Thresholds, Transport};
use crate::util::{mean, percentile, stddev};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Latency {
    pub samples: usize,
    pub min_ms: f64,
    pub avg_ms: f64,
    pub median_ms: f64,
    pub p90_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub stddev_ms: f64,
    /// Mean absolute difference between consecutive RTT samples.
    pub rtt_variation_ms: f64,
    pub spike_threshold_ms: f64,
    pub spike_events: usize,
    pub spike_samples_pct: f64,
    pub periodic_spikes_every_s: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct JitterReport {
    /// RFC 3550 jitter, server -> client.
    pub down_ms: f64,
    pub down_peak_ms: f64,
    /// RFC 3550 jitter, client -> server (measured by the server).
    pub up_ms: f64,
    pub up_peak_ms: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Direction {
    pub sent: u64,
    pub received: u64,
    pub lost: u64,
    pub loss_pct: f64,
    pub loss_events: u64,
    pub max_burst: u64,
    pub avg_burst: f64,
    pub late: u64,
    pub duplicates: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LossReport {
    pub up: Direction,
    pub down: Direction,
    pub total_pct: f64,
    /// Loss plus packets that arrived too late to be used (out of order).
    pub effective_pct: f64,
    pub worst_interval_pct: f64,
    pub intervals_with_loss: usize,
    pub exact: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Throughput {
    pub up_avg_bps: f64,
    pub down_avg_bps: f64,
    pub up_peak_bps: f64,
    pub down_peak_bps: f64,
    pub up_avg_pps: f64,
    pub down_avg_pps: f64,
    pub up_avg_size: f64,
    pub down_avg_size: f64,
    pub up_bytes: u64,
    pub down_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Stability {
    pub freezes: usize,
    pub longest_freeze_ms: f64,
    pub frozen_ms: f64,
    pub nat_rebinds: u32,
    pub clean_intervals_pct: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct PhaseReport {
    pub name: String,
    pub start_s: f64,
    pub end_s: f64,
    pub loaded: bool,
    pub rtt_avg_ms: f64,
    pub rtt_p95_ms: f64,
    pub rtt_max_ms: f64,
    pub loss_up_pct: f64,
    pub loss_down_pct: f64,
    pub freezes: usize,
    pub expected_up_bps: f64,
    pub expected_down_bps: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Bufferbloat {
    pub idle_ms: f64,
    pub loaded_ms: f64,
    pub increase_ms: f64,
    pub grade: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Score {
    pub overall: f64,
    pub latency: f64,
    pub jitter: f64,
    pub loss: f64,
    pub stability: f64,
    pub grade: String,
    pub verdict: String,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Good,
    Info,
    Warning,
    Problem,
}

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub tool: String,
    pub game_id: String,
    pub game: String,
    pub scenario_id: String,
    pub scenario: String,
    pub transport: String,
    pub wire_format: String,
    pub server: String,
    pub server_name: String,
    pub server_impairment: String,
    pub started_unix: u64,
    pub duration_s: f64,
    pub interrupted: bool,
    pub players: u32,
    pub handshake_ms: f64,
    pub latency: Latency,
    pub jitter: JitterReport,
    pub loss: LossReport,
    pub throughput: Throughput,
    pub stability: Stability,
    pub bufferbloat: Option<Bufferbloat>,
    pub phases: Vec<PhaseReport>,
    pub score: Score,
    pub findings: Vec<Finding>,
    pub thresholds: Thresholds,
    pub intervals: Vec<IntervalRecord>,
    #[serde(skip)]
    pub rtt_sorted: Vec<f64>,
}

fn nan0(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

pub fn build(raw: RawResults, game: &Game, scenario: &Scenario, plan: &Plan, server: &str) -> Report {
    let th = game.thresholds;

    // ---- latency ------------------------------------------------------------------------
    let rtt_vals: Vec<f64> = raw.rtt.iter().map(|s| s.rtt_ms).collect();
    let mut sorted = rtt_vals.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = percentile(&sorted, 50.0);
    let spike_thr = if median.is_finite() { (median * 1.5).max(median + 20.0) } else { f64::INFINITY };
    let mut spike_events: Vec<f64> = Vec::new();
    let mut spike_samples = 0usize;
    let mut last_spike_t = f64::NEG_INFINITY;
    for s in &raw.rtt {
        if s.rtt_ms > spike_thr {
            spike_samples += 1;
            if s.t_s - last_spike_t > 0.5 {
                spike_events.push(s.t_s);
            }
            last_spike_t = s.t_s;
        }
    }
    let periodic = periodicity(&spike_events);
    let rtt_variation = if rtt_vals.len() > 1 {
        rtt_vals.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (rtt_vals.len() - 1) as f64
    } else {
        0.0
    };
    let latency = Latency {
        samples: sorted.len(),
        min_ms: nan0(sorted.first().copied().unwrap_or(f64::NAN)),
        avg_ms: nan0(mean(&rtt_vals)),
        median_ms: nan0(median),
        p90_ms: nan0(percentile(&sorted, 90.0)),
        p95_ms: nan0(percentile(&sorted, 95.0)),
        p99_ms: nan0(percentile(&sorted, 99.0)),
        max_ms: nan0(sorted.last().copied().unwrap_or(f64::NAN)),
        stddev_ms: stddev(&rtt_vals),
        rtt_variation_ms: rtt_variation,
        spike_threshold_ms: nan0(spike_thr),
        spike_events: spike_events.len(),
        spike_samples_pct: if sorted.is_empty() { 0.0 } else { spike_samples as f64 * 100.0 / sorted.len() as f64 },
        periodic_spikes_every_s: periodic,
    };

    // ---- jitter ---------------------------------------------------------------------------
    let iv = &raw.intervals;
    let peak = |f: fn(&IntervalRecord) -> f64| iv.iter().map(f).filter(|v| v.is_finite()).fold(0.0, f64::max);
    let avg_of = |f: fn(&IntervalRecord) -> f64| {
        let v: Vec<f64> = iv.iter().map(f).filter(|v| v.is_finite()).collect();
        nan0(mean(&v))
    };
    let final_up_jitter = raw.final_stats.as_ref().map(|f| f.up_jitter_us as f64 / 1000.0);
    let jitter = JitterReport {
        down_ms: if iv.is_empty() { raw.down_jitter_ms } else { avg_of(|r| r.jitter_down_ms) },
        down_peak_ms: peak(|r| r.jitter_down_ms).max(raw.down_jitter_ms),
        up_ms: if iv.is_empty() { final_up_jitter.unwrap_or(0.0) } else { avg_of(|r| r.jitter_up_ms) },
        up_peak_ms: peak(|r| r.jitter_up_ms).max(final_up_jitter.unwrap_or(0.0)),
    };

    // ---- loss -----------------------------------------------------------------------------
    let exact = raw.final_stats.is_some();
    let down_expected =
        raw.final_stats.as_ref().map(|f| f.down_sent).unwrap_or_else(|| raw.down.max_seq.map(|m| m + 1).unwrap_or(0));
    let druns = raw.down.loss_runs(down_expected);
    let down_received = down_expected as u64 - druns.lost as u64;
    let pct = |lost: u64, sent: u64| if sent > 0 { lost as f64 * 100.0 / sent as f64 } else { 0.0 };
    let down = Direction {
        sent: down_expected as u64,
        received: down_received,
        lost: druns.lost as u64,
        loss_pct: pct(druns.lost as u64, down_expected as u64),
        loss_events: druns.events as u64,
        max_burst: druns.max_burst as u64,
        avg_burst: druns.avg_burst(),
        late: raw.down.out_of_order,
        duplicates: raw.down.duplicates,
    };
    let up = match &raw.final_stats {
        Some(f) => {
            let lost = (raw.up_sent as u64).saturating_sub(f.up_received as u64);
            Direction {
                sent: raw.up_sent as u64,
                received: f.up_received as u64,
                lost,
                loss_pct: pct(lost, raw.up_sent as u64),
                loss_events: f.up_loss_events as u64,
                max_burst: f.up_max_burst as u64,
                avg_burst: if f.up_loss_events > 0 { lost as f64 / f.up_loss_events as f64 } else { 0.0 },
                late: f.up_out_of_order as u64,
                duplicates: f.up_duplicates as u64,
            }
        }
        None => {
            let st = &raw.last_status;
            let exp = if st.up_max_seq == crate::protocol::NO_SEQ { 0 } else { st.up_max_seq as u64 + 1 };
            let lost = exp.saturating_sub(st.up_received as u64);
            Direction {
                sent: exp,
                received: st.up_received as u64,
                lost,
                loss_pct: pct(lost, exp),
                loss_events: 0,
                max_burst: 0,
                avg_burst: 0.0,
                late: 0,
                duplicates: 0,
            }
        }
    };
    let total_sent = up.sent + down.sent;
    let total_lost = up.lost + down.lost;
    let loss = LossReport {
        total_pct: pct(total_lost, total_sent),
        effective_pct: pct(total_lost + up.late + down.late, total_sent),
        worst_interval_pct: iv.iter().map(|r| r.loss_up_pct.max(r.loss_down_pct)).fold(0.0, f64::max),
        intervals_with_loss: iv.iter().filter(|r| r.loss_up_pct > 0.0 || r.loss_down_pct > 0.0).count(),
        up,
        down,
        exact,
    };

    // ---- throughput -----------------------------------------------------------------------
    let secs = raw.elapsed_s.max(1e-3);
    let down_pkts = raw.down_pkts_active.max(1);
    let up_pkts = (raw.up_sent as u64).max(1);
    let throughput = Throughput {
        up_avg_bps: (raw.up_bytes + 28 * raw.up_sent as u64) as f64 * 8.0 / secs,
        down_avg_bps: (raw.down_bytes_active + 28 * raw.down_pkts_active) as f64 * 8.0 / secs,
        up_peak_bps: peak(|r| r.up_bps),
        down_peak_bps: peak(|r| r.down_bps),
        up_avg_pps: raw.up_sent as f64 / secs,
        down_avg_pps: raw.down_pkts_active as f64 / secs,
        up_avg_size: raw.up_bytes as f64 / up_pkts as f64,
        down_avg_size: raw.down_bytes_active as f64 / down_pkts as f64,
        up_bytes: raw.up_bytes,
        down_bytes: raw.down_bytes,
    };

    // ---- stability ------------------------------------------------------------------------
    let clean = iv
        .iter()
        .filter(|r| {
            r.loss_up_pct == 0.0
                && r.loss_down_pct == 0.0
                && r.freezes == 0
                && (!r.rtt_max_ms.is_finite() || r.rtt_max_ms <= spike_thr)
        })
        .count();
    let stability = Stability {
        freezes: raw.freezes.len(),
        longest_freeze_ms: raw.freezes.iter().map(|f| f.1).fold(0.0, f64::max),
        frozen_ms: raw.freezes.iter().map(|f| f.1).sum(),
        nat_rebinds: raw.final_stats.as_ref().map(|f| f.nat_rebinds).unwrap_or(0),
        clean_intervals_pct: if iv.is_empty() { 100.0 } else { clean as f64 * 100.0 / iv.len() as f64 },
    };

    // ---- phases ---------------------------------------------------------------------------
    let mut phases = Vec::new();
    for (i, p) in plan.phases.iter().enumerate() {
        let mut r: Vec<f64> = raw.rtt.iter().filter(|s| s.phase == i).map(|s| s.rtt_ms).collect();
        r.sort_by(|a, b| a.total_cmp(b));
        let marks: Vec<_> = raw.phases.iter().filter(|m| m.index == i).collect();
        let (mut u_exp, mut u_got, mut d_exp, mut d_got) = (0i64, 0i64, 0i64, 0i64);
        for m in &marks {
            u_exp += (m.srv_max_end - m.srv_max_start).max(0);
            u_got += m.srv_recv_end as i64 - m.srv_recv_start as i64;
            d_exp += (m.down_max_end - m.down_max_start).max(0);
            d_got += m.down_recv_end as i64 - m.down_recv_start as i64;
        }
        let ploss = |e: i64, g: i64| if e > 0 { ((e - g) as f64 * 100.0 / e as f64).clamp(0.0, 100.0) } else { 0.0 };
        let (eu, ed) = p.expected_bps();
        let started = marks.first().map(|m| m.t_start).unwrap_or(p.start_s);
        let ended = marks.last().map(|m| m.t_end).unwrap_or(p.end_s);
        phases.push(PhaseReport {
            name: p.name.clone(),
            start_s: p.start_s,
            end_s: p.end_s,
            loaded: p.loaded,
            rtt_avg_ms: nan0(mean(&r)),
            rtt_p95_ms: nan0(percentile(&r, 95.0)),
            rtt_max_ms: nan0(r.last().copied().unwrap_or(f64::NAN)),
            loss_up_pct: ploss(u_exp, u_got),
            loss_down_pct: ploss(d_exp, d_got),
            freezes: raw.freezes.iter().filter(|f| f.0 >= started && f.0 < ended.max(started)).count(),
            expected_up_bps: eu,
            expected_down_bps: ed,
        });
    }

    // ---- bufferbloat ------------------------------------------------------------------------
    let bufferbloat = {
        let mut idle: Vec<f64> = raw.rtt.iter().filter(|s| !plan.phases[s.phase].loaded).map(|s| s.rtt_ms).collect();
        let mut loaded: Vec<f64> = raw.rtt.iter().filter(|s| plan.phases[s.phase].loaded).map(|s| s.rtt_ms).collect();
        if idle.len() > 10 && loaded.len() > 10 {
            idle.sort_by(|a, b| a.total_cmp(b));
            loaded.sort_by(|a, b| a.total_cmp(b));
            let i = percentile(&idle, 50.0);
            let l = percentile(&loaded, 95.0).min(percentile(&loaded, 50.0) * 3.0).max(percentile(&loaded, 50.0));
            let inc = (l - i).max(0.0);
            let grade = match inc {
                x if x < 5.0 => "A+",
                x if x < 30.0 => "A",
                x if x < 60.0 => "B",
                x if x < 200.0 => "C",
                x if x < 400.0 => "D",
                _ => "F",
            };
            Some(Bufferbloat { idle_ms: i, loaded_ms: l, increase_ms: inc, grade: grade.into() })
        } else {
            None
        }
    };

    // ---- score ------------------------------------------------------------------------------
    let score = score(&th, &latency, &jitter, &loss, &stability, raw.elapsed_s, game.transport);

    let mut report = Report {
        tool: format!("gnc {}", env!("CARGO_PKG_VERSION")),
        game_id: game.id.into(),
        game: game.name.into(),
        scenario_id: scenario.id.into(),
        scenario: scenario.name.into(),
        transport: game.transport.label().into(),
        wire_format: game.wire.label().into(),
        server: server.into(),
        server_name: raw.server_name.clone(),
        server_impairment: raw.server_impairment.clone(),
        started_unix: raw.started_unix,
        duration_s: raw.elapsed_s,
        interrupted: raw.interrupted,
        players: plan.players,
        handshake_ms: raw.handshake_ms,
        latency,
        jitter,
        loss,
        throughput,
        stability,
        bufferbloat,
        phases,
        score,
        findings: Vec::new(),
        thresholds: th,
        intervals: raw.intervals,
        rtt_sorted: sorted,
    };
    report.findings = diagnose(&report, game);
    report
}

/// Detect evenly spaced spike events (classic symptom of Wi-Fi background scans).
fn periodicity(events: &[f64]) -> Option<f64> {
    if events.len() < 4 {
        return None;
    }
    let gaps: Vec<f64> = events.windows(2).map(|w| w[1] - w[0]).collect();
    let m = mean(&gaps);
    let cv = stddev(&gaps) / m.max(1e-9);
    if cv < 0.25 && m >= 1.0 { Some(m) } else { None }
}

/// 100 at zero, ~90 at `good`, 50 at `bad`, 0 at 2x `bad`.
fn sub_score(v: f64, good: f64, bad: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let s = if v <= good {
        100.0 - 10.0 * v / good.max(1e-9)
    } else if v <= bad {
        90.0 - 40.0 * (v - good) / (bad - good).max(1e-9)
    } else {
        50.0 - 50.0 * (v - bad) / bad.max(1e-9)
    };
    s.clamp(0.0, 100.0)
}

fn score(
    th: &Thresholds,
    lat: &Latency,
    jit: &JitterReport,
    loss: &LossReport,
    st: &Stability,
    secs: f64,
    tr: Transport,
) -> Score {
    let latency = if lat.samples == 0 {
        0.0
    } else {
        sub_score(lat.median_ms, th.rtt_good, th.rtt_bad)
            .min(sub_score(lat.p99_ms, th.rtt_good * 1.6, th.rtt_bad * 1.6) + 15.0)
            .min(100.0)
    };
    let jitter = sub_score(jit.down_ms.max(jit.up_ms).max(lat.rtt_variation_ms * 0.5), th.jitter_good, th.jitter_bad);
    let loss_s = if tr == Transport::Tcp { 100.0 } else { sub_score(loss.effective_pct, th.loss_good, th.loss_bad) };
    let per_min = st.freezes as f64 / (secs / 60.0).max(0.25);
    let mut stability = 100.0 - per_min * 12.0 - lat.spike_samples_pct * 1.5;
    if st.longest_freeze_ms > 500.0 {
        stability -= 20.0;
    }
    if st.nat_rebinds > 0 {
        stability -= 10.0;
    }
    let stability = stability.clamp(0.0, 100.0);
    let weighted = 0.35 * latency + 0.20 * jitter + 0.30 * loss_s + 0.15 * stability;
    let worst = latency.min(jitter).min(loss_s).min(stability);
    let overall = weighted.min(worst + 30.0).clamp(0.0, 100.0);
    let (grade, verdict) = match overall {
        x if x >= 95.0 => ("A+", "Excellent — tournament-ready connection"),
        x if x >= 88.0 => ("A", "Great — smooth, competitive-quality play"),
        x if x >= 75.0 => ("B", "Good — playable with minor imperfections"),
        x if x >= 60.0 => ("C", "Fair — noticeable lag, rubber-banding or hit-reg issues"),
        x if x >= 45.0 => ("D", "Poor — frequent problems during play"),
        _ => ("F", "Bad — expect disconnects and unplayable moments"),
    };
    Score { overall, latency, jitter, loss: loss_s, stability, grade: grade.into(), verdict: verdict.into() }
}

fn f(sev: Severity, title: impl Into<String>, detail: impl Into<String>) -> Finding {
    Finding { severity: sev, title: title.into(), detail: detail.into() }
}

pub fn diagnose(r: &Report, game: &Game) -> Vec<Finding> {
    let th = &r.thresholds;
    let mut out = Vec::new();
    let udp = game.transport == Transport::Udp;

    if !r.server_impairment.is_empty() {
        out.push(f(
            Severity::Info,
            "Server is emulating impairment",
            format!("The server added: {}. The results below include this on purpose.", r.server_impairment),
        ));
    }
    if !r.loss.exact {
        out.push(f(
            Severity::Info,
            "Final server statistics missing",
            "The server's end-of-test report never arrived, so upstream loss is estimated from live counters.",
        ));
    }

    // Latency
    let l = &r.latency;
    if l.samples == 0 {
        out.push(f(Severity::Problem, "No round-trip measurements", "No acknowledgements came back from the server. Downstream traffic is blocked or the server is unreachable mid-test."));
    } else if l.median_ms > th.rtt_bad {
        out.push(f(Severity::Problem, format!("High latency ({:.0} ms median)", l.median_ms), format!(
            "{} feels good below {:.0} ms. Choose a closer server/region, check that no VPN or proxy is active, and run a traceroute to see where the delay is added (Wi-Fi, ISP, or long international routing).",
            game.name, th.rtt_good)));
    } else if l.median_ms > th.rtt_good {
        out.push(f(Severity::Warning, format!("Elevated latency ({:.0} ms median)", l.median_ms), format!(
            "Playable, but above the {:.0} ms that {} players consider good. A wired connection and a nearer server region usually help.", th.rtt_good, game.name)));
    } else {
        out.push(f(
            Severity::Good,
            format!("Low latency ({:.1} ms median)", l.median_ms),
            "Base latency is well within what this game needs.",
        ));
    }
    if l.samples > 0 && l.p99_ms > (l.median_ms * 2.0).max(l.median_ms + 40.0) {
        out.push(f(Severity::Warning, format!("Latency tail: 1% of packets above {:.0} ms", l.p99_ms), "Occasional large delays cause rubber-banding and late hit registration even when the average looks fine. Typical causes: Wi-Fi contention, other devices uploading, or an overloaded router CPU."));
    }
    if let Some(p) = l.periodic_spikes_every_s {
        out.push(f(Severity::Problem, format!("Periodic lag spikes every ~{p:.1}s"), "Regularly spaced spikes are the classic signature of Wi-Fi background scanning (location services, Wi-Fi auto-config, Bluetooth coexistence) or a polling app. Use Ethernet, or disable background Wi-Fi scanning / 'WLAN AutoConfig' scans while gaming."));
    } else if l.spike_events >= 3 {
        out.push(f(Severity::Warning, format!("{} latency spike events", l.spike_events), format!("RTT jumped above {:.0} ms {} times. Look for competing traffic (downloads, streaming, cloud backup) or Wi-Fi interference.", l.spike_threshold_ms, l.spike_events)));
    }

    // Jitter
    let j = r.jitter.down_ms.max(r.jitter.up_ms);
    if j > th.jitter_bad {
        out.push(f(Severity::Problem, format!("High jitter ({j:.1} ms)"), "Packets arrive at very uneven intervals, forcing the game to buffer (more delay) or extrapolate (warping). This usually means bufferbloat or Wi-Fi. Enable SQM / Smart Queue (fq_codel or CAKE) on your router and prefer Ethernet."));
    } else if j > th.jitter_good {
        out.push(f(Severity::Warning, format!("Moderate jitter ({j:.1} ms)"), "Some delay variation; fine for casual play but noticeable in competitive games. Ethernet and router QoS/SQM reduce it."));
    } else {
        out.push(f(
            Severity::Good,
            format!("Stable timing (jitter {j:.1} ms)"),
            "Packets arrive with consistent spacing.",
        ));
    }
    if r.jitter.up_ms > 2.0 * r.jitter.down_ms.max(1.0) && r.jitter.up_ms > th.jitter_good {
        out.push(f(Severity::Warning, "Jitter is mostly on the upload", "Upload timing is much less stable than download: typical of Wi-Fi transmit contention or a saturated upload link."));
    }

    // Loss
    if udp {
        let up = &r.loss.up;
        let dn = &r.loss.down;
        let worst = up.loss_pct.max(dn.loss_pct);
        if worst <= 0.0 {
            out.push(f(Severity::Good, "No packet loss", "Every packet made it in both directions."));
        } else {
            let sev = if worst >= th.loss_bad {
                Severity::Problem
            } else if worst >= th.loss_good {
                Severity::Warning
            } else {
                Severity::Info
            };
            let dir = if up.loss_pct > dn.loss_pct * 2.0 + 0.05 {
                "Loss is mostly UPSTREAM (your packets to the server). Common causes: Wi-Fi interference or weak signal, a saturated upload (streaming, backups, uploads), or a faulty cable/modem upstream channel."
            } else if dn.loss_pct > up.loss_pct * 2.0 + 0.05 {
                "Loss is mostly DOWNSTREAM (server to you). Common causes: congestion at your ISP or on your line during busy hours, downloads/streams on your network, or Wi-Fi."
            } else {
                "Loss affects both directions roughly equally, pointing at the shared path: Wi-Fi, the router, the modem/line or the ISP."
            };
            out.push(f(sev, format!("Packet loss ↑ {:.2}% / ↓ {:.2}%", up.loss_pct, dn.loss_pct), dir));
            let max_burst = up.max_burst.max(dn.max_burst);
            let avg_burst = up.avg_burst.max(dn.avg_burst);
            if max_burst >= 5 || avg_burst >= 2.5 {
                out.push(f(Severity::Warning, format!("Bursty loss (up to {max_burst} packets in a row)"), "Losses come in clusters, which causes visible freezes and teleporting. Clustered loss points at Wi-Fi drop-outs/roaming, buffer overflow on a congested link, or signal problems on DSL/cable. Try Ethernet and check modem signal levels."));
            } else if up.loss_events + dn.loss_events >= 3 {
                out.push(f(Severity::Info, "Loss is scattered (single packets)", "Isolated losses suggest line noise or bit errors (bad cable, DSL/cable signal issues) rather than congestion."));
            }
        }
        if r.loss.intervals_with_loss > 0 && r.loss.worst_interval_pct >= 10.0 {
            out.push(f(Severity::Warning, format!("Worst second lost {:.0}% of packets", r.loss.worst_interval_pct), "Loss is concentrated in short bursts of time: something intermittently disrupts the connection (Wi-Fi interference, another device starting a big transfer, a flapping link)."));
        }
        let late = r.loss.up.late + r.loss.down.late;
        let total = (r.loss.up.sent + r.loss.down.sent).max(1);
        if late as f64 / total as f64 > 0.001 {
            out.push(f(Severity::Warning, format!("{late} packets arrived out of order"), "Games usually discard late snapshots, so this acts like extra loss. Reordering is caused by multipath routing, link bonding/load balancing, some VPNs, or Wi-Fi retransmissions."));
        }
        if r.loss.up.duplicates + r.loss.down.duplicates > 0 {
            out.push(f(
                Severity::Info,
                format!("{} duplicated packets", r.loss.up.duplicates + r.loss.down.duplicates),
                "Duplicates indicate retransmitting middleboxes, bridging loops or misconfigured link aggregation.",
            ));
        }
    } else {
        out.push(f(Severity::Info, "TCP game: loss shows up as lag", format!("{} uses TCP, so lost segments are retransmitted instead of dropped. Packet loss on your path appears here as latency spikes and freezes rather than as a loss percentage.", game.name)));
    }

    // Stability
    let s = &r.stability;
    if s.freezes > 0 {
        let sev = if s.longest_freeze_ms > 500.0 || s.freezes >= 5 { Severity::Problem } else { Severity::Warning };
        out.push(f(sev, format!("{} freeze(s), longest {:.0} ms", s.freezes, s.longest_freeze_ms), "The server's stream stopped arriving for a while. In game this is a hitch, rubber-band or 'connection problem' icon. Causes: Wi-Fi drop-outs or power saving, router reboots/overload, or ISP micro-outages. Disable NIC/Wi-Fi power saving and try Ethernet."));
    }
    if s.nat_rebinds > 0 {
        out.push(f(Severity::Problem, format!("Your public address changed {} time(s)", s.nat_rebinds), "Your NAT re-mapped the connection mid-session (short NAT timeout, CGNAT, or a router/modem restart). Real games disconnect when this happens. Check for router UDP timeout settings or ask your ISP about CGNAT."));
    }
    if let Some(b) = &r.bufferbloat {
        if b.increase_ms >= 60.0 {
            out.push(f(Severity::Problem, format!("Bufferbloat: +{:.0} ms under load (grade {})", b.increase_ms, b.grade), "Latency explodes when your connection is busy. Anyone streaming or downloading will make you lag. Fix: enable SQM/Smart Queue (CAKE or fq_codel) on your router and set it to ~90% of your line speed."));
        } else if b.increase_ms >= 20.0 {
            out.push(f(
                Severity::Warning,
                format!("Mild bufferbloat: +{:.0} ms under load (grade {})", b.increase_ms, b.grade),
                "Latency rises noticeably while the line is busy. Router QoS/SQM would help.",
            ));
        } else {
            out.push(f(
                Severity::Good,
                format!("No bufferbloat (+{:.0} ms under load)", b.increase_ms),
                "Latency stays steady even with the line saturated.",
            ));
        }
    }

    // Throughput sanity: did we receive roughly what the server was asked to send?
    if r.throughput.down_avg_bps > 0.0 {
        let loaded_phase_loss =
            r.phases.iter().filter(|p| p.loaded).map(|p| p.loss_down_pct.max(p.loss_up_pct)).fold(0.0, f64::max);
        let calm_phase_loss =
            r.phases.iter().filter(|p| !p.loaded).map(|p| p.loss_down_pct.max(p.loss_up_pct)).fold(0.0, f64::max);
        if loaded_phase_loss > 2.0 && loaded_phase_loss > calm_phase_loss * 3.0 {
            out.push(f(Severity::Warning, format!("Loss jumps to {loaded_phase_loss:.1}% while downloading/uploading"), "Your link cannot carry the game plus bulk traffic: queues overflow and game packets are dropped. Limit background transfers or enable QoS/SQM."));
        }
    }

    if r.interrupted {
        out.push(f(Severity::Info, "Test was interrupted", "Results cover only the part of the test that ran."));
    }
    if out.iter().all(|x| x.severity <= Severity::Info) {
        out.push(f(
            Severity::Good,
            format!("Your connection is ready for {}", game.name),
            "No problems detected on this path.",
        ));
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.severity));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscores_monotonic() {
        let mut prev = 101.0;
        for v in [0.0, 10.0, 35.0, 60.0, 90.0, 150.0, 200.0] {
            let s = sub_score(v, 35.0, 90.0);
            assert!(s <= prev);
            prev = s;
        }
        assert_eq!(sub_score(0.0, 35.0, 90.0), 100.0);
        assert_eq!(sub_score(180.0, 35.0, 90.0), 0.0);
    }

    #[test]
    fn periodic_detection() {
        assert_eq!(periodicity(&[1.0, 2.0]), None);
        let p = periodicity(&[2.0, 12.0, 22.1, 31.9, 42.0]).unwrap();
        assert!((p - 10.0).abs() < 0.2);
        assert_eq!(periodicity(&[1.0, 2.0, 9.0, 10.0, 30.0]), None);
    }
}
