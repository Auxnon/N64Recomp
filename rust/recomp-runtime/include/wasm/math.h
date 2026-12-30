// What recomp.h needs of the C library, so that WebAssembly builds need no copy of it.
#ifndef RECOMP_WASM_MATH_H
#define RECOMP_WASM_MATH_H

static inline float sqrtf(float x) { return __builtin_sqrtf(x); }
static inline double sqrt(double x) { return __builtin_sqrt(x); }
static inline float fabsf(float x) { return __builtin_fabsf(x); }
static inline double fabs(double x) { return __builtin_fabs(x); }

// WebAssembly always rounds to nearest, ties to even (see fenv.h).
static inline long long llrintf(float x) { return (long long)__builtin_roundevenf(x); }
static inline long long llrint(double x) { return (long long)__builtin_roundeven(x); }

#endif
