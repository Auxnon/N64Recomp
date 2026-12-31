//! Whole games played over a simulated network.

use std::collections::BTreeMap;

use super::*;

const GAME: u64 = 0x6A;
const FRAME_MS: f64 = 1000.0 / 60.0;

#[derive(Clone, Copy)]
struct Line {
    /// One way, in ms, plus up to `jitter` more.
    delay: u64,
    jitter: u64,
    /// In percent.
    loss: u64,
    twice: u64,
}

const LAN: Line = Line {
    delay: 0,
    jitter: 1,
    loss: 0,
    twice: 0,
};

struct Machine {
    peer: Peer<usize>,
    line: Line,
    /// Its clock runs this much faster than real time, in parts per 1000.
    drift: i64,
    due: f64,
    /// Every frame it has played.
    played: Vec<Frame>,
    /// What its controller held at each frame it began.
    held: Vec<Pad>,
    on: bool,
    /// ms spent waiting for inputs past a frame's due time, once caught up.
    waited: u64,
    notices: Vec<Notice>,
    /// Its game goes wrong at this frame.
    corrupt_from: Option<u32>,
    wrong: u32,
    can_save: bool,
    /// Whether the host's game can be put in place of this one's, to join.
    can_jump: bool,
    /// Its memory at a frame, from which on it is what it played: frame 0's, or the host's
    /// game it jumped to.
    base: (usize, u32),
    /// The memory's value at each frame from the base on, as far as it is known.
    values: std::cell::RefCell<Vec<u32>>,
}

const PAGE_WORDS: usize = crate::hash::PAGE_BYTES / 4;

impl Machine {
    /// Stands in for the game's memory at frame `n`: everything played so far, and whether it
    /// has gone wrong.
    fn memory(&self, n: usize) -> Vec<u32> {
        let (from, base) = self.base;
        let mut values = self.values.borrow_mut();
        if values.is_empty() {
            values.push(base);
        }
        while values.len() <= n - from {
            let frame = &self.played[from + values.len() - 1];
            let bytes = crate::input::frame_to_bytes(frame)
                .into_iter()
                .map(u64::from);
            let last = u64::from(*values.last().unwrap());
            values.push(crate::hash::combine([last].into_iter().chain(bytes)) as u32);
        }
        let value = values[n - from];
        let mut memory = vec![value; PAGE_WORDS];
        memory.resize(5 * PAGE_WORDS, 7);
        memory[3 * PAGE_WORDS + 9] = self.wrong;
        memory
    }

    fn hash(&mut self, n: usize) {
        let pages = crate::hash::pages_of(&self.memory(n));
        self.peer.hash(n as u32, crate::hash::combine(pages));
    }

    fn save_or_mend(&mut self, now: u64) {
        let n = self.played.len();
        if self.peer.wants_memory() {
            let memory = self.memory(n);
            let state = State {
                frame: n as u64,
                words: Vec::new(),
                memory,
            };
            self.peer.saved(n as u32, Some(state));
        } else if self.peer.wants_save(n as u32) {
            let state = State {
                frame: n as u64,
                words: vec![1, 2, 3],
                memory: self.memory(n),
            };
            self.peer.saved(n as u32, self.can_save.then_some(state));
        }
        if let Some(state) = self.peer.mended() {
            let from = state.frame as usize;
            assert_eq!(state.words, [1, 2, 3]);
            if from > n {
                if !self.can_jump {
                    self.peer.mend_done(false, now);
                    return;
                }
                self.base = (from, state.memory[0]);
                self.values.borrow_mut().clear();
                self.played.resize(from, [Pad::IDLE; PORTS]);
                self.held.resize(from, Pad::IDLE);
                self.wrong = state.memory[3 * PAGE_WORDS + 9];
            } else {
                self.wrong = state.memory[3 * PAGE_WORDS + 9];
                assert_eq!(state.memory, self.memory(from));
            }
            self.peer.mend_done(true, now);
            for n in (from..n).filter(|&n| n.is_multiple_of(HASH_EVERY as usize)) {
                self.hash(n);
            }
        }
    }
}

impl Peer<usize> {
    fn start(&self) -> Option<u32> {
        match &self.role {
            Role::Guest(guest) => guest.start,
            _ => None,
        }
    }
}

struct World {
    now: u64,
    rng: u64,
    sequence: u64,
    wire: BTreeMap<(u64, u64), (usize, usize, Vec<u8>)>,
    machines: Vec<Machine>,
    /// Machines whose packets are all lost, both ways.
    cut_off: Vec<usize>,
}

impl World {
    fn new(seed: u64) -> Self {
        Self {
            now: 1,
            rng: seed | 1,
            sequence: 0,
            wire: BTreeMap::new(),
            machines: Vec::new(),
            cut_off: Vec::new(),
        }
    }

    fn random(&mut self, below: u64) -> u64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16) % below
    }

    fn add(&mut self, peer: Peer<usize>, line: Line, drift: i64) -> usize {
        self.machines.push(Machine {
            peer,
            line,
            drift,
            due: self.now as f64,
            played: Vec::new(),
            held: Vec::new(),
            on: true,
            waited: 0,
            notices: Vec::new(),
            corrupt_from: None,
            wrong: 0,
            can_save: true,
            can_jump: true,
            base: (0, 0),
            values: Default::default(),
        });
        let i = self.machines.len() - 1;
        self.begin(i);
        i
    }

    fn host(&mut self, line: Line) -> usize {
        self.add(Peer::host(GAME, FRAME_MS, None), line, 0)
    }

    fn join(&mut self, line: Line, drift: i64) -> usize {
        let nonce = self.random(u64::MAX);
        let peer = Peer::join(GAME, 0, nonce, FRAME_MS, None);
        self.add(peer, line, drift)
    }

    fn begin(&mut self, i: usize) {
        // Held a few frames at a time, as buttons are.
        let last = self.machines[i].held.last().copied().unwrap_or(Pad::IDLE);
        let pad = if self.random(4) == 0 {
            Pad {
                buttons: self.random(0x1_0000) as u16,
                stick_x: self.random(256) as u8 as i8,
                ..Pad::IDLE
            }
        } else {
            last
        };
        let now = self.now;
        let m = &mut self.machines[i];
        let n = m.played.len() as u32;
        m.held.push(pad);
        if m.corrupt_from.is_some_and(|from| n >= from) {
            m.corrupt_from = None;
            m.wrong = 1;
        }
        m.save_or_mend(now);
        if n.is_multiple_of(HASH_EVERY) {
            m.hash(n as usize);
        }
        m.peer.begin(n, pad);
        self.poll(i, true);
    }

    fn post(&mut self, from: usize, out: Vec<(usize, Vec<u8>)>) {
        for (to, bytes) in out {
            assert!(bytes.len() <= crate::net::wire::MAX_PACKET);
            let (a, b) = (self.machines[from].line, self.machines[to].line);
            if self.random(100) < a.loss + b.loss
                || self.cut_off.contains(&from)
                || self.cut_off.contains(&to)
            {
                continue;
            }
            let copies = 1 + u64::from(self.random(100) < a.twice + b.twice);
            for _ in 0..copies {
                let late = self.random(a.jitter + b.jitter + 1);
                self.sequence += 1;
                self.wire.insert(
                    (self.now + a.delay + b.delay + late, self.sequence),
                    (to, from, bytes.clone()),
                );
            }
        }
    }

    fn poll(&mut self, i: usize, news: bool) {
        let mut out = Vec::new();
        self.machines[i].peer.poll(self.now, news, &mut out);
        self.post(i, out);
    }

    /// One millisecond.
    fn step(&mut self) {
        self.now += 1;
        while let Some(entry) = self.wire.first_entry()
            && entry.key().0 <= self.now
        {
            let (to, from, bytes) = entry.remove();
            if self.machines[to].on {
                let mut out = Vec::new();
                self.machines[to]
                    .peer
                    .receive(from, &bytes, self.now, &mut out);
                self.post(to, out);
            }
        }
        for i in 0..self.machines.len() {
            if !self.machines[i].on {
                continue;
            }
            if self.now.is_multiple_of(5) {
                self.poll(i, false);
            }
            let notices = self.machines[i].peer.notices();
            self.machines[i].notices.extend(notices);
            // At most this many frames in a millisecond, hurrying.
            for _ in 0..3 {
                let now = self.now;
                let m = &mut self.machines[i];
                let hurrying = m.peer.hurrying(now);
                if !hurrying && (now as f64) < m.due {
                    break;
                }
                let n = m.played.len() as u32;
                let Some(frame) = m.peer.inputs(n) else {
                    m.waited += u64::from(!hurrying);
                    break;
                };
                m.played.push(frame);
                let frame_ms = FRAME_MS * (1.0 - m.drift as f64 / 1000.0);
                m.due = if hurrying {
                    now as f64
                } else {
                    // As the real pace does: keep near the host.
                    let ahead = m.peer.ahead(now).unwrap_or(0.0);
                    (m.due + frame_ms + (ahead * 0.1).clamp(-1.0, 1.0)).max(now as f64 - 100.0)
                };
                self.begin(i);
            }
        }
    }

    fn run(&mut self, ms: u64) {
        for _ in 0..ms {
            self.step();
        }
    }

    /// Machines `a` and `b` played the same frames, as far as both got (from where either
    /// jumped to, if one did), and have the same memory.
    fn check_same(&self, a: usize, b: usize) {
        let (a, b) = (&self.machines[a], &self.machines[b]);
        let n = a.played.len().min(b.played.len());
        let from = a.base.0.max(b.base.0);
        assert_eq!(a.memory(n), b.memory(n));
        let (a, b) = (&a.played, &b.played);
        for i in from..n {
            assert_eq!(a[i], b[i], "frame {i}");
        }
    }

    fn port(&self, i: usize) -> usize {
        match &self.machines[i].peer.role {
            Role::Host(_) => 0,
            Role::Guest(g) => g.port,
            Role::Alone { port } => *port,
        }
    }

    fn start(&self, i: usize) -> Option<u32> {
        self.machines[i].peer.start()
    }

    /// The presses machine `i` made from frame `from` on were played on its port, in order.
    fn check_heard(&self, i: usize, from: usize) {
        let m = &self.machines[i];
        let port = self.port(i);
        let dedup = |pads: Vec<Pad>| {
            let mut pads = pads;
            pads.dedup();
            pads
        };
        // The delay moves, which can stretch a press or skip a short one: most must be there.
        let held = dedup(m.held[from..m.held.len() - 60].to_vec());
        let played = dedup(m.played[from..].iter().map(|f| f[port]).collect());
        let mut at = 0;
        let mut found = 0;
        for pad in &held {
            if let Some(k) = played[at..].iter().take(20).position(|p| p == pad) {
                at += k + 1;
                found += 1;
            }
        }
        assert!(
            found * 100 >= held.len() * 97,
            "{found} of {} presses on port {port}",
            held.len()
        );
    }
}

#[test]
fn a_host_alone_just_plays() {
    let mut w = World::new(1);
    let host = w.host(LAN);
    w.run(2000);
    let m = &w.machines[host];
    assert!((118..=122).contains(&m.played.len()), "{}", m.played.len());
    assert_eq!(m.waited, 0);
    assert_eq!(m.peer.delay(), 1);
    assert!(m.played.iter().all(|f| f[1..] == [Pad::IDLE; 3]));
    w.check_heard(host, 0);
}

#[test]
fn four_machines_play_the_same_game_over_bad_lines() {
    for seed in 1..=8 {
        let mut w = World::new(seed);
        let line = |delay, jitter, loss| Line {
            delay,
            jitter,
            loss,
            twice: 3,
        };
        w.host(line(5, 3, 1));
        w.run(500);
        w.join(line(20, 5, 2), 1);
        w.run(seed * 137);
        w.join(line(45, 20, 5), -1);
        w.join(line(2, 1, 0), 0);
        w.run(20_000);
        for i in 0..4 {
            w.check_same(0, i);
            let m = &w.machines[i];
            assert!(m.played.len() > 1100, "machine {i}: {}", m.played.len());
            let from = w.start(i).unwrap_or(0) as usize;
            w.check_heard(i, from + 10);
        }
        let mut ports: Vec<_> = (0..4).map(|i| w.port(i)).collect();
        ports.sort_unstable();
        assert_eq!(ports, [0, 1, 2, 3]);
        assert!(w.machines.iter().all(|m| m.peer.differs().is_none()));
    }
}

#[test]
fn a_steady_line_is_smooth_and_its_delay_is_what_the_trip_needs() {
    for (one_way, delay) in [(0, 1..=2), (15, 2..=3), (50, 4..=5), (100, 7..=8)] {
        let mut w = World::new(3);
        w.host(LAN);
        let line = Line {
            delay: one_way,
            jitter: 1,
            ..LAN
        };
        // 0.1% off is far worse than real clocks.
        let guest = w.join(line, 1);
        w.run(6_000);
        w.machines.iter_mut().for_each(|m| m.waited = 0);
        w.run(20_000);
        for m in &w.machines {
            assert!(
                delay.contains(&m.peer.delay()),
                "{one_way} ms: {}",
                m.peer.delay()
            );
            assert!(m.waited < 40, "{one_way} ms: waited {}", m.waited);
        }
        let ahead = w.machines[guest].peer.ahead(w.now).unwrap();
        assert!(ahead.abs() < 1.5, "{one_way} ms: ahead by {ahead}");
        w.check_same(0, guest);
    }
}

#[test]
fn joining_late_replays_the_game_so_far_without_stopping_it() {
    for can_jump in [false, true] {
        let mut w = World::new(5);
        w.host(LAN);
        w.run(120_000);
        let before = w.machines[0].waited;
        let line = Line {
            delay: 25,
            jitter: 5,
            loss: 2,
            twice: 0,
        };
        let guest = w.join(line, 0);
        w.machines[guest].can_jump = can_jump;
        w.run(10_000);
        let start = w.start(guest).expect("caught up in 10 s") as usize;
        assert!(start > 7200);
        w.run(5_000);
        assert!(
            w.machines[0].waited - before < 200,
            "waited {}",
            w.machines[0].waited - before
        );
        w.check_same(0, guest);
        w.check_heard(guest, start + 10);
        assert!(
            w.machines[0].played[7200..start]
                .iter()
                .all(|f| f[1] == Pad::IDLE)
        );
        // It took the host's game, or failing that played every frame.
        let jumped = |n: &Notice| matches!(n, Notice::Jumped { frame, .. } if *frame > 7200);
        let notices = &w.machines[guest].notices;
        assert_eq!(notices.iter().any(jumped), can_jump, "{notices:?}");
        assert_eq!(w.machines[guest].base.0 > 7200, can_jump);
    }
}

/// Taking the host's game, a late player starts within a second or two, however long the game
/// has gone on. One that joins early plays the frames through.
#[test]
fn joining_late_takes_the_hosts_game_and_early_plays_the_frames() {
    for (seed, minutes, loss) in [(21, 0, 0), (22, 5, 0), (23, 5, 5)] {
        let mut w = World::new(seed);
        w.host(LAN);
        let other = w.join(LAN, 0);
        w.run(minutes * 60_000 + 3_000);
        let line = Line {
            delay: 20,
            jitter: 5,
            loss,
            twice: 1,
        };
        let guest = w.join(line, 0);
        let mut ms = 0;
        while w.start(guest).is_none() {
            w.step();
            ms += 1;
            assert!(ms < 15_000, "seed {seed}: not in after 15 s");
        }
        assert!(ms < 3_000, "seed {seed}: {ms} ms to join");
        w.run(3_000);
        for i in [other, guest] {
            w.check_same(0, i);
        }
        let start = w.start(guest).unwrap() as usize;
        w.check_heard(guest, start + 10);
        let asked = |n: &Notice| matches!(n, Notice::Asking { .. });
        assert_eq!(w.machines[guest].notices.iter().any(asked), minutes > 0);
    }
}

/// If the host's game can't be saved, the late player plays the frames through.
#[test]
fn joining_late_plays_the_frames_if_the_hosts_game_cant_be_had() {
    let mut w = World::new(24);
    w.host(LAN);
    w.run(60_000);
    w.machines[0].can_save = false;
    let guest = w.join(LAN, 0);
    w.run(8_000);
    assert!(w.start(guest).is_some());
    assert_eq!(w.machines[guest].base.0, 0);
    w.machines[0].can_save = true;
    w.run(2_000);
    w.check_same(0, guest);
}

#[test]
fn a_lost_player_leaves_an_idle_port_and_can_come_back() {
    let mut w = World::new(7);
    w.host(LAN);
    let lost = w.join(LAN, 0);
    let stays = w.join(LAN, 0);
    w.run(5_000);
    let port = w.port(lost);
    w.cut_off.push(lost);
    // Everyone waits for it, for a while.
    w.run(3_000);
    let stuck = w.machines[0].played.len();
    w.run(1_000);
    assert_eq!(w.machines[0].played.len(), stuck);
    w.run(4_000);
    assert!(w.machines[0].played.len() > stuck + 60);
    assert!(w.machines[0].notices.contains(&Notice::Left { port }));
    assert!(w.machines[lost].notices.contains(&Notice::HostLost));
    // The lost machine plays on by itself.
    assert!(w.machines[lost].played.len() > stuck + 60);
    w.machines[lost].on = false;
    w.check_same(0, stays);

    let again = w.join(LAN, 0);
    w.run(5_000);
    assert_eq!(w.port(again), port);
    w.check_same(0, stays);
    w.check_same(0, again);
    let start = w.start(again).unwrap() as usize;
    w.check_heard(again, start + 10);
}

#[test]
fn leaving_is_noticed_at_once() {
    let mut w = World::new(9);
    w.host(LAN);
    let guest = w.join(LAN, 0);
    w.run(4_000);
    let mut out = Vec::new();
    w.machines[guest].peer.leave(&mut out);
    w.machines[guest].on = false;
    w.post(guest, out);
    w.machines[0].waited = 0;
    w.run(1_000);
    assert!(w.machines[0].notices.contains(&Notice::Left { port: 1 }));
    assert!(w.machines[0].waited < 30);

    let guest = w.join(LAN, 0);
    w.run(4_000);
    let mut out = Vec::new();
    w.machines[0].peer.leave(&mut out);
    w.machines[0].on = false;
    w.post(0, out);
    w.run(1_000);
    assert!(w.machines[guest].notices.contains(&Notice::HostLost));
    assert!(w.machines[guest].waited < 100);
}

#[test]
fn a_cut_line_is_noticed_at_once_if_the_socket_can_tell() {
    let mut w = World::new(12);
    w.host(LAN);
    let (guest, stays) = (w.join(LAN, 0), w.join(LAN, 0));
    w.run(5_000);
    let port = w.port(guest);
    w.cut_off.push(guest);
    assert!(!w.machines[0].peer.gone(99));
    assert!(w.machines[0].peer.gone(guest));
    assert!(w.machines[guest].peer.gone(0));
    let played = w.machines[0].played.len();
    w.run(1_000);
    assert!(w.machines[0].played.len() > played + 50);
    assert!(w.machines[0].notices.contains(&Notice::Left { port }));
    assert!(w.machines[guest].notices.contains(&Notice::HostLost));
    assert!(w.machines[guest].played.len() > played + 50);
    w.check_same(0, stays);
}

#[test]
fn a_fifth_player_and_another_game_are_refused() {
    let mut w = World::new(11);
    w.host(LAN);
    for _ in 0..3 {
        w.join(LAN, 0);
    }
    w.run(3_000);
    let fifth = w.join(LAN, 0);
    let other = Peer::join(GAME + 1, 0, 99, FRAME_MS, None);
    let other = w.add(other, LAN, 0);
    w.run(1_000);
    let refused = |i: usize| w.machines[i].notices.first().cloned();
    assert_eq!(refused(fifth), Some(Notice::Refused(Refusal::Full)));
    assert_eq!(refused(other), Some(Notice::Refused(Refusal::Different)));
    assert!(w.machines[0].played.len() > 200);
}

#[test]
fn a_client_with_no_hash_yet_is_not_different() {
    let mut host = Peer::host(GAME, FRAME_MS, None);
    let mut guest = Peer::join(GAME, 0, 5, FRAME_MS, None);
    host.hash(0, 1234);
    host.begin(0, Pad::IDLE);
    for now in 1..500 {
        let mut out = Vec::new();
        guest.poll(now, false, &mut out);
        host.poll(now, false, &mut out);
        while let Some((to, bytes)) = out.pop() {
            let (peer, from) = if to == 0 {
                (&mut host, 1)
            } else {
                (&mut guest, 0)
            };
            peer.receive(from, &bytes, now, &mut out);
        }
    }
    assert!(guest.start().is_some());
    assert_eq!(guest.differs(), None);
}

#[test]
fn different_memory_is_reported_on_both_sides() {
    let mut w = World::new(13);
    w.host(LAN);
    let good = w.join(LAN, 0);
    let bad = w.join(LAN, 0);
    w.machines[bad].corrupt_from = Some(150);
    w.machines[bad].can_save = false;
    w.run(8_000);
    let port = w.port(bad);
    let differs = Notice::Differs { port, frame: 180 };
    assert!(w.machines[0].notices.contains(&differs));
    assert!(w.machines[bad].notices.contains(&differs));
    assert!(w.machines[bad].peer.differs().unwrap() >= 180);
    assert_eq!(w.machines[good].peer.differs(), None);
}

#[test]
fn a_machine_out_of_step_takes_over_the_hosts_game() {
    for seed in 1..=6 {
        let mut w = World::new(seed);
        let line = |delay, loss| Line {
            delay,
            jitter: delay / 4,
            loss,
            twice: 3,
        };
        w.host(line(seed * 5, 1));
        w.join(line(3, 0), 0);
        let bad = w.join(line(seed * 7, seed), 1);
        // Twice, to see that it can again.
        for from in [300, 1200] {
            w.machines[bad].corrupt_from = Some(from);
            let until = from as usize + 600;
            while w.machines[bad].played.len() < until {
                w.step();
            }
            assert_eq!(w.machines[bad].wrong, 0, "seed {seed}, from {from}");
        }
        w.run(4_000);
        let mended = |n: &&Notice| matches!(n, Notice::Mended { pages: 1, .. });
        let count =
            |i: usize, f: fn(&&Notice) -> bool| w.machines[i].notices.iter().filter(f).count();
        assert_eq!(count(bad, mended), 2, "seed {seed}");
        let differs = |n: &&Notice| matches!(n, Notice::Differs { .. });
        for i in [0, bad] {
            assert_eq!(count(i, differs), 2, "seed {seed}, machine {i}");
        }
        assert_eq!(count(1, differs), 0);
        for i in 0..3 {
            assert_eq!(w.machines[i].peer.differs(), None);
            w.check_same(0, i);
        }
        let Role::Host(host) = &w.machines[0].peer.role else {
            unreachable!()
        };
        assert!(host.clients.iter().all(|c| c.differs.is_none()));
    }
}

/// The host's game may be busy at a frame it is asked to save; another is tried, for as long as
/// it takes.
#[test]
fn a_game_that_cant_be_saved_yet_is_asked_for_again() {
    let mut w = World::new(3);
    w.host(LAN);
    let bad = w.join(LAN, 0);
    w.machines[0].can_save = false;
    w.machines[bad].corrupt_from = Some(200);
    w.run(15_000);
    assert_eq!(w.machines[bad].wrong, 1);
    w.machines[0].can_save = true;
    w.run(4_000);
    assert_eq!(w.machines[bad].wrong, 0);
    assert_eq!(w.machines[bad].peer.differs(), None);
}

/// A saved game goes only to a player in the game who shows its token.
#[test]
fn a_saved_game_isnt_sent_to_just_anyone() {
    let mut w = World::new(4);
    w.host(LAN);
    let bad = w.join(LAN, 0);
    w.machines[bad].corrupt_from = Some(200);
    w.run(8_000);
    let Role::Host(host) = &w.machines[0].peer.role else {
        unreachable!()
    };
    let frame = host.kept[0].frame;
    let token = host.secret.hash_one((bad, host.clients[0].nonce));
    let now = w.now;
    let mut ask = |from, token| {
        let parts = vec![0, 1];
        let ask = Message::Ask {
            token,
            frame,
            parts,
        };
        let mut out = Vec::new();
        let peer = &mut w.machines[0].peer;
        peer.receive(from, &ask.to_bytes(), now, &mut out);
        out.len()
    };
    assert_eq!(ask(bad, token), 2);
    assert_eq!(ask(bad, token ^ 1), 0);
    assert_eq!(ask(9, token), 0);
}

/// The frames before a client's start are the host's to fill, even when word of the start comes
/// before they do.
#[test]
fn a_client_waits_for_the_frames_before_its_start() {
    let mut guest = Peer::join(GAME, 0, 5, FRAME_MS, None);
    let mut out = Vec::new();
    let held = Pad {
        buttons: 7,
        ..Pad::IDLE
    };
    let mut host_says = |guest: &mut Peer<usize>, message: Message| {
        guest.receive(0, &message.to_bytes(), 1, &mut out);
    };
    let welcome = Message::Welcome { nonce: 5, token: 6 };
    host_says(&mut guest, welcome);
    let news = |frames: u8| {
        let idle = Piece {
            first: 0,
            runs: vec![(frames, Pad::IDLE)],
        };
        Message::Host(FromHost {
            nonce: 5,
            stamp: Stamp { sent: 1, echo: 0 },
            port: 1,
            start: Some(20),
            frame: 10,
            next: 20,
            others_ms: 0,
            differs: None,
            inputs: [idle.clone(), idle.clone(), idle.clone(), idle],
        })
    };
    host_says(&mut guest, news(15));
    guest.begin(14, held);
    assert_eq!(guest.inputs(15), None);
    host_says(&mut guest, news(40));
    guest.begin(20, held);
    for n in 0..20 {
        assert_eq!(guest.inputs(n).unwrap()[1], Pad::IDLE, "frame {n}");
    }
    assert_eq!(guest.inputs(20).unwrap()[1], held);
}

/// Forged messages change nothing; and damaged ones from a player in the game, which can say
/// anything, break nothing.
#[test]
fn noise_and_forgeries_do_no_harm() {
    for damaged in [false, true] {
        let mut w = World::new(15);
        w.host(LAN);
        let guest = w.join(LAN, 0);
        w.run(3_000);
        for _ in 0..6_000 {
            w.step();
            let Some((to, from, mut bytes)) = w.wire.values().next().cloned() else {
                continue;
            };
            let from = if damaged {
                let at = w.random(bytes.len() as u64) as usize;
                bytes[at] ^= 1 << w.random(8);
                from
            } else {
                7
            };
            let mut out = Vec::new();
            let now = w.now;
            w.machines[to].peer.receive(from, &bytes, now, &mut out);
        }
        if !damaged {
            w.check_same(0, guest);
            assert!(w.machines[0].played.len() > 500);
            assert_eq!(w.machines[0].notices.len(), 1);
        }
    }
}

#[test]
fn streams_are_cut_and_pasted_whole() {
    let pads: Stream = (0..1000u16)
        .map(|i| Pad {
            buttons: i / 300,
            ..Pad::IDLE
        })
        .collect();
    let mut copy = Stream::new();
    let mut packets = 0;
    while copy.len() < pads.len() {
        let piece = cut(&pads, copy.len() as u32, 2 * RUN_BYTES);
        assert!(piece.runs.len() <= 2);
        assert!(paste(&mut copy, &piece, usize::MAX));
        assert!(!paste(&mut copy, &piece, usize::MAX), "nothing new twice");
        packets += 1;
    }
    assert_eq!(copy, pads);
    // Runs end at 255 frames: seven of them, two at a time.
    assert_eq!(packets, 4);
    // A gap isn't pasted over, and an overlap only adds what is new.
    let mut short = pads[..10].to_vec();
    assert!(!paste(&mut short, &cut(&pads, 11, 100), usize::MAX));
    assert!(paste(&mut short, &cut(&pads, 5, 100), 20));
    assert_eq!(short, pads[..20]);
    assert_eq!(cut(&pads, 5000, 100).runs, []);
}
