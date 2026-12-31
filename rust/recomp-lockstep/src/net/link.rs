//! A [`Peer`] on a [`Socket`] (UDP, unless [`use_sockets`] says otherwise), with a thread that
//! keeps it talking while the game runs.

use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::peer::{Notice, Peer};
use super::wire::Refusal;
use crate::input::{Frame, Pad};
use crate::state::State;

pub const DEFAULT_PORT: u16 = 6464;
/// How often to say how the connection is.
const STATUS_EVERY: Duration = Duration::from_secs(30);

/// How to play over the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetConfig {
    pub role: Role,
    /// Frames between reading the controller and the input counting; by the line's speed if
    /// not set.
    pub delay: Option<u32>,
    pub lag: Option<Lag>,
    /// Joining, play every frame since the start, rather than take the host's game.
    pub replay: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// On this UDP port.
    Host(u16),
    /// The host's address, with or without a port.
    Join(String),
}

/// A bad line, for testing: what this machine sends is held for `ms`, plus up to `jitter`, and
/// `loss` percent of it is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lag {
    pub ms: u64,
    pub jitter: u64,
    pub loss: u64,
}

type Datagram = (SocketAddr, Vec<u8>);

/// What came in on a [`Socket`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    Nothing,
    /// So many bytes from this address.
    Datagram(usize, SocketAddr),
    /// Nothing will come from this address any more. (UDP can't tell.)
    Gone(SocketAddr),
}

/// Carries datagrams. Like UDP it may lose some, or change their order.
pub trait Socket: Send + Sync {
    /// One that can't be sent is a lost one.
    fn send(&self, to: SocketAddr, bytes: &[u8]);
    /// Waits a few ms for something to come in.
    fn receive(&self, buffer: &mut [u8]) -> io::Result<Received>;
}

impl Socket for UdpSocket {
    fn send(&self, to: SocketAddr, bytes: &[u8]) {
        let _ = self.send_to(bytes, to);
    }

    fn receive(&self, buffer: &mut [u8]) -> io::Result<Received> {
        use io::ErrorKind::{TimedOut, WouldBlock};
        match self.recv_from(buffer) {
            Ok((length, from)) => Ok(Received::Datagram(length, from)),
            Err(e) if matches!(e.kind(), WouldBlock | TimedOut) => Ok(Received::Nothing),
            Err(e) => Err(e),
        }
    }
}

/// Opens a socket, and returns the host's address with it (as a host, its own).
pub type Open = fn(&Role) -> io::Result<(Box<dyn Socket>, SocketAddr)>;

static OPEN: OnceLock<Open> = OnceLock::new();

/// Has games played over something other than UDP, as where there is none. Before the first
/// [`Link`].
pub fn use_sockets(open: Open) {
    let _ = OPEN.set(open);
}

fn open_udp(role: &Role) -> io::Result<(Box<dyn Socket>, SocketAddr)> {
    let explain =
        |what: String| move |e: io::Error| io::Error::new(e.kind(), format!("{what}: {e}"));
    let (socket, address) = match role {
        Role::Host(port) => {
            // IPv6's any-address takes IPv4 too, where there is IPv6.
            let socket = UdpSocket::bind(("::", *port))
                .or_else(|_| UdpSocket::bind(("0.0.0.0", *port)))
                .map_err(explain(format!("can't host on UDP port {port}")))?;
            let address = socket.local_addr()?;
            eprintln!(
                "[net] hosting on UDP port {}; others can join at any time",
                address.port()
            );
            (socket, address)
        }
        Role::Join(address) => {
            let host = resolve(address).map_err(explain(address.clone()))?;
            let any = if host.is_ipv4() { "0.0.0.0" } else { "::" };
            eprintln!("[net] joining {host}");
            (UdpSocket::bind((any, 0))?, host)
        }
    };
    socket.set_read_timeout(Some(Duration::from_millis(4)))?;
    Ok((Box::new(socket), address))
}

struct Shared {
    socket: Box<dyn Socket>,
    since: Instant,
    peer: Mutex<Peer<SocketAddr>>,
    /// Signalled when a frame may have been completed.
    changed: Condvar,
    stop: AtomicBool,
    refused: AtomicBool,
    lag: Option<Lag>,
    /// ms the game spent waiting for other players since the last status line.
    waited: AtomicU64,
    held: Mutex<VecDeque<(Instant, Datagram)>>,
    random: RandomState,
}

impl Shared {
    fn now(&self) -> u64 {
        self.since.elapsed().as_millis() as u64 + 1
    }

    fn peer(&self) -> MutexGuard<'_, Peer<SocketAddr>> {
        self.peer.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, out: Vec<Datagram>) {
        let Some(lag) = self.lag else {
            for (to, bytes) in out {
                self.socket.send(to, &bytes);
            }
            return;
        };
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        for datagram in out {
            let random = self.random.hash_one((Instant::now(), held.len()));
            if random % 100 >= lag.loss {
                let ms = lag.ms + (random >> 32) % (lag.jitter + 1);
                held.push_back((Instant::now() + Duration::from_millis(ms), datagram));
            }
        }
    }

    fn send_held(&self) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        held.retain(|(due, (to, bytes))| {
            if *due <= now {
                self.socket.send(*to, bytes);
            }
            *due > now
        });
    }

    fn run(&self) {
        let mut buffer = [0; 2048];
        let mut told = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            let received = self.socket.receive(&mut buffer);
            let mut out = Vec::new();
            let mut peer = self.peer();
            let mut news = false;
            match received {
                Ok(Received::Datagram(length, from)) => {
                    news = peer.receive(from, &buffer[..length], self.now(), &mut out);
                }
                Ok(Received::Gone(address)) => news = peer.gone(address),
                Ok(Received::Nothing) => {}
                // Such as the other side's machine refusing the port: not up yet, or gone.
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
            let gone = peer.poll(self.now(), news, &mut out);
            for notice in peer.notices() {
                self.tell(&notice);
            }
            if told.elapsed() >= STATUS_EVERY {
                told = Instant::now();
                let waited = self.waited.swap(0, Ordering::Relaxed);
                if let Some(status) = peer.status() {
                    eprintln!("[net] {status}; waited {waited} ms in the last 30 s");
                }
            }
            drop(peer);
            self.send(out);
            if self.lag.is_some() {
                self.send_held();
            }
            if news || gone {
                self.changed.notify_all();
            }
        }
    }

    fn tell(&self, notice: &Notice) {
        match notice {
            Notice::Joined { port, frame } => {
                eprintln!("[net] player {} joined at frame {frame}", port + 1);
            }
            Notice::Left { port } => eprintln!("[net] player {} left", port + 1),
            Notice::Connected { behind } => {
                eprintln!("[net] connected; catching up with {behind} frames");
            }
            Notice::HostLost => eprintln!("[net] the host is gone; playing on alone"),
            Notice::Differs { port, frame } => eprintln!(
                "[net] player {}'s game was different from the host's at frame {frame}",
                port + 1
            ),
            Notice::Mended { frame, pages } => eprintln!(
                "[net] back in step: took over the host's game from frame {frame} \
                 ({pages} pages differed)"
            ),
            Notice::Asking { frame } => {
                eprintln!("[net] asking for the host's game at frame {frame}, to join with")
            }
            Notice::Jumped { frame, pages, ms } => eprintln!(
                "[net] took the host's game at frame {frame}, {ms} ms after asking \
                 ({pages} pages differed); the frames before aren't played"
            ),
            Notice::Refused(reason) => {
                eprintln!(
                    "[net] the host refused: {}",
                    match reason {
                        Refusal::Different => "it runs a different version, or another game",
                        Refusal::Full => "all four players are taken",
                    }
                );
                self.refused.store(true, Ordering::Relaxed);
                self.changed.notify_all();
            }
        }
    }
}

pub struct Link {
    shared: Arc<Shared>,
    address: SocketAddr,
    thread: Option<JoinHandle<()>>,
}

/// The host's address from what the player typed.
fn resolve(address: &str) -> io::Result<SocketAddr> {
    let whole = address.to_socket_addrs();
    let mut found = match whole {
        Ok(found) => found,
        // No port. (An IPv6 address needs brackets only with one.)
        Err(_) => (address.trim_matches(['[', ']']), DEFAULT_PORT).to_socket_addrs()?,
    };
    found
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such address"))
}

impl Link {
    /// `game` tells apart games that can't be played together.
    pub fn new(config: &NetConfig, game: u64, frame_ms: f64) -> io::Result<Self> {
        let random = RandomState::new();
        let since = Instant::now();
        let open = OPEN.get().copied().unwrap_or(open_udp);
        let (socket, address) = open(&config.role)?;
        let peer = match config.role {
            Role::Host(_) => Peer::host(game, frame_ms, config.delay),
            Role::Join(_) => {
                let nonce = random.hash_one(Instant::now());
                let mut peer = Peer::join(game, address, nonce, frame_ms, config.delay);
                if config.replay {
                    peer.play_every_frame();
                }
                peer
            }
        };
        let shared = Arc::new(Shared {
            socket,
            since,
            peer: Mutex::new(peer),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            refused: AtomicBool::new(false),
            lag: config.lag,
            waited: AtomicU64::new(0),
            held: Mutex::new(VecDeque::new()),
            random,
        });
        let thread = std::thread::Builder::new().name("Netplay".into()).spawn({
            let shared = Arc::clone(&shared);
            move || shared.run()
        })?;
        Ok(Self {
            shared,
            address,
            thread: Some(thread),
        })
    }

    /// The host's address (as a host, this machine's own).
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Whether the game should run as fast as it can, to catch up.
    pub fn hurrying(&self) -> bool {
        self.shared.peer().hurrying(self.shared.now())
    }

    /// Frames ahead of the host, on a client that knows.
    pub fn ahead(&self) -> Option<f64> {
        self.shared.peer().ahead(self.shared.now())
    }

    /// The game's memory at frame `n`, to compare.
    pub fn hash(&self, n: u32, hash: u64) {
        self.shared.peer().hash(n, hash);
    }

    /// Whether to save the game at frame `n` and pass it to [`Link::saved`].
    pub fn wants_save(&self, n: u32) -> bool {
        self.shared.peer().wants_save(n)
    }

    /// Whether to pass the game's memory (at any frame) to [`Link::saved`], to join with the
    /// host's game.
    pub fn wants_memory(&self) -> bool {
        self.shared.peer().wants_memory()
    }

    pub fn saved(&self, n: u32, state: Option<State>) {
        self.shared.peer().saved(n, state);
    }

    /// If this machine fell out of step, or joins, and the host's game is here, puts it in
    /// place with `restore`. Returns the frame it is from.
    pub fn mend(&self, restore: impl FnOnce(&State) -> bool) -> Option<u64> {
        let mut peer = self.shared.peer();
        let state = peer.mended()?;
        let frame = state.frame;
        let done = restore(state);
        peer.mend_done(done, self.shared.now());
        done.then_some(frame)
    }

    /// Whether the host won't have us.
    pub fn refused(&self) -> bool {
        self.shared.refused.load(Ordering::Relaxed)
    }

    /// Everyone's inputs for frame `n`, once they are here; `local` is this machine's
    /// controller. `None` if `give_up` says so, or the host refused.
    pub fn frame(&self, n: u32, local: Pad, give_up: impl Fn() -> bool) -> Option<Frame> {
        let shared = &*self.shared;
        let mut peer = shared.peer();
        peer.begin(n, local);
        let mut out = Vec::new();
        peer.poll(shared.now(), true, &mut out);
        shared.send(out);
        let since = Instant::now();
        let mut told = false;
        loop {
            if let Some(frame) = peer.inputs(n) {
                if told {
                    eprintln!("[net] going on");
                }
                let waited = since.elapsed().as_millis() as u64;
                shared.waited.fetch_add(waited, Ordering::Relaxed);
                return Some(frame);
            }
            if give_up() || self.refused() {
                return None;
            }
            if !told
                && peer.ahead(shared.now()).is_none_or(|ahead| ahead > -60.0)
                && since.elapsed() > Duration::from_secs(1)
            {
                told = true;
                let ports: Vec<_> = peer
                    .missing(n)
                    .iter()
                    .map(|p| (p + 1).to_string())
                    .collect();
                eprintln!("[net] waiting for player {}", ports.join(" and "));
            }
            peer = shared
                .changed
                .wait_timeout(peer, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub fn delay(&self) -> u32 {
        self.shared.peer().delay()
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Said a few times, in case one is lost; if all are, the others notice in a while.
        let mut out = Vec::new();
        self.shared.peer().leave(&mut out);
        for _ in 0..3 {
            for (to, bytes) in &out {
                self.shared.socket.send(*to, bytes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME_MS: f64 = 2.0;

    fn play(link: &Link, id: u16, frames: u32) -> Vec<Frame> {
        (0..frames)
            .map(|n| {
                if !link.hurrying() {
                    std::thread::sleep(Duration::from_micros(1500));
                }
                let pad = Pad {
                    buttons: id | ((n as u16 / 4) & 0xFF),
                    ..Pad::IDLE
                };
                link.frame(n, pad, || false).expect("a frame")
            })
            .collect()
    }

    #[test]
    fn three_machines_play_over_real_sockets() {
        let config = |role, lag| NetConfig {
            role,
            delay: None,
            lag,
            replay: false,
        };
        let host = Link::new(&config(Role::Host(0), None), 1, FRAME_MS).unwrap();
        let port = host.address().port();
        let lag = Some(Lag {
            ms: 5,
            jitter: 3,
            loss: 3,
        });
        let runs: Vec<Vec<Frame>> = std::thread::scope(|scope| {
            let mut threads = vec![scope.spawn(|| play(&host, 0x100, 1500))];
            for (i, lag) in [(1, None), (2, lag)] {
                std::thread::sleep(Duration::from_millis(50));
                let config = config(Role::Join(format!("127.0.0.1:{port}")), lag);
                threads.push(scope.spawn(move || {
                    let link = Link::new(&config, 1, FRAME_MS).unwrap();
                    play(&link, 0x100 << i, 1500)
                }));
            }
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        // Whoever finishes first leaves, so the ends can differ.
        for run in &runs[1..] {
            assert_eq!(run[..1300], runs[0][..1300]);
        }
        for (port, pad) in runs[0][1300][..3].iter().enumerate() {
            let last = pad.buttons;
            assert!(last & 0x700 != 0, "port {port}: {last:#x}");
        }
    }

    #[test]
    fn a_wrong_game_is_refused_and_giving_up_ends_the_wait() {
        let config = |role| NetConfig {
            role,
            delay: None,
            lag: None,
            replay: false,
        };
        let host = Link::new(&config(Role::Host(0)), 1, FRAME_MS).unwrap();
        let address = format!("localhost:{}", host.address().port());
        let guest = Link::new(&config(Role::Join(address)), 2, FRAME_MS).unwrap();
        assert_eq!(guest.frame(0, Pad::IDLE, || false), None);
        assert!(guest.refused());
        // Nobody there.
        let guest = Link::new(&config(Role::Join("127.0.0.1:1".into())), 2, FRAME_MS).unwrap();
        let since = Instant::now();
        let waited = || since.elapsed() > Duration::from_millis(200);
        assert_eq!(guest.frame(0, Pad::IDLE, waited), None);
        assert!(!guest.refused());
    }

    #[test]
    fn addresses_can_leave_the_port_out() {
        let port = |address| resolve(address).unwrap().port();
        assert_eq!(port("127.0.0.1"), DEFAULT_PORT);
        assert_eq!(port("127.0.0.1:99"), 99);
        assert_eq!(port("::1"), DEFAULT_PORT);
        assert_eq!(port("[::1]:99"), 99);
        assert_eq!(port("[::1]"), DEFAULT_PORT);
        assert!(resolve("not an address").is_err());
    }
}
