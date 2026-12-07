# gnc — game network check

`gnc` simulates the network traffic of popular online games between a **client** (your PC) and a
**server** you control, and measures exactly what your connection does to that traffic: latency,
jitter, packet loss in each direction, loss bursts, reordering, duplicates, freezes, bufferbloat,
throughput and more. At the end it grades the connection for the game you picked and tells you what
is most likely wrong and how to fix it.

Unlike a speed test or a plain `ping`, `gnc` sends traffic that **looks and behaves like the game**:
the same transport (UDP or TCP), tick rates, packet-size distributions, game-like packet headers
(RakNet, Source net-channel, Steam Datagram Relay, Unreal, ENet, Minecraft VarInt framing…),
snapshot sizes that grow with player count, burst events (explosions, destruction, respawn waves),
map/chunk downloads and voice chat.

```
  ┏━╸┏┓╻┏━╸   game network check  v0.1.0
  ┃╺┓┃┗┫┃     real game traffic · real problems · real fixes
  ┗━┛╹ ╹┗━╸   client

  ▶ 3/5 Action phase  ↑ 60 Hz × 125 B   ↓ 60 Hz × 612 B   bursts 8×1200 B / ~3.0s   + voice
   time │      rtt       min–max │    jitter ↓/↑ │        loss ↑/↓ │          rate ↑/↓ │   pps ↑/↓
  00:06 │  30.2 ms     19.0–58.6 │     5.9 / 4.2 │ ↑    0% ↓    0% │    115k     328k │     99/98
  00:07 │  32.6 ms     18.3–64.1 │     6.1 / 3.8 │ ↑ 0.91% ↓    0% │    129k     361k │   110/109
  00:09 │   104 ms    20.4–298.1 │     7.4 / 3.9 │ ↑    0% ↓    0% │    127k     366k │   110/111 ⏸ freeze×1
```

## Supported games

| ID | Game | Protocol | Real port | Tick ↑/↓ |
|----|------|----------|-----------|----------|
| `cs2` | Counter-Strike 2 | UDP · Steam Datagram Relay | 27015 | 64 / 64 Hz |
| `valorant` | Valorant | UDP · Unreal | 7000 | 128 / 128 Hz |
| `r6siege` | Rainbow Six Siege | UDP · encrypted | 6015 | 60 / 60 Hz |
| `overwatch2` | Overwatch 2 | UDP · encrypted | 26503 | 62.5 / 62.5 Hz |
| `tf2` | Team Fortress 2 | UDP · Source net-channel | 27015 | 66 / 66 Hz |
| `apex` | Apex Legends | UDP · Source net-channel | 37005 | 60 / 20 Hz |
| `fortnite` | Fortnite | UDP · Unreal | 9000 | 30 / 30 Hz |
| `pubg` | PUBG: Battlegrounds | UDP · Unreal | 7086 | 60 / 30 Hz |
| `warzone` | Call of Duty: Warzone | UDP · encrypted | 3074 | 60 / 22 Hz |
| `rocket-league` | Rocket League | UDP · Unreal | 7777 | 120 / 60 Hz |
| `lol` | League of Legends | UDP · ENet | 5100 | 30 / 30 Hz |
| `dota2` | Dota 2 | UDP · Steam Datagram Relay | 27015 | 30 / 30 Hz |
| `minecraft-java` | Minecraft: Java Edition | **TCP** · VarInt frames | 25565 | 20 / 20 Hz |
| `minecraft-bedrock` | Minecraft: Bedrock Edition | UDP · RakNet | 19132 | 20 / 20 Hz |
| `samp` | SA-MP (GTA San Andreas MP) | UDP · RakNet | 7777 | 33 / 40 Hz |
| `fivem` | FiveM (GTA V roleplay) | UDP · ENet | 30120 | 30 / 30 Hz |
| `roblox` | Roblox | UDP · RakNet | 49152 | 60 / 60 Hz |
| `rust` | Rust | UDP · RakNet | 28015 | 30 / 30 Hz |

Aliases work too: `cs`, `csgo`, `r6`, `siege`, `mc`, `minecraft`, `sa-mp`, `val`, `ow`, `fn`, `rl`,
`league`, `dota`, `gta5`… Run `gnc games` for the full table with packet sizes and player counts.

Traffic numbers are approximations of publicly observed behaviour of each title. They are meant to
load a network path the same way the game does, not to be byte-exact. `gnc` does not connect to,
or impersonate, any real game server.

## Scenarios

Every game supports the generic scenarios below; many have extra game-specific ones (★).

| Scenario | What it does |
|----------|--------------|
| `match` *(default)* | Lobby → map loading (bulk download) → early game → mid game → big fight (+voice, bursts) → end screen |
| `gameplay` | Steady traffic at the native tick rate |
| `intense` | Sustained combat: bigger snapshots and frequent bursts |
| `lobby` | Menus / party: low-rate keep-alive traffic |
| `join` | Handshake, bulk asset download, spawn, play |
| `voice` | Gameplay plus a 50 pps Opus voice stream both ways |
| `bufferbloat` | Baseline → saturated download (~9 Mb/s) → saturated upload (~3.5 Mb/s) → recovery; grades latency under load |
| `stress` | 2× rate, oversized snapshots and bursts to probe headroom |
| `spikes` | Normal play with large periodic traffic spikes |
| `afk` | Minimal traffic; reveals NAT timeouts and idle-path problems |

Game-specific examples: `r6siege`: **ranked-round** (operator select → drone prep → breach &
destruction → defuser planted), **destruction** · `cs2`: **comp-round**, **deathmatch** ·
`valorant`: **spike-round** · `minecraft-*`: **exploring** (chunk streaming), **pvp**,
**afk-farm**, **server-join** · `samp`: **roleplay-city**, **deathmatch**, **race**, **server-join** ·
`roblox`: **obby**, **crowded-simulator**, **asset-streaming**, **fps** · `fortnite`/`pubg`/
`warzone`/`apex`: **battle-royale** · `lol`/`dota2`/`overwatch2`/`tf2`: **teamfight** ·
`rocket-league`: **ranked-match** · `rust`: **raid**, **base-building**, **server-join** ·
`fivem`: **roleplay-city**, **server-join**.

`gnc scenarios -g <game>` lists everything available for a game.

## Install

Download the archive for your platform from the
[Releases](https://github.com/chlibekp/game-network-check/releases) page (or from the artifacts of the
latest *Build & Release* workflow run), unpack it and run `gnc` from a terminal.

| Platform | Archive |
|----------|---------|
| Windows x64 / ARM64 | `gnc-<version>-x86_64-pc-windows-msvc.zip` / `…-aarch64-pc-windows-msvc.zip` |
| macOS Apple Silicon / Intel | `gnc-<version>-aarch64-apple-darwin.tar.gz` / `…-x86_64-apple-darwin.tar.gz` |
| Linux x64 / ARM64 (static) | `gnc-<version>-x86_64-unknown-linux-musl.tar.gz` / `…-aarch64-unknown-linux-musl.tar.gz` |

On macOS, unsigned binaries downloaded from a browser are quarantined; run
`xattr -d com.apple.quarantine ./gnc` once.

Build from source (Rust 1.88+): `cargo build --release` → `target/release/gnc`.

## Quick start

**1. Start a server** somewhere on the other side of the path you want to test: a VPS near the
game's data centre is ideal; a friend's PC or a machine at another location also works.

```bash
gnc server
```

Open **UDP and TCP port 47777** in that machine's firewall / cloud security group. Add
`--game-ports` to also listen on every game's real port (27015, 25565, 7777, 6015, …) — useful to
check whether your ISP or router treats those ports differently.

**2. Run a test** from the machine with the problem:

```bash
gnc run 203.0.113.10 -g cs2
gnc run my-vps.example.com -g r6 -s ranked-round -d 3m
gnc run my-vps.example.com -g minecraft -s exploring
gnc run my-vps.example.com --native-port -g samp -s roleplay-city -p 120
gnc run my-vps.example.com -g cs2,valorant,r6siege -d 45s       # several games + summary table
gnc run my-vps.example.com -g all -s gameplay -d 20s --json report.json --csv intervals.csv
```

**3. No server yet?** `gnc local` runs both sides on your machine. Combine it with an emulated bad
network to see what each problem looks like in the report:

```bash
gnc local -g valorant                                   # clean loopback baseline
gnc local -g r6 -s ranked-round --preset wifi           # wifi, mobile, congested, bufferbloat, satellite, fiber
gnc local -g cs2 --impair loss=2%,burst=3,delay=30ms,jitter=6ms,reorder=0.5%,spike=200ms/10s
```

Press **Ctrl+C** at any time: the test stops early and you still get the full report.

## What is measured

Live, every interval (default 1 s), and in total at the end:

| Area | Metrics |
|------|---------|
| **Latency** | RTT min / avg / median / p90 / p95 / p99 / max, standard deviation, RTT variation, latency spike events, periodic-spike detection (e.g. Wi-Fi background scans every *n* s), handshake time |
| **Jitter** | RFC 3550 inter-arrival jitter measured **separately** for download (by the client) and upload (by the server), average and peak |
| **Packet loss** | Sent / received / lost **per direction**, loss %, loss events, max and average burst length, single-packet losses, worst second, seconds with loss, *effective* loss (loss + packets too late to be used) |
| **Integrity** | Out-of-order (late) packets, duplicates, NAT re-mapping of your public address mid-session |
| **Stability** | Freezes (server stream stalls longer than 4 ticks / 100 ms), longest freeze, share of clean seconds |
| **Throughput** | Average and peak bit rate per direction (on-wire, incl. IP/UDP headers), packets/s, average packet size, bytes transferred |
| **Per phase** | RTT avg / p95 / max, loss each way, freezes for every phase of the scenario |
| **Bufferbloat** | Latency increase while the link is saturated, graded A+ … F |
| **Score** | 0–100 sub-scores for latency, jitter, loss and stability using per-game thresholds (a CS2 player cares about 40 ms; a Minecraft player does not), overall grade A+ … F |

The report finishes with a latency timeline (with loss / freeze markers and phase colours), a
latency histogram and a **diagnosis**: e.g. "loss is mostly upstream → Wi-Fi or saturated upload",
"periodic spikes every 10 s → Wi-Fi background scanning", "bufferbloat +180 ms → enable SQM/CAKE",
"reordering → multipath/VPN", "your public address changed → NAT timeout / CGNAT".

### Exports

* `--json FILE` — the complete report (every metric, findings, per-interval series). With several
  games it is an array of reports.
* `--csv FILE` — one row per interval per game, ready for a spreadsheet.

Exit code: `0` = finished, `2` = finished but at least one game scored below 45 (useful in
scripts/monitoring), `1` = error.

## How it works

```
 client (you)                                             server (gnc server)
 ─────────────                                            ───────────────────
 paces upstream "user commands" at the game's   ───────▶  tracks upstream seq numbers → loss, bursts,
 tick rate, with realistic sizes + control                reordering, duplicates, RFC 3550 jitter
                                                          (from the client's timestamps)
 tracks downstream seq numbers → loss, jitter,  ◀───────  sends snapshots at the requested rate/size,
 reordering, freezes; RTT from acks minus the             bursts, bulk downloads and voice; every
 server's hold time                                       snapshot acks recent client packets
                                                          together with how long it held them
```

* Every packet starts with a game-style prefix (e.g. a RakNet frame-set header for SA-MP/Roblox),
  followed by a small `gnc` header and random (incompressible, like encrypted game data) padding.
* The client tells the server what to send in every packet (snapshot rate, size, bursts, bulk
  download), so the server needs no knowledge of scenarios and loss of control data is harmless.
* RTT samples come from acknowledgements piggy-backed on snapshots, corrected by the server's hold
  time (like QUIC's ack delay), so they are accurate even at low snapshot rates.
* One-way jitter uses only differences between timestamps, so client and server clocks do not need
  to be synchronised.
* At the end the client says goodbye and the server returns its exact upstream statistics.
* Minecraft Java uses TCP with VarInt framing (`TCP_NODELAY`, like the game). Loss on a TCP path
  appears as latency spikes and freezes, which is how a Minecraft player experiences it.
* On Windows the timer resolution is raised to 1 ms so 64/128-tick pacing is accurate.

## Server options

```
gnc server [--bind 0.0.0.0] [-p 47777 ...] [--game-ports] [--udp-only|--tcp-only]
           [--impair SPEC] [--name NAME] [--max-sessions 256]
```

The server handles many clients at once and logs one line per session start/end. `--impair`
applies to all sessions: `loss=<%>`, `burst=<avg burst length>`, `delay=<ms>`, `jitter=<ms>`,
`dup=<%>`, `reorder=<%>`, `spike=<ms>/<interval>`.

## Builds and releases

`.github/workflows/build.yml` runs on every push and pull request:

1. **Test** on Linux and Windows: `cargo fmt --check`, `clippy -D warnings`, and the test suite,
   which includes real UDP and TCP loopback sessions with emulated loss.
2. **Build** release binaries for Windows (x64, ARM64) and Linux (static musl x64, ARM64),
   smoke-test them, and upload them as workflow artifacts (archives + SHA-256).
3. **macOS** runs as a single independent job (GitHub's macOS runners often queue): tests, then
   Apple Silicon and Intel binaries. Nothing else waits for it, so a slow macOS queue never holds up
   the Windows/Linux binaries.
4. **Release**: pushing a tag like `v0.1.0` publishes a GitHub Release with all archives and a
   combined `SHA256SUMS.txt` once every build (including macOS) is done.

```bash
git tag v0.1.0
git push origin v0.1.0
```

## License

MIT — see [LICENSE](LICENSE).
