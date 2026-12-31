//! Video interface state, the VI thread and the event messages (the VI half of `events.cpp`):
//! `osViSetMode`, `osViSwapBuffer`, `osViSetEvent`, `osViSetSpecialFeatures`, `osViBlack`,
//! `osViRepeatLine`, `osViGetNextFramebuffer`, `osViGetCurrentFramebuffer`, `osSetEventMesg`,
//! and the SP, DP and SI completion messages.
//!
//! The VI thread wakes 60 times a second (times the speed multiplier). Each time it counts the
//! VIs since the start (skipping any it overslept), shows a dummy framebuffer until the game
//! starts, hands the current VI registers to the graphics thread, moves the pending VI state
//! (mode, framebuffer, flags) into the registers, and, once the game has started, sends the
//! VI message every `retrace_count` VIs and the AI message every VI.
//!
//! The graphics and RSP task threads (`super::tasks`) reach this module through
//! `sp_complete`/`dp_complete`, and the VI thread reaches them through
//! [`EventsHost::screen_update`].

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use recomp_abi::GuestMemory;

use super::{Ptr, field};
use crate::sync::lock;

/// Guest offsets of `OSViMode` fields (`type` is a byte at 3; the registers are words).
pub mod vi_mode {
    pub const CTRL: i64 = 0x04;
    pub const WIDTH: i64 = 0x08;
    pub const BURST: i64 = 0x0C;
    pub const V_SYNC: i64 = 0x10;
    pub const H_SYNC: i64 = 0x14;
    pub const LEAP: i64 = 0x18;
    pub const H_START: i64 = 0x1C;
    pub const X_SCALE: i64 = 0x20;
    /// `fldRegs[field]`, 0x14 bytes each.
    pub const FIELD: i64 = 0x28;
    pub const FIELD_SIZE: i64 = 0x14;
    pub const ORIGIN: i64 = 0x00;
    pub const Y_SCALE: i64 = 0x04;
    pub const V_START: i64 = 0x08;
    pub const V_BURST: i64 = 0x0C;
    pub const V_INTR: i64 = 0x10;
}

/// libultra's event ids, the ones with messages here.
pub const OS_EVENT_SP: u32 = 4;
pub const OS_EVENT_SI: u32 = 5;
pub const OS_EVENT_AI: u32 = 6;
pub const OS_EVENT_DP: u32 = 9;

const VI_STATE_BLACK: u32 = 0x20;
const VI_STATE_REPEATLINE: u32 = 0x40;

const VI_CTRL_TYPE_16: u32 = 0x00002;
const VI_CTRL_GAMMA_DITHER_ON: u32 = 0x00004;
const VI_CTRL_GAMMA_ON: u32 = 0x00008;
const VI_CTRL_DIVOT_ON: u32 = 0x00010;
const VI_CTRL_ANTIALIAS_MASK: u32 = 0x00300;
const VI_CTRL_ANTIALIAS_MODE_1: u32 = 0x00100;
const VI_CTRL_PIXEL_ADV_3: u32 = 0x03000;
const VI_CTRL_DITHER_FILTER_ON: u32 = 0x10000;

const OS_VI_GAMMA_ON: u32 = 0x0001;
const OS_VI_GAMMA_OFF: u32 = 0x0002;
const OS_VI_GAMMA_DITHER_ON: u32 = 0x0004;
const OS_VI_GAMMA_DITHER_OFF: u32 = 0x0008;
const OS_VI_DIVOT_ON: u32 = 0x0010;
const OS_VI_DIVOT_OFF: u32 = 0x0020;
const OS_VI_DITHER_FILTER_ON: u32 = 0x0040;
const OS_VI_DITHER_FILTER_OFF: u32 = 0x0080;

/// ultramodern's `renderer::ViRegs`, which the renderer reads each screen update.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViRegs {
    pub status: u32,
    pub origin: u32,
    pub width: u32,
    pub intr: u32,
    pub v_current_line: u32,
    pub timing: u32,
    pub v_sync: u32,
    pub h_sync: u32,
    pub leap: u32,
    pub h_start: u32,
    pub v_start: u32,
    pub v_burst: u32,
    pub x_scale: u32,
    pub y_scale: u32,
}

/// The `OSViMode` a VI state uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// None set yet. The C++ would read through a null pointer; here every register reads 0.
    #[default]
    None,
    /// The game's, read from guest memory each time it is used.
    Guest(Ptr),
    /// The NTSC LPN1 mode shown before the game starts (`dummy_mode`).
    Dummy,
}

/// The dummy mode's common registers, by `vi_mode` offset, and its field registers.
const DUMMY_COMMON: [(i64, u32); 8] = [
    (
        vi_mode::CTRL,
        VI_CTRL_TYPE_16
            | VI_CTRL_GAMMA_DITHER_ON
            | VI_CTRL_GAMMA_ON
            | VI_CTRL_DIVOT_ON
            | VI_CTRL_ANTIALIAS_MODE_1
            | VI_CTRL_PIXEL_ADV_3,
    ),
    (vi_mode::WIDTH, 0x140),
    (vi_mode::BURST, 0x03E5_2239),
    (vi_mode::V_SYNC, 0x20D),
    (vi_mode::H_SYNC, 0xC15),
    (vi_mode::LEAP, 0x0C15_0C15),
    (vi_mode::H_START, 0x006C_02EC),
    (vi_mode::X_SCALE, 0x200),
];
const DUMMY_FIELD: [(i64, u32); 5] = [
    (vi_mode::ORIGIN, 0x280),
    (vi_mode::Y_SCALE, 0x400),
    (vi_mode::V_START, 0x0025_01FF),
    (vi_mode::V_BURST, 0x000E_0204),
    (vi_mode::V_INTR, 0x2),
];

impl Mode {
    fn common(self, mem: &GuestMemory, offset: i64) -> u32 {
        match self {
            Mode::None => 0,
            Mode::Guest(mode) => mem.read_u32(field(mode, offset)),
            Mode::Dummy => DUMMY_COMMON
                .iter()
                .find(|(o, _)| *o == offset)
                .map_or(0, |(_, v)| *v),
        }
    }

    fn field(self, mem: &GuestMemory, field_index: usize, offset: i64) -> u32 {
        match self {
            Mode::None => 0,
            Mode::Guest(mode) => mem.read_u32(field(
                mode,
                vi_mode::FIELD + vi_mode::FIELD_SIZE * field_index as i64 + offset,
            )),
            Mode::Dummy => DUMMY_FIELD
                .iter()
                .find(|(o, _)| *o == offset)
                .map_or(0, |(_, v)| *v),
        }
    }
}

/// One VI state (`ViState`): the current one, shown, and the next, which the game changes.
#[derive(Clone, Copy, Debug)]
struct ViState {
    mode: Mode,
    framebuffer: Ptr,
    mq: Ptr,
    msg: i32,
    state: u32,
    control: u32,
    retrace_count: i32,
}

impl ViState {
    const INITIAL: Self = Self {
        mode: Mode::None,
        framebuffer: 0,
        mq: 0,
        msg: 0,
        state: 0,
        control: 0,
        retrace_count: 1,
    };
}

/// A message queue and the message an event sends to it.
#[derive(Clone, Copy, Debug, Default)]
struct EventMesg {
    mq: Ptr,
    msg: i32,
}

/// The audio interface, timed by the video interrupts so that every machine agrees on it. Its
/// event goes out each time it could take another buffer, which is once per buffer's length of
/// playing, so a game that makes a buffer for each event makes as much sound as is played. The
/// event is due at the VI after it would have come; the game needn't know.
#[derive(Clone, Copy, Debug)]
struct Ai {
    /// Frames per second (`osAiSetFrequency`); 0 until set.
    rate: u32,
    /// The length of the last buffer queued, in frames; 0 until one is.
    buffer: u32,
    /// Playing done since the last event, in 60ths of a frame: each VI adds `rate`.
    played: u64,
}

impl Ai {
    const fn new() -> Self {
        Self {
            rate: 0,
            buffer: 0,
            played: 0,
        }
    }

    /// One VI: how many AI events it brings. Until the game has set a rate and queued a buffer,
    /// one, as every VI did before.
    fn vi(&mut self) -> u64 {
        if self.rate == 0 || self.buffer == 0 {
            return 1;
        }
        let per_event = 60 * u64::from(self.buffer);
        self.played += u64::from(self.rate);
        let events = self.played / per_event;
        self.played %= per_event;
        events
    }

    fn save(self) -> [u64; 3] {
        [u64::from(self.rate), u64::from(self.buffer), self.played]
    }

    fn load(next: &mut impl FnMut() -> Option<u64>) -> Option<Self> {
        Some(Self {
            rate: u32::try_from(next()?).ok()?,
            buffer: u32::try_from(next()?).ok()?,
            played: next()?,
        })
    }
}

/// Everything `events_context.message_mutex` guards.
#[derive(Clone)]
struct State {
    cur: usize,
    states: [ViState; 2],
    /// The VI registers as of the last VI.
    regs: ViRegs,
    sp: EventMesg,
    dp: EventMesg,
    ai: EventMesg,
    si: EventMesg,
    /// VIs until the next VI message.
    remaining_retraces: i32,
    ai_playback: Ai,
}

/// The only field ever shown: the C++'s `field` is never changed from 0.
const FIELD: usize = 0;

impl State {
    fn next(&mut self) -> &mut ViState {
        &mut self.states[self.cur ^ 1]
    }

    /// `update_vi`: the next state's mode, framebuffer and flags become the VI registers, and
    /// the next state becomes current (and is copied, so the game edits from there).
    fn update_vi(&mut self, mem: &GuestMemory) {
        let next = *self.next();
        let mode = next.mode;
        let framebuffer = virtual_to_physical(next.framebuffer);
        let mut origin = framebuffer.wrapping_add(mode.field(mem, FIELD, vi_mode::ORIGIN));
        let mut h_start = mode.common(mem, vi_mode::H_START);
        if next.state & VI_STATE_BLACK != 0 {
            h_start = 0;
        }
        let mut y_scale = mode.field(mem, FIELD, vi_mode::Y_SCALE);
        if next.state & VI_STATE_REPEATLINE != 0 {
            y_scale = 0;
            origin = framebuffer;
        }
        let regs = &mut self.regs;
        regs.origin = origin;
        regs.width = mode.common(mem, vi_mode::WIDTH);
        regs.timing = mode.common(mem, vi_mode::BURST);
        regs.v_sync = mode.common(mem, vi_mode::V_SYNC);
        regs.h_sync = mode.common(mem, vi_mode::H_SYNC);
        regs.leap = mode.common(mem, vi_mode::LEAP);
        regs.h_start = h_start;
        regs.v_start = mode.field(mem, FIELD, vi_mode::V_START);
        regs.v_burst = mode.field(mem, FIELD, vi_mode::V_BURST);
        regs.intr = mode.field(mem, FIELD, vi_mode::V_INTR);
        regs.x_scale = mode.common(mem, vi_mode::X_SCALE);
        regs.y_scale = y_scale;
        regs.status = next.control;

        self.cur ^= 1;
        self.states[self.cur ^ 1] = self.states[self.cur];
    }

    /// `set_dummy_vi`: a blank 320x240 framebuffer, alternating between two, before the game
    /// starts.
    fn set_dummy_vi(&mut self, odd: bool) {
        let next = self.next();
        next.mode = Mode::Dummy;
        next.framebuffer = 0x8070_0000_u32 as i32 + if odd { 0x25800 } else { 0 };
    }
}

/// `osVirtualToPhysical` (`misc_ultra.cpp`): KSEG0 and KSEG1 addresses lose their segment;
/// anything else is returned as it is.
pub fn virtual_to_physical(addr: Ptr) -> u32 {
    let addr = addr as u32;
    if (0x8000_0000..0xC000_0000).contains(&addr) {
        addr & 0x1FFF_FFFF
    } else {
        addr
    }
}

/// What the VI thread and the completion messages need from the rest of the runtime.
pub trait EventsHost: Sync {
    /// Time since the clock started.
    fn since_start(&self) -> Duration;
    /// Sleeps until `since_start()` reaches `target`.
    fn sleep_until(&self, target: Duration);
    fn speed_multiplier(&self) -> u32;
    /// Whether the game is shutting down (the VI thread then ends).
    fn exited(&self) -> bool;
    /// Whether the game has been started (before that, the VI shows a dummy framebuffer and
    /// sends no messages).
    fn game_started(&self) -> bool;
    /// Whether the game has just been started in lockstep mode, which ends the VI thread.
    fn game_takes_over(&self) -> bool {
        false
    }
    /// Hands the VI registers to the graphics thread for a screen update.
    fn screen_update(&self, regs: &ViRegs);
    /// The game's per-VI callback (`events::callbacks_t::vi_callback`), if any.
    fn vi_callback(&self);
    /// `osSendMesg(mq, msg, OS_MESG_NOBLOCK)`: -1 if the queue was full.
    fn send_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: i32) -> i32;
}

/// The VI and event state, and the VI count (`total_vis`, which librecomp's `wait_one_frame`
/// polls).
pub struct Events<H> {
    host: H,
    state: Mutex<State>,
    total_vis: &'static AtomicU64,
}

impl Mode {
    fn save(self) -> [u64; 2] {
        match self {
            Mode::None => [0, 0],
            Mode::Guest(mode) => [1, u64::from(mode as u32)],
            Mode::Dummy => [2, 0],
        }
    }

    fn load(kind: u64, mode: u64) -> Option<Self> {
        match kind {
            0 => Some(Mode::None),
            1 => Some(Mode::Guest(mode as u32 as i32)),
            2 => Some(Mode::Dummy),
            _ => None,
        }
    }
}

impl State {
    /// Everything the game can notice, as words. (The registers aren't: only the screen shows
    /// them, and the next VI sets them again.)
    fn save(&self) -> Vec<u64> {
        let word = |v: i32| u64::from(v as u32);
        let mut out = vec![self.cur as u64, word(self.remaining_retraces)];
        for s in &self.states {
            out.extend(s.mode.save());
            out.extend([s.framebuffer, s.mq, s.msg, s.retrace_count].map(word));
            out.extend([s.state, s.control].map(u64::from));
        }
        for e in [self.sp, self.dp, self.ai, self.si] {
            out.extend([e.mq, e.msg].map(word));
        }
        out.extend(self.ai_playback.save());
        out
    }

    fn load(&mut self, words: &[u64]) -> Option<()> {
        let mut words = words.iter().copied();
        let mut next = || words.next();
        let int = |v: Option<u64>| v.map(|v| v as u32 as i32);
        self.cur = next().filter(|&cur| cur < 2)? as usize;
        self.remaining_retraces = int(next())?;
        for s in &mut self.states {
            *s = ViState {
                mode: Mode::load(next()?, next()?)?,
                framebuffer: int(next())?,
                mq: int(next())?,
                msg: int(next())?,
                retrace_count: int(next())?,
                state: next()? as u32,
                control: next()? as u32,
            };
        }
        for e in [&mut self.sp, &mut self.dp, &mut self.ai, &mut self.si] {
            *e = EventMesg {
                mq: int(next())?,
                msg: int(next())?,
            };
        }
        self.ai_playback = Ai::load(&mut next)?;
        words.next().is_none().then_some(())
    }
}

impl<H: EventsHost> Events<H> {
    /// The state as words, for [`Events::restore`].
    pub fn save(&self) -> Vec<u64> {
        lock(&self.state).save()
    }

    /// Checks saved words, and returns what puts them in place.
    pub fn restore(&self, words: &[u64]) -> Option<impl FnOnce() + '_> {
        let mut state = lock(&self.state).clone();
        state.load(words)?;
        Some(move || *lock(&self.state) = state)
    }

    pub const fn new(host: H, total_vis: &'static AtomicU64) -> Self {
        Self {
            host,
            state: Mutex::new(State {
                cur: 0,
                states: [ViState::INITIAL; 2],
                regs: ViRegs {
                    status: 0,
                    origin: 0,
                    width: 0,
                    intr: 0,
                    v_current_line: 0,
                    timing: 0,
                    v_sync: 0,
                    h_sync: 0,
                    leap: 0,
                    h_start: 0,
                    v_start: 0,
                    v_burst: 0,
                    x_scale: 0,
                    y_scale: 0,
                },
                sp: EventMesg { mq: 0, msg: 0 },
                dp: EventMesg { mq: 0, msg: 0 },
                ai: EventMesg { mq: 0, msg: 0 },
                si: EventMesg { mq: 0, msg: 0 },
                remaining_retraces: 1,
                ai_playback: Ai::new(),
            }),
            total_vis,
        }
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn total_vis(&self) -> u64 {
        self.total_vis.load(Ordering::Relaxed)
    }

    /// `osSetEventMesg(event, mq, msg)`, for the SP, DP, AI and SI events; others are ignored.
    pub fn set_event_mesg(&self, event: u32, mq: Ptr, msg: i32) {
        let mut state = lock(&self.state);
        let mesg = EventMesg { mq, msg };
        match event {
            OS_EVENT_SP => state.sp = mesg,
            OS_EVENT_DP => state.dp = mesg,
            OS_EVENT_AI => state.ai = mesg,
            OS_EVENT_SI => state.si = mesg,
            _ => {}
        }
    }

    /// `osAiSetFrequency(rate)`.
    pub fn ai_set_frequency(&self, rate: u32) {
        lock(&self.state).ai_playback.rate = rate;
    }

    /// `osAiSetNextBuffer` of `frames` stereo frames.
    pub fn ai_queue(&self, frames: u32) {
        lock(&self.state).ai_playback.buffer = frames;
    }

    /// `osViSetEvent(mq, msg, retrace_count)`.
    pub fn vi_set_event(&self, mq: Ptr, msg: i32, retrace_count: u32) {
        let mut state = lock(&self.state);
        let next = state.next();
        next.mq = mq;
        next.msg = msg;
        next.retrace_count = retrace_count as i32;
    }

    /// `osViSwapBuffer(framebuffer)`.
    pub fn vi_swap_buffer(&self, framebuffer: Ptr) {
        lock(&self.state).next().framebuffer = framebuffer;
    }

    /// `osViSetMode(mode)`.
    pub fn vi_set_mode(&self, mem: &GuestMemory, mode: Ptr) {
        let mut state = lock(&self.state);
        let next = state.next();
        next.mode = Mode::Guest(mode);
        next.control = next.mode.common(mem, vi_mode::CTRL);
    }

    /// `osViSetSpecialFeatures(func)`.
    pub fn vi_set_special_features(&self, mem: &GuestMemory, func: u32) {
        let mut state = lock(&self.state);
        let next = state.next();
        let mut control = next.control;
        let mut flag = |on: u32, off: u32, bit: u32| {
            if func & on != 0 {
                control |= bit;
            }
            if func & off != 0 {
                control &= !bit;
            }
        };
        flag(OS_VI_GAMMA_ON, OS_VI_GAMMA_OFF, VI_CTRL_GAMMA_ON);
        flag(
            OS_VI_GAMMA_DITHER_ON,
            OS_VI_GAMMA_DITHER_OFF,
            VI_CTRL_GAMMA_DITHER_ON,
        );
        flag(OS_VI_DIVOT_ON, OS_VI_DIVOT_OFF, VI_CTRL_DIVOT_ON);
        if func & OS_VI_DITHER_FILTER_ON != 0 {
            control |= VI_CTRL_DITHER_FILTER_ON;
            control &= !VI_CTRL_ANTIALIAS_MASK;
        }
        if func & OS_VI_DITHER_FILTER_OFF != 0 {
            control &= !VI_CTRL_DITHER_FILTER_ON;
            control |= next.mode.common(mem, vi_mode::CTRL) & VI_CTRL_ANTIALIAS_MASK;
        }
        next.control = control;
    }

    /// `osViBlack(active)`.
    pub fn vi_black(&self, active: u8) {
        self.set_state_flag(VI_STATE_BLACK, active != 0);
    }

    /// `osViRepeatLine(active)`.
    pub fn vi_repeat_line(&self, active: u8) {
        self.set_state_flag(VI_STATE_REPEATLINE, active != 0);
    }

    fn set_state_flag(&self, flag: u32, on: bool) {
        let mut state = lock(&self.state);
        let next = state.next();
        if on {
            next.state |= flag;
        } else {
            next.state &= !flag;
        }
    }

    /// `osViGetNextFramebuffer`.
    pub fn vi_next_framebuffer(&self) -> Ptr {
        let mut state = lock(&self.state);
        state.next().framebuffer
    }

    /// `osViGetCurrentFramebuffer`.
    pub fn vi_current_framebuffer(&self) -> Ptr {
        let state = lock(&self.state);
        state.states[state.cur].framebuffer
    }

    /// The RSP finished a task (`sp_complete`, from the graphics or RSP task thread).
    pub fn sp_complete(&self, mem: &GuestMemory) {
        let state = lock(&self.state);
        self.host.send_mesg(mem, state.sp.mq, state.sp.msg);
    }

    /// The RDP finished a display list (`dp_complete`, from the graphics thread).
    pub fn dp_complete(&self, mem: &GuestMemory) {
        let state = lock(&self.state);
        self.host.send_mesg(mem, state.dp.mq, state.dp.msg);
    }

    /// `send_si_message`, from a game thread after a controller read. The C++ doesn't take the
    /// lock to send, and a game thread's send can switch threads, so it is only held to read.
    pub fn send_si_message(&self, mem: &GuestMemory) {
        let si = lock(&self.state).si;
        self.host.send_mesg(mem, si.mq, si.msg);
    }

    /// The VI thread (`vi_thread_func`), until the game exits.
    pub fn run_vi_thread(&self, mem: &GuestMemory) {
        let mut odd = false;
        while !self.host.exited() {
            // The next VI, from the count since the start rather than by adding 1/60 s, which
            // would drift. (The speed is read again after the sleep, as the C++ does.)
            let speed = u64::from(self.host.speed_multiplier());
            let total_vis = self.total_vis.load(Ordering::Relaxed);
            let mut next = Duration::from_micros(total_vis.wrapping_mul(1_000_000) / (60 * speed));
            // More than a second away (two, as the C++ rounds down) means the clock jumped:
            // don't wait.
            let now = self.host.since_start();
            if next > now && (next - now).as_secs() > 1 {
                next = now;
            }
            self.host.sleep_until(next);
            let elapsed = self.host.since_start().as_nanos() as i64;
            let speed = i64::from(self.host.speed_multiplier());
            let total_vis = (elapsed.wrapping_mul(60 * speed) / 1_000_000_000) as u64 + 1;
            self.total_vis.store(total_vis, Ordering::Relaxed);

            let started = self.host.game_started();
            let mut state = lock(&self.state);
            if !started {
                state.set_dummy_vi(odd);
                odd = !odd;
            }
            // The registers as they were, then the next state: the screen update shows the
            // frame whose scanout just finished.
            self.host.screen_update(&state.regs);
            state.update_vi(mem);
            if started {
                self.send_vi_messages(mem, &mut state);
            }
            drop(state);

            self.host.vi_callback();
            // In lockstep mode the game's own threads run the VIs from here on.
            if self.host.game_takes_over() {
                self.total_vis.store(0, Ordering::Relaxed);
                return;
            }
        }
    }

    /// One VI of a started game, on a virtual clock (lockstep mode): the `n`th.
    pub fn game_vi(&self, mem: &GuestMemory, n: u64) {
        self.total_vis.store(n + 1, Ordering::Relaxed);
        let mut state = lock(&self.state);
        self.host.screen_update(&state.regs);
        state.update_vi(mem);
        self.send_vi_messages(mem, &mut state);
        drop(state);
        self.host.vi_callback();
    }

    fn send_vi_messages(&self, mem: &GuestMemory, state: &mut State) {
        state.remaining_retraces = state.remaining_retraces.wrapping_sub(1);
        let cur = state.states[state.cur];
        if state.remaining_retraces == 0 {
            if cur.mq != 0 {
                self.host.send_mesg(mem, cur.mq, cur.msg);
            }
            state.remaining_retraces = cur.retrace_count;
        }
        for _ in 0..state.ai_playback.vi() {
            if state.ai.mq != 0 {
                self.host.send_mesg(mem, state.ai.mq, state.ai.msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_ai_event_a_vi_until_there_is_a_rate_and_a_buffer() {
        let mut ai = Ai::new();
        assert_eq!(ai.vi(), 1);
        ai.rate = 22050;
        assert_eq!(ai.vi(), 1);
        ai.rate = 0;
        ai.buffer = 192;
        assert_eq!(ai.vi(), 1);
    }

    #[test]
    fn ai_events_come_as_buffers_are_played() {
        let mut ai = Ai::new();
        ai.rate = 22050;
        ai.buffer = 192;
        let counts: Vec<u64> = (0..600).map(|_| ai.vi()).collect();
        // Ten seconds of 192-frame buffers, at 22,050 frames a second.
        assert_eq!(counts.iter().sum::<u64>(), 22050 * 10 / 192);
        assert!(counts.iter().all(|&n| n == 1 || n == 2), "{counts:?}");
    }

    #[test]
    fn the_ai_is_saved() {
        let mut ai = Ai::new();
        ai.rate = 32000;
        ai.buffer = 400;
        ai.vi();
        let words = ai.save();
        let mut next = words
            .iter()
            .copied()
            .map(Some)
            .chain(std::iter::repeat(None));
        let back = Ai::load(&mut || next.next().flatten()).expect("loads");
        assert_eq!(
            (back.rate, back.buffer, back.played),
            (ai.rate, ai.buffer, ai.played)
        );
        let mut short = words[..2].iter().copied();
        assert!(Ai::load(&mut || short.next()).is_none());
    }
}
