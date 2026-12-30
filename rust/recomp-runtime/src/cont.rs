//! Controllers and rumble (librecomp's `cont.cpp` and ultramodern's `input.cpp`): the game's
//! `osCont*` and `osMotor*` calls, answered from the game's input callbacks
//! (`ultramodern::input::callbacks_t`, still C++, reached through `crate::cxx`).
//!
//! The behavior is the C++'s, with two fixes that make it libultra's (docs/rust-port-plan.md,
//! step 5a): the connected-controller bit pattern has every connected port's bit (the C++
//! keeps only the last), and every channel read gets its `err_no`, a pad that doesn't answer
//! included (the C++ leaves that pad's old guest data). Channels not read (fewer than four
//! set with `osContSetCh`) are left alone, where the C++ copies uninitialized stack memory.

use std::sync::atomic::{AtomicU8, Ordering};

use recomp_abi::{Gpr, recomp_export};

use crate::cxx::{self, Device, Pak};

/// libultra's `MAXCONTROLLERS`.
pub const MAX_CONTROLLERS: u8 = 4;

/// `CHNL_ERR_NORESP >> 4`.
pub const CONT_NO_RESPONSE_ERROR: u8 = 0x8;

const CONT_TYPE_NORMAL: u16 = 0x0005;

/// Channels the game reads (`max_controllers`): 0 until `osContInit`.
pub(crate) static MAX_CONTROLLERS_SET: AtomicU8 = AtomicU8::new(0);

fn max_controllers() -> u8 {
    MAX_CONTROLLERS_SET.load(Ordering::Relaxed)
}

/// A guest address `offset` bytes past `ptr`, as the C++'s `MEM_*` macros form it from a
/// `PTR()` argument.
fn at(ptr: i32, offset: i64) -> Gpr {
    (i64::from(ptr) + offset) as Gpr
}

/// `OSContPad` as the read data returns it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    pub button: u16,
    pub stick_x: i8,
    pub stick_y: i8,
    pub err_no: u8,
}

/// The controller's input for this frame, in lockstep mode.
#[cfg(feature = "scheduler")]
fn lockstep_pad(controller: u8) -> Option<recomp_lockstep::input::Pad> {
    cxx::lockstep::LOCKSTEP
        .pads()
        .map(|pads| pads[usize::from(controller)])
}

#[cfg(not(feature = "scheduler"))]
fn lockstep_pad(_controller: u8) -> Option<recomp_lockstep::input::Pad> {
    None
}

/// What is plugged into the port. In lockstep mode, controllers have no paks: what is in one
/// player's isn't there for the others.
fn device_info(controller: u8) -> (Device, Pak) {
    match lockstep_pad(controller) {
        Some(pad) if pad.connected => (Device::Controller, Pak::None),
        Some(_) => (Device::None, Pak::None),
        None => cxx::input_device_info(controller.into()),
    }
}

/// `__osContGetInitData`: one `OSContStatus` (4 bytes: type, status, err_no) per channel, and
/// the bit pattern of connected ports.
fn get_init_data(mem: &recomp_abi::GuestMemory, data: i32) -> u8 {
    let mut pattern = 0;
    for controller in 0..max_controllers() {
        let (device, pak) = device_info(controller);
        let status = at(data, 4 * i64::from(controller));
        if device == Device::None {
            // libultra doesn't write the type or status of an absent controller.
            mem.write_u8(status + 3, CONT_NO_RESPONSE_ERROR);
        } else {
            mem.write_u16(status, CONT_TYPE_NORMAL);
            mem.write_u8(status + 2, u8::from(pak != Pak::None));
            mem.write_u8(status + 3, 0);
            pattern |= 1 << controller;
        }
    }
    pattern
}

/// `osContGetReadData`'s C++ half: a pad per channel read, `None` for those not read.
fn read_pads() -> [Option<Pad>; MAX_CONTROLLERS as usize] {
    let mut pads = [None; MAX_CONTROLLERS as usize];
    for controller in 0..max_controllers() {
        if let Some(pad) = lockstep_pad(controller) {
            pads[usize::from(controller)] = Some(Pad {
                button: pad.buttons,
                stick_x: pad.stick_x,
                stick_y: pad.stick_y,
                err_no: if pad.connected {
                    0
                } else {
                    CONT_NO_RESPONSE_ERROR
                },
            });
            continue;
        }
        pads[usize::from(controller)] = Some(match cxx::input_get(controller.into()) {
            Some((button, x, y)) => Pad {
                button,
                stick_x: (127.0 * x) as i8,
                stick_y: (127.0 * y) as i8,
                err_no: 0,
            },
            None => Pad {
                err_no: CONT_NO_RESPONSE_ERROR,
                ..Pad::default()
            },
        });
    }
    pads
}

/// `OSPfs::channel`.
const PFS_CHANNEL: i64 = 0x08;

fn motor_access(mem: &recomp_abi::GuestMemory, pfs: i32, on: bool) -> i32 {
    cxx::input_set_rumble(mem.read_u32(at(pfs, PFS_CHANNEL)) as i32, on);
    0
}

recomp_export! {
    /// Polls are no longer tagged with frame ids (a TODO in the C++).
    fn recomp_set_current_frame_poll_id(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    /// `measure_input_latency`, whose report is compiled out in the C++.
    fn recomp_measure_latency(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    /// `s32 osContInit(OSMesgQueue*, u8* bitpattern, OSContStatus* data)`.
    fn osContInit_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let bitpattern = ctx.arg_i32(1);
        let data = ctx.arg_i32(2);
        MAX_CONTROLLERS_SET.store(MAX_CONTROLLERS, Ordering::Relaxed);
        let pattern = get_init_data(mem, data);
        mem.write_u8(at(bitpattern, 0), pattern);
        ctx.set_return_i32(0);
    }

    /// `s32 osContReset(OSMesgQueue*, OSContStatus*)`: only an assert in the C++, compiled
    /// out in release builds.
    fn osContReset_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        ctx.set_return_i32(0);
    }

    /// `s32 osContStartReadData(OSMesgQueue*)`: polls the input and sends the SI message.
    fn osContStartReadData_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        if lockstep_pad(0).is_none() {
            cxx::input_poll();
        }
        cxx::send_si_message(mem);
        ctx.set_return_i32(0);
    }

    /// `void osContGetReadData(OSContPad* data)`: 6 bytes per channel (button, stick x and y,
    /// err_no). As libultra: each channel read gets its `err_no`, and the buttons and stick
    /// only if the pad answered.
    fn osContGetReadData_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let data = ctx.arg_i32(0);
        for (controller, pad) in read_pads().into_iter().enumerate() {
            let Some(pad) = pad else {
                continue;
            };
            let base = 6 * controller as i64;
            mem.write_u8(at(data, base + 4), pad.err_no);
            if pad.err_no == 0 {
                mem.write_u16(at(data, base), pad.button);
                mem.write_u8(at(data, base + 2), pad.stick_x as u8);
                mem.write_u8(at(data, base + 3), pad.stick_y as u8);
            }
        }
    }

    /// `s32 osContStartQuery(OSMesgQueue*)`: sends the SI message.
    fn osContStartQuery_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        cxx::send_si_message(mem);
        ctx.set_return_i32(0);
    }

    /// `void osContGetQuery(OSContStatus* data)`.
    fn osContGetQuery_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        get_init_data(mem, ctx.arg_i32(0));
    }

    /// `s32 osContSetCh(u8 ch)`: reads at most `ch` channels from now on.
    fn osContSetCh_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        let ch = ctx.arg_u32(0) as u8;
        MAX_CONTROLLERS_SET.store(ch.min(MAX_CONTROLLERS), Ordering::Relaxed);
        ctx.set_return_i32(0);
    }

    /// `s32 __osMotorAccess(OSPfs*, s32 flag)`.
    fn __osMotorAccess_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let ret = motor_access(mem, ctx.arg_i32(0), ctx.arg_i32(1) != 0);
        ctx.set_return_i32(ret);
    }

    /// `s32 osMotorInit(OSMesgQueue*, OSPfs*, int channel)`: remembers the channel.
    fn osMotorInit_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let pfs = ctx.arg_i32(1);
        mem.write_u32(at(pfs, PFS_CHANNEL), ctx.arg_u32(2));
        ctx.set_return_i32(0);
    }

    /// `s32 osMotorStart(OSPfs*)`.
    fn osMotorStart_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let ret = motor_access(mem, ctx.arg_i32(0), true);
        ctx.set_return_i32(ret);
    }

    /// `s32 osMotorStop(OSPfs*)`.
    fn osMotorStop_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let ret = motor_access(mem, ctx.arg_i32(0), false);
        ctx.set_return_i32(ret);
    }
}
