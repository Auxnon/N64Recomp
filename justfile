# Build Zelda64Recomp (Majora's Mask, NTSC-U) against the Rust runtime from a fresh clone:
#
#     just mm /path/to/majoras-mask-us.z64     # everything, then `just run`
#
# Linux only. See `just deps` for what to install. rust/integration/README.md explains each step.
# Every recipe is safe to run again: finished steps are skipped or rebuilt incrementally.

set shell := ["bash", "-euo", "pipefail", "-c"]

# Where Zelda64Recomp is cloned. Override with `just zelda=/some/dir mm rom.z64`.
zelda := absolute_path(justfile_directory() / ".." / "Zelda64Recomp")
# The Zelda64Recomp commit the patches in rust/integration/ were made against.
zelda_rev := "b65c482"
# Build with fast3d-rs available (RECOMP_RENDERER=fast3d picks it; RT64 stays the default).
fast3d := "ON"
jobs := num_cpus()

root := justfile_directory()
integration := root / "rust" / "integration"

# List the recipes.
default:
    @just --list --unsorted

# Everything: tools, clone and patch, decompress the ROM, generate code, build.
mm rom: deps tools clone (decompress rom) generate build
    @echo "Built {{zelda}}/build-cmake/Zelda64Recompiled. Start it with: just run"

# Check the build tools and libraries are installed.
deps:
    #!/usr/bin/env bash
    set -uo pipefail
    missing=()
    for tool in git cmake ninja clang clang++ ld.lld make cargo python3 pkg-config; do
        command -v "$tool" >/dev/null || missing+=("$tool")
    done
    for lib in sdl2 gtk+-3.0; do
        pkg-config --exists "$lib" 2>/dev/null || missing+=("$lib (pkg-config)")
    done
    if (( ${#missing[@]} )); then
        echo "Missing: ${missing[*]}"
        echo "Fedora: sudo dnf install git cmake ninja-build clang lld llvm make python3 pkgconf SDL2-devel gtk3-devel"
        echo "Ubuntu: sudo apt-get install git cmake ninja-build clang lld llvm make python3 pkg-config libsdl2-dev libgtk-3-dev"
        echo "Rust:   https://rustup.rs"
        exit 1
    fi
    echo "Build dependencies found."

# Build N64Recomp and RSPRecomp (the C++ recompilers) from this repo.
tools:
    cd "{{root}}" && git submodule update --init --recursive
    cmake -S "{{root}}" -B "{{root}}/build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++
    cmake --build "{{root}}/build" --target N64RecompCLI RSPRecomp -j{{jobs}}

# Clone Zelda64Recomp at the pinned commit and apply the Rust port's patches.
clone:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ ! -d "{{zelda}}/.git" ]; then
        git clone https://github.com/Zelda64Recomp/Zelda64Recomp.git "{{zelda}}"
        git -C "{{zelda}}" checkout --quiet "{{zelda_rev}}"
    fi
    cd "{{zelda}}"
    # (Only once: updating again would undo the fmt checkout below and rebuild it.)
    [ -e lib/N64ModernRuntime/N64Recomp/lib/fmt/.git ] || git submodule update --init --recursive
    apply() {  # apply <repo dir> <patch>, unless it is already applied
        if git -C "$1" apply --reverse --check "$2" 2>/dev/null; then
            echo "already applied: $(basename "$2") in $1"
        else
            git -C "$1" apply "$2"
            echo "applied: $(basename "$2") in $1"
        fi
    }
    apply . "{{integration}}/zelda64recomp.patch"
    apply lib/N64ModernRuntime "{{integration}}/runtime.patch"
    # clang 22 needs fmt 12.1.0 in the runtime's N64Recomp (upstream N64Recomp did the same in 81213c1).
    fmt=lib/N64ModernRuntime/N64Recomp/lib/fmt
    git -C "$fmt" cat-file -e 407c905e^{commit} 2>/dev/null || git -C "$fmt" fetch --quiet origin tag 12.1.0
    git -C "$fmt" checkout --quiet 407c905e

# Decompress a retail Majora's Mask ROM (.z64, .v64 or .n64) into the Zelda64Recomp checkout.
decompress rom:
    python3 "{{integration}}/decompress_mm.py" "{{rom}}" "{{zelda}}/mm.us.rev1.rom_uncompressed.z64"

# Recompile the game's code and RSP microcode into C++.
generate:
    cp "{{root}}/build/N64Recomp" "{{root}}/build/RSPRecomp" "{{zelda}}/"
    cd "{{zelda}}" && ./N64Recomp us.rev1.toml && ./RSPRecomp aspMain.us.rev1.toml && ./RSPRecomp njpgdspMain.us.rev1.toml

# Configure and build the game with the Rust runtime.
build:
    cmake -S "{{zelda}}" -B "{{zelda}}/build-cmake" -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_C_COMPILER=clang -DCMAKE_CXX_COMPILER=clang++ \
        -DCMAKE_CXX_FLAGS="-Wno-error=uninitialized-const-pointer -include cstdint" \
        -DRECOMP_RUST_RUNTIME=ON -DRECOMP_RUST_FAST3D={{fast3d}} \
        -DN64RECOMP_RUST_PORT_DIR="{{root}}"
    cmake --build "{{zelda}}/build-cmake" --target Zelda64Recompiled -j{{jobs}}

# Start the game (RT64). It asks for the ROM the first time: pick the retail one, not the decompressed one.
run *args:
    cd "{{zelda}}" && ./build-cmake/Zelda64Recompiled {{args}}

# Start the game with the fast3d renderer (run `just run` once first to choose the ROM; no menus).
run-fast3d *args:
    cd "{{zelda}}" && RECOMP_RENDERER=fast3d ./build-cmake/Zelda64Recompiled {{args}}
