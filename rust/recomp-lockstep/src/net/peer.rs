//! The netplay protocol, without sockets or clocks: datagrams and times go in, datagrams come
//! out ([`super::link`] connects it to UDP).
//!
//! Each of the four ports has a *stream* of inputs, one per frame from frame 0, and a frame is
//! played once all four streams reach it. The host starts alone; ports nobody has are *vacant*
//! and the host fills them with idle controllers. A client starts its game from the beginning,
//! gets every stream's history from the host, and plays it through as fast as it can. When it
//! has caught up, the host stops filling its port at some frame a little ahead (its *start*),
//! and from there on the client's own inputs fill it. If it goes quiet, the port is vacant
//! again. So joining, joining late and coming back after a lost connection are all one thing.
//!
//! Except that playing it all through takes a while, once the game has gone on for some
//! minutes. So a client that is far behind also asks for the host's game at a frame a little
//! ahead (as [`super::mend`] does for one out of step), and once that is here and can be put in
//! place, jumps ahead to it; the frames before it are never played. If it can't be, the client
//! plays on through the history as before.
//!
//! Every input goes through the host, which forwards it to the others as it comes. A lost
//! datagram costs nothing but time: each one repeats everything the receiver hasn't confirmed.
//!
//! Inputs are for a frame some way ahead (the *delay*), to give them time to arrive. Each
//! machine picks its own from the round trips it sees.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, RandomState};

use super::mend::{Mend, Parts};
use super::wire::{
    FromClient, FromHost, HOST_RUN_SPACE, MAX_RUNS, Message, Piece, RUN_BYTES, Refusal, Stamp,
};
use crate::input::{Frame, PORTS, Pad};
use crate::state::State;

/// Goes into the hello, so machines that would play different games refuse each other. Change
/// it when the protocol, or anything that times the game, changes.
pub const VERSION: u64 = 2;
/// Memory hashes are compared at frames that are multiples of this.
pub const HASH_EVERY: u32 = 60;

/// How often to repeat a hello, and how often to send anyway with nothing new.
const HELLO_EVERY_MS: u64 = 250;
const SEND_EVERY_MS: u64 = 20;
/// Quiet for this long, or stuck for this long while still answering, is gone.
const QUIET_MS: u64 = 5_000;
const STUCK_MS: u64 = 10_000;
/// How close to the host's frame a joining client must be for its inputs to start, and how far
/// ahead of the host's own inputs they do.
const CAUGHT_UP: u32 = 30;
const START_AHEAD: usize = 60;
/// How far behind a client starts to hurry (no drawing, no waiting), and when it stops.
const HURRY_FROM: f64 = 30.0;
const HURRY_UNTIL: f64 = 3.0;
/// The most an input can be ahead of the host's frame.
const MAX_AHEAD: u32 = 600;
const MAX_DELAY: u32 = 30;
/// How far ahead of now to save the game when out of step: enough for the host to hear of it.
const SAVE_AHEAD: u32 = 45;
/// The most saved games the host keeps, and the most it will promise to save.
const MAX_KEPT: usize = 3;
/// How long after getting back in step the host's word from before may still arrive.
const SETTLE_MS: u64 = 3_000;
/// What a client says before its first memory hash: for a frame that never comes.
const NO_HASH: (u32, u64) = (u32::MAX, 0);
/// How far behind the host a joining client must be to take its game rather than play the
/// frames through (10 s of the game, which take a second or two to play), and how many times it
/// asks for one.
const JOIN_FROM: u32 = 600;
const MAX_JOINS: u32 = 4;

/// The round trip to the other side.
#[derive(Clone, Copy, Debug, Default)]
struct Trip {
    /// The last stamp received and when.
    last: Option<(u32, u64)>,
    /// The smoothed time and its deviation, in ms.
    smooth: Option<(f64, f64)>,
}

impl Trip {
    fn stamp(&self, now: u64) -> Stamp {
        Stamp {
            sent: (now as u32).max(1),
            echo: self
                .last
                .map_or(0, |(sent, at)| sent.wrapping_add((now - at) as u32)),
        }
    }

    fn receive(&mut self, stamp: Stamp, now: u64) {
        self.last = Some((stamp.sent, now));
        let trip = (now as u32).max(1).wrapping_sub(stamp.echo);
        if stamp.echo == 0 || trip > 10_000 {
            return;
        }
        let trip = f64::from(trip);
        let (smooth, deviation) = self.smooth.unwrap_or((trip, trip / 4.0));
        self.smooth = Some((
            smooth + (trip - smooth) / 8.0,
            deviation + ((trip - smooth).abs() - deviation) / 8.0,
        ));
    }

    /// One way, allowing for the usual variation, in ms.
    fn one_way(&self) -> f64 {
        self.smooth
            .map_or(50.0, |(smooth, deviation)| smooth / 2.0 + 2.0 * deviation)
    }
}

/// One port's inputs so far.
type Stream = Vec<Pad>;

/// As much of `stream` from `first` on as `space` bytes hold.
fn cut(stream: &Stream, first: u32, space: usize) -> Piece {
    let mut piece = Piece {
        first,
        runs: Vec::new(),
    };
    let most = MAX_RUNS.min(space / RUN_BYTES);
    for &pad in stream.get(first as usize..).unwrap_or_default() {
        if let Some((count, last)) = piece.runs.last_mut()
            && *last == pad
            && *count < u8::MAX
        {
            *count += 1;
        } else if piece.runs.len() < most {
            piece.runs.push((1, pad));
        } else {
            break;
        }
    }
    piece
}

/// Adds the part of `piece` that continues `stream`, up to frame `limit`. False if there was
/// nothing new.
fn paste(stream: &mut Stream, piece: &Piece, limit: usize) -> bool {
    let before = stream.len();
    let mut at = piece.first as usize;
    if at > before {
        return false;
    }
    for &(count, pad) in &piece.runs {
        let end = (at + usize::from(count)).min(limit);
        if end > stream.len() {
            stream.resize(end, pad);
        }
        at += usize::from(count);
    }
    stream.len() > before
}

#[derive(Clone, Debug)]
struct Client<A> {
    address: A,
    nonce: u64,
    port: usize,
    start: Option<u32>,
    frame: u32,
    next: [u32; PORTS],
    trip: Trip,
    heard: u64,
    /// The last time its inputs or its frame moved on.
    moved: u64,
    sent: u64,
    differs: Option<u32>,
}

struct Host<A> {
    secret: RandomState,
    clients: Vec<Client<A>>,
    /// Frames clients want the game saved at, and the last ones saved.
    wanted: Vec<u32>,
    kept: Vec<Parts>,
}

struct Guest<A> {
    host: A,
    nonce: u64,
    token: Option<u64>,
    port: usize,
    start: Option<u32>,
    /// The host's frame when it was last heard, and when that was.
    host_frame: Option<(u32, u64)>,
    /// The next frame of ours the host needs.
    confirmed: u32,
    others_ms: u16,
    trip: Trip,
    heard: u64,
    sent: u64,
    hurrying: bool,
    differs: Option<u32>,
    mend: Option<Box<Mend>>,
    /// The host's word on a difference is out of date before this time.
    settled: u64,
    /// How many times it has asked for the host's game to join with, and when it first did.
    joins: u32,
    asked: u64,
}

enum Role<A> {
    Host(Host<A>),
    Guest(Guest<A>),
    /// A client whose host is gone: it plays on by itself.
    Alone {
        port: usize,
    },
}

/// Something worth telling the player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// Someone has a port, from this frame.
    Joined {
        port: usize,
        frame: u32,
    },
    Left {
        port: usize,
    },
    /// This machine is connected, and has yet to catch up with this frame.
    Connected {
        behind: u32,
    },
    Refused(Refusal),
    HostLost,
    /// The port's machine (or this one, on a client) had different memory at this frame.
    Differs {
        port: usize,
        frame: u32,
    },
    /// This machine took over the host's game from that frame; so many pages of memory
    /// differed.
    Mended {
        frame: u32,
        pages: usize,
    },
    /// This machine, joining, asks for the host's game at that frame.
    Asking {
        frame: u32,
    },
    /// It took the host's game at that frame, to join without playing the frames before.
    Jumped {
        frame: u32,
        pages: usize,
        /// ms since it asked.
        ms: u64,
    },
}

pub struct Peer<A> {
    game: u64,
    role: Role<A>,
    streams: [Stream; PORTS],
    /// The frame the game is at.
    frame: u32,
    /// A set delay, or by the round trips.
    fixed_delay: Option<u32>,
    delay: f64,
    /// Memory hashes by frame: all of them on the host, the last on a client.
    hashes: HashMap<u32, u64>,
    last_hash: (u32, u64),
    notices: Vec<Notice>,
    /// How long a frame takes.
    frame_ms: f64,
}

impl<A: Copy + Eq + Hash> Peer<A> {
    fn new(game: u64, role: Role<A>, frame_ms: f64, delay: Option<u32>) -> Self {
        Self {
            game,
            role,
            streams: Default::default(),
            frame: 0,
            fixed_delay: delay.map(|d| d.min(MAX_DELAY)),
            delay: 1.0,
            hashes: HashMap::new(),
            last_hash: NO_HASH,
            notices: Vec::new(),
            frame_ms,
        }
    }

    /// Hosts `game` (any number that tells games apart), playing port 0.
    pub fn host(game: u64, frame_ms: f64, delay: Option<u32>) -> Self {
        let host = Host {
            secret: RandomState::new(),
            clients: Vec::new(),
            wanted: Vec::new(),
            kept: Vec::new(),
        };
        Self::new(game, Role::Host(host), frame_ms, delay)
    }

    /// Joins the game at `host`. `nonce` is random.
    pub fn join(game: u64, host: A, nonce: u64, frame_ms: f64, delay: Option<u32>) -> Self {
        let guest = Guest {
            host,
            nonce,
            token: None,
            port: 0,
            start: None,
            host_frame: None,
            confirmed: 0,
            others_ms: 0,
            trip: Trip::default(),
            heard: 0,
            sent: 0,
            hurrying: true,
            differs: None,
            mend: None,
            settled: 0,
            joins: 0,
            asked: 0,
        };
        Self::new(game, Role::Guest(guest), frame_ms, delay)
    }

    /// Joining, plays every frame since the start rather than take the host's game.
    pub fn play_every_frame(&mut self) {
        if let Role::Guest(guest) = &mut self.role {
            guest.joins = MAX_JOINS;
        }
    }

    /// Frames between reading this machine's controller and its input counting.
    pub fn delay(&self) -> u32 {
        self.fixed_delay
            .unwrap_or(self.delay.ceil().clamp(1.0, f64::from(MAX_DELAY)) as u32)
    }

    pub fn notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// The game is at frame `n`, with this machine's controller as `local`.
    pub fn begin(&mut self, n: u32, local: Pad) {
        self.frame = n;
        let until = (n + self.delay() + 1) as usize;
        let local = Pad {
            connected: true,
            ..local
        };
        let fill = |stream: &mut Stream, pad| {
            if stream.len() < until {
                stream.resize(until, pad);
            }
        };
        match &self.role {
            Role::Host(host) => {
                for (port, stream) in self.streams.iter_mut().enumerate() {
                    let started = |c: &Client<A>| c.port == port && c.start.is_some();
                    if port == 0 {
                        fill(stream, local);
                    } else if !host.clients.iter().any(started) {
                        fill(stream, Pad::IDLE);
                    }
                }
            }
            Role::Guest(guest) => {
                // The frames before the start come from the host.
                let stream = &mut self.streams[guest.port];
                if guest.start.is_some_and(|s| stream.len() >= s as usize) {
                    fill(stream, local);
                }
            }
            Role::Alone { port } => {
                for (i, stream) in self.streams.iter_mut().enumerate() {
                    fill(stream, if i == *port { local } else { Pad::IDLE });
                }
            }
        }
    }

    /// Frame `n`'s inputs, once they are all here.
    pub fn inputs(&self, n: u32) -> Option<Frame> {
        let mut frame = Frame::default();
        for (pad, stream) in frame.iter_mut().zip(&self.streams) {
            *pad = *stream.get(n as usize)?;
        }
        Some(frame)
    }

    /// How the connection is, for the player to read; `None` with nobody else there.
    pub fn status(&self) -> Option<String> {
        let trip = |trip: &Trip| trip.smooth.map(|(ms, _)| ms.round());
        let trips = match &self.role {
            Role::Host(host) => {
                let mut trips = Vec::new();
                for client in host.clients.iter().filter(|c| c.start.is_some()) {
                    trips.push(format!(
                        "player {}: {} ms",
                        client.port + 1,
                        trip(&client.trip)?
                    ));
                }
                trips.join(", ")
            }
            Role::Guest(guest) if guest.start.is_some() => {
                format!("host: {} ms", trip(&guest.trip)?)
            }
            _ => String::new(),
        };
        let delay = self.delay();
        (!trips.is_empty()).then(|| format!("{trips}; input delay {delay} frames"))
    }

    /// The ports frame `n` is waiting for.
    pub fn missing(&self, n: u32) -> Vec<usize> {
        let missing = |port: &usize| self.streams[*port].len() <= n as usize;
        (0..PORTS).filter(missing).collect()
    }

    /// The game's memory at frame `n`.
    pub fn hash(&mut self, n: u32, hash: u64) {
        match self.role {
            Role::Host(_) => {
                self.hashes.insert(n, hash);
            }
            _ => self.last_hash = (n, hash),
        }
    }

    /// On a client, how many frames ahead of the host the game is.
    pub fn ahead(&self, now: u64) -> Option<f64> {
        let Role::Guest(guest) = &self.role else {
            return None;
        };
        let (frame, at) = guest.host_frame?;
        let (trip, _) = guest.trip.smooth?;
        let host = f64::from(frame) + ((now - at) as f64 + trip / 2.0) / self.frame_ms;
        Some(f64::from(self.frame) - host)
    }

    /// Whether the game is catching up, so should run as fast as it can.
    pub fn hurrying(&mut self, now: u64) -> bool {
        let ahead = self.ahead(now);
        let Role::Guest(guest) = &mut self.role else {
            return false;
        };
        let limit = if guest.hurrying {
            HURRY_UNTIL
        } else {
            HURRY_FROM
        };
        guest.hurrying = ahead.is_none_or(|ahead| -ahead > limit);
        guest.hurrying
    }

    /// On a client, the frame at which its memory was found to differ from the host's.
    pub fn differs(&self) -> Option<u32> {
        match &self.role {
            Role::Guest(guest) => guest.differs,
            _ => None,
        }
    }

    /// Takes in a datagram. True if it may have completed a frame.
    pub fn receive(
        &mut self,
        from: A,
        bytes: &[u8],
        now: u64,
        out: &mut Vec<(A, Vec<u8>)>,
    ) -> bool {
        let Some(message) = Message::from_bytes(bytes) else {
            return false;
        };
        match (&self.role, message) {
            (Role::Host(host), Message::Hello { game, nonce }) => {
                let reply = if game != self.game {
                    Message::Refused {
                        nonce,
                        reason: Refusal::Different,
                    }
                } else {
                    // Nothing is kept until the token comes back, which shows the address is
                    // real.
                    let token = host.secret.hash_one((from, nonce));
                    Message::Welcome { nonce, token }
                };
                out.push((from, reply.to_bytes()));
                false
            }
            (Role::Host(host), Message::Client(m)) => {
                if m.token == host.secret.hash_one((from, m.nonce)) {
                    self.client_says(from, m, now, out)
                } else {
                    false
                }
            }
            (
                Role::Host(host),
                Message::Ask {
                    token,
                    frame,
                    parts,
                },
            ) => {
                let asks = |c: &&Client<A>| {
                    c.address == from && host.secret.hash_one((from, c.nonce)) == token
                };
                if let Some(nonce) = host.clients.iter().find(asks).map(|c| c.nonce) {
                    self.send_parts(from, nonce, frame, &parts, out);
                }
                false
            }
            (Role::Host(host), Message::Bye { key }) => {
                let leaving = |c: &Client<A>| {
                    c.address == from && host.secret.hash_one((from, c.nonce)) == key
                };
                if let Some(i) = host.clients.iter().position(leaving) {
                    self.drop_client(i);
                }
                false
            }
            (Role::Guest(guest), message) if from == guest.host => {
                self.host_says(message, now, out)
            }
            _ => false,
        }
    }

    /// Whoever is at this address has left without a word, or the line to them is cut. True if
    /// that may have completed a frame.
    pub fn gone(&mut self, address: A) -> bool {
        match &self.role {
            Role::Host(host) => {
                let there = |c: &Client<A>| c.address == address;
                let Some(i) = host.clients.iter().position(there) else {
                    return false;
                };
                self.drop_client(i);
                true
            }
            Role::Guest(guest) if guest.host == address => {
                self.lose_host();
                true
            }
            _ => false,
        }
    }

    fn drop_client(&mut self, i: usize) {
        if let Role::Host(host) = &mut self.role {
            let port = host.clients.remove(i).port;
            self.notices.push(Notice::Left { port });
            // The port is vacant from here on, so the frame waiting for it can be played.
            self.fill_vacant();
        }
    }

    /// Fills vacant ports as far as the host's own.
    fn fill_vacant(&mut self) {
        let Role::Host(host) = &self.role else {
            return;
        };
        let until = self.streams[0].len();
        for (port, stream) in self.streams.iter_mut().enumerate().skip(1) {
            let started = |c: &Client<A>| c.port == port && c.start.is_some();
            if stream.len() < until && !host.clients.iter().any(started) {
                stream.resize(until, Pad::IDLE);
            }
        }
    }

    fn client_says(
        &mut self,
        from: A,
        m: FromClient,
        now: u64,
        out: &mut Vec<(A, Vec<u8>)>,
    ) -> bool {
        let Role::Host(host) = &mut self.role else {
            return false;
        };
        let known = |c: &Client<A>| (c.address, c.nonce) == (from, m.nonce);
        let i = match host.clients.iter().position(known) {
            Some(i) => i,
            None => {
                let free = |port: &usize| host.clients.iter().all(|c| c.port != *port);
                let Some(port) = (1..PORTS).find(free) else {
                    let refused = Message::Refused {
                        nonce: m.nonce,
                        reason: Refusal::Full,
                    };
                    out.push((from, refused.to_bytes()));
                    return false;
                };
                host.clients.push(Client {
                    address: from,
                    nonce: m.nonce,
                    port,
                    start: None,
                    frame: 0,
                    next: [0; PORTS],
                    trip: Trip::default(),
                    heard: now,
                    moved: now,
                    sent: 0,
                    differs: None,
                });
                host.clients.len() - 1
            }
        };
        let client = &mut host.clients[i];
        client.heard = now;
        client.trip.receive(m.stamp, now);
        // Datagrams can arrive out of order; nothing here goes back.
        for (next, new) in client.next.iter_mut().zip(m.next) {
            *next = (*next).max(new);
        }
        if m.frame > client.frame {
            client.frame = m.frame;
            client.moved = now;
        }

        let stream = &mut self.streams[client.port];
        let mut news = false;
        match client.start {
            Some(_) => {
                let limit = (self.frame + MAX_AHEAD) as usize;
                news = paste(stream, &m.inputs, limit);
                if news {
                    client.moved = now;
                }
            }
            None if client.trip.smooth.is_some()
                && client.next.iter().all(|&n| n > 0)
                && client.frame + CAUGHT_UP >= self.frame =>
            {
                let start = stream.len().max(self.frame as usize) + START_AHEAD;
                stream.resize(start, Pad::IDLE);
                client.start = Some(start as u32);
                client.moved = now;
                self.notices.push(Notice::Joined {
                    port: client.port,
                    frame: start as u32,
                });
            }
            None => {}
        }

        let (frame, hash) = m.hash;
        match self.hashes.get(&frame) {
            Some(ours) if *ours != hash => {
                if client.differs.is_none() {
                    self.notices.push(Notice::Differs {
                        port: client.port,
                        frame,
                    });
                }
                client.differs = Some(frame);
            }
            Some(_) => client.differs = None,
            None => {}
        }
        news
    }

    fn host_says(&mut self, message: Message, now: u64, out: &mut Vec<(A, Vec<u8>)>) -> bool {
        let Role::Guest(guest) = &mut self.role else {
            return false;
        };
        match message {
            Message::Welcome { nonce, token } if nonce == guest.nonce && guest.token.is_none() => {
                guest.token = Some(token);
                guest.heard = now;
                self.send(now, true, out);
                false
            }
            Message::Refused { nonce, reason } if nonce == guest.nonce => {
                self.notices.push(Notice::Refused(reason));
                false
            }
            Message::Bye { key } if key == guest.nonce => {
                self.lose_host();
                true
            }
            Message::Host(m) if m.nonce == guest.nonce && guest.token.is_some() => {
                guest.heard = now;
                guest.trip.receive(m.stamp, now);
                if guest.host_frame.is_none() {
                    self.notices.push(Notice::Connected { behind: m.frame });
                }
                if guest.host_frame.is_none_or(|(frame, _)| m.frame > frame) {
                    guest.host_frame = Some((m.frame, now));
                }
                guest.port = usize::from(m.port);
                guest.start = guest.start.or(m.start);
                guest.confirmed = guest.confirmed.max(m.next);
                guest.others_ms = m.others_ms;
                if now >= guest.settled {
                    match (guest.differs, m.differs) {
                        (None, Some(frame)) => {
                            let port = guest.port;
                            self.notices.push(Notice::Differs { port, frame });
                        }
                        (Some(_), None) => guest.mend = None,
                        _ => {}
                    }
                    guest.differs = m.differs;
                }
                let mut news = false;
                for (port, (stream, piece)) in self.streams.iter_mut().zip(&m.inputs).enumerate() {
                    // Our own port, from the start on, is ours to fill.
                    let limit = match guest.start {
                        Some(start) if port == guest.port => start as usize,
                        _ => usize::MAX,
                    };
                    news |= paste(stream, piece, limit);
                }
                // Ask for the rest of the history at once.
                if news && guest.start.is_none() {
                    self.send(now, true, out);
                }
                news
            }
            Message::Part {
                nonce,
                frame,
                head,
                part,
                bytes,
            } if nonce == guest.nonce => {
                if let Some(mend) = guest.mend.as_mut().filter(|mend| mend.frame == frame)
                    && mend.receive(head, part, &bytes).is_none()
                {
                    // The host has no such game (or this makes no sense): try another frame.
                    guest.mend = None;
                }
                false
            }
            _ => false,
        }
    }

    /// Answers a client that asks for parts of the game saved at `frame`.
    fn send_parts(
        &mut self,
        to: A,
        nonce: u64,
        frame: u32,
        parts: &[u16],
        out: &mut Vec<(A, Vec<u8>)>,
    ) {
        let Role::Host(host) = &mut self.role else {
            return;
        };
        let answer = |head, part, bytes| {
            let message = Message::Part {
                nonce,
                frame,
                head,
                part,
                bytes,
            };
            (to, message.to_bytes())
        };
        if let Some(kept) = host.kept.iter().find(|kept| kept.frame == frame) {
            for &part in parts {
                if let Some(bytes) = kept.part(part) {
                    out.push(answer(kept.head_bytes(), part, bytes));
                }
            }
        } else if (self.frame + 1..self.frame + MAX_AHEAD).contains(&frame) {
            if host.wanted.len() < MAX_KEPT && !host.wanted.contains(&frame) {
                host.wanted.push(frame);
            }
        } else {
            out.push(answer(0, 0, Vec::new()));
        }
    }

    /// Whether to save the game at frame `n`, for [`Peer::saved`].
    pub fn wants_save(&self, n: u32) -> bool {
        match &self.role {
            Role::Host(host) => host.wanted.contains(&n),
            Role::Guest(guest) => guest
                .mend
                .as_ref()
                .is_some_and(|mend| mend.frame == n && !mend.has_saved() && !mend.join),
            Role::Alone { .. } => false,
        }
    }

    /// Whether to pass the game's memory, at any frame, to [`Peer::saved`]: it joins with the
    /// host's game.
    pub fn wants_memory(&self) -> bool {
        match &self.role {
            Role::Guest(guest) => (guest.mend.as_ref()).is_some_and(|m| m.join && !m.has_saved()),
            _ => false,
        }
    }

    /// The game at frame `n`, or `None` if it couldn't be saved there.
    pub fn saved(&mut self, n: u32, state: Option<State>) {
        match &mut self.role {
            Role::Host(host) => {
                host.wanted.retain(|&frame| frame > n);
                if let Some(state) = state {
                    if host.kept.len() == MAX_KEPT {
                        host.kept.remove(0);
                    }
                    host.kept.push(Parts::new(n, state));
                }
            }
            Role::Guest(guest) => {
                let saved = guest.mend.as_mut().zip(state);
                if saved.is_none_or(|(mend, state)| mend.save(state).is_none()) {
                    guest.mend = None;
                }
            }
            Role::Alone { .. } => {}
        }
    }

    /// The host's game, to put in place of this machine's, which is out of step.
    pub fn mended(&self) -> Option<&State> {
        match &self.role {
            Role::Guest(guest) => guest.mend.as_ref()?.state(),
            _ => None,
        }
    }

    /// Whether that worked. If not, it can be tried again next frame.
    pub fn mend_done(&mut self, done: bool, now: u64) {
        let Role::Guest(guest) = &mut self.role else {
            return;
        };
        let Some(mend) = &mut guest.mend else {
            return;
        };
        if done {
            let (frame, pages) = (mend.frame, mend.pages);
            self.notices.push(match mend.join {
                false => Notice::Mended { frame, pages },
                true => Notice::Jumped {
                    frame,
                    pages,
                    ms: now - guest.asked,
                },
            });
            if mend.join {
                // The frames before aren't played, so their inputs aren't needed either.
                for stream in &mut self.streams {
                    if stream.len() < frame as usize {
                        stream.resize(frame as usize, Pad::IDLE);
                    }
                }
                self.frame = self.frame.max(frame);
            }
            guest.settled = now + SETTLE_MS;
            guest.differs = None;
            guest.mend = None;
            self.last_hash = NO_HASH;
        } else if !mend.refused() {
            guest.mend = None;
        }
    }

    /// Works on getting back in step, if this machine isn't.
    fn ask_parts(&mut self, now: u64, out: &mut Vec<(A, Vec<u8>)>) {
        let Role::Guest(guest) = &mut self.role else {
            return;
        };
        let Some(token) = guest.token else {
            return;
        };
        // Already there by playing the frames: no need.
        if guest
            .mend
            .as_ref()
            .is_some_and(|m| m.join && self.frame >= m.frame)
        {
            guest.mend = None;
        }
        let host = guest
            .host_frame
            .map(|(frame, at)| frame + ((now - at) as f64 / self.frame_ms) as u32);
        let mend = match &mut guest.mend {
            Some(mend) => mend,
            None if guest.differs.is_some() && guest.start.is_some() => {
                let frame = (self.frame + SAVE_AHEAD).next_multiple_of(HASH_EVERY);
                guest.mend.insert(Box::new(Mend::new(frame)))
            }
            None if guest.start.is_none()
                && guest.joins < MAX_JOINS
                && host.is_some_and(|host| host > self.frame + JOIN_FROM) =>
            {
                let frame = (host.unwrap_or(0) + SAVE_AHEAD).next_multiple_of(HASH_EVERY);
                guest.joins += 1;
                if guest.joins == 1 {
                    guest.asked = now;
                }
                self.notices.push(Notice::Asking { frame });
                guest.mend.insert(Box::new(Mend::join(frame)))
            }
            None => return,
        };
        let trip = guest.trip.smooth.map_or(100.0, |(trip, _)| trip);
        if let Some(parts) = mend.ask(now, trip) {
            let ask = Message::Ask {
                token,
                frame: mend.frame,
                parts,
            };
            out.push((guest.host, ask.to_bytes()));
        }
    }

    fn lose_host(&mut self) {
        if let Role::Guest(guest) = &self.role {
            let port = guest.port;
            self.role = Role::Alone { port };
            self.notices.push(Notice::HostLost);
            // Whatever the others had sent ahead is played; the rest is idle.
            let until = self.streams.iter().map(Vec::len).max().unwrap_or(0);
            let until = until.max(self.frame as usize + 1);
            for stream in &mut self.streams {
                stream.resize(until, Pad::IDLE);
            }
        }
    }

    /// Sends whatever is due; call it often (every few ms). `news`: there are new inputs to
    /// send, so don't wait. True if someone was given up on, which may have completed a frame.
    pub fn poll(&mut self, now: u64, news: bool, out: &mut Vec<(A, Vec<u8>)>) -> bool {
        let mut gone = false;
        match &self.role {
            Role::Host(host) => {
                let is_gone = |c: &Client<A>| {
                    // One that stops moving holds everyone up, unless it is waiting too.
                    let behind = c
                        .start
                        .is_some_and(|_| self.streams[c.port].len() <= self.frame as usize);
                    now - c.heard > QUIET_MS || (behind && now - c.moved > STUCK_MS)
                };
                let gone_ones: Vec<_> = (0..host.clients.len())
                    .rev()
                    .filter(|&i| is_gone(&host.clients[i]))
                    .collect();
                gone = !gone_ones.is_empty();
                for i in gone_ones {
                    self.drop_client(i);
                }
            }
            // Before it answers at all, keep trying: the host may not be up yet.
            Role::Guest(guest) if guest.host_frame.is_some() && now - guest.heard > QUIET_MS => {
                self.lose_host();
                gone = true;
            }
            _ => {}
        }
        self.update_delay();
        self.send(now, news, out);
        self.ask_parts(now, out);
        gone
    }

    fn update_delay(&mut self) {
        let needed_ms = match &self.role {
            Role::Host(host) => host
                .clients
                .iter()
                .filter(|c| c.start.is_some())
                .map(|c| c.trip.one_way())
                .fold(0.0, f64::max),
            Role::Guest(guest) => guest.trip.one_way() + f64::from(guest.others_ms),
            Role::Alone { .. } => 0.0,
        };
        // Half a frame more, since machines aren't exactly in step.
        let needed = (needed_ms / self.frame_ms + 0.5).max(1.0);
        // Up at once, since everyone waits otherwise; down slowly (a frame in some seconds).
        self.delay = if needed > self.delay {
            needed
        } else {
            self.delay + (needed - self.delay) * 0.001
        };
    }

    fn send(&mut self, now: u64, news: bool, out: &mut Vec<(A, Vec<u8>)>) {
        let frame = self.frame;
        match &mut self.role {
            Role::Host(host) => {
                let trips: Vec<_> = host
                    .clients
                    .iter()
                    .map(|c| c.start.map_or(0.0, |_| c.trip.one_way()))
                    .collect();
                for (i, c) in host.clients.iter_mut().enumerate() {
                    // One still catching up asks for more as fast as it can use it.
                    let asked = c.start.is_none() && c.heard == now;
                    if !(news || asked) && now - c.sent < SEND_EVERY_MS {
                        continue;
                    }
                    c.sent = now;
                    let others = trips
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != i)
                        .fold(0.0, |max, (_, trip)| f64::max(max, *trip));
                    // The space goes to the stream the client is shortest of first.
                    let mut order: [usize; PORTS] = std::array::from_fn(|port| port);
                    order.sort_by_key(|&port| c.next[port]);
                    let mut space = HOST_RUN_SPACE;
                    let mut inputs: [Piece; PORTS] = Default::default();
                    for (k, port) in order.into_iter().enumerate() {
                        // Its own inputs aren't news to it.
                        let own = port == c.port && c.start.is_some_and(|s| c.next[port] >= s);
                        if !own {
                            // An even share of what is left, so no stream starves another.
                            let share = space / (PORTS - k);
                            inputs[port] = cut(&self.streams[port], c.next[port], share);
                            space -= inputs[port].runs.len() * RUN_BYTES;
                        }
                    }
                    let message = Message::Host(FromHost {
                        nonce: c.nonce,
                        stamp: c.trip.stamp(now),
                        port: c.port as u8,
                        start: c.start,
                        frame,
                        next: self.streams[c.port].len() as u32,
                        others_ms: others.min(1000.0) as u16,
                        differs: c.differs,
                        inputs,
                    });
                    out.push((c.address, message.to_bytes()));
                }
            }
            Role::Guest(guest) => {
                let every = match guest.token {
                    None => HELLO_EVERY_MS,
                    Some(_) => SEND_EVERY_MS,
                };
                let news = news && guest.token.is_some();
                if !news && now - guest.sent < every && guest.sent != 0 {
                    return;
                }
                guest.sent = now;
                let message = match guest.token {
                    None => Message::Hello {
                        game: self.game,
                        nonce: guest.nonce,
                    },
                    Some(token) => {
                        let first = guest.start.map_or(u32::MAX, |s| s.max(guest.confirmed));
                        Message::Client(FromClient {
                            nonce: guest.nonce,
                            token,
                            stamp: guest.trip.stamp(now),
                            frame,
                            next: std::array::from_fn(|port| self.streams[port].len() as u32),
                            inputs: cut(&self.streams[guest.port], first, HOST_RUN_SPACE),
                            hash: self.last_hash,
                        })
                    }
                };
                out.push((guest.host, message.to_bytes()));
            }
            Role::Alone { .. } => {}
        }
    }

    /// Says goodbye.
    pub fn leave(&mut self, out: &mut Vec<(A, Vec<u8>)>) {
        match &self.role {
            Role::Host(host) => {
                for c in &host.clients {
                    out.push((c.address, Message::Bye { key: c.nonce }.to_bytes()));
                }
            }
            Role::Guest(Guest {
                host,
                token: Some(token),
                ..
            }) => out.push((*host, Message::Bye { key: *token }.to_bytes())),
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
