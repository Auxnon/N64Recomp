// What RSPRecomp's output includes as "librecomp/rsp.hpp": RSP memory, DMA and exit reasons. In
// place of N64ModernRuntime's, which brings ultramodern with it; this one also builds for
// WebAssembly, with no C++ library (include/wasm/c++ stands in for the little it needs).
//
// rsp_vu.hpp and rsp_vu_impl.hpp, the vector unit, are N64ModernRuntime's
// (librecomp/include/librecomp at 9f0dd2fcd9e2a50ffe871b3f5b3186bff51a24c7), unchanged. They are
// from the ares emulator, under the license at their top. Without SSE they take ares's plain
// path, which gives the same results.
#ifndef __RSP_HPP__
#define __RSP_HPP__

#include <stdint.h>

#include "recomp.h"
#include "rsp_vu.hpp"

#if defined(__wasm__)
// Nowhere to print to: the exit reason says what went wrong.
#define printf(...) ((void)0)
#else
#include <stdio.h>
#endif

enum class RspExitReason {
    Invalid,
    Broke,
    ImemOverrun,
    UnhandledJumpTarget,
    Unsupported,
    SwapOverlay,
    UnhandledResumeTarget
};

using RspUcodeFunc = RspExitReason(uint8_t* rdram, uint32_t ucode_addr);

extern uint8_t dmem[];
extern const uint16_t rspReciprocals[512];
extern const uint16_t rspInverseSquareRoots[512];

#define RSP_MEM_B(offset, addr) \
    (*reinterpret_cast<int8_t*>(dmem + (0xFFF & (((offset) + (addr)) ^ 3))))
#define RSP_MEM_BU(offset, addr) \
    (*reinterpret_cast<uint8_t*>(dmem + (0xFFF & (((offset) + (addr)) ^ 3))))

static inline uint32_t RSP_MEM_W_LOAD(uint32_t offset, uint32_t addr) {
    uint32_t out;
    for (int i = 0; i < 4; i++) {
        reinterpret_cast<uint8_t*>(&out)[i ^ 3] = RSP_MEM_BU(offset + i, addr);
    }
    return out;
}

static inline void RSP_MEM_W_STORE(uint32_t offset, uint32_t addr, uint32_t val) {
    for (int i = 0; i < 4; i++) {
        RSP_MEM_BU(offset + i, addr) = reinterpret_cast<uint8_t*>(&val)[i ^ 3];
    }
}

static inline uint32_t RSP_MEM_HU_LOAD(uint32_t offset, uint32_t addr) {
    uint16_t out;
    for (int i = 0; i < 2; i++) {
        reinterpret_cast<uint8_t*>(&out)[(i + 2) ^ 3] = RSP_MEM_BU(offset + i, addr);
    }
    return out;
}

static inline uint32_t RSP_MEM_H_LOAD(uint32_t offset, uint32_t addr) {
    int16_t out;
    for (int i = 0; i < 2; i++) {
        reinterpret_cast<uint8_t*>(&out)[(i + 2) ^ 3] = RSP_MEM_BU(offset + i, addr);
    }
    return out;
}

static inline void RSP_MEM_H_STORE(uint32_t offset, uint32_t addr, uint32_t val) {
    for (int i = 0; i < 2; i++) {
        RSP_MEM_BU(offset + i, addr) = reinterpret_cast<uint8_t*>(&val)[(i + 2) ^ 3];
    }
}

#define RSP_ADD32(a, b) \
    ((int32_t)((a) + (b)))

#define RSP_SUB32(a, b) \
    ((int32_t)((a) - (b)))

#define RSP_SIGNED(val) \
    ((int32_t)(val))

#define SET_DMA_MEM(mem_addr) dma_mem_address = (mem_addr)
#define SET_DMA_DRAM(dram_addr) dma_dram_address = (dram_addr)
#define DO_DMA_READ(rd_len) dma_rdram_to_dmem(rdram, dma_mem_address, dma_dram_address, (rd_len))
#define DO_DMA_WRITE(wr_len) dma_dmem_to_rdram(rdram, dma_mem_address, dma_dram_address, (wr_len))

// DMA works on physical addresses, which KSEG0 shows. The lengths are one less than the bytes.
// A transfer past the end of DMEM wraps, as RSP_MEM_B does.
static inline void dma_rdram_to_dmem(uint8_t* rdram, uint32_t dmem_addr, uint32_t dram_addr, uint32_t rd_len) {
    dram_addr &= 0xFFFFF8;
    for (uint32_t i = 0; i <= rd_len; i++) {
        RSP_MEM_B(i, dmem_addr) = MEM_B(0, (int64_t)(int32_t)(dram_addr + i + 0x80000000));
    }
}

static inline void dma_dmem_to_rdram(uint8_t* rdram, uint32_t dmem_addr, uint32_t dram_addr, uint32_t wr_len) {
    dram_addr &= 0xFFFFF8;
    for (uint32_t i = 0; i <= wr_len; i++) {
        MEM_B(0, (int64_t)(int32_t)(dram_addr + i + 0x80000000)) = RSP_MEM_B(i, dmem_addr);
    }
}

// Runs a recompiled microcode for the 16-word OSTask `task`, set up as libultra's rspboot does:
// the task at 0xFC0 and the microcode's data at 0, the rest of DMEM cleared (so that nothing
// carries over from one task to the next, which a saved game wouldn't have). The task's
// pointers may be any the game uses, mapped ones too. Returns the exit reason, as an integer;
// RspExitReason::Broke is the one that means done.
extern "C" int32_t recomp_rsp_run(uint8_t* rdram, const uint32_t* task, RspUcodeFunc* ucode);

#endif
