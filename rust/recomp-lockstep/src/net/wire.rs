//! Netplay datagrams. Everything read here comes from the network, so reading never panics
//! and never allocates more than a packet's worth of runs can describe.

use crate::input::{PORTS, Pad};

/// The largest datagram sent: under any usual MTU, VPN overhead included.
pub const MAX_PACKET: usize = 1200;
const MAGIC: [u8; 4] = *b"RNP1";

/// Consecutive frames with the same pad.
pub type Run = (u8, Pad);

/// Part of one port's inputs: from frame `first` on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Piece {
    pub first: u32,
    pub runs: Vec<Run>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The game or this protocol differs.
    Different,
    /// Every port is taken.
    Full,
}

/// What both sides say about time, to measure the round trip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// The sender's clock, in ms.
    pub sent: u32,
    /// The last `sent` it got from the other side, plus how long ago that was (0: none yet).
    pub echo: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// To the host: let me in.
    Hello {
        game: u64,
        nonce: u64,
    },
    /// To a client: use this token.
    Welcome {
        nonce: u64,
        token: u64,
    },
    Refused {
        nonce: u64,
        reason: Refusal,
    },
    /// Either way: I'm leaving. The token (to the host) or the nonce (to a client).
    Bye {
        key: u64,
    },
    Client(FromClient),
    Host(FromHost),
    /// To the host: these parts of the game you saved at `frame` ([`super::mend`]). It may
    /// still be to come; then this asks to save it.
    Ask {
        token: u64,
        frame: u32,
        parts: Vec<u16>,
    },
    /// To a client: one of them. `head` is the length of the parts before the memory's, or 0
    /// if there is no saved game of that frame, and won't be.
    Part {
        nonce: u64,
        frame: u32,
        head: u32,
        part: u16,
        bytes: Vec<u8>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FromClient {
    pub nonce: u64,
    pub token: u64,
    pub stamp: Stamp,
    /// The frame it is at.
    pub frame: u32,
    /// The next frame it needs of each port.
    pub next: [u32; PORTS],
    /// Its own port's inputs the host hasn't confirmed.
    pub inputs: Piece,
    /// Its latest memory hash, and the frame of it.
    pub hash: (u32, u64),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FromHost {
    pub nonce: u64,
    pub stamp: Stamp,
    /// The client's port, and the frame from which its inputs count, once it has caught up.
    pub port: u8,
    pub start: Option<u32>,
    /// The frame the host is at.
    pub frame: u32,
    /// The next frame the host needs of the client's port.
    pub next: u32,
    /// The longest one-way trip from the host to another client, in ms.
    pub others_ms: u16,
    /// The latest frame at which the client's memory was found to differ from the host's.
    pub differs: Option<u32>,
    pub inputs: [Piece; PORTS],
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend(v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend(v.to_le_bytes());
    }
    fn stamp(&mut self, s: Stamp) {
        self.u32(s.sent);
        self.u32(s.echo);
    }
    /// An optional frame, as one that is never reached.
    fn frame(&mut self, v: Option<u32>) {
        self.u32(v.unwrap_or(u32::MAX));
    }
    fn piece(&mut self, piece: &Piece) {
        self.u32(piece.first);
        self.u8(piece.runs.len() as u8);
        for &(count, pad) in &piece.runs {
            self.u8(count);
            self.0.extend(&pad.to_bytes()[1..]);
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|[b]| b)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
    fn stamp(&mut self) -> Option<Stamp> {
        Some(Stamp {
            sent: self.u32()?,
            echo: self.u32()?,
        })
    }
    fn frame(&mut self) -> Option<Option<u32>> {
        self.u32().map(|v| (v != u32::MAX).then_some(v))
    }
    fn piece(&mut self) -> Option<Piece> {
        let first = self.u32()?;
        let runs = (0..self.u8()?)
            .map(|_| {
                let count = self.u8()?;
                let [a, b, c, d] = self.take()?;
                // Every port has a controller in a network game.
                Some((count, Pad::from_bytes([1, a, b, c, d])))
            })
            .collect::<Option<_>>()?;
        Some(Piece { first, runs })
    }
}

/// The most parts one [`Message::Ask`] can name.
const MAX_ASK: usize = 64;
/// Bytes a run takes, and the most runs one piece can have.
pub const RUN_BYTES: usize = 5;
pub const MAX_RUNS: usize = 255;
/// What is left for runs in a [`Message::Host`] after everything else.
pub const HOST_RUN_SPACE: usize = MAX_PACKET - 80;

impl Message {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer(MAGIC.to_vec());
        match self {
            Message::Hello { game, nonce } => {
                w.u8(0);
                w.u64(*game);
                w.u64(*nonce);
            }
            Message::Welcome { nonce, token } => {
                w.u8(1);
                w.u64(*nonce);
                w.u64(*token);
            }
            Message::Refused { nonce, reason } => {
                w.u8(2);
                w.u64(*nonce);
                w.u8(match reason {
                    Refusal::Different => 0,
                    Refusal::Full => 1,
                });
            }
            Message::Bye { key } => {
                w.u8(3);
                w.u64(*key);
            }
            Message::Client(m) => {
                w.u8(4);
                w.u64(m.nonce);
                w.u64(m.token);
                w.stamp(m.stamp);
                w.u32(m.frame);
                m.next.iter().for_each(|&n| w.u32(n));
                w.piece(&m.inputs);
                w.u32(m.hash.0);
                w.u64(m.hash.1);
            }
            Message::Host(m) => {
                w.u8(5);
                w.u64(m.nonce);
                w.stamp(m.stamp);
                w.u8(m.port);
                w.frame(m.start);
                w.u32(m.frame);
                w.u32(m.next);
                w.u16(m.others_ms);
                w.frame(m.differs);
                m.inputs.iter().for_each(|p| w.piece(p));
            }
            Message::Ask {
                token,
                frame,
                parts,
            } => {
                w.u8(6);
                w.u64(*token);
                w.u32(*frame);
                parts.iter().for_each(|&p| w.u16(p));
            }
            Message::Part {
                nonce,
                frame,
                head,
                part,
                bytes,
            } => {
                w.u8(7);
                w.u64(*nonce);
                w.u32(*frame);
                w.u32(*head);
                w.u16(*part);
                w.0.extend(bytes);
            }
        }
        w.0
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        if r.take()? != MAGIC {
            return None;
        }
        let message = match r.u8()? {
            0 => Message::Hello {
                game: r.u64()?,
                nonce: r.u64()?,
            },
            1 => Message::Welcome {
                nonce: r.u64()?,
                token: r.u64()?,
            },
            2 => Message::Refused {
                nonce: r.u64()?,
                reason: match r.u8()? {
                    0 => Refusal::Different,
                    1 => Refusal::Full,
                    _ => return None,
                },
            },
            3 => Message::Bye { key: r.u64()? },
            4 => Message::Client(FromClient {
                nonce: r.u64()?,
                token: r.u64()?,
                stamp: r.stamp()?,
                frame: r.u32()?,
                next: [r.u32()?, r.u32()?, r.u32()?, r.u32()?],
                inputs: r.piece()?,
                hash: (r.u32()?, r.u64()?),
            }),
            5 => Message::Host(FromHost {
                nonce: r.u64()?,
                stamp: r.stamp()?,
                port: r.u8().filter(|&p| usize::from(p) < PORTS)?,
                start: r.frame()?,
                frame: r.u32()?,
                next: r.u32()?,
                others_ms: r.u16()?,
                differs: r.frame()?,
                inputs: [r.piece()?, r.piece()?, r.piece()?, r.piece()?],
            }),
            6 => Message::Ask {
                token: r.u64()?,
                frame: r.u32()?,
                parts: std::iter::from_fn(|| r.u16()).take(MAX_ASK).collect(),
            },
            7 => Message::Part {
                nonce: r.u64()?,
                frame: r.u32()?,
                head: r.u32()?,
                part: r.u16()?,
                bytes: std::mem::take(&mut r.0).to_vec(),
            },
            _ => return None,
        };
        r.0.is_empty().then_some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(buttons: u16) -> Pad {
        Pad {
            buttons,
            stick_x: -3,
            stick_y: 80,
            ..Pad::IDLE
        }
    }

    fn samples() -> Vec<Message> {
        let piece = |n: usize| Piece {
            first: 77,
            runs: (0..n).map(|i| (i as u8 + 1, pad(i as u16))).collect(),
        };
        vec![
            Message::Hello { game: 1, nonce: 2 },
            Message::Welcome { nonce: 3, token: 4 },
            Message::Refused {
                nonce: 5,
                reason: Refusal::Full,
            },
            Message::Refused {
                nonce: 5,
                reason: Refusal::Different,
            },
            Message::Bye { key: 6 },
            Message::Client(FromClient {
                nonce: 7,
                token: 8,
                stamp: Stamp { sent: 9, echo: 10 },
                frame: 11,
                next: [1, 2, 3, 4],
                inputs: piece(4),
                hash: (60, u64::MAX),
            }),
            Message::Host(FromHost {
                nonce: 12,
                stamp: Stamp { sent: 1, echo: 0 },
                port: 3,
                start: None,
                frame: 14,
                next: 15,
                others_ms: 16,
                differs: Some(600),
                inputs: [piece(0), piece(1), piece(2), piece(9)],
            }),
            Message::Ask {
                token: 17,
                frame: 18,
                parts: vec![0, 1, u16::MAX],
            },
            Message::Part {
                nonce: 19,
                frame: 20,
                head: 21,
                part: 22,
                bytes: vec![1, 2, 3],
            },
        ]
    }

    #[test]
    fn messages_survive_their_bytes_and_cut_or_padded_ones_are_refused() {
        for message in samples() {
            let bytes = message.to_bytes();
            assert_eq!(Message::from_bytes(&bytes), Some(message));
            // These end in a list, so a shorter one is as good.
            let fixed = match bytes[4] {
                6 => 17,
                7 => 23,
                _ => bytes.len(),
            };
            for cut in 0..fixed {
                assert_eq!(Message::from_bytes(&bytes[..cut]), None);
            }
            if bytes[4] != 7 {
                assert_eq!(Message::from_bytes(&[&bytes[..], &[0]].concat()), None);
            }
        }
    }

    #[test]
    fn the_fullest_host_message_fits_a_packet() {
        let runs = HOST_RUN_SPACE / RUN_BYTES;
        let mut left = runs;
        let inputs = std::array::from_fn(|_| {
            let n = left.min(MAX_RUNS);
            left -= n;
            Piece {
                first: 0,
                runs: vec![(1, pad(1)); n],
            }
        });
        assert_eq!(left, 0);
        let bytes = Message::Host(FromHost {
            inputs,
            ..Default::default()
        })
        .to_bytes();
        assert!(bytes.len() <= MAX_PACKET, "{}", bytes.len());
    }

    #[test]
    fn noise_never_panics() {
        let mut state = 1u64;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 33) as u8
        };
        let samples: Vec<_> = samples().iter().map(Message::to_bytes).collect();
        for i in 0..200_000 {
            let mut bytes = samples[i % samples.len()].clone();
            for _ in 0..1 + next() % 4 {
                let at = usize::from(next()) % bytes.len();
                bytes[at] = next();
            }
            let _ = Message::from_bytes(&bytes);
        }
    }
}
