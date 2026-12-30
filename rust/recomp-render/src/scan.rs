//! Drawing only what matters after its own frame.
//!
//! A frame that isn't shown needn't be drawn, except for the images it draws that later frames
//! use. Gauntlet Legends draws the players' status cards into an image, a little in every
//! frame, and copies that image to the screen.

use std::sync::Mutex;

use fast3d::{Microcode, Rdram, detect_microcode_from_data};
use recomp_abi::GuestMemory;

use crate::context::{GfxTask, UCODE_DATA_LIMIT, task_address};
use crate::rdram::RecompRdram;

/// Commands read before giving up on a list. The longest real ones have some 20,000.
const LIMIT: u32 = 1 << 18;

/// The F3DEX2 commands that matter here.
mod op {
    pub const CULLDL: u32 = 0x03;
    pub const BRANCH_Z: u32 = 0x04;
    pub const TRI1: u32 = 0x05;
    pub const LINE3D: u32 = 0x08;
    pub const MOVEWORD: u32 = 0xDB;
    pub const LOAD_UCODE: u32 = 0xDD;
    pub const DL: u32 = 0xDE;
    pub const ENDDL: u32 = 0xDF;
    pub const TEXRECT: u32 = 0xE4;
    pub const TEXRECTFLIP: u32 = 0xE5;
    pub const FILLRECT: u32 = 0xF6;
    pub const SETZIMG: u32 = 0xFE;
    pub const SETCIMG: u32 = 0xFF;
}
/// `G_MW_SEGMENT`.
const SEGMENT: u32 = 6;

/// What to draw of a display list.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Commands {
    /// In the order they run.
    pub list: Vec<(u32, u32)>,
    /// The images they draw. They are to be written back to memory at once, as they would be
    /// when the task copies them to the screen: the game may use that memory for something
    /// else later.
    pub images: Vec<u64>,
}

/// What a task draws besides the screen.
#[derive(Debug, PartialEq, Eq)]
pub enum OtherImages {
    Nothing,
    /// The commands that draw it, without what goes to the screen.
    Drawn(Commands),
    /// It has a microcode this can't read.
    Unknown,
}

/// Finds the color images that `task` draws besides the one it ends with, which is the
/// screen's, and its depth buffers. The list must be complete.
pub fn other_images(mem: GuestMemory<'_>, task: &GfxTask) -> OtherImages {
    let mut rdram = RecompRdram::new(mem);
    let length = task.ucode_data_size.min(UCODE_DATA_LIMIT) as usize;
    let ucode = rdram
        .read_bytes(task_address(task.ucode_data), length)
        .ok()
        .and_then(|data| detect_microcode_from_data(&data));
    if !matches!(ucode, Some(Microcode::F3dex2 | Microcode::F3dzex2)) {
        return OtherImages::Unknown;
    }

    // The commands but for the calls, each with the image it draws into, if it draws.
    let mut commands = Vec::new();
    let mut image = None;
    let mut depths = Vec::new();
    let mut calls = Vec::new();
    let mut at = task_address(task.data_ptr);
    for _ in 0..LIMIT {
        let Ok(command) = rdram.read_command(at) else {
            break;
        };
        at += 8;
        let (w0, address) = (command.w0, command.w1_addr);
        let mut draws_into = None;
        match w0 >> 24 {
            op::LOAD_UCODE => return OtherImages::Unknown,
            op::DL => {
                let Ok(target) = rdram.resolve_masked(address) else {
                    break;
                };
                if (w0 >> 16) & 1 == 0 {
                    calls.push(at);
                }
                at = target;
                continue;
            }
            op::ENDDL => match calls.pop() {
                Some(back) => {
                    at = back;
                    continue;
                }
                None => break,
            },
            // They only skip what wouldn't be seen, and there are no lists left to skip.
            op::CULLDL | op::BRANCH_Z => continue,
            op::MOVEWORD if (w0 >> 16) & 0xFF == SEGMENT => {
                rdram.set_segment((w0 & 0xFFFF) / 4, address);
            }
            op::SETCIMG => image = rdram.resolve(address).ok(),
            op::SETZIMG => depths.extend(rdram.resolve(address)),
            op::TRI1..=op::LINE3D | op::TEXRECT | op::TEXRECTFLIP | op::FILLRECT => {
                draws_into = Some(image);
            }
            _ => {}
        }
        commands.push((w0, command.w1, draws_into));
    }

    let wanted = |into: Option<u64>| into.is_some_and(|i| Some(i) != image && !depths.contains(&i));
    let last = commands
        .iter()
        .rposition(|(_, _, draws_into)| draws_into.is_some_and(wanted));
    let Some(last) = last else {
        return OtherImages::Nothing;
    };
    // A textured rectangle's other two words follow it.
    commands.truncate(last + 3);
    let mut images: Vec<u64> = commands
        .iter()
        .filter_map(|(_, _, draws_into)| draws_into.filter(|&into| wanted(into))?)
        .collect();
    images.sort_unstable();
    images.dedup();
    let mut list: Vec<_> = commands
        .into_iter()
        .filter(|(_, _, draws_into)| draws_into.is_none_or(wanted))
        .map(|(w0, w1, _)| (w0, w1))
        .collect();
    list.push((op::ENDDL << 24, 0));
    OtherImages::Drawn(Commands { list, images })
}

static INSTEAD: Mutex<Option<Commands>> = Mutex::new(None);

/// The next task given to the renderer draws `commands` rather than its own.
pub fn draw_instead(commands: Commands) {
    *INSTEAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(commands);
}

pub(crate) fn take_commands() -> Option<Commands> {
    INSTEAD.lock().unwrap_or_else(|e| e.into_inner()).take()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use n64_gbi::encode::*;
    use recomp_abi::RDRAM_BASE;

    use super::*;

    const SCREEN: u32 = 0x8010_0000;
    const DEPTH: u32 = 0x8012_0000;
    const CARD: u32 = 0x8014_0000;

    fn scan(version: &str, lists: &[(u32, &[(u32, u32)])]) -> OtherImages {
        let words: Vec<AtomicU32> = (0..0x4000).map(|_| AtomicU32::new(0)).collect();
        let mem = GuestMemory::new(&words);
        mem.write_bytes(RDRAM_BASE + 0x100, version.as_bytes());
        for (at, list) in lists {
            for (i, (w0, w1)) in list.iter().enumerate() {
                let at = RDRAM_BASE + u64::from(*at) + 8 * i as u64;
                mem.write_u32(at, *w0);
                mem.write_u32(at + 4, *w1);
            }
        }
        let task = GfxTask {
            ucode_data: 0x8000_0000,
            ucode_data_size: 0x800,
            data_ptr: 0x8000_1000,
            ..Default::default()
        };
        other_images(mem, &task)
    }

    const F3DEX2: &str = "RSP Gfx ucode F3DEX       fifo 2.06  Yoshitaka Yasumoto 1998 Nintendo.";

    fn image(address: u32) -> (u32, u32) {
        gdp_set_color_image(0, 2, 416, address)
    }

    fn rect() -> (u32, u32) {
        gdp_fill_rectangle(0, 0, 64, 64)
    }

    #[test]
    fn only_the_screen_and_its_depth() {
        let list = [
            (0xFE00_0000, DEPTH),
            image(DEPTH),
            rect(),
            image(CARD), // Nothing drawn.
            image(SCREEN),
            rect(),
            gsp_enddl(),
        ];
        assert_eq!(scan(F3DEX2, &[(0x1000, &list)]), OtherImages::Nothing);
    }

    #[test]
    fn an_image_is_drawn_with_the_state_before_it_and_nothing_after() {
        let color = gdp_set_fill_color(0x1234_5678);
        let [a, b, c] = gsp_texture_rectangle(0, 0, 64, 64, 0, 0, 0, 1024, 1024, false);
        let list = [
            image(SCREEN),
            color,
            rect(),
            image(CARD),
            rect(),
            a,
            b,
            c,
            image(SCREEN),
            rect(),
            gsp_enddl(),
        ];
        assert_eq!(
            scan(F3DEX2, &[(0x1000, &list)]),
            OtherImages::Drawn(Commands {
                list: vec![
                    image(SCREEN),
                    color,
                    image(CARD),
                    rect(),
                    a,
                    b,
                    c,
                    gsp_enddl(),
                ],
                images: vec![0x14_0000],
            })
        );
    }

    #[test]
    fn an_image_in_a_called_list_through_a_segment() {
        let segment = (0xDB06_0008, 0x8000_2000);
        let main = [
            segment,
            (0xDE00_0000, 0x0200_0100),
            image(SCREEN),
            rect(),
            gsp_enddl(),
        ];
        let called = [(0x0300_0000, 0), image(CARD), rect(), gsp_enddl()];
        let found = scan(F3DEX2, &[(0x1000, &main), (0x2100, &called)]);
        let OtherImages::Drawn(Commands { list, .. }) = found else {
            panic!("{found:?}");
        };
        assert_eq!(list[..3], [segment, image(CARD), rect()]);
        // Branched to, it ends the task, on the card.
        let mut branch = main;
        branch[1].0 = 0xDE01_0000;
        assert_eq!(
            scan(F3DEX2, &[(0x1000, &branch), (0x2100, &called)]),
            OtherImages::Nothing
        );
    }

    #[test]
    fn a_list_without_an_end_and_unknown_microcodes() {
        let list = [image(SCREEN), rect(), (0xDE01_0000, 0x8000_1000)];
        assert_eq!(scan(F3DEX2, &[(0x1000, &list)]), OtherImages::Nothing);
        assert_eq!(
            scan("RSP SW Version: 2.0D", &[(0x1000, &list)]),
            OtherImages::Unknown
        );
        let list = [(0xDD00_0000, 0), gsp_enddl()];
        assert_eq!(scan(F3DEX2, &[(0x1000, &list)]), OtherImages::Unknown);
    }
}
