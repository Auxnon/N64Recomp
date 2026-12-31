//! libultra's threads, messages, events, time, video, sound and RSP calls, as recompiled code
//! makes them: arguments in the guest's registers and on its stack (librecomp's
//! `ultra_translation.cpp`, `ai.cpp`, `dp.cpp`, `sp.cpp` and `vi.cpp`).
//!
//! Results go into `$v0` just as the C++ put them, some zero-extended where a real N64 would
//! sign-extend: saved games, and what online players compare, include the registers.

use std::sync::atomic::{AtomicU32, Ordering};

use recomp_abi::{Gpr, RecompContext, recomp_export, reg};

use super::machine;
use crate::cxx::events::EVENTS;
use crate::cxx::lockstep::LOCKSTEP;
use crate::cxx::sched::SCHEDULER;
use crate::cxx::tasks::recomp_rs_submit_rsp_task;
use crate::cxx::timer;
use crate::sched::create_mesg_queue;
use crate::sched::events::virtual_to_physical;

/// The sound's frames per second.
static AUDIO_RATE: AtomicU32 = AtomicU32::new(48000);

pub fn set_audio_rate(rate: u32) {
    AUDIO_RATE.store(rate, Ordering::Relaxed);
    machine::set_audio_rate(rate);
}

/// A 32-bit result, sign-extended.
fn signed(value: i32) -> Gpr {
    i64::from(value) as Gpr
}

/// A 64-bit argument in two registers, the upper half first.
fn pair(ctx: &RecompContext, upper: usize) -> u64 {
    ctx.r[upper] << 32 | (ctx.r[upper + 1] & 0xFFFF_FFFF)
}

/// The CPU's counter (46.875 MHz), as `osGetCount` returns it.
pub fn count() -> u32 {
    timer::osGetCount()
}

// Threads and messages.
recomp_export! {
    fn osInitialize_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn __osInitialize_common_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    /// `void osCreateThread(OSThread*, OSId, void (*entry)(void*), void* arg, void* sp, OSPri)`
    fn osCreateThread_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let [t, id, entry, arg] = [0, 1, 2, 3].map(|n| ctx.arg_i32(n));
        let stack = ctx.r[reg::SP];
        let sp = mem.read_i32(stack.wrapping_add(0x10));
        let pri = mem.read_i32(stack.wrapping_add(0x14));
        SCHEDULER.create_thread(*mem, t, id, entry, arg, sp, pri);
    }

    fn osStartThread_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        SCHEDULER.start_thread(mem, ctx.arg_i32(0));
    }

    fn osStopThread_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        SCHEDULER.stop_thread(mem, ctx.arg_i32(0));
    }

    fn osDestroyThread_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        SCHEDULER.destroy_thread(mem, ctx.arg_i32(0));
    }

    fn osYieldThread_recomp(mem: &GuestMemory, _ctx: &mut RecompContext) {
        SCHEDULER.yield_thread(mem);
    }

    fn osSetThreadPri_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        SCHEDULER.set_thread_pri(mem, ctx.arg_i32(0), ctx.arg_i32(1));
    }

    fn osGetThreadPri_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = signed(SCHEDULER.get_thread_pri(mem, ctx.arg_i32(0)));
    }

    fn osGetThreadId_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = signed(SCHEDULER.get_thread_id(mem, ctx.arg_i32(0)));
    }

    fn osCreateMesgQueue_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        create_mesg_queue(mem, ctx.arg_i32(0), ctx.arg_i32(1), ctx.arg_i32(2));
    }

    fn osRecvMesg_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let result = SCHEDULER.recv_mesg(mem, ctx.arg_i32(0), ctx.arg_i32(1), ctx.arg_i32(2));
        ctx.r[reg::V0] = signed(result);
    }

    fn osSendMesg_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let result = SCHEDULER.send_mesg(mem, ctx.arg_i32(0), ctx.arg_i32(1), ctx.arg_i32(2));
        ctx.r[reg::V0] = signed(result);
    }

    fn osJamMesg_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let result = SCHEDULER.jam_mesg(mem, ctx.arg_i32(0), ctx.arg_i32(1), ctx.arg_i32(2));
        ctx.r[reg::V0] = signed(result);
    }

    fn osSetEventMesg_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.set_event_mesg(ctx.arg_u32(0), ctx.arg_i32(1), ctx.arg_i32(2));
    }
}

// Time.
recomp_export! {
    fn osGetCount_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = count().into();
    }

    fn osSetCount_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        timer::osSetCount(ctx.arg_u32(0));
    }

    fn osGetTime_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.set_return_u64(timer::osGetTime());
    }

    fn osSetTime_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        timer::osSetTime(pair(ctx, reg::A0));
    }

    /// `int osSetTimer(OSTimer*, OSTime countdown, OSTime interval, OSMesgQueue*, OSMesg)`. The
    /// countdown is in `$a2` and `$a3`, as 64-bit arguments start at an even register.
    fn osSetTimer_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let stack = ctx.r[reg::SP];
        let countdown = pair(ctx, reg::A2);
        let interval = mem.read_u64(stack.wrapping_add(0x10));
        let mq = mem.read_i32(stack.wrapping_add(0x18));
        let msg = mem.read_i32(stack.wrapping_add(0x1C));
        let result = timer::osSetTimer(mem.as_ptr(), ctx.arg_i32(0), countdown, interval, mq, msg);
        ctx.r[reg::V0] = signed(result);
    }

    fn osStopTimer_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = signed(timer::osStopTimer(mem.as_ptr(), ctx.arg_i32(0)));
    }
}

// The CPU. There are no caches to write back, and game threads never interrupt each other.
recomp_export! {
    fn osVirtualToPhysical_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = virtual_to_physical(ctx.arg_i32(0)).into();
    }

    fn osInvalDCache_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osInvalICache_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osWritebackDCache_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osWritebackDCacheAll_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osSetIntMask_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn __osDisableInt_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn __osRestoreInt_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn __osSetFpcCsr_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = 0;
    }
}

// Video.
recomp_export! {
    fn osCreateViManager_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osViSetEvent_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.vi_set_event(ctx.arg_i32(0), ctx.arg_i32(1), ctx.arg_u32(2));
    }

    fn osViSetMode_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.vi_set_mode(mem, ctx.arg_i32(0));
    }

    fn osViSetSpecialFeatures_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.vi_set_special_features(mem, ctx.arg_u32(0));
    }

    fn osViBlack_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.vi_black(ctx.arg_u32(0) as u8);
    }

    fn osViRepeatLine_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.vi_repeat_line(ctx.arg_u32(0) as u8);
    }

    /// Scaling the picture isn't supported, as in the C++.
    fn osViSetXScale_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osViSetYScale_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osViSwapBuffer_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        EVENTS.vi_swap_buffer(ctx.arg_i32(0));
    }

    fn osViGetCurrentFramebuffer_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = signed(EVENTS.vi_current_framebuffer());
    }

    fn osViGetNextFramebuffer_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = signed(EVENTS.vi_next_framebuffer());
    }
}

/// With `RECOMP_AUDIO_DUMP=<file>`, every buffer the game plays is appended to that file as raw
/// 16-bit little-endian stereo, at the rate the game set (`RECOMP_AUDIO_DUMP` tells it on stderr).
fn dump_audio(samples: &[i16]) {
    use std::io::Write;
    use std::sync::{Mutex, OnceLock};
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = std::env::var_os("RECOMP_AUDIO_DUMP")?;
        let file = std::fs::File::create(&path).expect("RECOMP_AUDIO_DUMP: create the file");
        Some(Mutex::new(file))
    });
    if let Some(file) = file {
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut file = file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        file.write_all(&bytes).expect("RECOMP_AUDIO_DUMP: write");
    }
}

/// How much less sound `osAiGetLength` reports than there is, in 60ths of a second, so that the
/// game makes more in time even if this machine is a little late.
const AUDIO_AHEAD: f32 = 0.5;

// Sound. What it reports isn't on lockstep mode's clock: an online game that asks how much sound
// is left would drift apart.
recomp_export! {
    /// `s32 osAiSetFrequency(u32 frequency)`
    fn osAiSetFrequency_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        let rate = ctx.arg_u32(0);
        if std::env::var_os("RECOMP_AUDIO_DUMP").is_some() {
            eprintln!("RECOMP_AUDIO_DUMP: osAiSetFrequency({rate})");
        }
        ctx.r[reg::V0] = rate.into();
        set_audio_rate(rate);
        EVENTS.ai_set_frequency(rate);
    }

    /// `s32 osAiSetNextBuffer(void* samples, u32 bytes)`: 16-bit samples, left and right in turn.
    fn osAiSetNextBuffer_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let address = signed(ctx.arg_i32(0));
        let frames = u64::from(ctx.arg_u32(1) / 4);
        let samples: Vec<i16> = (0..2 * frames)
            .map(|n| mem.read_i16(address.wrapping_add(2 * n)))
            .collect();
        EVENTS.ai_queue(frames as u32);
        if LOCKSTEP.plays_sound() {
            machine::queue_audio(&samples);
        }
        dump_audio(&samples);
        ctx.r[reg::V0] = 0;
    }

    /// `u32 osAiGetLength(void)`: the bytes still to be played.
    fn osAiGetLength_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        let queued = 4 * machine::queued_audio_frames() as u32;
        let per_vi = AUDIO_RATE.load(Ordering::Relaxed) / 60;
        let ahead = (AUDIO_AHEAD * 2.0 * per_vi as f32) as u32;
        ctx.r[reg::V0] = queued.saturating_sub(ahead).into();
    }

    /// Never busy or full.
    fn osAiGetStatus_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = 0;
    }
}

// The RSP. Tasks can't be stopped halfway, so requests to yield are ignored, as if each task had
// been done just before.
recomp_export! {
    fn osSpTaskLoad_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osSpTaskStartGo_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        recomp_rs_submit_rsp_task(mem.as_ptr(), ctx.arg_i32(0));
    }

    fn osSpTaskYield_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osSpTaskYielded_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = 0;
    }

    fn __osSpSetPc_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}
}

/// `DPC_STATUS`: the RDP is ready for a buffer.
const RDP_BUFFER_READY: u32 = 1 << 7;

static RDP_STATUS: AtomicU32 = AtomicU32::new(RDP_BUFFER_READY);

/// The status register after a write of `flags`: for each of the first three bits (XBUS, freeze
/// and flush), one flag to clear it and one to set it. Both together do nothing.
pub fn rdp_status_after(status: u32, flags: u32) -> u32 {
    (0..3).fold(status, |status, bit| match flags >> (2 * bit) & 3 {
        1 => status & !(1 << bit),
        2 => status | 1 << bit,
        _ => status,
    })
}

// The RDP. The renderer draws whole display lists, so only the status is kept.
recomp_export! {
    fn osDpSetNextBuffer_recomp(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn osDpGetStatus_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.r[reg::V0] = RDP_STATUS.load(Ordering::Relaxed).into();
    }

    fn osDpSetStatus_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        let status = rdp_status_after(RDP_STATUS.load(Ordering::Relaxed), ctx.arg_u32(0));
        RDP_STATUS.store(status, Ordering::Relaxed);
    }
}
