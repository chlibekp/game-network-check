//! Wire protocol shared by the client and the server.
//!
//! Every datagram (or TCP frame body) looks like this:
//!
//! ```text
//! [ game-style prefix ][ "GNC\x01" ][ type ][ flags ][ session ][ seq ][ timestamp ][ body ][ padding ]
//! ```
//!
//! The prefix imitates the first bytes of the real game's transport (RakNet frame sets,
//! Source net-channel headers, Steam datagrams, ENet, Unreal bunches, Minecraft VarInt
//! framing...) so that middleboxes see traffic that is shaped like the real thing. The
//! padding is random (incompressible, like encrypted game traffic) and sized to match
//! realistic packet-size distributions.

use crate::util::Rng;
use anyhow::{Result, bail};

pub const MAGIC: [u8; 4] = *b"GNC\x01";
pub const PROTO_VERSION: u8 = 1;
/// Max UDP payload we ever produce (stays below common 1500 MTU minus tunnels).
pub const MAX_PACKET: usize = 1400;
/// How far into a packet the magic may appear (longest prefix + slack).
const MAGIC_SEARCH: usize = 24;
pub const NO_SEQ: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PktType {
    Hello = 1,
    Welcome = 2,
    ClientData = 3,
    ServerData = 4,
    Bye = 5,
    Final = 6,
    Reject = 7,
}

impl PktType {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            1 => Self::Hello,
            2 => Self::Welcome,
            3 => Self::ClientData,
            4 => Self::ServerData,
            5 => Self::Bye,
            6 => Self::Final,
            7 => Self::Reject,
            _ => return None,
        })
    }
}

/// Header flag bits.
pub mod flags {
    pub const VOICE: u8 = 0x01;
    pub const BURST: u8 = 0x02;
    pub const LOAD: u8 = 0x04;
}

/// The look of the first bytes on the wire, per game family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum WireStyle {
    /// RakNet frame set (SA-MP, Roblox, Minecraft Bedrock, Rust): 0x84 + 24-bit seq + reliability + bit length.
    RakNet,
    /// Source engine net-channel (TF2, Apex): seq, ack, flags, checksum.
    SourceNetchan,
    /// Valve Steam Datagram Relay (CS2, Dota 2): flags + connection id + seq.
    SteamDatagram,
    /// Unreal Engine bunch header (Valorant, Fortnite, PUBG, Rocket League).
    Unreal,
    /// ENet protocol header (League of Legends, FiveM).
    ENet,
    /// Encrypted proprietary header (Rainbow Six Siege, Overwatch, Warzone).
    Opaque,
    /// Minecraft Java packet id inside a VarInt-length TCP frame.
    MinecraftTcp,
}

impl WireStyle {
    pub fn label(&self) -> &'static str {
        match self {
            WireStyle::RakNet => "RakNet frame set",
            WireStyle::SourceNetchan => "Source net-channel",
            WireStyle::SteamDatagram => "Steam Datagram Relay",
            WireStyle::Unreal => "Unreal net driver",
            WireStyle::ENet => "ENet",
            WireStyle::Opaque => "proprietary (encrypted)",
            WireStyle::MinecraftTcp => "Minecraft protocol (VarInt framed)",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            WireStyle::RakNet => "RakNet",
            WireStyle::SourceNetchan => "Source netchan",
            WireStyle::SteamDatagram => "Steam SDR",
            WireStyle::Unreal => "Unreal",
            WireStyle::ENet => "ENet",
            WireStyle::Opaque => "encrypted",
            WireStyle::MinecraftTcp => "VarInt frames",
        }
    }

    /// Append the game-looking prefix for a packet with the given sequence number.
    pub fn write_prefix(&self, out: &mut Vec<u8>, seq: u32, conn: u32, rng: &mut Rng) {
        match self {
            WireStyle::RakNet => {
                out.push(0x84);
                out.extend_from_slice(&seq.to_le_bytes()[..3]);
                out.push(0x60); // reliable ordered
                out.extend_from_slice(&((MAX_PACKET as u16) * 8).to_be_bytes());
            }
            WireStyle::SourceNetchan => {
                out.extend_from_slice(&seq.to_le_bytes());
                out.extend_from_slice(&seq.wrapping_sub(1).to_le_bytes());
                out.push(0x00);
                out.extend_from_slice(&(rng.next_u32() as u16).to_le_bytes());
            }
            WireStyle::SteamDatagram => {
                out.push(0x80 | 0x0E);
                out.extend_from_slice(&conn.to_le_bytes());
                out.extend_from_slice(&(seq as u16).to_le_bytes());
            }
            WireStyle::Unreal => {
                let bits = (seq & 0x3FFF) << 2 | 0b01;
                out.extend_from_slice(&bits.to_le_bytes());
            }
            WireStyle::ENet => {
                out.extend_from_slice(&(0x8000u16 | (conn as u16 & 0x0FFF)).to_be_bytes());
                out.extend_from_slice(&((crate::util::now_us() / 1000) as u16).to_be_bytes());
                out.push(0x06); // SEND_UNSEQUENCED-ish command
                out.push(0x00);
                out.extend_from_slice(&(seq as u16).to_be_bytes());
            }
            WireStyle::Opaque => {
                let mut b = [0u8; 8];
                rng.fill(&mut b);
                out.extend_from_slice(&b);
            }
            WireStyle::MinecraftTcp => {
                // Packet id: 0x1D "Set Player Position" style id for c2s, unique per packet type.
                out.push(0x1D);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub ptype: PktType,
    pub flags: u8,
    pub session: u32,
    pub seq: u32,
    pub ts_us: u64,
}

/// What the client asks the server to send downstream. Sent in every client data packet,
/// which makes the server stateless with respect to scenarios and robust to loss.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Control {
    /// Snapshot rate in Hz * 10.
    pub down_rate_x10: u16,
    pub down_size: u16,
    pub down_spread: u16,
    pub voice: bool,
    /// Bulk download stream (map/chunk/asset loading) rate in Hz * 10, 0 = off.
    pub load_rate_x10: u16,
    pub load_size: u16,
    pub burst_id: u16,
    pub burst_count: u16,
    pub burst_size: u16,
}

#[derive(Clone, Debug, Default)]
pub struct ServerStatus {
    pub up_received: u32,
    pub up_max_seq: u32,
    pub up_jitter_us: u32,
    pub acks: Vec<(u32, u32)>,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct FinalStats {
    pub up_received: u32,
    pub up_duplicates: u32,
    pub up_out_of_order: u32,
    pub up_loss_events: u32,
    pub up_max_burst: u32,
    pub up_jitter_us: u32,
    pub down_sent: u32,
    pub nat_rebinds: u32,
}

#[derive(Clone, Debug)]
pub struct Hello {
    pub version: u8,
    pub game: String,
    pub scenario: String,
    pub client: String,
    pub duration_s: u32,
}

#[derive(Clone, Debug)]
pub struct Welcome {
    pub server: String,
    pub impairment: String,
}

pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new(style: WireStyle, h: &Header, conn: u32, rng: &mut Rng) -> Self {
        let mut buf = Vec::with_capacity(MAX_PACKET);
        style.write_prefix(&mut buf, h.seq, conn, rng);
        buf.extend_from_slice(&MAGIC);
        buf.push(h.ptype as u8);
        buf.push(h.flags);
        buf.extend_from_slice(&h.session.to_be_bytes());
        buf.extend_from_slice(&h.seq.to_be_bytes());
        buf.extend_from_slice(&h.ts_us.to_be_bytes());
        Writer { buf }
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn str(&mut self, s: &str) -> &mut Self {
        let b = &s.as_bytes()[..s.len().min(255)];
        self.buf.push(b.len() as u8);
        self.buf.extend_from_slice(b);
        self
    }
    pub fn control(&mut self, c: &Control) -> &mut Self {
        self.u16(c.down_rate_x10)
            .u16(c.down_size)
            .u16(c.down_spread)
            .u8(c.voice as u8)
            .u16(c.load_rate_x10)
            .u16(c.load_size)
            .u16(c.burst_id)
            .u16(c.burst_count)
            .u16(c.burst_size)
    }
    /// Pad with random bytes up to `size` total bytes (never shrinks).
    pub fn finish(mut self, size: usize, rng: &mut Rng) -> Vec<u8> {
        let size = size.min(MAX_PACKET);
        if self.buf.len() < size {
            let start = self.buf.len();
            self.buf.resize(size, 0);
            rng.fill(&mut self.buf[start..]);
        }
        self.buf
    }
}

pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn u8(&mut self) -> Result<u8> {
        if self.pos + 1 > self.buf.len() {
            bail!("truncated packet");
        }
        self.pos += 1;
        Ok(self.buf[self.pos - 1])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take::<2>()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take::<4>()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take::<8>()?))
    }
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        if self.pos + N > self.buf.len() {
            bail!("truncated packet");
        }
        let mut a = [0u8; N];
        a.copy_from_slice(&self.buf[self.pos..self.pos + N]);
        self.pos += N;
        Ok(a)
    }
    pub fn str(&mut self) -> Result<String> {
        let n = self.u8()? as usize;
        if self.pos + n > self.buf.len() {
            bail!("truncated string");
        }
        let s = String::from_utf8_lossy(&self.buf[self.pos..self.pos + n]).into_owned();
        self.pos += n;
        Ok(s)
    }
    pub fn control(&mut self) -> Result<Control> {
        Ok(Control {
            down_rate_x10: self.u16()?,
            down_size: self.u16()?,
            down_spread: self.u16()?,
            voice: self.u8()? != 0,
            load_rate_x10: self.u16()?,
            load_size: self.u16()?,
            burst_id: self.u16()?,
            burst_count: self.u16()?,
            burst_size: self.u16()?,
        })
    }
}

/// Locate and parse the header. Returns the header and a reader positioned at the body.
pub fn parse(buf: &[u8]) -> Result<(Header, Reader<'_>)> {
    let limit = buf.len().min(MAGIC_SEARCH + MAGIC.len());
    let start = buf[..limit].windows(4).position(|w| w == MAGIC).ok_or_else(|| anyhow::anyhow!("not a GNC packet"))?;
    let mut r = Reader { buf, pos: start + 4 };
    let t = r.u8()?;
    let ptype = PktType::from_u8(t).ok_or_else(|| anyhow::anyhow!("unknown packet type {t}"))?;
    let h = Header { ptype, flags: r.u8()?, session: r.u32()?, seq: r.u32()?, ts_us: r.u64()? };
    Ok((h, r))
}

pub fn read_hello(r: &mut Reader) -> Result<Hello> {
    Ok(Hello { version: r.u8()?, game: r.str()?, scenario: r.str()?, client: r.str()?, duration_s: r.u32()? })
}

pub fn read_welcome(r: &mut Reader) -> Result<Welcome> {
    Ok(Welcome { server: r.str()?, impairment: r.str()? })
}

pub fn read_status(r: &mut Reader) -> Result<ServerStatus> {
    let up_received = r.u32()?;
    let up_max_seq = r.u32()?;
    let up_jitter_us = r.u32()?;
    let n = r.u8()? as usize;
    let mut acks = Vec::with_capacity(n);
    for _ in 0..n {
        acks.push((r.u32()?, r.u32()?));
    }
    Ok(ServerStatus { up_received, up_max_seq, up_jitter_us, acks })
}

pub fn write_status(w: &mut Writer, s: &ServerStatus) {
    w.u32(s.up_received).u32(s.up_max_seq).u32(s.up_jitter_us).u8(s.acks.len() as u8);
    for (seq, hold) in &s.acks {
        w.u32(*seq).u32(*hold);
    }
}

pub fn read_final(r: &mut Reader) -> Result<FinalStats> {
    Ok(FinalStats {
        up_received: r.u32()?,
        up_duplicates: r.u32()?,
        up_out_of_order: r.u32()?,
        up_loss_events: r.u32()?,
        up_max_burst: r.u32()?,
        up_jitter_us: r.u32()?,
        down_sent: r.u32()?,
        nat_rebinds: r.u32()?,
    })
}

pub fn write_final(w: &mut Writer, f: &FinalStats) {
    w.u32(f.up_received)
        .u32(f.up_duplicates)
        .u32(f.up_out_of_order)
        .u32(f.up_loss_events)
        .u32(f.up_max_burst)
        .u32(f.up_jitter_us)
        .u32(f.down_sent)
        .u32(f.nat_rebinds);
}

// ---------------------------------------------------------------------------------------
// TCP framing (Minecraft-style VarInt length prefix)
// ---------------------------------------------------------------------------------------

pub fn write_varint(out: &mut Vec<u8>, mut v: u32) {
    loop {
        if v & !0x7F == 0 {
            out.push(v as u8);
            return;
        }
        out.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
}

pub fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 3);
    write_varint(&mut out, body.len() as u32);
    out.extend_from_slice(body);
    out
}

pub async fn read_frame<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut len: u32 = 0;
    for i in 0..5 {
        let b = r.read_u8().await?;
        len |= ((b & 0x7F) as u32) << (7 * i);
        if b & 0x80 == 0 {
            break;
        }
        if i == 4 {
            bail!("VarInt too long");
        }
    }
    if len as usize > 2 * 1024 * 1024 {
        bail!("frame too large ({len} bytes)");
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body).await?;
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_all_styles() {
        let mut rng = Rng::new(1);
        for style in [
            WireStyle::RakNet,
            WireStyle::SourceNetchan,
            WireStyle::SteamDatagram,
            WireStyle::Unreal,
            WireStyle::ENet,
            WireStyle::Opaque,
            WireStyle::MinecraftTcp,
        ] {
            let h = Header { ptype: PktType::ServerData, flags: 3, session: 0xDEAD, seq: 77, ts_us: 123456789 };
            let mut w = Writer::new(style, &h, 5, &mut rng);
            let st = ServerStatus { up_received: 10, up_max_seq: 11, up_jitter_us: 99, acks: vec![(1, 2), (3, 4)] };
            write_status(&mut w, &st);
            let pkt = w.finish(600, &mut rng);
            assert_eq!(pkt.len(), 600);
            let (h2, mut r) = parse(&pkt).unwrap();
            assert_eq!(h2.seq, 77);
            assert_eq!(h2.session, 0xDEAD);
            assert_eq!(h2.ts_us, 123456789);
            let st2 = read_status(&mut r).unwrap();
            assert_eq!(st2.acks, vec![(1, 2), (3, 4)]);
            assert_eq!(st2.up_jitter_us, 99);
        }
    }

    #[test]
    fn control_roundtrip() {
        let mut rng = Rng::new(2);
        let h = Header { ptype: PktType::ClientData, flags: 0, session: 1, seq: 2, ts_us: 3 };
        let c = Control {
            down_rate_x10: 640,
            down_size: 400,
            down_spread: 100,
            voice: true,
            load_rate_x10: 3000,
            load_size: 1200,
            burst_id: 9,
            burst_count: 6,
            burst_size: 1100,
        };
        let mut w = Writer::new(WireStyle::RakNet, &h, 0, &mut rng);
        w.control(&c);
        let pkt = w.finish(10, &mut rng);
        let (_, mut r) = parse(&pkt).unwrap();
        assert_eq!(r.control().unwrap(), c);
    }

    #[test]
    fn varint() {
        let mut v = Vec::new();
        write_varint(&mut v, 300);
        assert_eq!(v, vec![0xAC, 0x02]);
    }
}
