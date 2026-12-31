//! What happens at each frame boundary: the memory hash and dumps, then the frame's inputs.
//!
//! Frame `n`'s boundary is video interrupt `n`, before the game hears of it. The game threads
//! are all waiting, or in the middle of a call into the runtime; either way at the same point
//! of the same run every time.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use recomp_abi::{GuestMemory, RDRAM_BASE};

use crate::config::Config;
use crate::hash;
use crate::input::{Frame, Monkey, PORTS, Pad, Recorder, read_recording};
use crate::net::link::Link;
use crate::net::peer::{HASH_EVERY, VERSION};
use crate::state::{Machine, State};

/// The most a frame may be late before the schedule starts again from now, rather than
/// running the missed frames quickly to catch up.
const MAX_LATE: Duration = Duration::from_millis(100);

/// Holds the game to 60 frames a second (times a speed).
struct Pace {
    /// Frame `.1` is due at `.0`.
    from: Option<(Instant, u64)>,
    per_second: u64,
}

impl Pace {
    /// Moves the schedule later (or earlier) by a part of a frame.
    fn shift(&mut self, frames: f64) {
        if let Some((start, _)) = &mut self.from {
            let by = Duration::from_secs_f64(frames.abs() / self.per_second as f64);
            *start = if frames < 0.0 {
                start.checked_sub(by).unwrap_or(*start)
            } else {
                *start + by
            };
        }
    }

    fn wait(&mut self, n: u64) {
        let now = Instant::now();
        let &mut (start, first) = self.from.get_or_insert((now, n));
        let due = start + Duration::from_nanos((n - first) * 1_000_000_000 / self.per_second);
        if due > now {
            std::thread::sleep(due - now);
        } else if now - due > MAX_LATE {
            self.from = Some((now, n));
        }
    }
}

struct HashLog {
    file: BufWriter<File>,
    every: u64,
    /// With `Some`, each line lists the pages that changed since the last one.
    pages: Option<Vec<u64>>,
}

impl HashLog {
    fn write(&mut self, n: u64, mem: &GuestMemory) -> io::Result<()> {
        if !n.is_multiple_of(self.every) {
            return Ok(());
        }
        let pages = hash::pages(mem, hash::RDRAM_BYTES);
        let all = hash::combine(pages.iter().copied());
        write!(self.file, "{n} {all:016x}")?;
        if let Some(last) = &mut self.pages {
            for (i, page) in pages.iter().enumerate() {
                if last.get(i) != Some(page) {
                    write!(self.file, " {:x}:{page:016x}", i * hash::PAGE_BYTES)?;
                }
            }
            *last = pages;
        }
        writeln!(self.file)?;
        if n.is_multiple_of(60) {
            self.file.flush()?;
        }
        Ok(())
    }
}

/// What a frame boundary decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Carry on from the boundary of frame `frame` (an earlier one, if the game went back),
    /// with these controllers.
    Play { frame: u64, pads: Frame },
    /// The run is over; every file is written.
    Stop,
    /// The host won't have us.
    Refused,
}

pub struct Session {
    config: Config,
    pace: Option<Pace>,
    replay: Vec<Frame>,
    recorder: Option<Recorder>,
    monkey: Option<Monkey>,
    hashes: Option<HashLog>,
    /// The ports with a controller before frame 0.
    connected: Option<[bool; PORTS]>,
    link: Option<Link>,
    hurrying: bool,
    /// Every frame's controllers so far.
    played: Vec<Frame>,
    rollback: Option<Rollback>,
    /// `RECOMP_LOAD_STATE`'s game, until it is in place, and how often it couldn't be.
    load: Option<(State, u32)>,
}

/// `RECOMP_ROLLBACK_TEST`: goes back again and again, and checks that the same happens.
struct Rollback {
    every: u64,
    back: u64,
    saved: Option<State>,
    /// The next frame to go back at.
    at: u64,
    /// Each frame's memory the first time.
    hashes: Vec<u64>,
    done: u32,
    refused: u32,
    different: u32,
}

impl Session {
    /// `speed` multiplies the frame rate (`RECOMP_SPEED`). `game` tells apart games that can't
    /// be played together (a hash of the ROM, say).
    pub fn new(config: Config, speed: u32, game: impl FnOnce() -> u64) -> io::Result<Self> {
        let per_second = 60 * u64::from(speed.max(1));
        let at = |path: &Path, e: io::Error| {
            io::Error::new(e.kind(), format!("{}: {e}", path.display()))
        };
        let replay = match &config.replay {
            None => Vec::new(),
            Some(path) => File::open(path)
                .and_then(read_recording)
                .map_err(|e| at(path, e))?,
        };
        let recorder = match &config.record {
            None => None,
            Some(path) => Some(Recorder::create(path).map_err(|e| at(path, e))?),
        };
        let hashes = match &config.hash_log {
            None => None,
            Some(path) => Some(HashLog {
                file: BufWriter::new(File::create(path).map_err(|e| at(path, e))?),
                every: config.hash_every,
                pages: config.hash_pages.then(Vec::new),
            }),
        };
        let load = match &config.load_state {
            None => None,
            Some(path) => Some((
                File::open(path)
                    .and_then(State::read)
                    .map_err(|e| at(path, e))?,
                0,
            )),
        };
        let link = match &config.net {
            None => None,
            Some(net) => {
                let game = hash::combine([VERSION, game()]);
                Some(Link::new(net, game, 1000.0 / per_second as f64)?)
            }
        };
        Ok(Self {
            pace: (!config.unthrottled).then_some(Pace {
                from: None,
                per_second,
            }),
            monkey: config.monkey.map(|(seed, from)| Monkey::new(seed, from)),
            replay,
            recorder,
            hashes,
            connected: None,
            link,
            hurrying: false,
            played: Vec::new(),
            rollback: config.rollback_test.map(|(every, back)| Rollback {
                every,
                back,
                saved: None,
                at: every,
                hashes: Vec::new(),
                done: 0,
                refused: 0,
                different: 0,
            }),
            load,
            config,
        })
    }

    /// The game jumped ahead to frame `n`, without playing the frames between.
    fn jumped(&mut self, n: u64) {
        let n = n as usize;
        if n > self.played.len() {
            self.played.resize(n, [Pad::IDLE; PORTS]);
            if self.recorder.take().is_some() {
                eprintln!("[lockstep] the recording stops: the frames before {n} weren't played");
            }
        }
    }

    /// `RECOMP_SAVE_STATE` and `RECOMP_LOAD_STATE`'s part of a frame boundary. Returns the
    /// frame the game is at now.
    fn files(&mut self, n: u64, game: &mut dyn Machine) -> u64 {
        if let Some((at, path)) = &self.config.save_state
            && n >= *at
            && let Ok(state) = game.save(n)
        {
            let written = File::create(path).and_then(|file| state.write(BufWriter::new(file)));
            match written {
                Ok(()) => eprintln!("[lockstep] saved the game at frame {n}"),
                Err(e) => eprintln!("[lockstep] couldn't write {}: {e}", path.display()),
            }
            self.config.save_state = None;
        }
        let Some((state, tries)) = &mut self.load else {
            return n;
        };
        match game.restore(state) {
            Ok(()) => {
                let to = state.frame;
                eprintln!("[lockstep] put the saved game of frame {to} in place at frame {n}");
                self.load = None;
                self.jumped(to);
                to
            }
            Err(why) => {
                *tries += 1;
                if tries.is_power_of_two() {
                    eprintln!("[lockstep] not at frame {n}: {why}");
                }
                n
            }
        }
    }

    /// The controllers the game finds when it starts, before frame 0: the connected ones, with
    /// nothing pressed. Frame 0 has the same ones connected.
    pub fn first_pads(&mut self, local: impl FnOnce() -> Frame) -> Frame {
        if self.link.is_some() {
            // Who plays isn't known yet, and can change: everyone has a controller.
            return [Pad::IDLE; PORTS];
        }
        let first = self.replay.first();
        let connected = *self.connected.get_or_insert_with(|| {
            first
                .copied()
                .unwrap_or_else(local)
                .map(|pad| pad.connected)
        });
        connected.map(|connected| if connected { Pad::IDLE } else { Pad::default() })
    }

    /// Whether to draw frame `n`: not before the first frame asked for, nor while catching up.
    pub fn draws(&self, n: u64) -> bool {
        n >= self.config.draw_from && !self.hurrying
    }

    /// Whether frames after the ones left out now will be drawn, which then need the images
    /// those would have drawn for them.
    pub fn draws_later(&self) -> bool {
        self.config.draw_from != u64::MAX
    }

    /// Frame `n`'s boundary. `game` is the running game, `local` reads this machine's
    /// controllers, and `exiting` ends a wait for other players.
    pub fn frame(
        &mut self,
        n: u64,
        mem: &GuestMemory,
        game: &mut dyn Machine,
        local: impl FnOnce() -> Frame,
        exiting: impl Fn() -> bool,
    ) -> Outcome {
        let n = match self.rollback(n, mem, game) {
            Some(earlier) => earlier,
            None => n,
        };
        let n = self.files(n, game);
        let n_mended = match &self.link {
            Some(link) => {
                if link.wants_memory() {
                    link.saved(n as u32, Some(memory(mem, n)));
                } else if link.wants_save(n as u32) {
                    link.saved(n as u32, game.save(n).ok());
                }
                link.mend(|state| game.restore(state).is_ok())
            }
            None => None,
        };
        let n = match n_mended {
            Some(to) => {
                self.jumped(to);
                to
            }
            None => n,
        };
        let index = n as usize;
        // Going back, the frames since are played again as they were, at once.
        let again = index < self.played.len();
        if let Some(log) = &mut self.hashes
            && let Err(e) = log.write(n, mem)
        {
            eprintln!("[lockstep] the hash log failed: {e}");
            self.hashes = None;
        }
        for (at, path) in &self.config.dumps {
            if *at == n
                && let Err(e) = dump(mem, path)
            {
                eprintln!("[lockstep] couldn't write {}: {e}", path.display());
            }
        }
        if self.config.stop_frame.is_some_and(|stop| n >= stop) {
            self.finish();
            return Outcome::Stop;
        }
        if let Some(link) = &self.link {
            if n.is_multiple_of(HASH_EVERY.into()) {
                let pages = hash::pages(mem, hash::RDRAM_BYTES);
                link.hash(
                    n as u32,
                    hash::combine(pages.into_iter().chain([game.clock()])),
                );
            }
            self.hurrying = link.hurrying();
            if let (Some(pace), Some(ahead)) = (&mut self.pace, link.ahead()) {
                // Keep to the host's time, too gently to notice.
                pace.shift((ahead * 0.1).clamp(-0.06, 0.06));
            }
        }
        self.hurrying = again || (self.link.is_some() && self.hurrying);
        let early = self.config.unthrottled_until.is_some_and(|until| n < until);
        if let Some(pace) = &mut self.pace {
            if self.hurrying || early {
                pace.from = None;
            } else {
                pace.wait(n);
            }
        }

        let replayed = self.played.get(index).or(self.replay.get(index));
        let frame = match replayed {
            Some(frame) => *frame,
            None => {
                if !self.replay.is_empty() && n == self.replay.len() as u64 {
                    eprintln!("[lockstep] the recording ended at frame {n}");
                }
                let mut frame = local();
                if let (0, Some(connected)) = (n, self.connected) {
                    for (pad, connected) in frame.iter_mut().zip(connected) {
                        if pad.connected != connected {
                            *pad = Pad {
                                connected,
                                ..Pad::default()
                            };
                        }
                    }
                }
                if let Some(monkey) = &mut self.monkey {
                    monkey.apply(n, &mut frame);
                }
                self.config.script.apply(n, &mut frame);
                frame
            }
        };
        let frame = match &self.link {
            _ if again => frame,
            None => frame,
            Some(link) => {
                let connected = || frame.iter().position(|pad| pad.connected);
                let port = self.config.input_port.or_else(connected).unwrap_or(0);
                match link.frame(n as u32, frame[port], exiting) {
                    Some(frame) => frame,
                    None if link.refused() => {
                        self.finish();
                        return Outcome::Refused;
                    }
                    // Exiting: the game stops at its next call.
                    None => [Pad::IDLE; PORTS],
                }
            }
        };
        if !again {
            self.played.push(frame);
            if let Some(recorder) = &mut self.recorder
                && let Err(e) = recorder.push(&frame)
            {
                eprintln!("[lockstep] recording failed: {e}");
                self.recorder = None;
            }
        }
        let mut pads = frame;
        if !again
            && let Some(from) = self.config.desync_test
            && (from..from + 30).contains(&n)
        {
            pads[0].buttons ^= 0x8000;
            pads[0].stick_x = 80;
        }
        Outcome::Play { frame: n, pads }
    }

    /// The rollback test's part of a frame boundary. Returns the frame it went back to.
    fn rollback(&mut self, n: u64, mem: &GuestMemory, game: &mut dyn Machine) -> Option<u64> {
        let test = self.rollback.as_mut()?;
        let hash = |game: &dyn Machine| {
            let pages = hash::pages(mem, hash::RDRAM_BYTES);
            hash::combine(pages.into_iter().chain([game.clock()]))
        };
        let now = hash(game);
        match test.hashes.get(n as usize) {
            None => test.hashes.push(now),
            Some(first) if *first != now => {
                test.different += 1;
                eprintln!("[rollback] frame {n} was different the second time");
            }
            Some(_) => {}
        }
        let mut gone = None;
        if n >= test.at
            && let Some(saved) = &test.saved
        {
            match game.restore(saved) {
                Ok(()) => {
                    test.done += 1;
                    test.at = n + test.every;
                    gone = Some(saved.frame);
                    test.saved = None;
                    if hash(game) != test.hashes[gone? as usize] {
                        test.different += 1;
                        eprintln!("[rollback] going back to frame {gone:?} missed something");
                    }
                }
                Err(why) => {
                    test.refused += 1;
                    if test.refused < 10 {
                        eprintln!("[rollback] not at frame {n}: {why}");
                    }
                }
            }
        } else if test.saved.is_none()
            && n + test.back >= test.at
            && n + 1 == test.hashes.len() as u64
        {
            match game.save(n) {
                Ok(state) => test.saved = Some(state),
                Err(why) => eprintln!("[rollback] can't save frame {n}: {why}"),
            }
        }
        gone
    }

    /// Writes out and closes the session's files, and says goodbye to the other players.
    pub fn finish(&mut self) {
        self.recorder = None;
        self.hashes = None;
        self.link = None;
        if let Some(test) = self.rollback.take() {
            eprintln!(
                "[rollback] went back {} times; refused {}, different {}",
                test.done, test.refused, test.different
            );
        }
    }
}

/// The game's memory, as a saved game without the rest.
fn memory(mem: &GuestMemory, n: u64) -> State {
    let words = mem.rdram();
    let words = &words[..words.len().min(hash::RDRAM_BYTES / 4)];
    State {
        frame: n,
        words: Vec::new(),
        memory: words.iter().map(|w| w.load(Ordering::Relaxed)).collect(),
    }
}

/// Writes the game's RDRAM, in guest byte order.
fn dump(mem: &GuestMemory, path: &Path) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    for at in (0..hash::RDRAM_BYTES.min(mem.len_bytes()) as u64).step_by(4) {
        file.write_all(&mem.read_u32(RDRAM_BASE + at).to_be_bytes())?;
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::input::Script;

    /// A game that is all in its memory, and can't be saved.
    struct Still;

    impl Machine for Still {
        fn clock(&self) -> u64 {
            0
        }
        fn save(&mut self, _: u64) -> Result<State, &'static str> {
            Err("no")
        }
        fn restore(&mut self, _: &State) -> Result<(), &'static str> {
            Err("no")
        }
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("recomp-session-{}-{name}", std::process::id()))
    }

    fn memory() -> GuestMemory<'static> {
        GuestMemory::new(Vec::from_iter((0..hash::PAGE_BYTES).map(|_| AtomicU32::new(0))).leak())
    }

    /// Runs `frames` frames of a stand-in game that adds its first controller's buttons up.
    fn run(config: Config, frames: u64, local: u16) -> u32 {
        let mem = memory();
        let mut session = Session::new(config, 1, || 0).unwrap();
        for n in 0..frames {
            let live = [Pad {
                buttons: local,
                ..Pad::IDLE
            }; PORTS];
            match session.frame(n, &mem, &mut Still, || live, || false) {
                Outcome::Stop | Outcome::Refused => break,
                Outcome::Play { pads: frame, .. } => {
                    let sum = mem.read_u32(RDRAM_BASE).wrapping_mul(3);
                    mem.write_u32(RDRAM_BASE, sum.wrapping_add(frame[0].buttons.into()));
                }
            }
        }
        mem.read_u32(RDRAM_BASE)
    }

    #[test]
    fn a_replay_ends_up_where_the_recording_did_then_plays_on_live() {
        let base = Config {
            enabled: true,
            hash_every: 1,
            unthrottled: true,
            ..Config::default()
        };
        let (inputs, first, second) = (scratch("in"), scratch("h1"), scratch("h2"));
        let recorded = run(
            Config {
                record: Some(inputs.clone()),
                script: Script::parse("3:A,9:B").unwrap(),
                monkey: Some((1, 20)),
                hash_log: Some(first.clone()),
                stop_frame: Some(100),
                ..base.clone()
            },
            1000,
            0,
        );
        let replay = Config {
            replay: Some(inputs.clone()),
            hash_log: Some(second.clone()),
            hash_pages: true,
            ..base
        };
        // The live controllers are held differently, and don't count until the replay ends.
        assert_eq!(run(replay.clone(), 100, 0x10), recorded);
        assert_ne!(run(replay, 101, 0x10), recorded.wrapping_mul(3));
        let read = |p| std::fs::read_to_string(p).unwrap();
        let (first_log, second_log) = (read(&first), read(&second));
        assert_eq!(first_log.lines().count(), 101);
        for (a, b) in first_log.lines().zip(second_log.lines()) {
            assert_eq!(a, b.split(' ').take(2).collect::<Vec<_>>().join(" "));
        }
        // Only the page that changed is listed after the first line.
        assert_eq!(second_log.lines().next().unwrap().split(' ').count(), 2 + 4);
        assert_eq!(second_log.lines().nth(5).unwrap().split(' ').count(), 2 + 1);
        for p in [inputs, first, second] {
            std::fs::remove_file(p).unwrap();
        }
    }

    /// A game that is all in its memory.
    struct Copied<'a>(&'a GuestMemory<'a>);

    impl Machine for Copied<'_> {
        fn clock(&self) -> u64 {
            0
        }
        fn save(&mut self, frame: u64) -> Result<State, &'static str> {
            let memory = self.0.rdram().iter();
            Ok(State {
                frame,
                words: Vec::new(),
                memory: memory.map(|w| w.load(Ordering::Relaxed)).collect(),
            })
        }
        fn restore(&mut self, state: &State) -> Result<(), &'static str> {
            for (word, value) in self.0.rdram().iter().zip(&state.memory) {
                word.store(*value, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    #[test]
    fn going_back_plays_the_same_frames_again_undrawn_and_records_them_once() {
        let path = scratch("back");
        let config = Config {
            unthrottled: true,
            record: Some(path.clone()),
            rollback_test: Some((20, 7)),
            ..Config::default()
        };
        let mem = memory();
        let mut session = Session::new(config, 1, || 0).unwrap();
        let (mut n, mut live, mut again) = (0, 0, 0);
        let mut played: Vec<Frame> = Vec::new();
        while played.len() < 100 {
            live += 1;
            let mut local = [Pad::IDLE; PORTS];
            local[0].buttons = live;
            let outcome = session.frame(n, &mem, &mut Copied(&mem), || local, || false);
            let Outcome::Play { frame, pads } = outcome else {
                panic!("{outcome:?}");
            };
            match played.get(frame as usize) {
                Some(before) => {
                    again += 1;
                    assert_eq!(*before, pads, "frame {frame}");
                    assert!(!session.draws(frame), "frame {frame}");
                }
                None => {
                    played.push(pads);
                    assert!(session.draws(frame), "frame {frame}");
                }
            }
            let sum = mem.read_u32(RDRAM_BASE).wrapping_mul(3);
            mem.write_u32(RDRAM_BASE, sum.wrapping_add(pads[0].buttons.into()));
            n = frame + 1;
        }
        let test = session.rollback.as_ref().unwrap();
        assert_eq!((test.done, test.refused, test.different), (4, 0, 0));
        assert_eq!(again, 4 * 7);
        session.finish();
        let recorded = read_recording(File::open(&path).unwrap()).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(recorded, played);
    }

    #[test]
    fn a_saved_game_from_a_file_is_put_in_place_and_played_on_from() {
        let path = scratch("state");
        let mem = memory();
        let play = |config: Config, frames: u64| {
            let mut session = Session::new(config, 1, || 0).unwrap();
            let mut n = 0;
            let mut seen = Vec::new();
            for _ in 0..frames {
                let mut local = [Pad::IDLE; PORTS];
                local[0].buttons = 7;
                let outcome = session.frame(n, &mem, &mut Copied(&mem), || local, || false);
                let Outcome::Play { frame, pads } = outcome else {
                    panic!("{outcome:?}");
                };
                seen.push(frame);
                let sum = mem.read_u32(RDRAM_BASE).wrapping_mul(3);
                mem.write_u32(RDRAM_BASE, sum.wrapping_add(pads[0].buttons.into()));
                n = frame + 1;
            }
            (seen, mem.read_u32(RDRAM_BASE))
        };
        let base = Config {
            unthrottled: true,
            ..Config::default()
        };
        let save = Config {
            save_state: Some((30, path.clone())),
            ..base.clone()
        };
        let (_, whole) = play(save, 50);
        mem.write_u32(RDRAM_BASE, 0);
        let load = Config {
            load_state: Some(path.clone()),
            ..base
        };
        // Put in place at frame 0, which goes on from frame 30.
        let (seen, jumped) = play(load, 20);
        std::fs::remove_file(path).unwrap();
        assert_eq!(seen, Vec::from_iter(30..50));
        assert_eq!(jumped, whole);
    }

    #[test]
    fn the_first_controllers_are_the_recording_s_and_frame_0_keeps_them() {
        let path = scratch("first");
        let two = [Pad::IDLE, Pad::IDLE, Pad::default(), Pad::default()];
        let config = Config {
            unthrottled: true,
            record: Some(path.clone()),
            ..Config::default()
        };
        let mut session = Session::new(config, 1, || 0).unwrap();
        assert_eq!(session.first_pads(|| two), two);
        // Plugged in between: seen from frame 1.
        assert_eq!(session.first_pads(|| unreachable!()), two);
        let all = [Pad::IDLE; PORTS];
        let mem = memory();
        assert_eq!(
            session.frame(0, &mem, &mut Still, || all, || false),
            Outcome::Play {
                frame: 0,
                pads: two
            }
        );
        assert_eq!(
            session.frame(1, &mem, &mut Still, || all, || false),
            Outcome::Play {
                frame: 1,
                pads: all
            }
        );
        session.finish();
        let config = Config {
            unthrottled: true,
            replay: Some(path.clone()),
            ..Config::default()
        };
        let mut session = Session::new(config, 1, || 0).unwrap();
        assert_eq!(session.first_pads(|| all), two);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_dump_is_in_guest_byte_order() {
        let path = scratch("dump");
        let mem = memory();
        mem.write_u8(RDRAM_BASE + 5, 0xAB);
        let config = Config {
            unthrottled: true,
            dumps: vec![(0, path.clone())],
            ..Config::default()
        };
        let mut session = Session::new(config, 1, || 0).unwrap();
        session.frame(0, &mem, &mut Still, Frame::default, || false);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!((bytes.len(), bytes[5]), (mem.len_bytes(), 0xAB));
        assert_eq!(bytes.iter().filter(|b| **b != 0).count(), 1);
    }

    #[test]
    fn frames_keep_time_and_a_stall_is_not_made_up_for() {
        let mut pace = Pace {
            from: None,
            per_second: 1000,
        };
        let start = Instant::now();
        for n in 5..25 {
            pace.wait(n);
        }
        assert!(start.elapsed() >= Duration::from_millis(19));
        std::thread::sleep(MAX_LATE * 2);
        pace.wait(25);
        let resumed = Instant::now();
        for n in 26..36 {
            pace.wait(n);
        }
        assert!(resumed.elapsed() >= Duration::from_millis(9));
    }
}
