//! Finding recompiled functions by address, and the few functions recompiled code calls that
//! aren't libultra's (`librecomp/src/overlays.cpp` and parts of `recomp.cpp`).
//!
//! The recompiler lists every function in a table of sections (`c/sections.c`). A section's
//! functions can be called by address once [`load_overlays`] has said where it was loaded.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{OnceLock, PoisonError, RwLock};

use recomp_abi::{GameFn, Gpr, GuestMemory, RecompContext, RecompFunc, reg};

use super::memory::exit_now;

/// `FuncEntry` in `include/librecomp/sections.h`.
#[repr(C)]
#[derive(Debug)]
pub struct Function {
    pub call: RecompFunc,
    /// From the section's start.
    pub offset: u32,
    pub rom_size: u32,
}

/// `SectionTableEntry` there.
#[repr(C)]
#[derive(Debug)]
pub struct Section {
    pub rom_address: u32,
    pub ram_address: u32,
    pub size: u32,
    pub functions: *const Function,
    pub function_count: usize,
    pub relocations: *const c_void,
    pub relocation_count: usize,
    /// In [`section_addresses`].
    pub index: usize,
}

// SAFETY: a table of constants.
unsafe impl Sync for Section {}

impl Section {
    fn functions(&self) -> &[Function] {
        if self.function_count == 0 {
            return &[];
        }
        // SAFETY: the recompiler's table says there are this many, and it is never changed.
        unsafe { std::slice::from_raw_parts(self.functions, self.function_count) }
    }
}

unsafe extern "C" {
    fn recomp_sections(count: *mut usize, total: *mut usize) -> *const Section;
}

/// Spreads addresses over a hash table. The standard hash is made for keys an attacker chose,
/// and games look functions up too often for that.
#[derive(Default)]
struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u32(byte.into());
        }
    }

    fn write_u32(&mut self, address: u32) {
        let mixed = (self.0 ^ u64::from(address)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = mixed ^ (mixed >> 32);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type Functions = HashMap<u32, RecompFunc, BuildHasherDefault<AddressHasher>>;

/// The functions that can be called, by address.
static FUNCTIONS: RwLock<Functions> = RwLock::new(HashMap::with_hasher(BuildHasherDefault::new()));

/// Where each section is, for code that was recompiled to be loaded anywhere.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static section_addresses: AtomicPtr<i32> = AtomicPtr::new(std::ptr::null_mut());

struct Sections {
    /// By ROM address.
    sorted: Vec<&'static Section>,
    /// What `section_addresses` points to.
    addresses: &'static [AtomicI32],
}

static SECTIONS: OnceLock<Sections> = OnceLock::new();

/// Reads the table of sections, with none of them loaded yet.
pub fn init() {
    let sections = SECTIONS.get_or_init(|| {
        let (mut count, mut total) = (0, 0);
        // SAFETY: returns the recompiler's table and its lengths. The table is never changed.
        let table: &'static [Section] = unsafe {
            let table = recomp_sections(&mut count, &mut total);
            std::slice::from_raw_parts(table, count)
        };
        let addresses: Vec<AtomicI32> = (0..total).map(|_| AtomicI32::new(0)).collect();
        for section in table {
            addresses[section.index].store(section.ram_address as i32, Ordering::Relaxed);
        }
        let mut sorted: Vec<_> = table.iter().collect();
        sorted.sort_by_key(|section| section.rom_address);
        Sections {
            sorted,
            addresses: addresses.leak(),
        }
    });
    let addresses = sections.addresses.as_ptr().cast_mut().cast();
    section_addresses.store(addresses, Ordering::Release);
}

/// `size` bytes from ROM address `rom` were loaded at `ram`: the functions of every section in
/// them can now be called there.
pub fn load_overlays(rom: u32, ram: i32, size: u32) {
    let sections = SECTIONS.get().expect("host::run reads the sections first");
    let end = rom.wrapping_add(size);
    let mut functions = FUNCTIONS.write().unwrap_or_else(PoisonError::into_inner);
    let inside = sections
        .sorted
        .iter()
        .filter(|s| s.rom_address >= rom && s.rom_address.wrapping_add(s.size) <= end);
    for section in inside {
        let start = section
            .rom_address
            .wrapping_sub(rom)
            .wrapping_add(ram as u32);
        for function in section.functions() {
            functions.insert(start.wrapping_add(function.offset), function.call);
        }
        sections.addresses[section.index].store(start as i32, Ordering::Relaxed);
    }
}

/// Makes a native function callable by address, instead of the recompiled one there if any.
pub fn add_function(address: u32, function: RecompFunc) {
    let mut functions = FUNCTIONS.write().unwrap_or_else(PoisonError::into_inner);
    functions.insert(address, function);
}

fn find(address: i32) -> Option<RecompFunc> {
    let functions = FUNCTIONS.read().unwrap_or_else(PoisonError::into_inner);
    functions.get(&(address as u32)).copied()
}

/// For calls through a pointer in recompiled code (`LOOKUP_FUNC`).
#[unsafe(no_mangle)]
pub extern "C" fn get_function(address: i32) -> RecompFunc {
    find(address).unwrap_or_else(|| {
        eprintln!("Failed to find function at {address:#010X}");
        exit_now(1)
    })
}

/// Runs the function at `entry` as a thread does: on fresh registers, with this stack pointer
/// and argument. `starting` gets the registers first. It may unwind (the thread ending itself).
pub fn run(
    mem: &GuestMemory,
    entry: i32,
    sp: i32,
    arg: i32,
    starting: impl FnOnce(&mut RecompContext),
) {
    let mut registers = RecompContext::default();
    registers.r[reg::SP] = i64::from(sp) as Gpr;
    registers.r[reg::A0] = i64::from(arg) as Gpr;
    registers.set_float_registers_64(false);
    starting(&mut registers);
    // SAFETY: only recompiled functions and stand-ins for them are ever added.
    unsafe { GameFn::new(get_function(entry)) }.call(mem, &mut registers);
}

/// The FR bit of the status register: 32 single-precision registers rather than 16.
const STATUS_FR: u32 = 0x0400_0000;

/// # Safety
///
/// `registers` is the calling thread's context, as recompiled code passes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cop0_status_write(registers: *mut RecompContext, value: Gpr) {
    // SAFETY: from the caller.
    let registers = unsafe { &mut *registers };
    let status = value as u32;
    let changed = registers.status_reg ^ status;
    if changed & STATUS_FR != 0 {
        registers.set_float_registers_64(status & STATUS_FR != 0);
    }
    if changed & !STATUS_FR != 0 {
        eprintln!("Unhandled status register bits changed: {changed:#010X}");
        exit_now(1);
    }
    registers.status_reg = status;
}

/// # Safety
///
/// As [`cop0_status_write`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cop0_status_read(registers: *mut RecompContext) -> Gpr {
    // SAFETY: from the caller.
    let status = unsafe { &*registers }.status_reg;
    i64::from(status as i32) as Gpr
}

/// A `switch` went past its jump table.
///
/// # Safety
///
/// `function` is a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn switch_error(function: *const c_char, address: u32, table: u32) {
    // SAFETY: from the caller.
    let function = unsafe { CStr::from_ptr(function) }.to_string_lossy();
    eprintln!(
        "Switch-case out of bounds in {function} at {address:#010X} for jump table at {table:#010X}"
    );
    exit_now(1)
}

/// The game ran a `break`, as it does when it gives up.
#[unsafe(no_mangle)]
pub extern "C" fn do_break(address: u32) {
    eprintln!("Encountered break at original vram {address:#010X}");
    exit_now(1)
}
