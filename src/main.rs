//! gnc — game network check.
//!
//! Simulates the network traffic of popular online games between a client and a server you
//! control, and measures latency, jitter, packet loss, ordering, throughput and stability so
//! you can find (and fix) what is wrong with a connection.

mod client;
mod games;
mod impair;
mod protocol;
mod report;
mod server;
mod stats;
mod ui;
mod util;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};
use console::style;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

const AFTER_HELP: &str = "\
Examples:
  gnc server                                   Start a server on UDP+TCP port 47777
  gnc run 203.0.113.10 -g cs2                  Simulate a CS2 match against that server
  gnc run myvps.example.com -g r6 -s ranked-round -d 2m
  gnc run 203.0.113.10 -g samp,roblox,minecraft -d 45s
  gnc local -g valorant --impair loss=1%,jitter=8ms   Try it on this machine
  gnc games                                    List supported games
  gnc scenarios -g minecraft                   List scenarios for a game";

#[derive(Parser)]
#[command(
    name = "gnc",
    version,
    about = "Game network check — simulate real game traffic and measure what your connection does to it",
    after_help = AFTER_HELP,
    propagate_version = true
)]
struct Cli {
    /// Disable colours (also honours NO_COLOR).
    #[arg(long, global = true)]
    no_color: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a test against a gnc server.
    #[command(visible_aliases = ["test", "client"], after_help = AFTER_HELP)]
    Run(RunArgs),
    /// Start the game-server simulator.
    #[command(visible_alias = "serve")]
    Server(ServerArgs),
    /// Run server and client on this machine (optionally with emulated impairment).
    #[command(visible_alias = "demo")]
    Local(LocalArgs),
    /// List supported games.
    #[command(visible_alias = "list")]
    Games,
    /// List test scenarios.
    Scenarios {
        /// Show scenarios for a particular game, including game-specific ones.
        #[arg(short, long)]
        game: Option<String>,
    },
}

#[derive(Args, Clone)]
struct TestArgs {
    /// Game(s) to simulate: an id or alias, a comma-separated list, or "all".
    #[arg(short, long, default_value = "cs2")]
    game: String,
    /// Scenario to run (see `gnc scenarios --game <id>`).
    #[arg(short, long, default_value = "match")]
    scenario: String,
    /// Test duration per game, e.g. 30s, 2m, 1m30s.
    #[arg(short, long, default_value = "60s", value_parser = util::parse_duration)]
    duration: Duration,
    /// Number of players on the simulated server (scales snapshot sizes).
    #[arg(short, long)]
    players: Option<u32>,
    /// Add a voice-chat stream (50 pps Opus) to every phase.
    #[arg(long)]
    voice: bool,
    /// Multiply tick/send rates, e.g. 2 to emulate 128-tick on a 64-tick game.
    #[arg(long, default_value_t = 1.0)]
    rate: f64,
    /// Live statistics interval.
    #[arg(short, long, default_value = "1s", value_parser = util::parse_duration)]
    interval: Duration,
    /// Write the full report (all metrics + per-interval series) as JSON.
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
    /// Write per-interval metrics as CSV.
    #[arg(long, value_name = "FILE")]
    csv: Option<PathBuf>,
    /// Only print the final report (no live lines).
    #[arg(short, long)]
    quiet: bool,
}

#[derive(Args)]
struct RunArgs {
    /// Server to test against: host, host:port, IPv4 or [IPv6]:port.
    #[arg(value_name = "SERVER")]
    server: Option<String>,
    /// Same as the positional SERVER argument.
    #[arg(long = "server", value_name = "SERVER", conflicts_with = "server")]
    server_flag: Option<String>,
    /// Port to use when SERVER has none (default 47777).
    #[arg(long)]
    port: Option<u16>,
    /// Use the game's real port (e.g. 27015 for CS2, 25565 for Minecraft) when SERVER has no port.
    /// The server must be started with --game-ports.
    #[arg(long)]
    native_port: bool,
    #[command(flatten)]
    test: TestArgs,
}

#[derive(Args)]
struct ServerArgs {
    /// Address to bind.
    #[arg(short, long, default_value = "0.0.0.0")]
    bind: IpAddr,
    /// Port(s) to listen on (UDP and TCP). Repeatable.
    #[arg(short, long, default_values_t = vec![client::DEFAULT_PORT])]
    port: Vec<u16>,
    /// Also listen on every supported game's real port (27015, 25565, 7777, 6015, …).
    #[arg(long)]
    game_ports: bool,
    /// Emulate a bad network, e.g. "loss=1%,burst=3,delay=20ms,jitter=5ms,dup=0.1%,spike=150ms/10s".
    #[arg(long, value_parser = impair::Impairment::parse)]
    impair: Option<impair::Impairment>,
    /// Name announced to clients.
    #[arg(long)]
    name: Option<String>,
    /// Maximum concurrent sessions.
    #[arg(long, default_value_t = 256)]
    max_sessions: usize,
    /// Only listen on UDP.
    #[arg(long, conflicts_with = "tcp_only")]
    udp_only: bool,
    /// Only listen on TCP.
    #[arg(long)]
    tcp_only: bool,
}

#[derive(Args)]
struct LocalArgs {
    /// Emulate a bad network, e.g. "loss=2%,burst=3,delay=30ms,jitter=6ms,dup=0.1%,reorder=0.5%,spike=200ms/10s".
    #[arg(long, value_parser = impair::Impairment::parse)]
    impair: Option<impair::Impairment>,
    /// Shortcut for a few typical bad connections: wifi, mobile, congested, bufferbloat, satellite.
    #[arg(long, value_name = "PROFILE", conflicts_with = "impair")]
    preset: Option<String>,
    #[command(flatten)]
    test: TestArgs,
}

fn main() {
    let cli = Cli::parse();
    ui::init(cli.no_color);
    util::init_timer_resolution();
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    let code = match rt.block_on(real_main(cli)) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("\n  {} {}", style("✖ error:").red().bold(), style(format!("{e:#}")).red());
            1
        }
    };
    rt.shutdown_timeout(Duration::from_millis(200));
    std::process::exit(code);
}

async fn real_main(cli: Cli) -> Result<i32> {
    match cli.cmd {
        None => {
            ui::banner("simulate CS2, Valorant, R6, Minecraft, SA-MP, Roblox and more");
            println!("  {}\n", style("Usage: gnc <COMMAND> [OPTIONS]   ·   gnc --help for everything").dim());
            println!("{AFTER_HELP}\n");
            Ok(0)
        }
        Some(Cmd::Games) => {
            ui::print_games();
            Ok(0)
        }
        Some(Cmd::Scenarios { game }) => {
            let g = game.map(|g| resolve_game(&g)).transpose()?;
            ui::print_scenarios(g.as_ref());
            Ok(0)
        }
        Some(Cmd::Server(a)) => run_server(a).await,
        Some(Cmd::Run(a)) => {
            let server = a.server.or(a.server_flag).ok_or_else(|| {
                anyhow!("missing SERVER, e.g. `gnc run 203.0.113.10 -g cs2` (start one with `gnc server`)")
            })?;
            let games = resolve_games(&a.test.game)?;
            ui::banner("client");
            let mut targets = Vec::new();
            for g in &games {
                let default_port = if a.native_port { g.port } else { a.port.unwrap_or(client::DEFAULT_PORT) };
                let addr = resolve_addr(&server, default_port)?;
                targets.push((g.clone(), addr, display_server(&server, addr)));
            }
            run_tests(&a.test, targets).await
        }
        Some(Cmd::Local(a)) => {
            let imp = match (&a.impair, &a.preset) {
                (Some(i), _) => i.clone(),
                (None, Some(p)) => preset(p)?,
                (None, None) => impair::Impairment::default(),
            };
            let games = resolve_games(&a.test.game)?;
            ui::banner("local loopback test");
            let cfg = server::ServerConfig {
                bind: "127.0.0.1".parse()?,
                ports: vec![0],
                impair: imp.clone(),
                name: "local simulator".into(),
                quiet: true,
                max_sessions: 16,
                udp: true,
                tcp: true,
            };
            let (addrs, _h) = server::start(cfg).await?;
            let addr = addrs[0];
            if !imp.is_none() {
                println!("  {} emulating: {}\n", style("⚙").cyan(), style(imp.describe()).yellow());
            }
            let targets = games.into_iter().map(|g| (g, addr, format!("localhost:{}", addr.port()))).collect();
            run_tests(&a.test, targets).await
        }
    }
}

fn preset(name: &str) -> Result<impair::Impairment> {
    let spec = match name.to_ascii_lowercase().as_str() {
        "wifi" => "loss=1%,burst=4,delay=8ms,jitter=6ms,spike=120ms/8s",
        "mobile" | "4g" | "5g" | "lte" => "loss=1.5%,burst=2,delay=45ms,jitter=15ms",
        "congested" => "loss=3%,burst=3,delay=35ms,jitter=12ms,dup=0.2%",
        "bufferbloat" => "delay=20ms,jitter=25ms,spike=250ms/5s",
        "satellite" => "loss=0.5%,delay=300ms,jitter=20ms",
        "good" | "fiber" => "delay=5ms,jitter=0.3ms",
        other => bail!("unknown preset '{other}' (wifi, mobile, congested, bufferbloat, satellite, fiber)"),
    };
    impair::Impairment::parse(spec).map_err(|e| anyhow!(e))
}

fn resolve_game(name: &str) -> Result<games::Game> {
    games::find_game(name).ok_or_else(|| {
        let ids: Vec<&str> = games::all_games().iter().map(|g| g.id).collect();
        anyhow!("unknown game '{name}'. Supported: {}", ids.join(", "))
    })
}

fn resolve_games(spec: &str) -> Result<Vec<games::Game>> {
    if spec.eq_ignore_ascii_case("all") {
        return Ok(games::all_games());
    }
    spec.split(',').map(str::trim).filter(|s| !s.is_empty()).map(resolve_game).collect()
}

fn resolve_addr(server: &str, default_port: u16) -> Result<SocketAddr> {
    let s = server.trim();
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Ok(a);
    }
    if let Ok(ip) = s.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }
    let with_port = if s.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) {
        s.to_string()
    } else {
        format!("{s}:{default_port}")
    };
    let mut addrs: Vec<SocketAddr> = with_port.to_socket_addrs().with_context(|| format!("resolving '{s}'"))?.collect();
    addrs.sort_by_key(|a| !a.is_ipv4());
    addrs.into_iter().next().ok_or_else(|| anyhow!("'{s}' did not resolve to any address"))
}

fn display_server(input: &str, addr: SocketAddr) -> String {
    let host = input.trim();
    if host.parse::<SocketAddr>().is_ok() || host.parse::<IpAddr>().is_ok() {
        addr.to_string()
    } else {
        let name = host.rsplit_once(':').filter(|(_, p)| p.parse::<u16>().is_ok()).map(|(h, _)| h).unwrap_or(host);
        format!("{name} ({addr})")
    }
}

async fn run_tests(t: &TestArgs, targets: Vec<(games::Game, SocketAddr, String)>) -> Result<i32> {
    if t.rate <= 0.0 || t.rate > 8.0 {
        bail!("--rate must be between 0 and 8");
    }
    let multi = targets.len() > 1;
    let mut reports = Vec::new();
    for (i, (game, addr, label)) in targets.iter().enumerate() {
        let scenario = match games::find_scenario(game, &t.scenario) {
            Some(s) => s,
            None if multi => games::find_scenario(game, "match").unwrap(),
            None => {
                let ids: Vec<&str> = games::scenarios_for(game).iter().map(|s| s.id).collect();
                bail!("unknown scenario '{}' for {}. Available: {}", t.scenario, game.name, ids.join(", "));
            }
        };
        if multi {
            println!("  {} {}/{}  {}", style("■").color256(45), i + 1, targets.len(), style(game.name).bold());
        }
        let plan = games::Plan::build(game, &scenario, t.duration.as_secs_f64(), t.players, t.voice, t.rate);
        let mut extra = Vec::new();
        if t.rate != 1.0 {
            extra.push(format!(
                "{} {}",
                style(format!("{:<11}", "Rate")).color256(246),
                style(format!("×{} tick rate", t.rate)).yellow()
            ));
        }
        ui::print_plan(game, &scenario, &plan, label, &extra);
        let mode = if t.quiet { ui::LiveMode::Quiet } else { ui::LiveMode::Full };
        let mut live = ui::LiveView::new(&plan, game, mode);
        let cfg = client::ClientConfig {
            addr: *addr,
            server_label: label.clone(),
            game: game.clone(),
            scenario: scenario.clone(),
            plan: plan.clone(),
            interval: t.interval.max(Duration::from_millis(200)),
        };
        let result = client::run(cfg, &mut live).await;
        live.finish();
        let raw = match result {
            Ok(r) => r,
            Err(e) if multi => {
                eprintln!("  {} {}: {e:#}\n", style("✖").red().bold(), game.name);
                continue;
            }
            Err(e) => return Err(e),
        };
        let interrupted = raw.interrupted;
        let report = report::build(raw, game, &scenario, &plan, label);
        ui::print_report(&report);
        reports.push(report);
        if interrupted {
            break;
        }
    }
    if reports.is_empty() {
        bail!("no test completed");
    }
    if reports.len() > 1 {
        ui::print_suite(&reports);
    }
    write_outputs(t, &reports)?;
    let worst = reports.iter().map(|r| r.score.overall).fold(100.0, f64::min);
    Ok(if worst < 45.0 { 2 } else { 0 })
}

fn write_outputs(t: &TestArgs, reports: &[report::Report]) -> Result<()> {
    if let Some(p) = &t.json {
        let json = if reports.len() == 1 {
            serde_json::to_string_pretty(&reports[0])?
        } else {
            serde_json::to_string_pretty(reports)?
        };
        std::fs::write(p, json).with_context(|| format!("writing {}", p.display()))?;
        println!("  {} JSON report written to {}", style("💾").bold(), style(p.display()).bold());
    }
    if let Some(p) = &t.csv {
        let mut out = String::from(
            "game,scenario,t_s,phase,rtt_avg_ms,rtt_min_ms,rtt_max_ms,rtt_samples,jitter_down_ms,jitter_up_ms,loss_up_pct,loss_down_pct,up_pps,down_pps,up_bps,down_bps,freezes,late\n",
        );
        for r in reports {
            for i in &r.intervals {
                let f = |v: f64| if v.is_finite() { format!("{v:.3}") } else { String::new() };
                out.push_str(&format!(
                    "{},{},{:.3},\"{}\",{},{},{},{},{},{},{},{},{:.1},{:.1},{:.0},{:.0},{},{}\n",
                    r.game_id,
                    r.scenario_id,
                    i.t_s,
                    i.phase.replace('"', "'"),
                    f(i.rtt_avg_ms),
                    f(i.rtt_min_ms),
                    f(i.rtt_max_ms),
                    i.rtt_samples,
                    f(i.jitter_down_ms),
                    f(i.jitter_up_ms),
                    f(i.loss_up_pct),
                    f(i.loss_down_pct),
                    i.up_pps,
                    i.down_pps,
                    i.up_bps,
                    i.down_bps,
                    i.freezes,
                    i.late
                ));
            }
        }
        std::fs::write(p, out).with_context(|| format!("writing {}", p.display()))?;
        println!("  {} CSV intervals written to {}", style("💾").bold(), style(p.display()).bold());
    }
    if t.json.is_some() || t.csv.is_some() {
        println!();
    }
    Ok(())
}

async fn run_server(a: ServerArgs) -> Result<i32> {
    let mut ports = a.port.clone();
    if a.game_ports {
        for g in games::all_games() {
            if !ports.contains(&g.port) {
                ports.push(g.port);
            }
        }
    }
    let imp = a.impair.clone().unwrap_or_default();
    let name = a.name.clone().unwrap_or_else(|| format!("gnc server {}", env!("CARGO_PKG_VERSION")));
    let cfg = server::ServerConfig {
        bind: a.bind,
        ports: ports.clone(),
        impair: imp.clone(),
        name: name.clone(),
        quiet: false,
        max_sessions: a.max_sessions,
        udp: !a.tcp_only,
        tcp: !a.udp_only,
    };
    ui::banner("server");
    let (addrs, handle) = server::start(cfg).await?;
    let protos = match (a.udp_only, a.tcp_only) {
        (true, _) => "UDP",
        (_, true) => "TCP",
        _ => "UDP + TCP",
    };
    let mut lines = vec![
        format!("{} {}", style(format!("{:<11}", "Name")).color256(246), style(&name).bold()),
        format!(
            "{} {} on {}",
            style(format!("{:<11}", "Listening")).color256(246),
            style(protos).bold(),
            style(a.bind).bold()
        ),
        format!(
            "{} {}",
            style(format!("{:<11}", "Ports")).color256(246),
            addrs.iter().map(|a| a.port().to_string()).collect::<Vec<_>>().join(", ")
        ),
        format!("{} {}", style(format!("{:<11}", "Sessions")).color256(246), format!("up to {}", a.max_sessions)),
    ];
    if !imp.is_none() {
        lines.push(format!(
            "{} {}",
            style(format!("{:<11}", "Impairment")).color256(246),
            style(imp.describe()).yellow()
        ));
    }
    println!("{}", ui::boxed("Server ready", &lines));
    println!(
        "\n  {} {}",
        style("Clients connect with:").dim(),
        style(format!(
            "gnc run <this-host>{} -g cs2",
            if ports[0] == client::DEFAULT_PORT { String::new() } else { format!(":{}", ports[0]) }
        ))
        .cyan()
    );
    println!(
        "  {}\n",
        style(
            "Make sure these ports are open for UDP and TCP in your firewall / cloud security group. Ctrl+C to stop."
        )
        .dim()
    );
    tokio::select! {
        _ = handle => {},
        _ = tokio::signal::ctrl_c() => {
            println!("\n  {} server stopped", style("■").blue().bold());
        }
    }
    Ok(0)
}
