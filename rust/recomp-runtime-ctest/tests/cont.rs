//! recomp-runtime's controller and rumble functions (`cont.rs`) against verbatim copies of
//! librecomp's `cont.cpp` and ultramodern's `input.cpp` (`c/cont_reference.cpp`).
//!
//! Random calls of every export, from random registers, with the four ports' stand-in
//! callbacks (connected or not, with a rumble pak or not, answering or not, any buttons and
//! stick) changed between calls. Registers, guest memory, SI messages and every callback call
//! must match. `osContGetReadData` isn't called while fewer than four channels are set: the
//! C++ then copies uninitialized stack memory (see `cont.rs`).

use recomp_abi::reg;
use recomp_runtime::cont;
use recomp_runtime_ctest::harness::{Pair, Rng, RustFn, context, pointer};
use recomp_runtime_ctest::*;

unsafe extern "C" {
    fn ctest_cont_init();
    fn ctest_cont_set_port(
        port: u32,
        device: i32,
        pak: i32,
        responds: bool,
        buttons: u16,
        x: f32,
        y: f32,
    );
    fn ctest_cont_log(side: u32, out: *mut i32, max: usize) -> usize;
}

const WORDS: usize = 0x400;
const STACK: u64 = 0xF00;
const STATUS: u64 = 0x100;
const PADS: u64 = 0x200;
const PATTERN: u64 = 0x300;
const PFS: u64 = 0x380;
const STEPS: usize = 30_000;

fn log(side: u32) -> Vec<i32> {
    let mut out = vec![0; 4 * 64];
    // SAFETY: `out` holds `out.len()` words.
    let n = unsafe { ctest_cont_log(side, out.as_mut_ptr(), out.len()) };
    assert!(n <= out.len(), "log overflow");
    out.truncate(n);
    out
}

fn stick(rng: &mut Rng) -> f32 {
    match rng.below(6) {
        0 => 0.0,
        1 => 1.0,
        2 => -1.0,
        _ => (rng.below(20_001) as f32 - 10_000.0) / 10_000.0,
    }
}

fn set_port(rng: &mut Rng, port: u32) {
    let device = i32::from(rng.below(4) != 0);
    let pak = i32::from(rng.below(3) == 0);
    let responds = rng.below(5) != 0;
    let buttons = rng.next_u64() as u16;
    let (x, y) = (stick(rng), stick(rng));
    // SAFETY: sets the stand-in's answers.
    unsafe { ctest_cont_set_port(port, device, pak, responds, buttons, x, y) };
}

#[test]
fn controllers_match_the_cpp() {
    let mut rng = Rng(0xC0_47);
    let pair = Pair::new(&mut rng, WORDS);
    // SAFETY: registers the reference's callbacks.
    unsafe { ctest_cont_init() };
    for port in 0..4 {
        set_port(&mut rng, port);
    }
    // Channels both sides read (0 until osContInit).
    let mut channels = 0;

    for step in 0..STEPS {
        if rng.below(3) == 0 {
            let port = rng.below(4) as u32;
            set_port(&mut rng, port);
        }
        let mut ctx = context(&mut rng, STACK);
        let call = rng.below(13);
        let (name, reference, rust): (&str, RuntimeFn, RustFn) = match call {
            0 => ("osContInit", ref_osContInit_recomp, cont::osContInit_recomp),
            1 => (
                "osContReset",
                ref_osContReset_recomp,
                cont::osContReset_recomp,
            ),
            2 => (
                "osContStartReadData",
                ref_osContStartReadData_recomp,
                cont::osContStartReadData_recomp,
            ),
            3 | 4 => (
                "osContGetReadData",
                ref_osContGetReadData_recomp,
                cont::osContGetReadData_recomp,
            ),
            5 => (
                "osContStartQuery",
                ref_osContStartQuery_recomp,
                cont::osContStartQuery_recomp,
            ),
            6 => (
                "osContGetQuery",
                ref_osContGetQuery_recomp,
                cont::osContGetQuery_recomp,
            ),
            7 => (
                "osContSetCh",
                ref_osContSetCh_recomp,
                cont::osContSetCh_recomp,
            ),
            8 => (
                "__osMotorAccess",
                ref___osMotorAccess_recomp,
                cont::__osMotorAccess_recomp,
            ),
            9 => (
                "osMotorInit",
                ref_osMotorInit_recomp,
                cont::osMotorInit_recomp,
            ),
            10 => (
                "osMotorStart",
                ref_osMotorStart_recomp,
                cont::osMotorStart_recomp,
            ),
            11 => (
                "osMotorStop",
                ref_osMotorStop_recomp,
                cont::osMotorStop_recomp,
            ),
            _ => (
                "recomp_set_current_frame_poll_id",
                ref_recomp_set_current_frame_poll_id,
                cont::recomp_set_current_frame_poll_id,
            ),
        };
        match call {
            0 => {
                ctx.r[reg::A0] = pointer(&mut rng, 0x80);
                let byte = rng.below(4);
                ctx.r[reg::A1] = pointer(&mut rng, PATTERN + byte);
                ctx.r[reg::A2] = pointer(&mut rng, STATUS);
                channels = 4;
            }
            1 | 5 => ctx.r[reg::A0] = pointer(&mut rng, 0x80),
            2 => ctx.r[reg::A0] = pointer(&mut rng, 0x80),
            3 | 4 => {
                if channels < 4 {
                    continue;
                }
                let offset = 2 * rng.below(4);
                ctx.r[reg::A0] = pointer(&mut rng, PADS + offset);
            }
            6 => ctx.r[reg::A0] = pointer(&mut rng, STATUS),
            7 => {
                let ch = rng.below(8);
                ctx.r[reg::A0] = (rng.next_u64() & !0xFF) | ch;
                channels = ch.min(4);
            }
            8 => {
                ctx.r[reg::A0] = pointer(&mut rng, PFS);
                ctx.r[reg::A1] = rng.below(3);
            }
            9 => {
                ctx.r[reg::A0] = pointer(&mut rng, 0x80);
                ctx.r[reg::A1] = pointer(&mut rng, PFS);
                ctx.r[reg::A2] = rng.below(6);
            }
            10 | 11 => ctx.r[reg::A0] = pointer(&mut rng, PFS),
            _ => {}
        }
        pair.call(&format!("step {step}: {name}"), reference, rust, &ctx);
        assert_eq!(log(1), log(0), "step {step}: {name}: input callbacks");
    }

    // recomp_measure_latency does nothing on either side.
    let ctx = context(&mut rng, STACK);
    pair.call(
        "recomp_measure_latency",
        ref_recomp_measure_latency,
        cont::recomp_measure_latency,
        &ctx,
    );
}
