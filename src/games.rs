//! Game traffic profiles and test scenarios.
//!
//! Numbers are approximations of publicly observed traffic for each title (tick/send rates,
//! typical datagram sizes, how snapshot size scales with players). They are meant to put the
//! same kind of load on a network path as the real game, not to be byte-exact.

use crate::protocol::WireStyle;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Transport {
    Udp,
    Tcp,
}

impl Transport {
    pub fn label(&self) -> &'static str {
        match self {
            Transport::Udp => "UDP",
            Transport::Tcp => "TCP",
        }
    }
}

/// Per-game sensitivity thresholds used for colouring and scoring.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Thresholds {
    pub rtt_good: f64,
    pub rtt_bad: f64,
    pub jitter_good: f64,
    pub jitter_bad: f64,
    pub loss_good: f64,
    pub loss_bad: f64,
}

const T_COMPETITIVE: Thresholds =
    Thresholds { rtt_good: 35.0, rtt_bad: 90.0, jitter_good: 4.0, jitter_bad: 20.0, loss_good: 0.2, loss_bad: 2.0 };
const T_BATTLE_ROYALE: Thresholds =
    Thresholds { rtt_good: 45.0, rtt_bad: 110.0, jitter_good: 6.0, jitter_bad: 25.0, loss_good: 0.3, loss_bad: 2.5 };
const T_MOBA: Thresholds =
    Thresholds { rtt_good: 55.0, rtt_bad: 130.0, jitter_good: 8.0, jitter_bad: 30.0, loss_good: 0.3, loss_bad: 3.0 };
const T_SANDBOX: Thresholds =
    Thresholds { rtt_good: 70.0, rtt_bad: 180.0, jitter_good: 15.0, jitter_bad: 50.0, loss_good: 0.5, loss_bad: 4.0 };

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Family {
    TacticalShooter,
    HeroShooter,
    BattleRoyale,
    Moba,
    Sports,
    Sandbox,
    Roleplay,
    Survival,
}

#[derive(Clone, Debug, Serialize)]
pub struct Game {
    pub id: &'static str,
    pub name: &'static str,
    #[serde(skip)]
    pub aliases: &'static [&'static str],
    pub family: Family,
    pub engine: &'static str,
    pub transport: Transport,
    pub wire: WireStyle,
    pub port: u16,
    /// Client -> server send rate (Hz).
    pub up_hz: f64,
    /// Server -> client snapshot rate (Hz).
    pub down_hz: f64,
    pub up_size: f64,
    pub up_spread: f64,
    pub down_base: f64,
    pub down_per_player: f64,
    pub down_spread: f64,
    pub players: u32,
    pub max_players: u32,
    pub thresholds: Thresholds,
    pub notes: &'static str,
}

macro_rules! game {
    ($id:expr, $name:expr, [$($a:expr),*], $fam:ident, $engine:expr, $tr:ident, $wire:ident, $port:expr,
     up: $uhz:expr, $usz:expr, $usp:expr; down: $dhz:expr, $dbase:expr, $dpp:expr, $dsp:expr;
     players: $pl:expr, $mpl:expr; $th:expr; $notes:expr) => {
        Game {
            id: $id,
            name: $name,
            aliases: &[$($a),*],
            family: Family::$fam,
            engine: $engine,
            transport: Transport::$tr,
            wire: WireStyle::$wire,
            port: $port,
            up_hz: $uhz as f64,
            down_hz: $dhz as f64,
            up_size: $usz as f64,
            up_spread: $usp as f64,
            down_base: $dbase as f64,
            down_per_player: $dpp as f64,
            down_spread: $dsp as f64,
            players: $pl,
            max_players: $mpl,
            thresholds: $th,
            notes: $notes,
        }
    };
}

pub fn all_games() -> Vec<Game> {
    vec![
        game!("cs2", "Counter-Strike 2", ["cs", "csgo", "counter-strike", "counter-strike-2"], TacticalShooter,
              "Source 2", Udp, SteamDatagram, 27015,
              up: 64, 120, 40; down: 64, 160, 28, 170; players: 10, 10; T_COMPETITIVE;
              "64-tick sub-tick server, Steam Datagram Relay transport"),
        game!("valorant", "Valorant", ["val", "valo"], TacticalShooter,
              "Unreal Engine 4", Udp, Unreal, 7000,
              up: 128, 90, 30; down: 128, 120, 18, 110; players: 10, 10; T_COMPETITIVE;
              "128-tick servers, very small packets at a very high rate"),
        game!("r6siege", "Rainbow Six Siege", ["r6", "siege", "rainbow", "rainbow6", "r6s", "rainbow-six-siege"], TacticalShooter,
              "AnvilNext (Realblast)", Udp, Opaque, 6015,
              up: 60, 125, 40; down: 60, 190, 30, 200; players: 10, 10; T_COMPETITIVE;
              "60 Hz tick, destruction events cause large snapshot bursts"),
        game!("overwatch2", "Overwatch 2", ["ow", "ow2", "overwatch"], HeroShooter,
              "Overwatch engine", Udp, Opaque, 26503,
              up: 62.5, 110, 35; down: 62.5, 200, 20, 150; players: 10, 10; T_COMPETITIVE;
              "62.5 Hz simulation and update rate"),
        game!("tf2", "Team Fortress 2", ["teamfortress", "team-fortress-2"], HeroShooter,
              "Source", Udp, SourceNetchan, 27015,
              up: 66, 80, 25; down: 66, 100, 20, 180; players: 24, 32; T_COMPETITIVE;
              "66-tick Source net-channel"),
        game!("apex", "Apex Legends", ["apex-legends", "apexlegends"], BattleRoyale,
              "Source (modified)", Udp, SourceNetchan, 37005,
              up: 60, 100, 30; down: 20, 250, 8, 250; players: 60, 60; T_BATTLE_ROYALE;
              "20 Hz server updates, large snapshots"),
        game!("fortnite", "Fortnite", ["fn", "fort"], BattleRoyale,
              "Unreal Engine 5", Udp, Unreal, 9000,
              up: 30, 140, 50; down: 30, 300, 6, 260; players: 100, 100; T_BATTLE_ROYALE;
              "30 Hz replication, snapshot size shrinks as players are eliminated"),
        game!("pubg", "PUBG: Battlegrounds", ["battlegrounds", "pubg-battlegrounds"], BattleRoyale,
              "Unreal Engine 4", Udp, Unreal, 7086,
              up: 60, 110, 35; down: 30, 260, 6, 250; players: 100, 100; T_BATTLE_ROYALE;
              "up to 60 Hz client updates, 30 Hz server replication"),
        game!("warzone", "Call of Duty: Warzone", ["cod", "callofduty", "wz"], BattleRoyale,
              "IW engine", Udp, Opaque, 3074,
              up: 60, 100, 30; down: 22, 300, 5, 280; players: 150, 150; T_BATTLE_ROYALE;
              "~22 Hz server send rate on large maps"),
        game!("rocket-league", "Rocket League", ["rl", "rocketleague"], Sports,
              "Unreal Engine 3", Udp, Unreal, 7777,
              up: 120, 70, 20; down: 60, 120, 25, 90; players: 6, 8; T_COMPETITIVE;
              "120 Hz physics input, 60 Hz state replication"),
        game!("lol", "League of Legends", ["league", "leagueoflegends", "league-of-legends"], Moba,
              "Riot engine", Udp, ENet, 5100,
              up: 30, 70, 25; down: 30, 100, 15, 100; players: 10, 10; T_MOBA;
              "ENet-based UDP at ~30 Hz"),
        game!("dota2", "Dota 2", ["dota"], Moba,
              "Source 2", Udp, SteamDatagram, 27015,
              up: 30, 90, 30; down: 30, 150, 25, 150; players: 10, 10; T_MOBA;
              "30 Hz Source 2 over Steam Datagram Relay"),
        game!("minecraft-java", "Minecraft: Java Edition", ["minecraft", "mc", "mcjava", "java"], Sandbox,
              "Minecraft (Java)", Tcp, MinecraftTcp, 25565,
              up: 20, 45, 20; down: 20, 80, 25, 350; players: 20, 100; T_SANDBOX;
              "TCP, 20 TPS, VarInt framing, chunk data streamed in bulk"),
        game!("minecraft-bedrock", "Minecraft: Bedrock Edition", ["bedrock", "mcpe", "mcbe"], Sandbox,
              "Bedrock (RakNet)", Udp, RakNet, 19132,
              up: 20, 60, 25; down: 20, 100, 22, 300; players: 20, 40; T_SANDBOX;
              "RakNet over UDP, 20 TPS"),
        game!("samp", "SA-MP (GTA San Andreas Multiplayer)", ["sa-mp", "sa:mp", "gtasa", "gta-sa", "openmp", "open.mp"], Roleplay,
              "RakNet 2.x", Udp, RakNet, 7777,
              up: 33, 70, 20; down: 40, 60, 8, 250; players: 50, 1000; T_SANDBOX;
              "onfoot/incar sync every ~30 ms, RakNet message aggregation"),
        game!("fivem", "FiveM (GTA V roleplay)", ["gta5", "gtav", "gta-rp", "fivem-rp", "redm"], Roleplay,
              "RAGE + ENet", Udp, ENet, 30120,
              up: 30, 130, 40; down: 30, 150, 10, 250; players: 64, 2048; T_SANDBOX;
              "ENet transport with OneSync state bags"),
        game!("roblox", "Roblox", ["rbx", "rblx"], Sandbox,
              "Roblox (RakNet-derived)", Udp, RakNet, 49152,
              up: 60, 150, 60; down: 60, 200, 20, 300; players: 20, 100; T_SANDBOX;
              "RakNet-derived replication, physics ownership at 60 Hz"),
        game!("rust", "Rust", ["rust-game", "rustgame", "facepunch"], Survival,
              "Unity + RakNet", Udp, RakNet, 28015,
              up: 30, 110, 40; down: 30, 220, 10, 300; players: 100, 500; T_SANDBOX;
              "RakNet over UDP, explosion-heavy raids"),
    ]
}

pub fn find_game(name: &str) -> Option<Game> {
    let n = normalize(name);
    all_games().into_iter().find(|g| normalize(g.id) == n || g.aliases.iter().any(|a| normalize(a) == n))
}

fn normalize(s: &str) -> String {
    s.to_ascii_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

// ---------------------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Burst {
    /// Average seconds between bursts (randomized +/-50%).
    pub every_s: f64,
    pub count: u16,
    pub size: u16,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Load {
    pub pps: f64,
    pub size: u16,
}

impl Load {
    pub fn mbps(&self) -> f64 {
        self.pps * (self.size as f64 + 28.0) * 8.0 / 1e6
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Phase {
    pub name: &'static str,
    pub weight: f64,
    pub up_rate: f64,
    pub down_rate: f64,
    pub up_size: f64,
    pub down_size: f64,
    pub players: f64,
    pub burst: Option<Burst>,
    pub up_load: Option<Load>,
    pub down_load: Option<Load>,
    pub voice: bool,
}

fn ph(name: &'static str, weight: f64) -> Phase {
    Phase {
        name,
        weight,
        up_rate: 1.0,
        down_rate: 1.0,
        up_size: 1.0,
        down_size: 1.0,
        players: 1.0,
        burst: None,
        up_load: None,
        down_load: None,
        voice: false,
    }
}

impl Phase {
    fn rate(mut self, up: f64, down: f64) -> Self {
        self.up_rate = up;
        self.down_rate = down;
        self
    }
    fn size(mut self, up: f64, down: f64) -> Self {
        self.up_size = up;
        self.down_size = down;
        self
    }
    fn players(mut self, m: f64) -> Self {
        self.players = m;
        self
    }
    fn burst(mut self, every_s: f64, count: u16, size: u16) -> Self {
        self.burst = Some(Burst { every_s, count, size });
        self
    }
    fn download(mut self, pps: f64, size: u16) -> Self {
        self.down_load = Some(Load { pps, size });
        self
    }
    fn upload(mut self, pps: f64, size: u16) -> Self {
        self.up_load = Some(Load { pps, size });
        self
    }
    fn voice(mut self) -> Self {
        self.voice = true;
        self
    }
    pub fn is_loaded(&self) -> bool {
        self.up_load.is_some() || self.down_load.is_some()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Scenario {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub phases: Vec<Phase>,
    #[serde(skip)]
    pub game_specific: bool,
}

fn sc(id: &'static str, name: &'static str, description: &'static str, phases: Vec<Phase>) -> Scenario {
    Scenario { id, name, description, phases, game_specific: false }
}

fn gs(id: &'static str, name: &'static str, description: &'static str, phases: Vec<Phase>) -> Scenario {
    Scenario { id, name, description, phases, game_specific: true }
}

pub fn generic_scenarios() -> Vec<Scenario> {
    vec![
        sc(
            "match",
            "Full match",
            "Queue, loading, early/mid game, a big fight and the end screen. Default.",
            vec![
                ph("Lobby / queue", 0.08).rate(0.2, 0.2).size(0.5, 0.4),
                ph("Loading map", 0.10).rate(0.3, 0.3).size(0.6, 0.6).download(250.0, 1200),
                ph("Early game", 0.27),
                ph("Mid game", 0.25).size(1.0, 1.1).burst(6.0, 4, 1000),
                ph("Big fight", 0.20).size(1.15, 1.4).burst(2.5, 6, 1200).voice(),
                ph("End screen", 0.10).rate(0.3, 0.3).size(0.5, 0.6),
            ],
        ),
        sc(
            "gameplay",
            "Steady gameplay",
            "Constant in-game traffic at the native tick rate.",
            vec![ph("Gameplay", 1.0)],
        ),
        sc(
            "intense",
            "Intense combat",
            "Sustained fighting: larger snapshots and frequent burst events.",
            vec![ph("Combat", 1.0).size(1.2, 1.5).burst(2.0, 6, 1200)],
        ),
        sc(
            "lobby",
            "Menus & lobby",
            "Low-rate keep-alive and party traffic while in menus.",
            vec![ph("Lobby", 1.0).rate(0.15, 0.15).size(0.5, 0.4)],
        ),
        sc(
            "join",
            "Joining a server",
            "Handshake, bulk map/asset download, spawn, then play.",
            vec![
                ph("Handshake", 0.05).rate(0.2, 0.2).size(0.5, 0.4),
                ph("Downloading", 0.40).rate(0.3, 0.3).size(0.5, 0.5).download(400.0, 1200),
                ph("Spawning", 0.15).burst(1.0, 8, 1200),
                ph("Gameplay", 0.40),
            ],
        ),
        sc(
            "voice",
            "Gameplay + voice chat",
            "Native game traffic plus a 50 pps Opus voice stream in both directions.",
            vec![ph("Gameplay + voice", 1.0).voice()],
        ),
        sc(
            "bufferbloat",
            "Latency under load",
            "Measures how much latency rises when your download / upload is saturated.",
            vec![
                ph("Baseline", 0.25),
                ph("Download load", 0.25).download(900.0, 1250),
                ph("Upload load", 0.25).upload(350.0, 1200),
                ph("Recovery", 0.25),
            ],
        ),
        sc(
            "stress",
            "Stress test",
            "Double rate, oversized snapshots and bursts to probe headroom.",
            vec![ph("Stress", 1.0).rate(2.0, 2.0).size(1.5, 1.6).burst(1.5, 10, 1300)],
        ),
        sc(
            "spikes",
            "Burst handling",
            "Normal gameplay with large periodic traffic spikes (explosions, respawn waves).",
            vec![ph("Gameplay + spikes", 1.0).burst(1.5, 14, 1300)],
        ),
        sc(
            "afk",
            "AFK / idle",
            "Minimal traffic; reveals NAT timeouts and idle-path issues.",
            vec![ph("Idle", 1.0).rate(0.25, 0.25).size(0.5, 0.5)],
        ),
    ]
}

fn tactical_round(id: &'static str, name: &'static str, desc: &'static str, event: &'static str) -> Scenario {
    gs(
        id,
        name,
        desc,
        vec![
            ph("Buy / freeze time", 0.15).size(0.7, 0.8),
            ph("Round live", 0.45),
            ph("Engagement", 0.20).size(1.1, 1.3).burst(2.0, 5, 1100).voice(),
            ph(event, 0.15).size(1.1, 1.2).burst(3.0, 4, 1000).voice(),
            ph("Round end", 0.05).size(0.6, 0.6),
        ],
    )
}

fn battle_royale() -> Scenario {
    gs(
        "battle-royale",
        "Battle royale match",
        "Full lobby on the island, the drop, looting, mid game and a final circle build fight.",
        vec![
            ph("Pre-game lobby", 0.10).rate(0.5, 0.5).size(0.8, 1.1),
            ph("Drop", 0.15).size(1.0, 1.4),
            ph("Early loot", 0.25).players(0.6),
            ph("Mid game", 0.25).players(0.35).burst(5.0, 4, 1000),
            ph("Final circle", 0.25).players(0.12).rate(1.2, 1.0).size(1.2, 1.1).burst(1.5, 6, 1200).voice(),
        ],
    )
}

fn teamfight() -> Scenario {
    gs(
        "teamfight",
        "Teamfight",
        "Laning / neutral play followed by a full 5v5 teamfight and regroup.",
        vec![
            ph("Laning", 0.50),
            ph("Teamfight", 0.25).size(1.1, 1.6).burst(1.5, 6, 900).voice(),
            ph("Regroup", 0.25).size(0.9, 0.9),
        ],
    )
}

fn server_join(load_pps: f64) -> Scenario {
    gs(
        "server-join",
        "Server join",
        "Connect, download the world / custom assets, spawn into the server.",
        vec![
            ph("Login", 0.05).rate(0.2, 0.2),
            ph("Downloading world", 0.35).rate(0.5, 0.5).download(load_pps, 1300),
            ph("Spawned", 0.60),
        ],
    )
}

fn roleplay_city() -> Scenario {
    gs(
        "roleplay-city",
        "Busy roleplay city",
        "Downtown on a full roleplay server: many streamed players and vehicles.",
        vec![
            ph("Driving downtown", 0.5).players(2.0).rate(1.1, 1.0),
            ph("Crowded scene", 0.3).players(2.5).size(1.0, 1.1).voice(),
            ph("Interior", 0.2).players(0.5),
        ],
    )
}

pub fn game_scenarios(game: &Game) -> Vec<Scenario> {
    match game.id {
        "cs2" => vec![
            tactical_round(
                "comp-round",
                "Competitive round",
                "Freeze time, round live, firefight and a post-plant clutch.",
                "Post-plant clutch",
            ),
            gs(
                "deathmatch",
                "Deathmatch",
                "Constant respawns and gunfights with a full server.",
                vec![ph("Deathmatch", 1.0).players(1.6).size(1.1, 1.3).burst(1.5, 4, 1000)],
            ),
        ],
        "valorant" => vec![tactical_round(
            "spike-round",
            "Spike round",
            "Buy phase, ability-heavy execute and a post-plant retake.",
            "Spike planted",
        )],
        "r6siege" => vec![
            gs(
                "ranked-round",
                "Ranked round",
                "Operator select, drone prep phase, breach & destruction action phase, defuser planted.",
                vec![
                    ph("Operator select", 0.10).rate(0.5, 0.5).size(0.5, 0.5),
                    ph("Preparation (drones)", 0.25).size(0.8, 0.9),
                    ph("Action phase", 0.40).size(1.0, 1.25).burst(3.0, 8, 1200).voice(),
                    ph("Defuser planted", 0.20).size(1.1, 1.35).burst(2.0, 6, 1200).voice(),
                    ph("Round end", 0.05).size(0.6, 0.6),
                ],
            ),
            gs(
                "destruction",
                "Heavy destruction",
                "Walls and floors being blown open non-stop: worst-case snapshot bursts.",
                vec![ph("Destruction", 1.0).size(1.0, 1.5).burst(1.0, 10, 1300)],
            ),
        ],
        "overwatch2" | "tf2" | "lol" | "dota2" => vec![teamfight()],
        "fortnite" | "pubg" | "warzone" | "apex" => vec![battle_royale()],
        "rocket-league" => vec![gs(
            "ranked-match",
            "Ranked match",
            "Kickoffs, ball challenges and goal replays.",
            vec![
                ph("Kickoff", 0.10).burst(1.0, 4, 500),
                ph("Open play", 0.75).burst(3.0, 3, 400),
                ph("Goal replay", 0.15).rate(1.0, 0.4).size(0.6, 0.5),
            ],
        )],
        "minecraft-java" | "minecraft-bedrock" => vec![
            gs(
                "exploring",
                "Exploring new chunks",
                "Flying through unexplored terrain: constant chunk data streaming.",
                vec![
                    ph("Spawn chunks", 0.10).download(300.0, 1300),
                    ph("Elytra flight", 0.90).size(1.0, 1.0).download(110.0, 1300),
                ],
            ),
            gs(
                "pvp",
                "PvP arena",
                "Combat with many players: fast movement, hits and particles.",
                vec![ph("PvP", 1.0).players(1.5).size(1.3, 1.3).burst(1.0, 3, 300)],
            ),
            gs(
                "afk-farm",
                "AFK at a mob farm",
                "Standing at a farm: huge entity update traffic downstream.",
                vec![ph("Farm", 1.0).size(0.7, 2.5)],
            ),
            server_join(500.0),
        ],
        "samp" => vec![
            roleplay_city(),
            gs(
                "deathmatch",
                "Deathmatch event",
                "Arena DM with bullet sync and frequent respawns.",
                vec![ph("DM", 1.0).players(0.8).rate(1.2, 1.0).burst(1.5, 5, 300)],
            ),
            gs(
                "race",
                "Street race",
                "High-speed in-car sync with many vehicles streaming in and out.",
                vec![ph("Race", 1.0).rate(1.3, 1.2).size(1.1, 1.1).burst(4.0, 6, 800)],
            ),
            server_join(200.0),
        ],
        "fivem" => vec![roleplay_city(), server_join(500.0)],
        "roblox" => vec![
            gs("obby", "Obby", "Light obstacle course with a handful of players.", vec![ph("Obby", 1.0).players(0.5)]),
            gs(
                "crowded-simulator",
                "Crowded simulator",
                "Full simulator server: lots of parts, pets and players replicating.",
                vec![ph("Simulator", 1.0).players(2.5).size(1.0, 1.3).burst(3.0, 6, 1200)],
            ),
            gs(
                "asset-streaming",
                "Asset streaming join",
                "Joining a big experience with streaming-enabled assets.",
                vec![
                    ph("Loading assets", 0.4).rate(0.5, 0.5).download(350.0, 1200),
                    ph("Streaming while playing", 0.6).download(60.0, 1200),
                ],
            ),
            gs(
                "fps",
                "FPS experience",
                "Fast-paced shooter experience at full replication rate.",
                vec![ph("Firefight", 1.0).size(1.1, 1.2).burst(1.5, 4, 900).voice()],
            ),
        ],
        "rust" => vec![
            gs(
                "raid",
                "Raid",
                "Rockets and C4 everywhere: explosion bursts and building decay.",
                vec![
                    ph("Approach", 0.3),
                    ph("Raid", 0.5).size(1.1, 1.4).burst(2.0, 10, 1300).voice(),
                    ph("Loot", 0.2).size(1.0, 1.1),
                ],
            ),
            gs(
                "base-building",
                "Base building",
                "Placing building blocks near a busy monument.",
                vec![ph("Building", 1.0).burst(2.5, 3, 600)],
            ),
            server_join(400.0),
        ],
        _ => vec![],
    }
}

/// All scenarios for a game: game-specific first, then generic ones.
pub fn scenarios_for(game: &Game) -> Vec<Scenario> {
    let mut v = game_scenarios(game);
    v.extend(generic_scenarios());
    v
}

pub fn find_scenario(game: &Game, id: &str) -> Option<Scenario> {
    let n = normalize(id);
    scenarios_for(game).into_iter().find(|s| normalize(s.id) == n)
}

// ---------------------------------------------------------------------------------------
// Resolved plan: absolute rates/sizes per phase on a timeline.
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct PlanPhase {
    pub name: String,
    pub start_s: f64,
    pub end_s: f64,
    pub up_hz: f64,
    pub up_size: f64,
    pub up_spread: f64,
    pub down_hz: f64,
    pub down_size: f64,
    pub down_spread: f64,
    pub burst: Option<Burst>,
    pub up_load: Option<Load>,
    pub down_load: Option<Load>,
    pub voice: bool,
    pub loaded: bool,
}

impl PlanPhase {
    /// Expected on-wire bitrate (bits/s) including IPv4+UDP headers.
    pub fn expected_bps(&self) -> (f64, f64) {
        let voice = if self.voice { 50.0 * (110.0 + 28.0) * 8.0 } else { 0.0 };
        let mut up = self.up_hz * (self.up_size + 28.0) * 8.0 + voice;
        let mut down = self.down_hz * (self.down_size + 28.0) * 8.0 + voice;
        if let Some(b) = self.burst {
            down += b.count as f64 * (b.size as f64 + 28.0) * 8.0 / b.every_s;
        }
        if let Some(l) = self.up_load {
            up += l.mbps() * 1e6;
        }
        if let Some(l) = self.down_load {
            down += l.mbps() * 1e6;
        }
        (up, down)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub duration_s: f64,
    pub players: u32,
    pub phases: Vec<PlanPhase>,
}

impl Plan {
    pub fn build(
        game: &Game,
        scenario: &Scenario,
        duration_s: f64,
        players: Option<u32>,
        force_voice: bool,
        rate_scale: f64,
    ) -> Plan {
        let players = players.unwrap_or(game.players).max(1);
        let total_w: f64 = scenario.phases.iter().map(|p| p.weight).sum::<f64>().max(1e-9);
        let mut t = 0.0;
        let mut phases = Vec::new();
        for p in &scenario.phases {
            let len = duration_s * p.weight / total_w;
            let eff_players = (players as f64 * p.players).max(1.0);
            let down_raw = game.down_base + game.down_per_player * eff_players;
            let clamp = |v: f64| v.clamp(24.0, crate::protocol::MAX_PACKET as f64);
            phases.push(PlanPhase {
                name: p.name.to_string(),
                start_s: t,
                end_s: t + len,
                up_hz: (game.up_hz * p.up_rate * rate_scale).max(1.0),
                up_size: clamp(game.up_size * p.up_size),
                up_spread: game.up_spread * p.up_size,
                down_hz: (game.down_hz * p.down_rate * rate_scale).max(1.0),
                down_size: clamp(down_raw * p.down_size),
                down_spread: game.down_spread * p.down_size,
                burst: p.burst,
                up_load: p.up_load,
                down_load: p.down_load,
                voice: p.voice || force_voice,
                loaded: p.is_loaded(),
            });
            t += len;
        }
        if let Some(last) = phases.last_mut() {
            last.end_s = duration_s;
        }
        Plan { duration_s, players, phases }
    }

    pub fn phase_at(&self, t: f64) -> usize {
        self.phases.iter().position(|p| t < p.end_s).unwrap_or(self.phases.len().saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_resolve() {
        assert_eq!(find_game("CS").unwrap().id, "cs2");
        assert_eq!(find_game("Rainbow Six Siege").unwrap().id, "r6siege");
        assert_eq!(find_game("SA:MP").unwrap().id, "samp");
        assert_eq!(find_game("minecraft").unwrap().id, "minecraft-java");
        assert!(find_game("nope").is_none());
    }

    #[test]
    fn unique_ids() {
        let games = all_games();
        let mut names: Vec<String> = Vec::new();
        for g in &games {
            let mut own: Vec<String> = std::iter::once(g.id).chain(g.aliases.iter().copied()).map(normalize).collect();
            own.sort();
            own.dedup();
            for n in own {
                assert!(!names.contains(&n), "alias {n} used by two games");
                names.push(n);
            }
            let ids: Vec<_> = scenarios_for(g).iter().map(|s| s.id).collect();
            for (i, id) in ids.iter().enumerate() {
                assert!(!ids[i + 1..].contains(id), "duplicate scenario {id} for {}", g.id);
            }
        }
    }

    #[test]
    fn plan_covers_duration() {
        for g in all_games() {
            for s in scenarios_for(&g) {
                let p = Plan::build(&g, &s, 60.0, None, false, 1.0);
                assert!((p.phases.last().unwrap().end_s - 60.0).abs() < 1e-9);
                assert_eq!(p.phase_at(0.0), 0);
                for ph in &p.phases {
                    assert!(ph.down_size <= crate::protocol::MAX_PACKET as f64);
                    assert!(ph.up_hz >= 1.0 && ph.down_hz >= 1.0);
                }
            }
        }
    }
}
