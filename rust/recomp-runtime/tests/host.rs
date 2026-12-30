//! The runtime without C++ (feature `host`), as far as it goes without a game:
//!
//!     cargo test -p recomp-runtime --features host --test host
//!
//! This stands in for the recompiled code, with a table of two sections.

use std::sync::OnceLock;

use recomp_abi::{Fpr, GuestMemory, RecompContext, RecompFunc, recomp_export, reg, sign_extend};
use recomp_runtime::host::functions::{self, Function, Section};
use recomp_runtime::host::libultra::{osViBlack_recomp, rdp_status_after};
use recomp_runtime::host::memory;
use recomp_runtime::host::rom::{self, Expected, RomError};
use recomp_runtime::host::tlb::{
    __osProbeTLB_recomp, osMapTLB_recomp, osUnmapTLB_recomp, osUnmapTLBAll_recomp, restore, save,
};

recomp_export! {
    /// Shows what it was given.
    fn first_function(mem: &GuestMemory, ctx: &mut RecompContext) {
        mem.write_u32(sign_extend(0x8000_1000), ctx.arg_u32(0));
        mem.write_u32(sign_extend(0x8000_1004), ctx.r[reg::SP] as u32);
    }

    fn second_function(_mem: &GuestMemory, _ctx: &mut RecompContext) {}

    fn native_function(_mem: &GuestMemory, _ctx: &mut RecompContext) {}
}

static LATE: [Function; 1] = [function(second_function, 0x10)];
static EARLY: [Function; 2] = [function(first_function, 0), function(second_function, 0x40)];
/// Not in the order they are in the ROM.
static SECTIONS: [Section; 2] = [
    section(0x3000, 0xE000_0400, 0x100, &LATE, 0),
    section(0x1000, 0x8020_0000, 0x80, &EARLY, 2),
];

const fn function(call: RecompFunc, offset: u32) -> Function {
    Function {
        call,
        offset,
        rom_size: 0,
    }
}

const fn section(
    rom: u32,
    ram: u32,
    size: u32,
    functions: &'static [Function],
    index: usize,
) -> Section {
    Section {
        rom_address: rom,
        ram_address: ram,
        size,
        functions: functions.as_ptr(),
        function_count: functions.len(),
        relocations: std::ptr::null(),
        relocation_count: 0,
        index,
    }
}

#[unsafe(no_mangle)]
extern "C" fn recomp_sections(count: &mut usize, total: &mut usize) -> *const Section {
    *count = SECTIONS.len();
    *total = 3;
    SECTIONS.as_ptr()
}

fn mem() -> &'static GuestMemory<'static> {
    static MEM: OnceLock<()> = OnceLock::new();
    MEM.get_or_init(|| {
        assert!(recomp_abi::install_guest_memory(memory::reserve().unwrap()));
    });
    recomp_abi::guest_memory().unwrap()
}

fn same(a: RecompFunc, b: RecompFunc) -> bool {
    a as usize == b as usize
}

#[test]
fn functions_are_found_where_they_were_loaded() {
    let address = |n: usize| {
        let table = functions::section_addresses.load(std::sync::atomic::Ordering::Relaxed);
        // SAFETY: the table has three.
        unsafe { *table.add(n) as u32 }
    };
    functions::init();
    // Where they were linked to be, until they are loaded.
    assert_eq!([0, 1, 2].map(address), [0xE000_0400, 0, 0x8020_0000]);

    // Only the first section is all in this part of the ROM.
    functions::load_overlays(0x1000, 0x8020_0000_u32 as i32, 0x2080);
    assert!(same(
        functions::get_function(0x8020_0000_u32 as i32),
        first_function
    ));
    assert!(same(
        functions::get_function(0x8020_0040_u32 as i32),
        second_function
    ));
    // Loaded elsewhere than it was linked, and not at the start of what was loaded.
    functions::load_overlays(0x2000, 0x8030_0000_u32 as i32, 0x2000);
    assert!(same(
        functions::get_function(0x8030_1010_u32 as i32),
        second_function
    ));
    assert_eq!(address(0), 0x8030_1000);

    functions::add_function(0x8020_0040, native_function);
    assert!(same(
        functions::get_function(0x8020_0040_u32 as i32),
        native_function
    ));

    let stack = 0x8010_0000_u32;
    let mut started = false;
    functions::run(
        mem(),
        0x8020_0000_u32 as i32,
        stack as i32,
        -5,
        |registers| {
            started = true;
            assert_eq!(registers.r[reg::SP], sign_extend(stack));
            assert_eq!(registers.r[reg::A0] as i64, -5);
        },
    );
    assert!(started);
    assert_eq!(mem().read_i32(sign_extend(0x8000_1000)), -5);
    assert_eq!(mem().read_u32(sign_extend(0x8000_1004)), stack);
}

/// As recompiled code uses odd registers: `f_odd[(n - 1) * 2]`.
#[test]
fn odd_float_registers_follow_the_status_register() {
    let mut registers = RecompContext::default();
    for (n, f) in registers.f.iter_mut().enumerate() {
        *f = Fpr((n as u64) << 32 | (100 + n as u64));
    }
    let odd = |registers: &RecompContext, n: usize| {
        // SAFETY: points into the registers.
        unsafe { *registers.f_odd.add((n - 1) * 2) }
    };
    registers.set_float_registers_64(false);
    // The upper half of the even one before.
    assert_eq!((odd(&registers, 1), odd(&registers, 5)), (0, 4));
    // SAFETY: valid registers.
    unsafe { functions::cop0_status_write(&mut registers, 0x0400_0000) };
    assert_eq!((odd(&registers, 1), odd(&registers, 5)), (101, 105));
    assert_eq!(registers.mips3_float_mode, 1);
    // SAFETY: as above.
    unsafe { functions::cop0_status_write(&mut registers, 0) };
    assert_eq!((odd(&registers, 5), registers.mips3_float_mode), (4, 0));
}

fn call(function: RecompFunc, arguments: [u32; 4], fifth: u32) -> u64 {
    let mut registers = RecompContext::default();
    registers.r[reg::SP] = sign_extend(0x8000_2000);
    mem().write_u32(sign_extend(0x8000_2010), fifth);
    for (register, argument) in registers.r[reg::A0..].iter_mut().zip(arguments) {
        *register = sign_extend(argument);
    }
    // SAFETY: runtime functions, on valid registers and memory.
    unsafe { function(mem().as_ptr(), &mut registers) };
    registers.r[reg::V0]
}

const NONE: u32 = u32::MAX;

/// One test, as there is one TLB.
#[test]
fn the_tlb_shows_rdram_at_other_addresses() {
    let at = |address: u32| mem().read_u32(sign_extend(address));
    let probe = |address| call(__osProbeTLB_recomp, [address, 0, 0, 0], 0);
    mem().write_u32(sign_extend(0x8030_0004), 0x1234_5678);
    mem().write_u32(sign_extend(0x8030_2004), 0x9ABC_DEF0);

    // Two pages of 8 KB, the second first in memory. The address needn't be the start.
    call(
        osMapTLB_recomp,
        [3, 0x2000, 0xE000_1000, 0x0030_2000],
        0x0030_0000,
    );
    assert_eq!(
        (at(0xE000_0004), at(0xE000_2004)),
        (0x9ABC_DEF0, 0x1234_5678)
    );
    mem().write_u32(sign_extend(0xE000_0008), 77);
    assert_eq!(at(0x8030_2008), 77);
    assert_eq!(probe(0xE000_0004), 0x0030_2004);
    assert_eq!(probe(0xE000_2004), 0x0030_0004);
    assert_eq!(
        (probe(0xE000_4000), probe(0x7FFF_FFFF)),
        (u64::MAX, u64::MAX)
    );

    // Only an odd page; and entry 3 again, elsewhere.
    call(osMapTLB_recomp, [4, 0, 0x0040_0000, NONE], 0x0030_0000);
    assert_eq!(
        (probe(0x0040_0000), probe(0x0040_1004)),
        (u64::MAX, 0x0030_0004)
    );
    assert_eq!(at(0x0040_1004), 0x1234_5678);
    call(osMapTLB_recomp, [3, 0, 0xE010_0000, 0x0030_2000], NONE);
    assert_eq!(probe(0xE000_0004), u64::MAX);
    assert_eq!(at(0xE010_0004), 0x9ABC_DEF0);

    let saved = save();
    assert_eq!(saved.len(), 32 * 5);
    call(osUnmapTLB_recomp, [4, 0, 0, 0], 0);
    assert_eq!(
        (probe(0x0040_1004), probe(0xE010_0004)),
        (u64::MAX, 0x0030_2004)
    );
    // How games clear an entry: an address the TLB has no part in.
    call(osMapTLB_recomp, [3, 0, 0x8000_0000, 0], 0);
    assert!(save().iter().all(|&word| word == 0));

    assert!(!restore(&saved[1..]));
    assert!(restore(&saved));
    assert_eq!(save(), saved);
    assert_eq!(
        (at(0x0040_1004), at(0xE010_0004)),
        (0x1234_5678, 0x9ABC_DEF0)
    );
    call(osUnmapTLBAll_recomp, [0; 4], 0);
    assert_eq!(
        (probe(0x0040_1004), probe(0xE010_0004)),
        (u64::MAX, u64::MAX)
    );
}

#[test]
fn rdram_itself_cannot_be_mapped_over() {
    for (address, size, physical) in [
        (0x8000_0000, 0x1000, 0),
        (0xBFFF_F000, 0x1000, 0),
        (0x7FFF_F000, 0x2000, 0),
        (0xFFFF_F000, 0x2000, 0),
        (0xE000_0800, 0x1000, 0),
        (0xE000_0000, 0x800, 0),
        (0xE000_0000, 0, 0),
        (0xE000_0000, 0x1000, 0x800),
        (0xE000_0000, 0x2000, 0x1FFF_F000),
    ] {
        assert!(
            memory::map(mem(), address, size, physical).is_err(),
            "{address:#x}"
        );
    }
}

#[test]
fn roms_are_checked_in_any_byte_order() {
    let mut z64: Vec<u8> = (0..0x1002).map(|n| (n * 7) as u8).collect();
    z64[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    z64[0x20..0x34].copy_from_slice(b"SOME GAME           ");
    let mut padded = z64.clone();
    padded.extend([0, 0]);
    let expected = Expected {
        hash: rom::hash(&padded),
        name: "SOME GAME",
    };
    let swapped = |n: usize| -> Vec<u8> {
        let words = padded.chunks(n);
        words.flat_map(|word| word.iter().rev().copied()).collect()
    };
    for file in [z64.clone(), swapped(2), swapped(4)] {
        assert_eq!(rom::check(file, &expected).as_ref(), Ok(&padded));
    }

    z64[0x100] ^= 1;
    assert_eq!(
        rom::check(z64.clone(), &expected),
        Err(RomError::OtherVersion)
    );
    z64[0x20] = b'D';
    let other = RomError::OtherGame("DOME GAME".to_owned());
    assert_eq!(rom::check(z64, &expected), Err(other));
    for file in [vec![], vec![0x80], b"not a ROM".to_vec()] {
        assert_eq!(rom::check(file, &expected), Err(RomError::NotARom));
    }
}

/// XXH3's own test vector for no input, as librecomp's games list their ROMs' hashes.
#[test]
fn rom_hashes_are_xxh3() {
    assert_eq!(rom::hash(b""), 0x2D06_8005_38D3_94C2);
}

#[test]
fn rdp_status_bits_are_set_and_cleared() {
    assert_eq!(rdp_status_after(0x80, 0b10_00_10), 0x85);
    assert_eq!(rdp_status_after(0x87, 0b01_00_01), 0x82);
    assert_eq!(rdp_status_after(0x81, 0b11_11_11), 0x81);
    assert_eq!(rdp_status_after(0x81, 1 << 6), 0x81);
}

/// Exports are there under the names recompiled code calls.
#[test]
fn exports_link() {
    unsafe extern "C-unwind" {
        fn osSpTaskStartGo_recomp(rdram: *mut u8, ctx: *mut RecompContext);
        fn osPiStartDma_recomp(rdram: *mut u8, ctx: *mut RecompContext);
    }
    assert!(!same(osSpTaskStartGo_recomp, osPiStartDma_recomp));
    assert!(!same(osViBlack_recomp, osPiStartDma_recomp));
}
