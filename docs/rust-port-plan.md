# Rust port plan: N64Recomp + fast3d-rs

Written 2026-10-10. Goal: move the recomp stack to Rust one piece at a time, with each piece
proven to work before the next starts. Rust and C/C++ link together through `extern "C"`
until the last C++ module is gone. Graphics use wgpu through
[fast3d-rs](https://github.com/retrofoundry/fast3d-rs). `unsafe` lives in a short, named
list of places, and every other crate uses `#![forbid(unsafe_code)]`.

## Status

- **Phase 0 (in progress):** Zelda64Recomp `b65c482` (MM US) is cloned next to this repo.
  - Building it with clang 22 needed two local fixes:
    - Its pinned N64Recomp's `fmt` was moved to fmt 12.1.0, same as upstream's `81213c1`.
    - `patches/Makefile` got `-Wno-error=incompatible-pointer-types`.
  - **Golden recompiler output recorded:** `rust/golden/golden.sh` runs a given
    N64Recomp/RSPRecomp pair on MM's four configs (`us.rev1`, `aspMain`, `njpgdspMain`,
    `patches`) in a scratch directory. It writes `zelda64recomp-mm-us.sha256` (348 files, hashes
    only) or checks against it. The C++ tools reproduce it exactly, and it's the output
    Zelda64Recomp's build compiles. This is the Phase 4 exit check.
  - Microcodes in the MM ROM: **F3DZEX.NoN fifo 2.08I** (F3DZEX2, no near clipping) and
    **S2DEX fifo 2.08**. fast3d has neither.
  - RT64 extended GBI used by MM's patches, by call count:
    - Matrix groups (interpolation): `gEXMatrixGroup*`, `gEXPopMatrixGroup`,
      `gEXEditGroupByAddress`.
    - Widescreen alignment: `gEXSetViewportAlign`, `gEXSetRectAlign`, `gEXSetScissorAlign`.
    - Push/pop state: `gEXPush/Pop{GeometryMode,OtherMode,CombineMode,Viewport,ProjectionMatrix}`.
    - Extended draws: `gEXVertex`, `gEXTextureRectangle`, `gEXFillRectangle`.
    - Other: `gEXVertexZTest`, `gEXEndVertexZTest`, `gEXForceUpscale2D`, `gEXSetRefreshRate`,
      `gEXSetRDRAMExtended`, `gEXSetDitherNoiseStrength`, `gEXEnable`.
  - The Gauntlet ROM has no "RSP Gfx ucode" string, possibly because it is compressed or
    custom. A separate effort is documenting it.
- **Phase 1:** `rust/recomp-abi` is written and tested, and `rust/recomp-runtime` replaces
  `osGetMemSize_recomp` in Zelda64Recomp (see `rust/integration/README.md`).
  - The symbol check confirms the binary links the Rust version.
  - **Exit check passed (2026-10-11):** the `-DRECOMP_RUST_RUNTIME=ON` build boots on the
    desktop and starts a game. MM checks the reported memory size at boot, so a wrong value
    would have failed early.
  - `RecompContext` / `Fpr` layout is checked against `recomp.h` compiled by the C compiler.
  - `GuestMemory` matches `MEM_*`, `LD`/`SD` and LWL/LWR/SWL/SWR/LDL/LDR/SDL/SDR over
    200k random operations, compared against `recomp.h` (`rust/recomp-abi-ctest`).
  - A `recomp_export!` / `GameFn` round trip works: Rust calls C, and C calls Rust.
- **Phase 4 (steps 1–4 done):** both recompilers are ported, and with only the Rust tools
  the golden corpus matches (all 348 files).
  - `rust/n64recomp` builds `N64Recomp`. It ports config and symbol-file loading, ELF
    input (with a small ELF32 reader in place of ELFIO), mdebug, jump table analysis,
    recompilation, the `Generator` trait with `CGenerator`, and the CLI. It runs as fast
    as the C++ (1.5 s for MM) and peaks at about twice the memory, because it buffers each
    output file.
  - `rust/rsp-recomp` builds `RSPRecomp`.
  - The golden corpus doesn't reach every path, so two scripts run the C++ and Rust tools
    side by side and require identical output, stderr and exit status:
    - `rust/golden/n64recomp-diff.sh` (10 cases):
      - MM variants: one file per function, trace mode, hooks, renames, static functions
        from removed symbols, and ambiguous calls from a duplicated section.
      - MM's patches ELF with batched output, a size override, a manual function and
        `--dump-context`.
      - Gauntlet's config, and Gauntlet decomp ELFs in ELF mode and dumped.
      - A generated ELF with a real `.mdebug` section (`testdata/make_mdebug_elf.py`); no
        IDO-built ELF was available.
    - `rust/golden/rsp-diff.sh`: overlay slots and `unsupported_instructions`.
  - Both tools use the `lib/rabbitizer` submodule as a path dependency, so decoding and
    disassembly compile from the exact sources the C++ tools use.
  - The C++ output depends on libstdc++ and {fmt} behavior, which `rust/recomp-core`
    reproduces. `recomp-core-ctest` checks each piece against the real library:
    - `cxx_hash`: `std::unordered_*` iteration order.
    - `cxx_sort`: `std::sort`'s order for equal elements, which decides which of two relocs
      at the same address applies. The test includes McIlroy's adversary inputs, to reach
      the heapsort fallback.
    - `cxx_path`: `std::filesystem` `stem`/`replace_extension`; the ROM name in `lookup.cpp`
      is `".z64"` when there is no ELF path.
    - `cxx_fmt`: `{:#X}`, which prints `0X1F` and `-0X10`.
  - Known gaps:
    - Error text for a malformed TOML file differs (the exit status matches).
    - Paths unreachable from the CLI aren't tested: `REF_` reloc tagging and the mod
      dependency/import tables. Those belong with RecompModTool (step 5).
  - Byte-identical output assumes the reference tools were built against libstdc++
    (Linux). A golden corpus recorded from MSVC builds would differ wherever the C++ sorts
    or iterates an unordered container.

- **Phase 2a (done in the fast3d-rs fork):** branch `recomp-mm` of
  [Auxnon/fast3d-rs](https://github.com/Auxnon/fast3d-rs/tree/recomp-mm), 7 commits on
  upstream `ac29ed3`. Each commit keeps upstream's full test suite passing (723 tests here;
  the only 2 failures are the same driver-rounding failures upstream has on this machine):
  - **F3DZEX2** (`Microcode::F3dzex2`): `G_BRANCH_W`, point lights in the RSP shader (RT64's
    formula: the RSP's `x² + y² + 2z²` distance, N·L ×4, wrapped attenuation), and no
    near-plane clipping (depth clamped per vertex rather than per fragment).
  - **F3DEX2 commands that used to reject the frame:** `G_MV_MATRIX`, `G_MW_FORCEMTX`,
    `G_MW_MATRIX` and `G_MW_LIGHTCOL`.
  - **Detecting the microcode** from the version string in its data segment
    (`detect_microcode_from_data`).
  - **Switching microcodes mid-list** with `G_LOAD_UCODE` (F3DZEX2 → S2DEX2 → F3DZEX2, as
    Zelda does).
  - **S2DEX2** (`Microcode::S2dex2`): backgrounds (`BG_COPY` and `BG_1CYC`, with RT64's TMEM
    slicing, and one framebuffer-sampling rectangle when the image is a framebuffer) and
    `OBJ_LOADTXTR`. Sprite and object-rectangle drawing aren't implemented, as in RT64.
  - **RT64's extended GBI:** the hook, `gEXVertex`, extended texture and fill rectangles,
    viewport and scissor, all push/pop state, near clipping and force-branch.
    Interpolation and widescreen commands are no-ops. `gEXVertexZTest` drops the geometry
    it guards, because it needs a depth readback.
  - Still open: verifying against RT64 frames (needs Phase 2b, or a Linux port of
    `tools/rt64-oracle`), and sending the commits upstream.

- **Phase 2b (in progress):** `rust/recomp-render` puts fast3d behind ultramodern's
  `RendererContext` (`rust/integration/README.md`, "The fast3d renderer").
  - `RecompRdram` implements fast3d's `Rdram` over `GuestMemory`: word loads reassembled in
    guest byte order, RT64's segment and mask rules, and KSEG0 pointers (extended RDRAM,
    always on) mapping to `address - 0x80000000`, which reaches the mod heap above 8 MB.
  - Each task's microcode is identified from its `ucode_data` version string and cached.
  - VI registers become fast3d's scanout; the field-origin line is taken off `VI_ORIGIN`.
  - Diagnostics are counted by kind and printed on stderr: the Phase 3 backlog.
  - Built into `recomp-runtime`'s static library behind the `fast3d` feature
    (`-DRECOMP_RUST_FAST3D=ON`); `RECOMP_RENDERER=fast3d` selects it at startup. Zelda's
    menus need RT64's render hooks, so with fast3d the game starts straight away.
  - Checked without a GPU: fast3d walks a display list in recomp RDRAM exactly as in its
    own big-endian image, also with KSEG0 pointers (`recomp-render/tests/walk.rs`).
  - Unsafe: creating the surface from SDL's window handles (`surface.rs`, budget item 4).
  - Played on Linux (2026-10-13): title, gameplay, Stock Pot Inn, fades and the pause
    screen look right. Fixed in the fork along the way (`recomp-mm`, now `960dc9e`):
    `G_ZS_PRIM`; motion blur (S2DEX backgrounds copying framebuffers); 1/2-cycle
    `FILLRECT` through the combiner (screen fades); `.NoN` depth clamped per fragment
    with `DEPTH_CLIP_CONTROL`; `gEXVertexZTest` (light glows) in the depth-reading pass;
    color saved into depth-buffer memory (the pause background). The window surface
    asks for opaque alpha.
  - Debugging without a display: `RECOMP_RENDER_DUMP=<dir>` saves frames
    (`RECOMP_RENDER_DUMP_FRAMES`, or `touch <dir>/now` for the next
    `RECOMP_RENDER_DUMP_COUNT`), replayed headless with `examples/replay.rs` and read with
    `examples/inspect.rs`. Dumps hold RDRAM, so they're ROM-derived: never committed. `RECOMP_RENDER_SHOTS=<frames>`
    also saves what the window showed, as `shot<N>.ppm`.
  - An image that a task draws and copies to the screen itself (Gauntlet's status cards) is
    written back and the list walked again (`MAX_WRITE_BACKS` in fast3d). Frames left out in
    lockstep mode (catching up, `RECOMP_DRAW_FROM`) still draw such images, and nothing else
    (`recomp-render/src/scan.rs`), or a late joiner would have no cards.
  - Still open: frames are never written back to RDRAM, so CPU-side image work sees stale
    memory (MM's pause anti-aliasing filter; likely the Pictograph Box); no RT64
    reference frames for color checks; graphics settings ignored; Linux only.

- **Lockstep and online play (working, 2026-12-30):** Gauntlet Legends runs the same on every
  machine from the same inputs, and up to four copies play each other over UDP, joining at any
  time and recovering from a desync. How it works, how it is checked and what is missing:
  [lockstep.md](lockstep.md).

## Target games

1. **Zelda 64 first: proven ground.** [Zelda64Recomp](https://github.com/Zelda64Recomp/Zelda64Recomp)
   ships Majora's Mask on this exact stack, and its README says Ocarina of Time support is
   coming. Use MM until the OoT recomp is public, then add OoT. Known costs for fast3d:
   - Both games use **F3DZEX2**, which fast3d doesn't have yet. It's close to F3DEX2.
   - Zelda64Recomp's patches emit **RT64 extended GBI** commands (matrix groups for
     interpolation, widescreen origins, and so on). fast3d has to at least skip these safely.
   - The user supplies the ROM. Nothing ROM-derived goes in this repo.
2. **Gauntlet Legends second:** the `../gauntlet-legends-recomp` spike. It boots through
   N64Recomp + N64ModernRuntime + RT64, runs mapped code at `0xE0xxxxxx` (TLB emulation in
   `src/tlb.cpp`) and has no audio yet. Its graphics microcode may be custom; a separate
   effort is documenting it.

## Starting points

| Piece | Today | Rust source |
|---|---|---|
| Renderer | RT64 behind `ultramodern::renderer::RendererContext` (`rt64_context.cpp` in the spike) | fast3d-rs (MIT) plus an adapter crate |
| Guest ABI (`recomp_context`, `MEM_*`, LWL/LWR helpers) | `include/recomp.h` | Port `recomp.h` directly. Reuse the *design* of `retrofoundry/n64-recomp-rs` (`#[repr(C)]` context, arg/return helpers, `N64MemoryIO` derive) but **not its code: that repo has no license.** |
| Recompiler tool (~14k LoC C++) | this repo | Port in this repo |
| Runtime (ultramodern + librecomp) | N64ModernRuntime (GPL-3) | Port last, module by module. The Rust port stays GPL-3. |

## What fast3d-rs gives us, and what's missing for recomp

Already there: F3D and F3DEX2 HLE, color combiner, blender, GPU TMEM decode with texture
residency, persistent depth, framebuffer aliases for load-free TexRects, VI scanout
(`ViRegisters`), `ClearPolicy::Persist` for live games, `RenderHook` for overlay UI (egui),
capture/replay, an **rt64-oracle** tool that compares fast3d frames with RT64, structured
diagnostics (`DiagSink`), and a safe public `Rdram` trait we can implement ourselves.

Gaps, in the order we'll probably hit them:

1. **Memory layout.** `RdramImage` reads big-endian bytes at physical addresses. Recomp RDRAM
   stores native-endian 32-bit words (the `^3` / `^2` swizzle in `recomp.h`) and is addressed
   through KSEG0 (`0x80…`). Gauntlet also uses TLB addresses (`0xE0…`). Fix: our own
   `Rdram` impl. No fast3d fork needed.
2. **Microcode selection.** The caller has to pick the microcode, and only `F3d` and `F3dex2`
   exist. We have to identify it from the `OSTask` (the "RSP Gfx ucode …" version string in
   `ucode_data`, or a hash of `ucode`). We don't know Gauntlet's microcode yet. F3DEX, F3DLX,
   F3DZEX2 and S2DEX are all missing.
3. `resolution_multiplier` and MSAA are clamped to 1 in v1.
4. No CPU/GPU framebuffer coherence or write-back to RDRAM. Games that read the framebuffer
   on the CPU will draw wrong.
5. Combiner inputs `KEY_CENTER`, `KEY_SCALE`, K4 and K5 aren't wired up, and TEXTCONV other than
   `G_TC_FILT` and chroma key are rejected. Affected draws are dropped with an Error diagnostic.
6. No widescreen, no frame interpolation, no RT64 extended GBI. Gauntlet doesn't need these to
   be playable. Leave them until a target game does.

## Layout

A Cargo workspace in this repo under `rust/`:

- `recomp-abi`: `RecompContext`/`Fpr` (`#[repr(C)]`), `GuestMemory`, the `recomp_export!`
  macro, `GameFn`. Holds nearly all of the unsafe code.
- `recomp-render`: fast3d adapter. `RecompRdram: fast3d::Rdram`, microcode detection, VI
  register mapping, and a C ABI the C++ `RendererContext` shim calls into.
- `recomp-core` + binaries `n64recomp`, `rsp-recomp`, then `mod-tool`, `mod-merger`,
  `offline-mod-recomp` and `live-recomp` (cranelift in place of sljit).
- `recomp-runtime`: librecomp and ultramodern. `src/cxx/` joins it to what C++ is left (MM);
  with the `host` feature there is none (Gauntlet).
- `recomp-shell`: the window, input and sound.
- `recomp-lockstep`: deterministic and online play ([lockstep.md](lockstep.md)).

Which side hosts the build:
- **First:** the C++ CMake app stays the host and links Rust static libraries through
  [Corrosion](https://github.com/corrosion-rs/corrosion). `cbindgen` writes the headers.
- **Finally (end of phase 5):** Cargo hosts the build and compiles the generated C with the
  `cc` crate. CMake goes away. Gauntlet is there; MM is not.

### Guest memory

- `GuestMemory` is created once from the runtime's mapping. Inside, it's
  `&'static [AtomicU32]`. Creating that slice is one `unsafe` block. The mapping lives as long
  as the process and is word-aligned.
- Byte and halfword accessors apply the same `^3`/`^2` swizzle as `recomp.h`. Relaxed atomics
  compile to plain loads and stores on x86-64 and ARM64.
- **Why atomics:** C game threads, the graphics thread (Rust) and audio all touch the same
  memory at once. A `&[u8]` or `&mut [u8]` over it would be undefined behavior in Rust.
- **Remaining caveat:** the C side's stores are still plain stores. That cross-language race
  is the same one every emulator has, and it's documented in one place.
- **Gauntlet's TLB:** its `0xE0…` pages are memfd aliases of RDRAM inside the 4 GB reservation.
  The runtime makes them (`recomp-runtime/src/host/tlb.rs` and `memory.rs`).
- Allocation for reference: 512 MB of KSEG0 committed inside a 4 GB reservation. Mod RAM is at
  `0x81000000`. **Masking addresses to 8 MB would be wrong.**

### The unsafe budget (the complete list)

1. Creating the `GuestMemory` view from the runtime's pointer, and reaching the address
   range reserved around RDRAM through it (TLB-mapped pages, as the C `MEM_*` macros do).
2. `recomp_export!`: turning `(*mut u8, *mut recomp_context)` from game code into
   `(&GuestMemory, &mut RecompContext)`. The body of every exported function is safe code.
3. `GameFn::call`: calling an `unsafe extern "C" fn(*mut u8, *mut recomp_context)`
   (`LOOKUP_FUNC` targets, thread entry points).
4. Creating a wgpu surface from the SDL window's raw handles (not needed with `recomp-shell`).
5. The C boundary with the runtime still in C++ (`recomp-runtime/src/cxx/`), both ways:
   one thin safe wrapper per C function Rust calls, and the `recomp_rs_*` entry points C++
   forwards into (taking C strings and buffers), plus the libultra functions the C++ calls
   by their C names (`osSendMesg`). No other module touches C. It shrinks as those parts are
   ported.
6. In `recomp-runtime/src/host/`, for games with no C++: reserving and aliasing the game's memory
   (`memory.rs`; on WebAssembly `memory_wasm.rs` and `recomp-abi`'s `pages.rs`), reading the
   recompiler's function table and answering the calls recompiled code makes with plain C
   arguments, such as `get_function` (`functions.rs`), and, in a browser, calling JavaScript
   (`web.rs`). A game's own code needs one wrapper more, to call recompiled functions by name.

CI fails if `unsafe` appears outside these modules (a grep check plus `forbid` attributes).

## Phases

Every phase has an exit check. Don't start the next phase until it passes.

### Phase 0: baselines (days)

- Build Zelda64Recomp (MM) unchanged with RT64.
- **Golden recompiler output.** Run the current C++ `N64Recomp` and `RSPRecomp` on
  Zelda64Recomp's configs (`us.rev1.toml`, `patches.toml`, the aspMain/njpgdspMain RSP configs).
  Then do the same for Gauntlet's `gauntlet.us.toml`. Record hashes of everything they write.
- **Golden frames.** Pick a few deterministic points (boot logo, title, character select,
  first level) and save RT64 screenshots plus fast3d captures of those frames.
- **Microcode inventory.** In each game's `send_dl`, log the "RSP Gfx ucode …" version
  string from `task->t.ucode_data`. MM should report F3DZEX2. Gauntlet's is being documented
  separately (it may be custom).
- **RT64 extended GBI inventory.** List which `gEX*` commands MM's patches emit.
- **Exit:** the golden corpus reproduces and both inventories are written down.

### Phase 1: `recomp-abi` (1–2 weeks)

- Port the context and memory semantics from `recomp.h`: `MEM_W/H/B/HU/BU`, `SD`,
  `load_doubleword`, LWL/LWR/SWL/SWR, LDL/LDR/SDL/SDR, `DMULT`/`DDIV`.
- Build `GuestMemory`, `recomp_export!` and `GameFn`.
- Tests:
  - Layout: compile a C file that prints `offsetof`/`sizeof` for `recomp_context` (built with
    `cc` in `build.rs`) and assert they match the Rust struct.
  - Memory: property tests that run each accessor in Rust and in a C reference, on the same
    buffer.
- **Exit:** one runtime function in the spike, a small stub from `game_funcs.c` or
  `osGetMemSize_recomp`, is replaced with a Rust export, and the game still boots.

### Phase 2: fast3d inside Zelda64Recomp (MM), then Gauntlet

- **2a, prerequisites in fast3d-rs, sent upstream:**
  - Add F3DZEX2 (the NoN variant MM uses), using `hle/rsp_f3dex2.rs` as the template.
  - Add S2DEX (MM uses it for 2D backgrounds and sprites).
  - Handle the RT64 extended GBI commands MM uses (opcode `0x64`, `rt64_extended_gbi.h`):
    - **Can be no-ops at first:** matrix groups, `EditGroupByAddress`, the alignment setters,
      `SetRefreshRate`, `ForceUpscale2D`, `SetDitherNoiseStrength`, `SetRDRAMExtended`,
      `Enable`. Without them we only lose interpolation and widescreen.
    - **Need real implementations:**
      - `gEXVertex`, `gEXTextureRectangle` and `gEXFillRectangle` draw geometry.
      - The `Push`/`Pop` state commands change render state.
      - `VertexZTest` / `EndVertexZTest` changes which geometry draws.
      Treating any of these as no-ops would drop or corrupt geometry.

- `recomp-render`:
  - `RecompRdram` handles the swizzle, KSEG0/TLB translation and segment table.
  - Microcode detection from the `OSTask`.
  - A `ViRegs` → `fast3d::ViRegisters` mapping.
  - The `Renderer` is owned by the graphics thread.
- C++ side: add a `fast3d_context.cpp` next to each game's RT64 context
  (Zelda64Recomp's `src/main/rt64_render_context.cpp`, the spike's `src/rt64_context.cpp`). It implements
  `RendererContext` and forwards `send_dl`, `update_screen`, `send_dummy_workload`,
  `update_config`, `get_display_framerate` and `get_resolution_scale` (returns 1) to Rust.
  A CLI flag or env var picks the renderer, so RT64 stays available as the reference.
- Window: build a wgpu surface from the SDL window, on XWayland as now.
- Validate:
  - Run with `LogSink`, play from the title screen into gameplay (MM: title → Clock Town),
    and collect every
    `Unsupported*` or `MemoryRead` diagnostic. That list becomes the Phase 3 backlog.
  - Compare the golden frames using fast3d capture + `tools/rt64-oracle`.
- **Exit (MM):** the title screen and Clock Town render with no Error diagnostics, and the
  golden frames match RT64 within tolerance.
- **Then Gauntlet:** add its microcode, whatever the separate documentation effort finds,
  and repeat the same checks.
  - (2026-12-22) Gauntlet streams its display list: it submits the graphics task as soon as
    the list starts and ends it so far with `de010000 <own address>`, a branch to itself that
    the RSP spins on until the CPU writes more commands over it. A renderer that reads the
    list straight away walks a half-written list, which produced the "garbage" commands
    (unknown opcodes `0xB0`/`0x24`/`0x3C`, a nonsense cull range) and RT64's segfault in
    `drawIndexedTri`. `RecompRdram` now waits at such a branch, as the RSP does (up to 2 s), in
    the live renderer only; dumps are taken after the walk. With fast3d, Gauntlet's
    controller-pak warning screen renders with no errors. RT64 still has the bug: its
    integration would need the same wait.
  - (2026-12-29) Character select draws its footer strip into an offscreen image once and
    copies it to the screen every frame through TMEM (`LoadTile` from `0x401F40`). fast3d keeps
    drawn images on the GPU, so the loads were refused (about 1,000 errors a second) and the
    strip went missing. fast3d `fb1a95e` writes such an image back to guest memory, converted
    to its guest format, and walks the list again (one GPU stall per image). `RecompRdram`
    opts in with `images_are_memory` and `write_bytes`. MM does no write-backs in its intro.
  - (2026-12-29) Character select text and button icons were garbled. Two fast3d bugs:
    - Rectangles sampled at the fragment center, half a texel from the pixel corner where the
      RDP samples. With bilinear filtering, every 1:1 sprite blended half of the next texel
      (the next glyph in the font sheet). A bilinear rectangle with whole-texel steps now
      samples at the corner.
    - A LoadBlock tile whose row is not a whole TMEM word (the 17-byte CI8 button icons,
      padded to 24 bytes) took the linear compatibility decode, which assumes packed rows.
      When the load's DXT matches the tile line, and doesn't match what libultra's `CALC_DXT`
      gives a packed row, the decode now follows the tile line, as the hardware does.

### Phase 3: closing fast3d's gaps, upstream first (ongoing)

- Order the work by the games' diagnostic lists, not by guesses. Likely candidates:
  - framebuffer write-back
  - `resolution_multiplier` > 1
  - the unwired combiner inputs
- Every fix comes with an rt64-oracle fixture.
- Seen in play (MM, fast3d, 2026-12-13; RT64 draws both correctly):
  - The fall into the hole at the start: the multicolored mask faces in the background are
    missing and the screen is black. **Fixed** (fast3d f2a875b, confirmed in play 2026-12-15):
    the background is drawn with the NOISE combiner input, which fast3d refused. NOISE is random
    per pixel, so its test checks properties (grey, varied, centred), not an rt64-oracle image.
  - The sunrise outside the Clock Tower: its texture is drawn wrong. **Fixed** (fast3d cf0c9c7):
    the sun is drawn with texture perspective off (G_TP_NONE), where hardware samples triangles
    at half their coordinates, as RT64 does. fast3d sampled the full range: two side-by-side suns
    and a strip of display-list bytes. Found by logging RT64's tile state for the same draw.
  Capture these frames (with the `[fast3d]` diagnostics) before guessing at a cause.
- Talk to retrofoundry (their Discord) before large features, and keep our local patch stack
  small.

### Phase 4: the recompiler tool (alongside phases 2–3, 1–2 months)

Each step has to produce **byte-identical** output against the phase 0 corpus.

1. ✅ Foundations (`rust/n64recomp`; the libstdc++/{fmt} equivalents are in `rust/recomp-core`):
   - `operations.{h,cpp}` tables
   - `context.h` types
   - `config.cpp` (the `toml` crate, with toml++'s conversions in `tomlx.rs`)
   - `symbol_lists.cpp` (generated from the C++ source by `build.rs`)
   - `elf.cpp` and the symbol-file loader (a small ELF32 reader, not the `object` crate,
     to keep ELFIO's exact behavior)
   - `mdebug.{h,cpp}`
2. ✅ `analysis.cpp` (jump tables), `recompilation.cpp`, and `Generator` as a trait with
   `CGenerator` as its first implementation.
3. ✅ The `N64Recomp` binary (`src/main.cpp`). Output for MM's configs and
   `gauntlet.us.toml` is identical.
4. ✅ `RSPRecomp` (`RSPRecomp/src/rsp_recomp.cpp`), checked against MM's RSP outputs. It
   also unblocks Gauntlet's audio (`aspMain`).
5. `RecompModTool`, `RecompModMerger`, `OfflineModRecomp`, only once mods are in scope.
6. `LiveRecomp` on cranelift, last.

Notes:
- The `lib/rabbitizer` submodule (`e0d8003`, rabbitizer 1.7.10) is a Cargo package itself,
  so the tools use it as a path dependency and instruction decoding can't drift.
- Upstream N64Recomp keeps changing. Port each upstream commit and add a golden or
  differential case for it.
- To switch Zelda64Recomp's build to the Rust tools, copy `rust/target/release/N64Recomp`
  and `RSPRecomp` into its root, as `BUILDING.md` does for the C++ ones.

### Phase 5: the runtime (months, one module at a time)

- Replace N64ModernRuntime's C++ one file at a time. Each Rust module exports the
  **same `extern "C"` symbols** (`osX_recomp(uint8_t* rdram, recomp_context* ctx)`), so the
  generated C and the remaining C++ link unchanged. Order:
  1. Leaves: `math_routines`, `print`, `euc-jp`, `ultra_stubs`.
  2. Saves: `eep`, `pak`, `flash`.
  3. PI/DMA, plus the spike's `boot.cpp` and `tlb.cpp`.
  4. The scheduler core: `mesgqueue`, `timer`, `events`, `threads`, `scheduling`.
     Keep the one-game-thread-at-a-time semantics exactly.
  5. Audio, input, config.
  6. Mods last.
- **Exit per module:** MM (then Gauntlet) boots and the golden frames still match.
- Progress:
  - Step 1 (2026-10-13): `math_routines`, `print` and `ultra_stubs` are in
    `recomp-runtime` (`math.rs`, `print.rs`, `stubs.rs`). `recomp-runtime-ctest` runs each
    against a verbatim copy of the C++ on the same registers, including the inputs C++
    leaves to x86 (shifts past 63, out-of-range float to `int64_t`). `osUnmapTLBAll` is
    behind the `tlb-stub` feature (`RECOMP_RUST_TLB_STUB`), off for Gauntlet, which has its
    own. `euc-jp` isn't ported: only commented-out code used it.
  - Step 2 (2026-10-13): the save commands `eep`, `flash` and `pak` are in `recomp-runtime`.
    They call librecomp's save buffer in `pi.cpp` (C entry points `recomp_save_*`), so save
    files are still written by the same C++; that backend moves with PI in step 3.
    `recomp-runtime-ctest` runs 20k random save calls through Rust and through the C++, each
    on its own guest memory and stand-in save buffer, and compares save bytes, memory,
    registers and `osSendMesg` calls after each one.
  - Step 3a (2026-10-13): the PI exports (`osPiStartDma`, `osEPiStartDma`, `osEPiReadIo`,
    cart/drive handles) are in `recomp-runtime/src/pi.rs`, reading the ROM librecomp loaded
    (lent per call through `cxx::with_rom`) and SRAM through the save buffer. 3,000 random
    PI calls run against the C++ on the same ROM. Next, 3b: the save buffer, its writer
    thread and the `.temp`/`.bak` file handling, which C++ startup and the mod API call into.
    Gauntlet's `boot.cpp`/`tlb.cpp` wait until its maintainer agrees.
    Gauntlet then showed 3a's tests had only used RDRAM addresses: it DMAs into its
    TLB-mapped segment (`0xE03FF768`), which the C++ reaches through the 4 GB reservation
    `tlb.cpp` maps pages into. `GuestMemory` now knows the reservation
    (`recomp_abi_install_guest_memory_reserved`), the renderer stays bounded to RDRAM, and
    the PI test DMAs past RDRAM too.
  - Step 3b (2026-10-14): the save file is in `recomp-runtime/src/saving.rs`: the in-memory
    save, the saving thread that coalesces writes, and the `.temp`/`.bak` handling.
    `ultramodern::init_saving`, `change_save_file`, `get_save_file_path` and
    `join_saving_thread` forward to it, so startup, shutdown and the mod API are unchanged;
    the save commands call it directly. `recomp-runtime-ctest` compiles librecomp's own
    backend (verbatim from `pi.cpp` and `files.cpp`) and runs both on real files in scratch
    folders: an existing file, a backup-only file, a short file, bursts of writes, and a save
    that can't be written; the in-memory save, guest memory and every file must match.
  - Step 4a (2026-12-12): thread queues, run-queue decisions and message queues
    (`threadqueue.cpp`, `scheduling.cpp`, `mesgqueue.cpp`) are in `recomp-runtime/src/sched`.
    The host threads are still `threads.cpp`'s: the scheduler pauses and resumes them through
    four C functions it exports, behind a `Host` trait. Rust exports `osCreateMesgQueue`,
    `osSendMesg`, `osJamMesg`, `osRecvMesg`, `pause_self` and `yield_self*` by their C names
    (the `scheduler` feature, on in game builds), and ultramodern's C++ functions forward to
    the rest. Destroying a thread still throws `ultramodern::thread_terminated` from inside a
    wait, so every Rust function that can reach one is `extern "C-unwind"`.
    `recomp-runtime-ctest`'s `sched` test runs 200 random scripts of 400 operations through
    the Rust and verbatim copies of the C++: blocking sends and receives, jams, host-thread
    messages, priority hand-overs. When a thread pauses, the script has another thread act
    (receive from the queue it's blocked on, say) and then resumes it. Results, guest memory,
    the running queue and every pause must match; about 9,000 pauses are checked.
    Kept as in the C++, to fix after the port: `thread_queue_remove` only looks at the head
    of the queue, so removing any other thread loops forever, and it leaves the removed
    thread's `queue` field set. (`osSetThreadPri` and `osDestroyThread` on a queued thread
    that isn't first in its queue would hang.)
  - Step 4b (2026-12-12): game threads (`threads.cpp`) are in
    `recomp-runtime/src/sched/threads.rs`: one host thread per `OSThread`, handing over
    through semaphores, with `osCreateThread`, `osStartThread`, `osStopThread`,
    `osDestroyThread`, `osSetThreadPri`, `osGetThreadPri` and `osGetThreadId` exported by
    their C names. The `OSThread`'s 8-byte `context` field holds an id instead of a host
    pointer. A destroyed thread now ends with a Rust panic carrying `ThreadTerminated`
    (raised with `resume_unwind`, so silent), caught at the thread's entry; any other panic
    aborts. librecomp runs the game's entry point through Rust so the main thread can end
    the same way, and exports `run_thread_function` and the thread-name callback to Rust.
    `recomp_export!` functions and `RecompFunc` are now `extern "C-unwind"` (same calling
    convention), since that unwind passes through recompiled code.
    `recomp-runtime-ctest`'s `threads` test runs 600 scenarios on real host threads through
    the Rust and verbatim copies of the C++ (`threads.cpp` with the 4a files). Scripted
    threads send, jam and receive messages, create, start, stop and destroy threads
    (themselves included) and change priorities, under an idle thread that ends the
    scenario; the log of every call and result, and guest memory, must match. Dropping the
    run-queue check after a priority change fails it at seed 121.
    Booted by the user on 2026-12-13 (built with the root `justfile` on another machine,
    RT64): the intro, cutscenes and early gameplay are normal, on RT64 and on fast3d
    (fast3d's own drawing gaps are listed under phase 3). A save converted from an
    emulator's `.fla` (32-bit words byte-swapped, padded to 128 KiB) loads correctly.
  - Step 4c (2026-12-14): the clock and timers (`timer.cpp`) are in
    `recomp-runtime/src/sched/timer.rs`: `osGetCount`, `osSetCount` (a no-op, as the C++'s
    assert is in release), `osGetTime`, `osSetTime`, `osSetTimer`, `osStopTimer` and the timer
    thread, whose messages go through the scheduler's queue from host threads. ultramodern's
    `init_timers`, `get_speed_multiplier`, `time_since_start` and `get_start` forward to it,
    so the C++ VI thread and the UI run on the Rust clock. `RECOMP_SPEED=<n>` (1 to 64) speeds
    the clock and VIs up for testing, in the Rust and (through `runtime.patch`) the C++ timer.
    The active timers keep the timestamp they were inserted with, where the C++ `std::set`
    re-reads guest memory and is corrupted if a timer is set again while active.
    `recomp-runtime-ctest`'s `timer` test compares the tick conversions exactly over 200,000
    inputs, `osSetTime`/`osGetTime`, and a real-time scenario of six timers (one-shot,
    repeating, stopped, set again) run beside a verbatim copy of `timer.cpp`: the messages and
    their order, return values and guest memory (bar timestamps) must match. Not reloading a
    repeating timer, or ignoring the interval when the countdown is 0, fails it. Stable over
    15 release runs.
  - Step 4d (2026-12-14): the VI half of `events.cpp` is in
    `recomp-runtime/src/sched/events.rs`: the two VI states, `osViSetMode`, `osViSwapBuffer`,
    `osViSetEvent`, `osViSetSpecialFeatures`, `osViBlack`, `osViRepeatLine`, the framebuffer
    getters, `osSetEventMesg`, the SP/DP/SI completion messages, `total_vis` and the VI
    thread itself. The graphics and RSP task threads stay in C++, since they drive the
    renderer through `RendererContext`; the Rust VI thread queues their screen updates through
    `recomp_events_screen_update`. A mode never set reads as zeros where the C++ would read
    through a null pointer (the dummy mode is always set first in practice).
    `recomp-runtime-ctest`'s `events` test runs both VI threads on a clock the test owns,
    stepping them one VI at a time (sometimes several VIs at once) for 4000 VIs, with random
    `osVi*`, event and completion calls, edits to the game's modes, the game starting partway
    and speed changes between VIs: every message, screen update, VI count and wake time must
    match the verbatim `events.cpp`. Its copy gets the test clock through a stand-in
    `std::chrono::high_resolution_clock` declared inside its namespace. Breaking `osViBlack`,
    the retrace count or the dither filter's antialias bits fails it within 50 VIs.
    That completes the scheduler core (step 4) apart from the graphics and RSP task threads,
    which move with the renderer interface.
  - Step 4e (2026-12-18): the graphics and RSP task threads (the rest of `events.cpp`) are in
    `recomp-runtime/src/sched/tasks.rs`: `submit_rsp_task`, the graphics thread's action
    queue (display lists, screen updates, config changes), the RSP task thread,
    `trigger_config_action`, `get_vi_regs`, `get_display_refresh_rate` and
    `get_resolution_scale`. The Rust VI thread now queues screen updates directly.
    The renderer stays C++: the graphics thread drives `RendererContext` through one C call
    per method (`recomp_renderer_*` in `runtime.patch`), behind a `Renderer` trait. The shim
    keeps the window handle and the last accepted graphics config, so Rust never sees either
    (the handle is a struct on Windows and macOS). `init_events` still shows the setup error
    message box, from the result the Rust start returns.
    `recomp-runtime-ctest`'s `tasks` test runs 40 scenarios (every eighth with a renderer that
    fails to come up) through the Rust and the verbatim `gfx_thread_func`, `task_thread_func`
    and `submit_rsp_task`, against a stand-in renderer and RSP that log every call. Each
    scenario has 60 bursts of graphics tasks, other RSP tasks, screen updates and config
    actions, waits for both sides to finish, and changes whether the game has started, the
    renderer's reports and the config between bursts. Both threads' logs (with the task words
    and the VI registers the renderer reads), the refresh rate, the resolution scale and the
    setup result must match. Each of seven planted bugs fails it: the SP message after the
    display list, instant present every time, the registers stored after the screen update,
    the setup result or the scale dropped, the init callbacks swapped, graphics tasks sent to
    the RSP thread. Stable over 15 runs.
    Not covered: the RSP task thread reads its task when it runs, not when it is submitted,
    and the test never changes a task in between (that would race).
    That completes the scheduler core (step 4).
  - Step 5a (2026-12-21): controllers and rumble (librecomp's `cont.cpp`, ultramodern's
    `input.cpp`) are in `recomp-runtime/src/cont.rs`. The game's input callbacks stay C++
    (`recomp_input_*` in `runtime.patch`). Owning the input path in Rust is the hook for
    input recording, replay and netplay (the Gauntlet multiplayer goal).
    Fixed to match libultra (a second commit), since Gauntlet's four players need them: the
    connected-port bit pattern now has every connected port's bit (the C++ wrote `=` for
    `|=`, keeping only the last), and every channel read gets its `err_no`, a pad that doesn't
    answer included (the C++ left that pad's old guest data). Channels not read (fewer than
    four set with `osContSetCh`) are left alone, where the C++ copied uninitialized stack
    memory. MM connects only port 1, so its bit pattern is unchanged; ports 2 to 4 now read
    as not answering, as on hardware with no pads.
    `recomp-runtime-ctest`'s `cont` test makes 30,000 random calls of all 13 exports against
    verbatim copies, changing the four ports' answers between calls; registers, guest memory,
    SI messages and every callback call must match. The reference carries the two fixes as
    marked edits. Each of seven planted bugs fails it, and so does reverting either fix.
- At the end, switch the build so Cargo hosts it (see Layout).
  - Step 5b (2026-12-30): Gauntlet's window, keyboard, gamepads and sound are in
    `recomp-shell` (winit, gilrs, cpal) instead of SDL, and it is built without RT64 (an
    option, for comparing) and without mods (`RECOMP_MODS`). MM keeps all three. The same
    scripted level gives the same memory for 5,211 frames and the same pictures as the SDL
    build. Keys and focus were tried on a private X server, and a gamepad with `uinput`.
    The entry points return C's `bool` as a byte: rustc 1.99.0 leaves the rest of the byte
    undefined for a Rust `bool` (1.99.1 doesn't).
  - Step 5c (2026-12-30): Gauntlet is a cargo program with no C++. `recomp-runtime`'s `host`
    feature (`src/host/`) has what was left of librecomp and ultramodern (startup, the ROM,
    function lookup, the libultra calls' argument passing) and the TLB emulation; the game's
    own glue is Rust in its repo, and only the recompiled code is C. MM keeps the C++ runtime:
    its menus and mods need it. What Rust gets from C++ is in one file, `src/cxx/imports.rs`,
    and `src/host/imports.rs` has the same functions in Rust. Checked against the C++ build:
    the same memory for 5,211 frames of the scripted level and the same pictures, the same CPU
    use, and an online game between the two builds. `tests/host.rs` covers the parts that need
    no game. Its C++ build was then deleted, and with it `recomp-shell`'s C interface.
    Memory can't be compared that way for MM: two runs of one build already differ
    from the first frames on.

### Phase 6 (optional): generating Rust instead of C

- Only after phases 1–5. Add a `RustGenerator` next to `CGenerator`:
  - `loop { match block }` in place of `goto`
  - `GuestMemory` accessors for memory
  - explicit FP rounding in place of `fenv`
  - a function table in place of weak-symbol patching
- Measure build time and frame time on MM before going any further.

### Phase 7: in a browser

So that a friend can join a game of Gauntlet without building anything.

- **Step 1 (2026-12-30): the game runs in WebAssembly, and is the same there.** Without picture,
  sound or network, in Node (Chrome's engine; not tried in a browser yet).
  - Built for `wasm32-wasip1-threads`, so game threads stay threads. `rust/wasm/wasi.mjs` is the
    part of WASI that needs, and `rust/wasm/node.mjs` runs a program with it, each thread in a
    worker.
  - `recomp-runtime`'s `host` feature alone is the runtime without a window; `desktop` adds it.
  - WebAssembly can't show memory at two addresses, so on it `recomp.h` looks up each guest page
    (`recomp_pages`), and the TLB changes that table.
  - Rust can't unwind there. A thread that ends itself hands over and then sleeps for good.
  - **Float to integer:** what doesn't fit gives the lowest integer on x86 and the nearest one in
    WebAssembly and on ARM. `recomp.h` now always gives the lowest.
  - **Result:** the game's memory was the same as on Linux after each of 65,000 frames, in five
    games of random play, and the headless game runs at some 440 frames a second (950 natively).
    `tools/wasm-check.sh` in Gauntlet's repo repeats the comparison.
  - **NaN:** its bits differ between x86 and ARM, also in WebAssembly. An instrumented build found
    none in 45,000 frames, nor a conversion that doesn't fit, but those reached only about half
    of the game's float instructions.
- **Step 2 (2026-12-30): the picture, in Chrome.** The player chooses the ROM on a page, and the
  game runs and is drawn there. No input, sound or network yet.
  - `rust/wasm/build.sh` puts a folder together, and `serve.mjs` serves it with the headers that
    shared memory needs. `page.mjs` starts the game: each thread is a worker (`thread.mjs`), and
    its files are in shared memory (`files.mjs`).
  - WebGPU needs wasm-bindgen, which there isn't for WASI. So the renderer is a module of its own,
    `rust/recomp-web`, in a worker of its own (`renderer.mjs`), with a copy of the game's memory
    (8 MB, about a millisecond), made for each task. The game adds to a display list after it
    submits it, so with the feature `web` lockstep mode hands a task over when it is done. Only
    lockstep mode works in a browser.
  - A browser can't wait for the GPU, but drawn images have to come back into (the copy of)
    memory. fast3d's `process_dl_async` awaits them.
  - **Speed:** at first 12 frames a second. Chrome gives a buffer that is mapped at creation its
    own memory from the driver, at half a millisecond each; now the queue writes them. With
    faster TMEM and memory reads, a level could run at 80 to 100 on a GTX 1660, and at the
    game's own speed it is steady at 60.
  - **Result:** the same memory as on Linux after each of 5,211 frames, and the same pictures as
    the desktop game's, to the pixel, in the three frames compared (NVIDIA in both). Tried in
    Chrome 159 and headless Chromium on Linux only: not in Firefox or Safari, on other systems,
    nor on other graphics cards.
  - On Linux, Chrome doesn't use the graphics card for WebGPU by itself: see the README of
    Gauntlet's repo.
- **Step 3 (2026-12-30): the keyboard and gamepads, in Chrome.** The page (`input.mjs`) writes what
  is pressed into shared memory, and `recomp-shell`'s `web.rs` reads it there, so a game maps
  buttons as it does on the desktop. Only gamepads whose layout the browser knows ("standard")
  are used. Tried in Chrome on Linux with a virtual Xbox 360 pad.
- **Step 4 (2026-12-30): playing together, through a local server.** `serve.mjs` also passes
  datagrams between pages (`relay.mjs`, over WebSocket): a host gets a code, and others join with
  it or a link. The protocol is the desktop's, on another `Socket` (`net/link.rs`); a worker
  (`net.mjs`) and a ring in shared memory (`net-ring.mjs`) stand in for UDP. The relay also tells
  who left, so closing a tab stops nobody.
  - **Result:** two pages had the same memory in all of 8,000 frames but the 99 after one was
    given wrong inputs on purpose, after which it got back in step by itself. Joining, leaving and
    a hidden tab were tried in Chrome, all on one machine.
  - From other machines a browser wants HTTPS (for shared memory and WebGPU), which `serve.mjs`
    leaves to a proxy in front. Under any name but localhost it takes an access code, as the folder
    holds the game's code (`site.mjs`). Tried behind a TLS proxy with a round trip of some 75 ms:
    both at 60 frames a second, with an input delay of 4 frames. Not yet over the internet.
  - WebSocket is TCP, so a lost packet delays those behind it; WebRTC wouldn't.
  - A browser and a desktop game can't play together yet: nothing joins the relay to UDP.
- **Step 5 (2026-12-31): sound,** on the desktop and in a browser. Gauntlet's audio microcode
  (its own, which works through voice records, not a command list) is recompiled by RSPRecomp
  and run with N64ModernRuntime's vector unit (`recomp-runtime/include/librecomp`,
  `c/rsp.cpp`), built in WebAssembly without a C++ library. The audio interface's event is timed
  by the frames (`sched/events.rs`): sent once a frame, as before, the game made half the sound
  it plays. A page plays it through an AudioWorklet reading a ring in shared memory
  (`sound*.mjs`); both it and the desktop play up to 0.5% faster or slower to keep about 60 ms
  queued, as the clocks drift.
  - **Result:** 50.01 s of sound in 3,000 frames, the same on both clocks, and memory identical
    in WebAssembly for 8,000 frames. In headless Chromium the queue stayed between 45 and 60 ms
    for 25 s.
- Still to do: keeping saves, WebRTC, and the check on return addresses that
  `cxx/state.rs` makes before it takes over another machine's game, which has no counterpart in
  WebAssembly.

## Open decisions

1. **Where the runtime port lives:** this repo, a fork of N64ModernRuntime, or a new repo.
   Runtime code stays GPL-3 either way. The tool and render crates can stay MIT.
2. **fast3d-rs:** contribute upstream (preferred) or keep a long-lived fork.
3. **n64-recomp-rs:** ask retrofoundry to add a license if we want to use its code directly.
   Otherwise write our own from `recomp.h`; it's under 1k lines.
