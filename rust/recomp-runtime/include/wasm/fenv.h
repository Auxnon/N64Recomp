// WebAssembly always rounds to nearest. A game that asks for anything else stops.
#ifndef RECOMP_WASM_FENV_H
#define RECOMP_WASM_FENV_H

#define FE_TONEAREST 0
#define FE_TOWARDZERO 1
#define FE_UPWARD 2
#define FE_DOWNWARD 3

static inline int fegetround(void) { return FE_TONEAREST; }
static inline int fesetround(int mode) {
    if (mode != FE_TONEAREST) __builtin_trap();
    return 0;
}

#endif
