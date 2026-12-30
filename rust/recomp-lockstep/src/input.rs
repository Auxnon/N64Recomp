//! Controller inputs, one set per video frame, and where they can come from: a recording, a
//! script, or random presses.
//!
//! A recording is a 16-byte header (`RECOMPIN`, the version, zero) and 20 bytes per frame: for
//! each port, flags (bit 0: connected), the buttons (little-endian), and the stick's x and y.

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

pub const PORTS: usize = 4;

/// One controller for one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub connected: bool,
    /// libultra's button bits.
    pub buttons: u16,
    pub stick_x: i8,
    pub stick_y: i8,
}

impl Pad {
    pub const BYTES: usize = 5;

    /// Connected, nothing pressed.
    pub const IDLE: Self = Self {
        connected: true,
        buttons: 0,
        stick_x: 0,
        stick_y: 0,
    };

    pub fn to_bytes(self) -> [u8; Self::BYTES] {
        let [low, high] = self.buttons.to_le_bytes();
        [
            u8::from(self.connected),
            low,
            high,
            self.stick_x as u8,
            self.stick_y as u8,
        ]
    }

    pub fn from_bytes(b: [u8; Self::BYTES]) -> Self {
        Self {
            connected: b[0] & 1 != 0,
            buttons: u16::from_le_bytes([b[1], b[2]]),
            stick_x: b[3] as i8,
            stick_y: b[4] as i8,
        }
    }
}

/// Every port's controller for one frame.
pub type Frame = [Pad; PORTS];

pub const FRAME_BYTES: usize = Pad::BYTES * PORTS;

pub fn frame_to_bytes(frame: &Frame) -> [u8; FRAME_BYTES] {
    let mut out = [0; FRAME_BYTES];
    for (bytes, pad) in out
        .as_chunks_mut::<{ Pad::BYTES }>()
        .0
        .iter_mut()
        .zip(frame)
    {
        *bytes = pad.to_bytes();
    }
    out
}

pub fn frame_from_bytes(bytes: &[u8; FRAME_BYTES]) -> Frame {
    let (pads, _) = bytes.as_chunks::<{ Pad::BYTES }>();
    std::array::from_fn(|port| Pad::from_bytes(pads[port]))
}

const MAGIC: &[u8; 8] = b"RECOMPIN";
const VERSION: u32 = 1;

fn header() -> [u8; 16] {
    let mut header = [0; 16];
    header[..8].copy_from_slice(MAGIC);
    header[8..12].copy_from_slice(&VERSION.to_le_bytes());
    header
}

/// Writes a recording as the game runs.
pub struct Recorder {
    file: BufWriter<File>,
    unflushed: u32,
}

impl Recorder {
    pub fn create(path: &Path) -> io::Result<Self> {
        let mut file = BufWriter::new(File::create(path)?);
        file.write_all(&header())?;
        Ok(Self { file, unflushed: 0 })
    }

    /// Adds a frame. Flushed every second, so a crash loses little.
    pub fn push(&mut self, frame: &Frame) -> io::Result<()> {
        self.file.write_all(&frame_to_bytes(frame))?;
        self.unflushed += 1;
        if self.unflushed >= 60 {
            self.unflushed = 0;
            self.file.flush()?;
        }
        Ok(())
    }
}

/// Reads a recording back.
pub fn read_recording(mut from: impl Read) -> io::Result<Vec<Frame>> {
    let invalid = |what| io::Error::new(io::ErrorKind::InvalidData, what);
    let mut start = [0; 16];
    from.read_exact(&mut start)?;
    if start[..8] != *MAGIC {
        return Err(invalid("not an input recording"));
    }
    if start != header() {
        return Err(invalid("an input recording from another version"));
    }
    let mut bytes = Vec::new();
    from.read_to_end(&mut bytes)?;
    // A run that was cut short can end partway through a frame.
    let (frames, _) = bytes.as_chunks::<FRAME_BYTES>();
    Ok(frames.iter().map(frame_from_bytes).collect())
}

const BUTTONS: [(&str, u16); 14] = [
    ("A", 0x8000),
    ("B", 0x4000),
    ("Z", 0x2000),
    ("START", 0x1000),
    ("UP", 0x0800),
    ("DOWN", 0x0400),
    ("LEFT", 0x0200),
    ("RIGHT", 0x0100),
    ("L", 0x0020),
    ("R", 0x0010),
    ("CUP", 0x0008),
    ("CDOWN", 0x0004),
    ("CLEFT", 0x0002),
    ("CRIGHT", 0x0001),
];

/// Presses at set frames: `"600:START,660:A@2,700:STICK/0/80@1+120"`, each a frame, a button
/// (or the stick's x and y), then optionally `@` the port (1 to 4, 1 by default) and `+` how
/// many frames it is held (6 by default).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Script {
    presses: Vec<Press>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Press {
    from: u64,
    until: u64,
    port: usize,
    buttons: u16,
    stick: Option<(i8, i8)>,
}

impl Script {
    pub fn parse(text: &str) -> Result<Self, String> {
        let presses = text
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(|item| Self::press(item).ok_or_else(|| format!("bad input script item `{item}`")))
            .collect::<Result<_, _>>()?;
        Ok(Self { presses })
    }

    fn press(item: &str) -> Option<Press> {
        let (from, rest) = item.split_once(':')?;
        let from = from.trim().parse().ok()?;
        let (rest, held) = match rest.split_once('+') {
            Some((rest, held)) => (rest, held.parse().ok()?),
            None => (rest, 6),
        };
        let (what, port) = match rest.split_once('@') {
            Some((what, port)) => (what, port.parse::<usize>().ok()?),
            None => (rest, 1),
        };
        if !(1..=PORTS).contains(&port) {
            return None;
        }
        let (buttons, stick) = match what.strip_prefix("STICK/") {
            Some(stick) => {
                let (x, y) = stick.split_once('/')?;
                (0, Some((x.parse().ok()?, y.parse().ok()?)))
            }
            None => (BUTTONS.iter().find(|(name, _)| *name == what)?.1, None),
        };
        Some(Press {
            from,
            until: from.checked_add(held)?,
            port: port - 1,
            buttons,
            stick,
        })
    }

    /// Adds the script's presses for frame `n` (on connected ports only).
    pub fn apply(&self, n: u64, frame: &mut Frame) {
        for press in &self.presses {
            let pad = &mut frame[press.port];
            if pad.connected && (press.from..press.until).contains(&n) {
                pad.buttons |= press.buttons;
                if let Some((x, y)) = press.stick {
                    (pad.stick_x, pad.stick_y) = (x, y);
                }
            }
        }
    }
}

/// Random presses on every connected port, the same for the same seed: a way to run a lot of
/// the game's code unattended.
#[derive(Clone, Debug)]
pub struct Monkey {
    state: u64,
    from: u64,
    held: [(Pad, u32); PORTS],
}

impl Monkey {
    /// Presses from frame `from` on.
    pub fn new(seed: u64, from: u64) -> Self {
        Self {
            // xorshift needs a non-zero state.
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            from,
            held: [(Pad::IDLE, 0); PORTS],
        }
    }

    fn next(&mut self) -> u64 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }

    pub fn apply(&mut self, n: u64, frame: &mut Frame) {
        if n < self.from {
            return;
        }
        for (port, slot) in frame.iter_mut().enumerate() {
            if self.held[port].1 == 0 {
                let r = self.next();
                let mut buttons = 0;
                // A often, the other action buttons sometimes. Not START, which tends to leave
                // the game for a menu; a script can press it.
                for (bit, one_in) in [(0x8000, 3), (0x4000, 6), (0x2000, 8)] {
                    if self.next().is_multiple_of(one_in) {
                        buttons |= bit;
                    }
                }
                if r.is_multiple_of(5) {
                    buttons |= 1 << (r >> 8 & 3);
                }
                let stick = |v: u64| [0i8, 80, -80, 50][(v & 3) as usize];
                let pad = Pad {
                    connected: true,
                    buttons,
                    stick_x: stick(r >> 16),
                    stick_y: stick(r >> 20),
                };
                self.held[port] = (pad, 2 + (r >> 24 & 31) as u32);
            }
            let (pad, left) = &mut self.held[port];
            *left -= 1;
            if slot.connected {
                *slot = *pad;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> Frame {
        [Pad::IDLE; PORTS]
    }

    #[test]
    fn a_frame_survives_its_bytes() {
        let frame = [
            Pad::default(),
            Pad::IDLE,
            Pad {
                connected: true,
                buttons: 0x8421,
                stick_x: -80,
                stick_y: 127,
            },
            Pad {
                connected: true,
                buttons: 0xFFFF,
                stick_x: -128,
                stick_y: -1,
            },
        ];
        assert_eq!(frame_from_bytes(&frame_to_bytes(&frame)), frame);
    }

    #[test]
    fn a_recording_reads_back_even_cut_short() {
        let path = std::env::temp_dir().join(format!("recomp-lockstep-{}", std::process::id()));
        let frames: Vec<Frame> = (0..130u16)
            .map(|i| {
                let mut f = connected();
                f[usize::from(i % 4)].buttons = i;
                f
            })
            .collect();
        let mut recorder = Recorder::create(&path).unwrap();
        for frame in &frames {
            recorder.push(frame).unwrap();
        }
        // Everything up to the last whole second is on disk before it closes.
        let early = std::fs::read(&path).unwrap();
        assert!(read_recording(&*early).unwrap().len() >= 120);
        drop(recorder);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(read_recording(&*bytes).unwrap(), frames);
        assert_eq!(
            read_recording(&bytes[..bytes.len() - 3]).unwrap(),
            frames[..129]
        );
        assert!(read_recording(&b"RECOMPIN\x02\0\0\0\0\0\0\0"[..]).is_err());
        assert!(read_recording(&b"something else.."[..]).is_err());
    }

    #[test]
    fn a_script_presses_at_its_frames_on_its_port() {
        let script = Script::parse("10:A, 12:START@2+3,12:STICK/-5/80@2").unwrap();
        let at = |n| {
            let mut frame = connected();
            script.apply(n, &mut frame);
            frame
        };
        assert_eq!(at(9), connected());
        assert_eq!(at(10)[0].buttons, 0x8000);
        assert_eq!(at(15)[0].buttons, 0x8000);
        assert_eq!(at(16)[0].buttons, 0);
        assert_eq!((at(14)[1].buttons, at(14)[1].stick_y), (0x1000, 80));
        assert_eq!((at(15)[1].buttons, at(15)[1].stick_x), (0, -5));
        let mut unplugged = Frame::default();
        script.apply(10, &mut unplugged);
        assert_eq!(unplugged, Frame::default());
        for bad in [
            "A",
            "x:A",
            "1:Q",
            "1:A@5",
            "1:A@0",
            "1:STICK/200/0",
            "1:A+x",
        ] {
            assert!(Script::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_monkey_repeats_itself_and_leaves_empty_ports_alone() {
        let run = |seed| {
            let mut monkey = Monkey::new(seed, 5);
            (0..5000)
                .map(|n| {
                    let mut frame = connected();
                    frame[3] = Pad::default();
                    monkey.apply(n, &mut frame);
                    frame
                })
                .collect::<Vec<_>>()
        };
        let frames = run(1);
        assert_eq!(frames, run(1));
        assert_ne!(frames, run(2));
        assert!(frames[..5].iter().all(|f| f[0] == Pad::IDLE));
        assert!(frames.iter().all(|f| f[3] == Pad::default()));
        assert!(frames.iter().any(|f| f[0].buttons & 0x2000 != 0));
        assert!(frames.iter().all(|f| f[0].buttons & 0x1000 == 0));
        assert!(frames.iter().any(|f| f[1].stick_y == 80));
    }
}
