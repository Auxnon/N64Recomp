# Linking the Rust runtime into Zelda64Recomp

These are the steps used to build Zelda64Recomp (`b65c482`, Majora's Mask US) against
`rust/recomp-runtime`. The checkout is expected next to this repo, at `../Zelda64Recomp`.

The `justfile` at the repo root does all of it, from a fresh clone and a retail ROM
(`.z64`, `.v64` or `.n64`, SHA-1 `d6133ace…`):

```sh
just mm /path/to/majoras-mask-us.z64   # deps check, recompilers, clone + patch, decompress, generate, build
just run                               # RT64; pick the retail ROM when asked
just run-fast3d                        # fast3d (run `just run` once first)
```

`just --list` shows the single steps; `just zelda=/other/dir …` moves the game checkout.
`decompress_mm.py` does step 3 of Zelda64Recomp's `BUILDING.md` with only the Python
standard library. With the game checkout elsewhere, pass this repo's path to CMake as
`-DN64RECOMP_RUST_PORT_DIR=…` (the default is `../n64recomp`).

1. Clone and generate code as in Zelda64Recomp's `BUILDING.md`, using `N64Recomp` and
   `RSPRecomp` built from this repo.
2. Apply the patches:

   ```sh
   cd ../Zelda64Recomp
   git apply ../n64recomp/rust/integration/zelda64recomp.patch
   git -C lib/N64ModernRuntime apply ../../../n64recomp/rust/integration/runtime.patch
   ```

   - `zelda64recomp.patch` (Zelda64Recomp itself):
     - Adds the `RECOMP_RUST_RUNTIME` CMake option.
     - Downgrades clang 22's `-Wincompatible-pointer-types` error in `patches/Makefile`.
     - Drops `-static-libstdc++`, because Fedora doesn't install `libstdc++.a` by default.
     - With `RECOMP_RUST_FAST3D` as well, adds the fast3d renderer (see below).
     - Guards three UI calls the game makes without the menus (graphics-options refresh,
       fullscreen toggle, mouse activation) and quits directly on window close under fast3d.
   - `runtime.patch` (N64ModernRuntime): behind `RECOMP_RUST_RUNTIME`, removes the C++
     functions the Rust crate replaces (or forwards them to it), exports the few C++ pieces
     Rust calls back into (the save type, the ROM, `threads.cpp`'s host threads, the
     renderer's `RendererContext` and the RSP microcode) and
     registers RDRAM with `recomp_abi_install_guest_memory`. It also adds `RECOMP_SPEED=<n>`
     to the C++ timer, which the Rust timer has too. `RecompRustRuntime.cmake`
     defines `RECOMP_RUST_RUNTIME` for both `librecomp` and `ultramodern`.
3. With clang 22, also move the runtime's pinned fmt to 12.1.0:
   `git -C lib/N64ModernRuntime/N64Recomp/lib/fmt checkout 407c905e`.
   Upstream N64Recomp made the same change in `81213c1`.
4. Configure. The extra C++ flags work around clang 22 and newer libstdc++ headers in
   RT64's imgui and RmlUi:

   ```sh
   cmake -S . -B build-cmake -G Ninja -DCMAKE_BUILD_TYPE=Release \
     -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++ \
     -DCMAKE_CXX_FLAGS="-Wno-error=uninitialized-const-pointer -include cstdint" \
     -DRECOMP_RUST_RUNTIME=ON
   cmake --build build-cmake --target Zelda64Recompiled -j6
   ```

   `-DRECOMP_RUST_RUNTIME=OFF` gives the unmodified C++ runtime.

## Checking which implementation is linked

```sh
nm build-cmake/Zelda64Recompiled | grep -E ' (osGetMemSize_recomp|recomp_abi_install_guest_memory)$'
```

With the Rust runtime, both symbols are present, and `osGetMemSize_recomp` calls
`recomp_abi::export::enter` before writing `$v0`.

## The fast3d renderer (phase 2b)

`rust/recomp-render` draws with [fast3d-rs](https://github.com/Auxnon/fast3d-rs/tree/recomp-mm)
in place of RT64. It is built into the Rust runtime library and chosen when the game starts,
so RT64 stays available for comparison.

1. Configure with both options and build as above:

   ```sh
   cmake -S . -B build-cmake ... -DRECOMP_RUST_RUNTIME=ON -DRECOMP_RUST_FAST3D=ON
   cmake --build build-cmake --target Zelda64Recompiled -j6
   ```

   `zelda64recomp.patch` adds `fast3d_render_context.cpp` to the game and makes
   `zelda64::renderer::create_render_context` return it when asked.
2. Run with `RECOMP_RENDERER=fast3d`:

   ```sh
   RECOMP_RENDERER=fast3d ./Zelda64Recompiled
   ```

   Without the variable the game uses RT64 as usual.

What to expect:

- **No menus.** Zelda64Recomp draws its launcher and settings with RmlUi through RT64's
  render hooks, which fast3d doesn't have. With fast3d the game starts on the first screen update, using
  the ROM chosen earlier from the RT64 launcher, so run the RT64 build once first.
- **Debug warp without the menu.** Press F9 to apply `RECOMP_WARP="<scene>/<entrance>"`
  and `RECOMP_WARP_TIME="<day>:<hh>:<mm>"`. The names are the debug menu's, from the game's
  `src/game/scene_table.cpp`, and an entrance can also be given by number. A wrong name prints
  the choices, prefixed `[warp]`. Example:
  `RECOMP_WARP="South Clock Town/From Clock Tower" RECOMP_WARP_TIME=1:06:00 just run-fast3d`.
- **Output on stderr**, prefixed `[fast3d]`:
  - the adapter and each microcode the game loads;
  - the first three diagnostics of each kind, then a count of every kind every 600 frames
    and at exit. `RECOMP_RENDER_DIAG=all` prints every diagnostic.
  - `RECOMP_RENDER_LOG=info` (or `debug`, `trace`) shows fast3d's own log.
- A display list that faults reading memory is dropped whole, so a black or frozen frame
  with `MemoryRead` diagnostics points at an address problem.
- The window is created by SDL (or recomp-shell, below) on X11 or Wayland. Graphics settings, resolution scaling,
  widescreen and frame interpolation are ignored.

### Gauntlet Legends

[gauntlet-legends-recomp](https://github.com/Auxnon/gauntlet-legends-recomp) (expected at
`../gauntlet-legends-recomp`) needs nothing from this folder: it is a cargo program on
`recomp-runtime` with the `host` feature, which replaces the last of N64ModernRuntime for a game
with neither mods nor menus. `cargo build --release` there also compiles the game's recompiled C.

A game like it has:

- a `build.rs` that compiles `RecompiledFuncs/*.c` together with
  `rust/recomp-runtime/c/sections.c`, with `rust/recomp-runtime/include` and this repo's
  `include` as include folders;
- a `main` that fills in a `recomp_runtime::host::Game` (its entry point, save type,
  controllers and RSP tasks) and calls `recomp_runtime::host::run`.

`RECOMP_LOG_TLB=1` prints what such a game maps with the TLB. Gauntlet's microcode identifies as
`F3DEX fifo 2.06`, which fast3d runs as F3DEX2.

Its older C++ build is still there to compare with, and is described in its README:

- `RECOMP_RUST_SHELL` puts `rust/recomp-shell` in the Rust library: the window and keyboard
  (winit), gamepads (gilrs) and sound (cpal), which the game's `main.cpp` calls through
  `recomp_shell.h`. `ultramodern::renderer::WindowHandle` is then a `RecompShellWindow*`.
  `cargo run -p recomp-shell --example shell` shows what a gamepad does.
- `RECOMP_MODS=OFF` (an option `runtime.patch` adds to librecomp, on by default) leaves out
  loading mods, and with it N64Recomp's live recompiler.
- It emulates the TLB in `src/tlb.cpp`, which defines `osUnmapTLBAll`, so it sets
  `RECOMP_RUST_TLB_STUB` off and the Rust runtime leaves its empty one out.

It can be played online with `--host` and `--join` (see its README, and
[docs/lockstep.md](../../docs/lockstep.md) for how that works).
