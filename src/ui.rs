//! Terminal presentation: banner, test plan, live per-interval view and the final report.

use crate::client::IntervalRecord;
use crate::games::{self, Game, Plan, PlanPhase, Scenario, Thresholds};
use crate::report::{Report, Severity};
use crate::util::{fmt_bitrate, fmt_bytes, fmt_clock, sparkline};
use comfy_table::{Attribute, Cell, CellAlignment, Color, ContentArrangement, Table, presets};
use console::{Style, StyledObject, measure_text_width, style};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static NO_COLOR: AtomicBool = AtomicBool::new(false);

pub fn init(no_color: bool) {
    #[cfg(windows)]
    enable_windows_vt();
    let no_color = no_color || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    if no_color {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
    }
    NO_COLOR.store(no_color || !console::colors_enabled(), Ordering::Relaxed);
}

#[cfg(windows)]
fn enable_windows_vt() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleMode,
    };
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        if GetConsoleMode(h, &mut mode) != 0 {
            SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
        }
    }
}

fn term_width() -> usize {
    console::Term::stdout().size_checked().map(|(_, w)| w as usize).unwrap_or(120).clamp(60, 160)
}

const PHASE_COLORS: [u8; 8] = [45, 141, 214, 77, 203, 39, 220, 171];

fn phase_style(i: usize) -> Style {
    Style::new().color256(PHASE_COLORS[i % PHASE_COLORS.len()])
}

fn table() -> Table {
    let mut t = Table::new();
    t.load_style(presets::UTF8_FULL_CONDENSED.with_rounded_corners())
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_width(term_width().saturating_sub(4) as u16);
    if NO_COLOR.load(Ordering::Relaxed) {
        t.force_no_tty();
    } else {
        t.enforce_styling();
    }
    t
}

fn hcell(s: &str) -> Cell {
    Cell::new(s).add_attribute(Attribute::Bold).fg(Color::Cyan)
}

fn rcell<T: ToString>(v: T) -> Cell {
    Cell::new(v).set_alignment(CellAlignment::Right)
}

fn indent(s: &str, n: usize) -> String {
    let pad = " ".repeat(n);
    s.lines().map(|l| format!("{pad}{l}")).collect::<Vec<_>>().join("\n")
}

// ---------------------------------------------------------------------------------------
// Ratings
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Good,
    Ok,
    Bad,
}

fn level(v: f64, good: f64, bad: f64) -> Level {
    if !v.is_finite() || v <= good {
        Level::Good
    } else if v <= bad {
        Level::Ok
    } else {
        Level::Bad
    }
}

fn lvl_style(l: Level) -> Style {
    match l {
        Level::Good => Style::new().green(),
        Level::Ok => Style::new().yellow(),
        Level::Bad => Style::new().red().bold(),
    }
}

fn lvl_color(l: Level) -> Color {
    match l {
        Level::Good => Color::Green,
        Level::Ok => Color::Yellow,
        Level::Bad => Color::Red,
    }
}

fn rtt_level(v: f64, th: &Thresholds) -> Level {
    level(v, th.rtt_good, th.rtt_bad)
}
fn jit_level(v: f64, th: &Thresholds) -> Level {
    level(v, th.jitter_good, th.jitter_bad)
}
fn loss_level(v: f64, th: &Thresholds) -> Level {
    if v <= 0.0 { Level::Good } else { level(v, th.loss_good, th.loss_bad).max_ok() }
}

impl Level {
    /// Any loss is at least "Ok" (yellow), never silently green.
    fn max_ok(self) -> Level {
        if self == Level::Good { Level::Ok } else { self }
    }
}

fn ms(v: f64) -> String {
    if !v.is_finite() {
        "—".into()
    } else if v >= 100.0 {
        format!("{v:.0} ms")
    } else {
        format!("{v:.1} ms")
    }
}

fn pct(v: f64) -> String {
    if v == 0.0 {
        "0%".into()
    } else if v < 0.01 {
        "<0.01%".into()
    } else if v < 10.0 {
        format!("{v:.2}%")
    } else {
        format!("{v:.1}%")
    }
}

// ---------------------------------------------------------------------------------------
// Banner and plan
// ---------------------------------------------------------------------------------------

pub fn banner(subtitle: &str) {
    let logo = ["┏━╸┏┓╻┏━╸", "┃╺┓┃┗┫┃  ", "┗━┛╹ ╹┗━╸"];
    let c = [Style::new().color256(51).bold(), Style::new().color256(45).bold(), Style::new().color256(39).bold()];
    let right = [
        format!("{}  {}", style("game network check").bold(), style(format!("v{}", env!("CARGO_PKG_VERSION"))).dim()),
        style("real game traffic · real problems · real fixes").dim().to_string(),
        style(subtitle).color256(244).to_string(),
    ];
    println!();
    for i in 0..3 {
        println!("  {}   {}", c[i].apply_to(logo[i]), right[i]);
    }
    println!();
}

pub fn boxed(title: &str, lines: &[String]) -> String {
    let inner = lines
        .iter()
        .map(|l| measure_text_width(l))
        .max()
        .unwrap_or(0)
        .max(measure_text_width(title) + 4)
        .min(term_width() - 6);
    let mut out = String::new();
    let tw = measure_text_width(title);
    out.push_str(&format!(
        "  {}{}{}\n",
        style("╭─ ").color256(240),
        style(title).bold(),
        style(format!(" {}╮", "─".repeat(inner.saturating_sub(tw + 1)))).color256(240)
    ));
    for l in lines {
        let w = measure_text_width(l);
        out.push_str(&format!(
            "  {} {}{} {}\n",
            style("│").color256(240),
            l,
            " ".repeat(inner.saturating_sub(w)),
            style("│").color256(240)
        ));
    }
    out.push_str(&format!("  {}", style(format!("╰{}╯", "─".repeat(inner + 2))).color256(240)));
    out
}

fn kv(k: &str, v: impl std::fmt::Display) -> String {
    format!("{} {}", style(format!("{k:<11}")).color256(246), v)
}

pub fn print_plan(game: &Game, scenario: &Scenario, plan: &Plan, server: &str, extra: &[String]) {
    let first = &plan.phases[0];
    let (mut up_peak, mut down_peak) = (0f64, 0f64);
    for p in &plan.phases {
        let (u, d) = p.expected_bps();
        up_peak = up_peak.max(u);
        down_peak = down_peak.max(d);
    }
    let main_phase =
        plan.phases.iter().max_by(|a, b| (a.end_s - a.start_s).total_cmp(&(b.end_s - b.start_s))).unwrap_or(first);
    let mut lines = vec![
        kv(
            "Game",
            format!(
                "{}  {}",
                style(game.name).bold().color256(51),
                style(format!("{} · {} · {}", game.engine, game.transport.label(), game.wire.label())).dim()
            ),
        ),
        kv("Scenario", format!("{}  {}", style(scenario.name).bold(), style(format!("({})", scenario.id)).dim())),
        kv("", style(scenario.description).dim()),
        kv("Server", style(server).bold()),
        kv(
            "Tick rates",
            format!("↑ {:.1} Hz client cmds   ↓ {:.1} Hz server snapshots", main_phase.up_hz, main_phase.down_hz),
        ),
        kv(
            "Packets",
            format!("↑ ~{:.0} B   ↓ ~{:.0} B  ({} players)", main_phase.up_size, main_phase.down_size, plan.players),
        ),
        kv("Bandwidth", format!("↑ up to {}   ↓ up to {}", fmt_bitrate(up_peak), fmt_bitrate(down_peak))),
        kv(
            "Duration",
            format!(
                "{}  ·  {} phase{}",
                fmt_clock(plan.duration_s),
                plan.phases.len(),
                if plan.phases.len() == 1 { "" } else { "s" }
            ),
        ),
    ];
    lines.extend(extra.iter().cloned());
    println!("{}", boxed("Test plan", &lines));
    if plan.phases.len() > 1 {
        print_timeline(plan);
    }
    println!();
}

fn print_timeline(plan: &Plan) {
    let width = (term_width() - 10).min(72);
    let mut bar = String::new();
    let mut used = 0usize;
    for (i, p) in plan.phases.iter().enumerate() {
        let end = if i + 1 == plan.phases.len() {
            width
        } else {
            ((p.end_s / plan.duration_s) * width as f64).round() as usize
        };
        let n = end.saturating_sub(used).max(1);
        used += n;
        bar.push_str(&phase_style(i).apply_to("━".repeat(n)).to_string());
    }
    println!("    {}", bar);
    let mut legend = String::from("    ");
    let mut lw = 4;
    for (i, p) in plan.phases.iter().enumerate() {
        let item = format!("{} {} {}  ", phase_style(i).apply_to("■"), p.name, style(fmt_clock(p.start_s)).dim());
        let w = measure_text_width(&item);
        if lw + w > term_width() - 2 {
            legend.push_str("\n    ");
            lw = 4;
        }
        legend.push_str(&item);
        lw += w;
    }
    println!("{legend}");
}

fn phase_summary(p: &PlanPhase) -> String {
    let mut s = format!("↑ {:.0} Hz × {:.0} B   ↓ {:.0} Hz × {:.0} B", p.up_hz, p.up_size, p.down_hz, p.down_size);
    if let Some(b) = p.burst {
        s.push_str(&format!("   bursts {}×{} B / ~{:.1}s", b.count, b.size, b.every_s));
    }
    if let Some(l) = p.down_load {
        s.push_str(&format!("   ↓ bulk {}", fmt_bitrate(l.mbps() * 1e6)));
    }
    if let Some(l) = p.up_load {
        s.push_str(&format!("   ↑ bulk {}", fmt_bitrate(l.mbps() * 1e6)));
    }
    if p.voice {
        s.push_str("   + voice");
    }
    s
}

// ---------------------------------------------------------------------------------------
// Live view
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum LiveMode {
    Full,
    Quiet,
}

pub struct LiveView {
    pb: Option<ProgressBar>,
    plan: Plan,
    th: Thresholds,
    mode: LiveMode,
    tty: bool,
    rtt_hist: VecDeque<f64>,
    header_done: bool,
    last: Option<IntervalRecord>,
    phase: usize,
    rows: usize,
}

impl LiveView {
    pub fn new(plan: &Plan, game: &Game, mode: LiveMode) -> Self {
        LiveView {
            pb: None,
            plan: plan.clone(),
            th: game.thresholds,
            mode,
            tty: console::Term::stdout().is_term(),
            rtt_hist: VecDeque::new(),
            header_done: false,
            last: None,
            phase: 0,
            rows: 0,
        }
    }

    fn line(&self, s: String) {
        if self.mode == LiveMode::Quiet {
            return;
        }
        match &self.pb {
            Some(pb) => pb.println(s),
            None => println!("{s}"),
        }
    }

    pub fn status(&mut self, msg: &str) {
        match &self.pb {
            Some(pb) => pb.set_message(style(msg).dim().to_string()),
            None => {
                if self.mode == LiveMode::Full {
                    println!("  {} {}", style("…").dim(), style(msg).dim())
                }
            }
        }
    }

    pub fn warn(&mut self, msg: &str) {
        self.line(format!("  {} {}", style("⚠").yellow().bold(), style(msg).yellow()));
    }

    pub fn connected(&mut self, server: &str, impairment: &str, handshake_ms: f64) {
        if self.mode == LiveMode::Quiet {
            return;
        }
        println!(
            "  {} Connected to {}  {}",
            style("✔").green().bold(),
            style(if server.is_empty() { "server" } else { server }).bold(),
            style(format!("handshake {}", ms(handshake_ms))).dim()
        );
        if !impairment.is_empty() {
            println!(
                "  {} Server is emulating a bad network: {}",
                style("⚠").yellow().bold(),
                style(impairment).yellow()
            );
        }
        println!();
        if self.tty {
            let pb = ProgressBar::with_draw_target(
                Some((self.plan.duration_s * 1000.0) as u64),
                ProgressDrawTarget::stdout_with_hz(10),
            );
            pb.set_style(
                ProgressStyle::with_template("  {spinner:.cyan} {prefix} {bar:28.cyan/238} {msg}")
                    .unwrap()
                    .progress_chars("━╸━")
                    .tick_strings(&["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏", "⠿"]),
            );
            pb.enable_steady_tick(Duration::from_millis(80));
            self.pb = Some(pb);
        }
        let first = self.plan.phases[0].clone();
        self.phase_change(0, &first);
    }

    pub fn phase_change(&mut self, idx: usize, p: &PlanPhase) {
        self.phase = idx;
        if self.plan.phases.len() > 1 || idx == 0 {
            let title = format!(
                "{} {}/{} {}",
                phase_style(idx).apply_to("▶").bold(),
                idx + 1,
                self.plan.phases.len(),
                phase_style(idx).apply_to(&p.name).bold()
            );
            self.line(format!("  {}  {}", title, style(phase_summary(p)).dim()));
        }
        self.header_done = false;
    }

    fn header(&mut self) {
        if self.header_done {
            return;
        }
        self.header_done = true;
        let h = format!(
            "  {:>5} │ {:>8} {:>13} │ {:>13} │ {:>15} │ {:>17} │ {:>9}",
            "time", "rtt", "min–max", "jitter ↓/↑", "loss ↑/↓", "rate ↑/↓", "pps ↑/↓"
        );
        self.line(style(h).color256(244).to_string());
    }

    pub fn interval(&mut self, r: &IntervalRecord) {
        self.header();
        let th = self.th;
        self.rows += 1;
        if r.rtt_avg_ms.is_finite() {
            self.rtt_hist.push_back(r.rtt_avg_ms);
        } else {
            self.rtt_hist.push_back(f64::NAN);
        }
        while self.rtt_hist.len() > 24 {
            self.rtt_hist.pop_front();
        }
        let rtt = lvl_style(rtt_level(r.rtt_avg_ms, &th)).apply_to(format!("{:>8}", ms(r.rtt_avg_ms)));
        let range =
            if r.rtt_min_ms.is_finite() { format!("{:.1}–{:.1}", r.rtt_min_ms, r.rtt_max_ms) } else { "—".into() };
        let range = lvl_style(rtt_level(r.rtt_max_ms, &th)).apply_to(format!("{range:>13}"));
        let jit = format!("{:.1} / {:.1}", r.jitter_down_ms, r.jitter_up_ms);
        let jit = lvl_style(jit_level(r.jitter_down_ms.max(r.jitter_up_ms), &th)).apply_to(format!("{jit:>13}"));
        let lu = lvl_style(loss_level(r.loss_up_pct, &th)).apply_to(format!("{:>6}", pct(r.loss_up_pct)));
        let ld = lvl_style(loss_level(r.loss_down_pct, &th)).apply_to(format!("{:>6}", pct(r.loss_down_pct)));
        let rate = format!("{:>7} {:>8}", short_rate(r.up_bps), short_rate(r.down_bps));
        let pps = format!("{:.0}/{:.0}", r.up_pps, r.down_pps);
        let mut flags = String::new();
        if r.freezes > 0 {
            flags.push_str(&style(format!(" ⏸ freeze×{}", r.freezes)).red().bold().to_string());
        }
        if r.late > 0 {
            flags.push_str(&style(format!(" ↯ {} late", r.late)).yellow().to_string());
        }
        if r.rtt_samples == 0 {
            flags.push_str(&style(" ✖ no acks").red().bold().to_string());
        }
        let sep = style("│").color256(238);
        self.line(format!(
            "  {:>5} {sep} {} {} {sep} {} {sep} ↑{} ↓{} {sep} {} {sep} {:>9}{}",
            style(fmt_clock(r.t_s)).color256(250),
            rtt,
            range,
            jit,
            lu,
            ld,
            style(rate).color256(110),
            style(pps).color256(244),
            flags
        ));
        self.last = Some(r.clone());
    }

    pub fn tick(&mut self, t: f64, phase: usize) {
        let Some(pb) = &self.pb else { return };
        pb.set_position((t * 1000.0) as u64);
        pb.set_prefix(format!("{} / {}", style(fmt_clock(t)).bold(), style(fmt_clock(self.plan.duration_s)).dim()));
        let name = &self.plan.phases[phase.min(self.plan.phases.len() - 1)].name;
        let mut msg = format!("{}", phase_style(phase).apply_to(name));
        if let Some(r) = &self.last {
            let hist: Vec<f64> = self.rtt_hist.iter().copied().collect();
            let spark = sparkline(&hist, None, None);
            msg.push_str(&format!(
                "  {} {}  {}",
                style("rtt").dim(),
                lvl_style(rtt_level(r.rtt_avg_ms, &self.th)).apply_to(ms(r.rtt_avg_ms)),
                style(spark).cyan()
            ));
        }
        pb.set_message(msg);
    }

    pub fn finish(&mut self) {
        if let Some(pb) = self.pb.take() {
            pb.finish_and_clear();
        }
    }
}

fn short_rate(bps: f64) -> String {
    if bps >= 1e6 { format!("{:.1}M", bps / 1e6) } else { format!("{:.0}k", bps / 1e3) }
}

// ---------------------------------------------------------------------------------------
// Final report
// ---------------------------------------------------------------------------------------

fn rule(title: &str) {
    let w = term_width() - 4;
    let t = format!(" {title} ");
    let tw = measure_text_width(&t);
    let left = 3;
    let right = w.saturating_sub(left + tw);
    println!(
        "\n  {}{}{}",
        style("━".repeat(left)).color256(39),
        style(t).bold().color256(51),
        style("━".repeat(right)).color256(39)
    );
}

fn section(title: &str) {
    println!("\n  {} {}", style("◆").color256(45), style(title).bold());
}

fn bar(value: f64, width: usize) -> String {
    let filled = ((value / 100.0) * width as f64 * 8.0).round().clamp(0.0, (width * 8) as f64) as usize;
    let full = filled / 8;
    let part = filled % 8;
    let partials = ['▏', '▎', '▍', '▌', '▋', '▊', '▉'];
    let mut s = "█".repeat(full);
    if part > 0 && full < width {
        s.push(partials[part - 1]);
    }
    let used = full + usize::from(part > 0 && full < width);
    format!("{}{}", s, style("·".repeat(width.saturating_sub(used))).color256(237))
}

fn score_style(v: f64) -> Style {
    match v {
        x if x >= 88.0 => Style::new().green().bold(),
        x if x >= 75.0 => Style::new().color256(154).bold(),
        x if x >= 60.0 => Style::new().yellow().bold(),
        x if x >= 45.0 => Style::new().color256(208).bold(),
        _ => Style::new().red().bold(),
    }
}

fn grade_badge(grade: &str, score: f64) -> StyledObject<String> {
    let s = format!(" {grade:^4}");
    let st = match score {
        x if x >= 88.0 => Style::new().on_green().black().bold(),
        x if x >= 75.0 => Style::new().on_color256(154).black().bold(),
        x if x >= 60.0 => Style::new().on_yellow().black().bold(),
        x if x >= 45.0 => Style::new().on_color256(208).black().bold(),
        _ => Style::new().on_red().white().bold(),
    };
    st.apply_to(s)
}

pub fn print_report(r: &Report) {
    let th = &r.thresholds;
    rule(&format!("RESULTS · {} · {}", r.game, r.scenario));

    // ---- score card
    let sc = &r.score;
    let mut lines = vec![
        format!(
            "{}  {}  {}",
            grade_badge(&sc.grade, sc.overall),
            score_style(sc.overall).apply_to(format!("{:.0}/100", sc.overall)),
            style(&sc.verdict).bold()
        ),
        String::new(),
    ];
    for (name, v) in
        [("Latency", sc.latency), ("Jitter", sc.jitter), ("Packet loss", sc.loss), ("Stability", sc.stability)]
    {
        lines.push(format!(
            "{} {} {}",
            style(format!("{name:<12}")).color256(246),
            score_style(v).apply_to(bar(v, 30)),
            score_style(v).apply_to(format!("{v:>3.0}"))
        ));
    }
    lines.push(String::new());
    lines.push(
        style(format!(
            "{} · {} · {} · {:.1}s{}",
            r.server,
            r.transport,
            r.wire_format,
            r.duration_s,
            if r.interrupted { " (interrupted)" } else { "" }
        ))
        .dim()
        .to_string(),
    );
    println!();
    println!("{}", boxed(&format!("Connection quality for {}", r.game), &lines));

    // ---- latency & jitter
    section("Latency & jitter");
    let l = &r.latency;
    let mut t = table();
    t.set_header(vec![hcell("Round-trip time"), hcell(""), hcell("Jitter & stability"), hcell("")]);
    let rc = |v: f64| rcell(ms(v)).fg(lvl_color(rtt_level(v, th)));
    let jc = |v: f64| rcell(ms(v)).fg(lvl_color(jit_level(v, th)));
    let s = &r.stability;
    let rows: Vec<(Cell, Cell, Cell, Cell)> = vec![
        (Cell::new("Minimum"), rc(l.min_ms), Cell::new("Jitter ↓ server→you (RFC 3550)"), jc(r.jitter.down_ms)),
        (Cell::new("Average"), rc(l.avg_ms), Cell::new("Jitter ↑ you→server (RFC 3550)"), jc(r.jitter.up_ms)),
        (
            Cell::new("Median"),
            rc(l.median_ms),
            Cell::new("Peak jitter ↓ / ↑"),
            rcell(format!("{} / {}", ms(r.jitter.down_peak_ms), ms(r.jitter.up_peak_ms)))
                .fg(lvl_color(jit_level(r.jitter.down_peak_ms.max(r.jitter.up_peak_ms), th))),
        ),
        (Cell::new("90th percentile"), rc(l.p90_ms), Cell::new("RTT variation (avg Δ)"), jc(l.rtt_variation_ms)),
        (
            Cell::new("95th percentile"),
            rc(l.p95_ms),
            Cell::new("Latency spikes"),
            rcell(format!("{} (> {})", l.spike_events, ms(l.spike_threshold_ms))).fg(if l.spike_events == 0 {
                Color::Green
            } else {
                Color::Yellow
            }),
        ),
        (
            Cell::new("99th percentile"),
            rc(l.p99_ms),
            Cell::new("Freezes (stream stalls)"),
            rcell(if s.freezes == 0 {
                "none".into()
            } else {
                format!("{} · longest {}", s.freezes, ms(s.longest_freeze_ms))
            })
            .fg(if s.freezes == 0 { Color::Green } else { Color::Red }),
        ),
        (
            Cell::new("Maximum"),
            rc(l.max_ms),
            Cell::new("Clean seconds"),
            rcell(format!("{:.1}%", s.clean_intervals_pct)).fg(if s.clean_intervals_pct >= 98.0 {
                Color::Green
            } else if s.clean_intervals_pct >= 90.0 {
                Color::Yellow
            } else {
                Color::Red
            }),
        ),
        (
            Cell::new("Std deviation"),
            rcell(ms(l.stddev_ms)),
            Cell::new("NAT rebinds"),
            rcell(s.nat_rebinds).fg(if s.nat_rebinds == 0 { Color::Green } else { Color::Red }),
        ),
        (Cell::new("Samples"), rcell(l.samples), Cell::new("Handshake"), rcell(ms(r.handshake_ms))),
    ];
    for (a, b, c, d) in rows {
        t.add_row(vec![a, b, c, d]);
    }
    println!("{}", indent(&t.to_string(), 2));

    // ---- loss
    section("Packet loss & integrity");
    let mut t = table();
    t.set_header(
        ["Direction", "Sent", "Received", "Lost", "Loss", "Loss events", "Max burst", "Late", "Dup"]
            .map(hcell)
            .to_vec(),
    );
    for (name, d) in [("↑ Upload  (you → server)", &r.loss.up), ("↓ Download (server → you)", &r.loss.down)] {
        t.add_row(vec![
            Cell::new(name),
            rcell(d.sent),
            rcell(d.received),
            rcell(d.lost).fg(if d.lost == 0 { Color::Green } else { Color::Red }),
            rcell(pct(d.loss_pct)).fg(lvl_color(loss_level(d.loss_pct, th))).add_attribute(Attribute::Bold),
            rcell(d.loss_events),
            rcell(if d.lost == 0 { "—".to_string() } else { d.max_burst.to_string() }),
            rcell(d.late).fg(if d.late == 0 { Color::Reset } else { Color::Yellow }),
            rcell(d.duplicates),
        ]);
    }
    t.add_row(vec![
        Cell::new("Total").add_attribute(Attribute::Bold),
        rcell(r.loss.up.sent + r.loss.down.sent),
        rcell(r.loss.up.received + r.loss.down.received),
        rcell(r.loss.up.lost + r.loss.down.lost),
        rcell(pct(r.loss.total_pct)).fg(lvl_color(loss_level(r.loss.total_pct, th))).add_attribute(Attribute::Bold),
        rcell(r.loss.up.loss_events + r.loss.down.loss_events),
        rcell(""),
        rcell(r.loss.up.late + r.loss.down.late),
        rcell(r.loss.up.duplicates + r.loss.down.duplicates),
    ]);
    println!("{}", indent(&t.to_string(), 2));
    println!(
        "    {} {}   {} {}   {} {}",
        style("effective loss (incl. late):").dim(),
        lvl_style(loss_level(r.loss.effective_pct, th)).apply_to(pct(r.loss.effective_pct)),
        style("worst second:").dim(),
        lvl_style(loss_level(r.loss.worst_interval_pct, th)).apply_to(pct(r.loss.worst_interval_pct)),
        style("seconds with loss:").dim(),
        r.loss.intervals_with_loss
    );

    // ---- throughput
    section("Throughput");
    let tp = &r.throughput;
    let mut t = table();
    t.set_header(["Direction", "Average", "Peak (1s)", "Packets/s", "Avg packet", "Transferred"].map(hcell).to_vec());
    t.add_row(vec![
        Cell::new("↑ Upload"),
        rcell(fmt_bitrate(tp.up_avg_bps)),
        rcell(fmt_bitrate(tp.up_peak_bps)),
        rcell(format!("{:.1}", tp.up_avg_pps)),
        rcell(format!("{:.0} B", tp.up_avg_size)),
        rcell(fmt_bytes(tp.up_bytes)),
    ]);
    t.add_row(vec![
        Cell::new("↓ Download"),
        rcell(fmt_bitrate(tp.down_avg_bps)),
        rcell(fmt_bitrate(tp.down_peak_bps)),
        rcell(format!("{:.1}", tp.down_avg_pps)),
        rcell(format!("{:.0} B", tp.down_avg_size)),
        rcell(fmt_bytes(tp.down_bytes)),
    ]);
    println!("{}", indent(&t.to_string(), 2));

    // ---- phases
    if r.phases.len() > 1 {
        section("By phase");
        let mut t = table();
        t.set_header(
            ["Phase", "Time", "Traffic ↑/↓", "RTT avg", "p95", "max", "Loss ↑", "Loss ↓", "Freezes"]
                .map(hcell)
                .to_vec(),
        );
        for (i, p) in r.phases.iter().enumerate() {
            let name = if p.loaded { format!("{} ⇅", p.name) } else { p.name.clone() };
            t.add_row(vec![
                Cell::new(name).fg(Color::AnsiValue(PHASE_COLORS[i % PHASE_COLORS.len()])),
                Cell::new(format!("{}–{}", fmt_clock(p.start_s), fmt_clock(p.end_s))),
                rcell(format!("{} / {}", short_rate(p.expected_up_bps), short_rate(p.expected_down_bps))),
                rc(p.rtt_avg_ms),
                rc(p.rtt_p95_ms),
                rc(p.rtt_max_ms),
                rcell(pct(p.loss_up_pct)).fg(lvl_color(loss_level(p.loss_up_pct, th))),
                rcell(pct(p.loss_down_pct)).fg(lvl_color(loss_level(p.loss_down_pct, th))),
                rcell(p.freezes).fg(if p.freezes == 0 { Color::Reset } else { Color::Red }),
            ]);
        }
        println!("{}", indent(&t.to_string(), 2));
    }
    if let Some(b) = &r.bufferbloat {
        let st = match b.grade.as_str() {
            "A+" | "A" => Style::new().green().bold(),
            "B" => Style::new().yellow().bold(),
            _ => Style::new().red().bold(),
        };
        println!(
            "    {} idle {} → loaded {}  ({}{:.0} ms)   grade {}",
            style("Bufferbloat:").bold(),
            ms(b.idle_ms),
            ms(b.loaded_ms),
            if b.increase_ms >= 0.0 { "+" } else { "" },
            b.increase_ms,
            st.apply_to(&b.grade)
        );
    }

    // ---- charts
    if r.intervals.len() >= 3 {
        section("Latency over time");
        print_timeline_chart(r);
    }
    if r.rtt_sorted.len() >= 20 {
        section("Latency distribution");
        print_histogram(r);
    }

    // ---- diagnosis
    section("Diagnosis & recommendations");
    let wrap_w = term_width().saturating_sub(10).max(40);
    for fnd in &r.findings {
        let (icon, st) = match fnd.severity {
            Severity::Good => ("✔", Style::new().green().bold()),
            Severity::Info => ("ℹ", Style::new().cyan().bold()),
            Severity::Warning => ("⚠", Style::new().yellow().bold()),
            Severity::Problem => ("✖", Style::new().red().bold()),
        };
        println!("\n    {} {}", st.apply_to(icon), st.apply_to(&fnd.title));
        for line in wrap(&fnd.detail, wrap_w) {
            println!("      {}", style(line).color256(250));
        }
    }
    println!();
}

fn print_timeline_chart(r: &Report) {
    let th = &r.thresholds;
    let iv = &r.intervals;
    let width = (term_width() - 18).clamp(20, 90);
    let cols = iv.len().min(width);
    // Bucket intervals into columns.
    let mut avg = vec![f64::NAN; cols];
    let mut lossy = vec![false; cols];
    let mut frozen = vec![false; cols];
    let mut phase_of = vec![0usize; cols];
    let phase_names: Vec<&str> = r.phases.iter().map(|p| p.name.as_str()).collect();
    for c in 0..cols {
        let a = c * iv.len() / cols;
        let b = ((c + 1) * iv.len() / cols).max(a + 1);
        let vals: Vec<f64> = iv[a..b].iter().map(|x| x.rtt_avg_ms).filter(|v| v.is_finite()).collect();
        if !vals.is_empty() {
            avg[c] = vals.iter().sum::<f64>() / vals.len() as f64;
        }
        lossy[c] = iv[a..b].iter().any(|x| x.loss_up_pct > 0.0 || x.loss_down_pct > 0.0);
        frozen[c] = iv[a..b].iter().any(|x| x.freezes > 0);
        phase_of[c] = phase_names.iter().position(|n| *n == iv[a].phase).unwrap_or(0);
    }
    let finite: Vec<f64> = avg.iter().copied().filter(|v| v.is_finite()).collect();
    if finite.is_empty() {
        println!("    {}", style("no latency samples").dim());
        return;
    }
    let mn = finite.iter().cloned().fold(f64::INFINITY, f64::min);
    let mx = finite.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let lo = (mn - (mx - mn).max(2.0) * 0.15).max(0.0).floor();
    let hi = mx.max(lo + 1.0).ceil();
    let h = 8usize;
    let blocks = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    for row in 0..h {
        let label = if row == 0 {
            format!("{hi:>7.0} ms")
        } else if row == h - 1 {
            format!("{lo:>7.0} ms")
        } else if row == h / 2 {
            format!("{:>7.0} ms", (hi + lo) / 2.0)
        } else {
            " ".repeat(10)
        };
        let mut line = String::new();
        for &v in avg.iter().take(cols) {
            if !v.is_finite() {
                line.push_str(&style("╳").red().to_string());
                continue;
            }
            let total = ((v - lo) / (hi - lo) * (h * 8) as f64).round() as isize;
            let level_from_bottom = (h - 1 - row) as isize * 8;
            let cell = (total - level_from_bottom).clamp(0, 8) as usize;
            let ch = blocks[cell].to_string();
            line.push_str(&lvl_style(rtt_level(v, th)).apply_to(ch).to_string());
        }
        println!("  {} {} {}", style(label).color256(244), style("┤").color256(240), line);
    }
    let marks: String = (0..cols)
        .map(|c| {
            if frozen[c] {
                style("▼").red().bold().to_string()
            } else if lossy[c] {
                style("✕").red().to_string()
            } else {
                style("─").color256(240).to_string()
            }
        })
        .collect();
    println!("  {} {} {}", " ".repeat(10), style("└").color256(240), marks);
    let phase_row: String = (0..cols).map(|c| phase_style(phase_of[c]).apply_to("▀").to_string()).collect();
    println!("  {}   {}", " ".repeat(10), phase_row);
    let start = fmt_clock(0.0);
    let end = fmt_clock(r.duration_s);
    let pad = cols.saturating_sub(start.len() + end.len());
    println!("  {}   {}{}{}", " ".repeat(10), style(start).dim(), " ".repeat(pad), style(end).dim());
    println!(
        "  {}   {} loss in that second   {} stream freeze   {} no samples   {}",
        " ".repeat(10),
        style("✕").red(),
        style("▼").red().bold(),
        style("╳").red(),
        style("colour bar = phase").dim()
    );
}

fn print_histogram(r: &Report) {
    let th = &r.thresholds;
    let v = &r.rtt_sorted;
    let lo = v[0];
    let p99 = crate::util::percentile(v, 99.0);
    let bins = 10usize;
    let span = (p99 - lo).max(0.5);
    let step = span / bins as f64;
    let mut counts = vec![0usize; bins + 1];
    for &x in v {
        let i = ((x - lo) / step).floor() as isize;
        if x > p99 && i >= bins as isize {
            counts[bins] += 1;
        } else {
            counts[(i.max(0) as usize).min(bins - 1)] += 1;
        }
    }
    let total = v.len() as f64;
    let maxc = *counts.iter().max().unwrap_or(&1) as f64;
    let w = (term_width() - 40).clamp(10, 50);
    for (i, &c) in counts.iter().enumerate() {
        if i == bins && c == 0 {
            continue;
        }
        let (a, b) = (lo + step * i as f64, lo + step * (i + 1) as f64);
        let label = if i == bins { format!("> {p99:.1} ms") } else { format!("{a:>6.1} – {b:<6.1}ms") };
        let n = ((c as f64 / maxc) * w as f64).round() as usize;
        let lv = rtt_level(if i == bins { p99 } else { b }, th);
        println!(
            "    {} {} {} {}",
            style(format!("{label:>17}")).color256(246),
            style("│").color256(240),
            lvl_style(lv).apply_to(format!("{:<w$}", "█".repeat(n))),
            style(format!("{:>5.1}%", c as f64 * 100.0 / total)).dim()
        );
    }
}

fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

// ---------------------------------------------------------------------------------------
// Suite summary and listings
// ---------------------------------------------------------------------------------------

pub fn print_suite(reports: &[Report]) {
    rule("SUMMARY");
    println!();
    let mut t = table();
    t.set_content_arrangement(ContentArrangement::Disabled);
    t.set_header(
        ["Game", "Scenario", "Grade", "Score", "RTT med", "RTT p99", "Jitter", "Loss ↑", "Loss ↓", "Freezes"]
            .map(hcell)
            .to_vec(),
    );
    for r in reports {
        let th = &r.thresholds;
        let col = match r.score.overall {
            x if x >= 88.0 => Color::Green,
            x if x >= 60.0 => Color::Yellow,
            _ => Color::Red,
        };
        let j = r.jitter.down_ms.max(r.jitter.up_ms);
        t.add_row(vec![
            Cell::new(&r.game).add_attribute(Attribute::Bold),
            Cell::new(&r.scenario),
            Cell::new(&r.score.grade).fg(col).add_attribute(Attribute::Bold).set_alignment(CellAlignment::Center),
            rcell(format!("{:.0}", r.score.overall)).fg(col),
            rcell(ms(r.latency.median_ms)).fg(lvl_color(rtt_level(r.latency.median_ms, th))),
            rcell(ms(r.latency.p99_ms)).fg(lvl_color(rtt_level(r.latency.p99_ms, th))),
            rcell(ms(j)).fg(lvl_color(jit_level(j, th))),
            rcell(pct(r.loss.up.loss_pct)).fg(lvl_color(loss_level(r.loss.up.loss_pct, th))),
            rcell(pct(r.loss.down.loss_pct)).fg(lvl_color(loss_level(r.loss.down.loss_pct, th))),
            rcell(r.stability.freezes).fg(if r.stability.freezes == 0 { Color::Green } else { Color::Red }),
        ]);
    }
    println!("{}", indent(&t.to_string(), 2));
    println!();
}

pub fn print_games() {
    banner("supported games");
    let mut t = table();
    t.set_header(["ID", "Game", "Protocol", "Port", "Tick ↑/↓", "Packet ↑/↓", "Players"].map(hcell).to_vec());
    for g in games::all_games() {
        let down = (g.down_base + g.down_per_player * g.players as f64).min(crate::protocol::MAX_PACKET as f64);
        t.add_row(vec![
            Cell::new(g.id).fg(Color::Cyan).add_attribute(Attribute::Bold),
            Cell::new(g.name),
            Cell::new(format!("{} · {}", g.transport.label(), g.wire.short_label())),
            rcell(g.port),
            rcell(format!("{} / {} Hz", trim_hz(g.up_hz), trim_hz(g.down_hz))),
            rcell(format!("{:.0} / {:.0} B", g.up_size, down)),
            rcell(g.players),
        ]);
    }
    println!("{}", indent(&t.to_string(), 2));
    println!(
        "\n  {} {}\n",
        style("Aliases work too:").dim(),
        style("cs, csgo, r6, siege, mc, minecraft, sa-mp, val, ow, fn, rl, league, dota, gta5 …").color256(246)
    );
}

fn trim_hz(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.1}") }
}

pub fn print_scenarios(game: Option<&Game>) {
    banner("test scenarios");
    let list: Vec<Scenario> = match game {
        Some(g) => games::scenarios_for(g),
        None => games::generic_scenarios(),
    };
    let mut t = table();
    t.set_header(["ID", "Scenario", "Phases", "Description"].map(hcell).to_vec());
    for s in &list {
        let phases = s.phases.iter().map(|p| p.name).collect::<Vec<_>>().join(" → ");
        let id = if s.game_specific { format!("{} ★", s.id) } else { s.id.to_string() };
        t.add_row(vec![
            Cell::new(id).fg(Color::Cyan).add_attribute(Attribute::Bold),
            Cell::new(s.name),
            Cell::new(phases).fg(Color::DarkGrey),
            Cell::new(s.description),
        ]);
    }
    println!("{}", indent(&t.to_string(), 2));
    match game {
        Some(g) => println!("\n  {} ★ = made for {}\n", style("Scenarios for").dim(), style(g.name).bold()),
        None => {
            println!("\n  {}", style("Game-specific scenarios (★):").dim());
            for g in games::all_games() {
                let ids: Vec<&str> = games::game_scenarios(&g).iter().map(|s| s.id).collect();
                if !ids.is_empty() {
                    println!("    {:<18} {}", style(g.id).cyan(), ids.join(", "));
                }
            }
            println!(
                "\n  {}\n",
                style("Use `gnc scenarios --game <id>` to see everything available for one game.").dim()
            );
        }
    }
}
