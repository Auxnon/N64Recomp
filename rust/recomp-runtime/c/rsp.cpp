// Runs RSPRecomp's microcodes (librecomp/rsp.hpp).
#include "librecomp/rsp.hpp"
#include "librecomp/rsp_vu_impl.hpp"

uint8_t dmem[0x1000];

// The vector unit's tables, from ares (see rsp_vu.hpp for its license), as N64ModernRuntime's
// constants_init makes them, but at compile time.
struct RspTables {
    uint16_t reciprocals[512];
    uint16_t inverse_square_roots[512];
};

static constexpr RspTables rsp_tables() {
    RspTables tables{};
    tables.reciprocals[0] = uint16_t(~0);
    for (uint16_t index = 1; index < 512; index++) {
        uint64_t a = index + 512;
        uint64_t b = (uint64_t(1) << 34) / a;
        tables.reciprocals[index] = uint16_t((b + 1) >> 8);
    }
    for (uint16_t index = 0; index < 512; index++) {
        uint64_t a = (index + 512) >> ((index % 2 == 1) ? 1 : 0);
        // The largest b from 1 << 17 on where a * b * b < 1 << 44, which ares finds by
        // counting up; found by halving here, which a compiler can do at compile time.
        uint64_t b = 1 << 17, highest = 1 << 23;
        while (b < highest) {
            uint64_t middle = (b + highest + 1) / 2;
            if (a * middle * middle < (uint64_t(1) << 44)) {
                b = middle;
            } else {
                highest = middle - 1;
            }
        }
        tables.inverse_square_roots[index] = uint16_t(b >> 1);
    }
    return tables;
}

static constexpr RspTables tables = rsp_tables();
// Copies, for the names rsp_vu_impl.hpp uses.
const uint16_t rspReciprocals[512] = {
#define R(i) tables.reciprocals[i]
#define R8(i) R(i), R(i + 1), R(i + 2), R(i + 3), R(i + 4), R(i + 5), R(i + 6), R(i + 7)
#define R64(i) R8(i), R8(i + 8), R8(i + 16), R8(i + 24), R8(i + 32), R8(i + 40), R8(i + 48), R8(i + 56)
    R64(0), R64(64), R64(128), R64(192), R64(256), R64(320), R64(384), R64(448),
#undef R
};
const uint16_t rspInverseSquareRoots[512] = {
#define R(i) tables.inverse_square_roots[i]
    R64(0), R64(64), R64(128), R64(192), R64(256), R64(320), R64(384), R64(448),
#undef R
#undef R8
#undef R64
};

// OSTask's fields, by word.
enum { TASK_UCODE = 4, TASK_UCODE_DATA = 6, TASK_UCODE_DATA_SIZE = 7 };

extern "C" int32_t recomp_rsp_run(uint8_t* rdram, const uint32_t* task, RspUcodeFunc* ucode) {
    for (uint32_t i = 0; i < 0x1000; i++) {
        dmem[i] = 0;
    }
    // Words, which is how DMEM and RDRAM both keep them.
    for (uint32_t i = 0; i < 16; i++) {
        reinterpret_cast<uint32_t*>(dmem + 0xFC0)[i] = task[i];
    }
    // rspboot copies the data with the length it is given, to below the task.
    uint32_t data = task[TASK_UCODE_DATA];
    uint32_t size = task[TASK_UCODE_DATA_SIZE];
    for (uint32_t i = 0; i < size && i < 0xFC0; i++) {
        RSP_MEM_BU(i, 0) = MEM_BU(0, (gpr)(int32_t)(data + i));
    }
    return int32_t(ucode(rdram, task[TASK_UCODE]));
}
