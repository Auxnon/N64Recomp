// librecomp's controller functions (librecomp/src/cont.cpp) and ultramodern's input layer
// (ultramodern/src/input.cpp), copied verbatim from N64ModernRuntime df7e820 inside namespace
// `refcont`, so recomp-runtime's cont.rs can be checked against them. The input callbacks and
// the SI message are stand-ins below. Regenerate rather than edit; the prelude above the copies
// and the test controls below them are the only hand-written parts, apart from two edits
// marked `ctest: libultra fix`, which cont.rs makes too (docs/rust-port-plan.md, step 5a).

#include <algorithm>
#include <cassert>
#include <chrono>
#include <cstdint>
#include <cstring>
#include <type_traits>
#include <vector>
#include "recomp.h"

// The C names would collide with the Rust exports.
#define recomp_set_current_frame_poll_id ref_recomp_set_current_frame_poll_id
#define recomp_measure_latency ref_recomp_measure_latency
#define osContInit_recomp ref_osContInit_recomp
#define osContReset_recomp ref_osContReset_recomp
#define osContStartReadData_recomp ref_osContStartReadData_recomp
#define osContGetReadData_recomp ref_osContGetReadData_recomp
#define osContStartQuery_recomp ref_osContStartQuery_recomp
#define osContGetQuery_recomp ref_osContGetQuery_recomp
#define osContSetCh_recomp ref_osContSetCh_recomp
#define __osMotorAccess_recomp ref___osMotorAccess_recomp
#define osMotorInit_recomp ref_osMotorInit_recomp
#define osMotorStart_recomp ref_osMotorStart_recomp
#define osMotorStop_recomp ref_osMotorStop_recomp
#define osContInit refcont_osContInit
#define osContReset refcont_osContReset
#define osContStartQuery refcont_osContStartQuery
#define osContStartReadData refcont_osContStartReadData
#define osContSetCh refcont_osContSetCh
#define osContGetQuery refcont_osContGetQuery
#define osContGetReadData refcont_osContGetReadData
#define osMotorInit refcont_osMotorInit
#define osMotorStop refcont_osMotorStop
#define osMotorStart refcont_osMotorStart
#define __osMotorAccess refcont___osMotorAccess

// The reference's SI messages (save_backend.cpp logs them with its osSendMesg calls).
void ctest_reference_send_si(uint8_t* rdram);

// ---- prelude: ultramodern's ultra64.h, ultramodern.hpp and input.hpp, and librecomp's
// helpers.hpp, the parts used ----

typedef int32_t s32;
typedef int8_t s8;
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
#define PTR(x) int32_t
#define RDRAM_ARG uint8_t *rdram,
#define RDRAM_ARG1 uint8_t *rdram
#define PASS_RDRAM rdram,
#define PASS_RDRAM1 rdram
#define TO_PTR(type, var) ((type*)(&rdram[(uint64_t)var - 0xFFFFFFFF80000000]))

namespace refcont {
typedef struct OSMesgQueue OSMesgQueue;

typedef struct {
    int status;
    PTR(OSMesgQueue) queue;
    int channel;
    u8 id[32];
    u8 label[32];
    int version;
    int dir_size;
    int inode_table;
    int minode_table;
    int dir_table;
    int inode_start_page;
    u8 padding[2];
    u8 activebank;
    u8 banks;
} OSPfs;

typedef struct {
    // These three members reversed due to endianness
    u8 err_no;
    u8 status;
    u16 type;
} OSContStatus;

typedef struct {
    u16 button;
    s8 stick_x;
    s8 stick_y;
    u8 err_no;
} OSContPad;

extern "C" {
s32 osContInit(RDRAM_ARG PTR(OSMesgQueue), u8*, PTR(OSContStatus));
s32 osContReset(RDRAM_ARG PTR(OSMesgQueue), PTR(OSContStatus));
s32 osContStartQuery(RDRAM_ARG PTR(OSMesgQueue));
s32 osContStartReadData(RDRAM_ARG PTR(OSMesgQueue));
s32 osContSetCh(RDRAM_ARG u8);
void osContGetQuery(RDRAM_ARG PTR(OSContStatus));
void osContGetReadData(OSContPad *);
s32 osMotorInit(RDRAM_ARG PTR(OSMesgQueue), PTR(OSPfs), int);
s32 osMotorStop(RDRAM_ARG PTR(OSPfs));
s32 osMotorStart(RDRAM_ARG PTR(OSPfs));
s32 __osMotorAccess(RDRAM_ARG PTR(OSPfs), s32);
}

namespace ultramodern {
inline void send_si_message(RDRAM_ARG1) { ctest_reference_send_si(rdram); }
void measure_input_latency();
namespace input {
enum class Device { None, Controller };
enum class Pak { None, RumblePak };
struct connected_device_info_t {
    Device connected_device;
    Pak connected_pak;
};
struct callbacks_t {
    using poll_input_t = void(void);
    using get_input_t = bool(int controller_num, uint16_t* buttons, float* x, float* y);
    using set_rumble_t = void(int controller_num, bool rumble);
    using get_connected_device_info_t = connected_device_info_t(int controller_num);
    poll_input_t* poll_input;
    get_input_t* get_input;
    set_rumble_t* set_rumble;
    get_connected_device_info_t* get_connected_device_info;
};
void set_callbacks(const callbacks_t& callbacks);
}
}

template<int index, typename T>
T _arg(uint8_t* rdram, recomp_context* ctx) {
    static_assert(index < 4, "Only args 0 through 3 supported");
    gpr raw_arg = (&ctx->r4)[index];
    if constexpr (std::is_pointer_v<T>) {
        return TO_PTR(std::remove_pointer_t<T>, raw_arg);
    }
    else {
        static_assert(sizeof(T) <= 4, "64-bit args not supported");
        return static_cast<T>(raw_arg);
    }
}

template<typename T>
void _return(recomp_context* ctx, T val) {
    static_assert(sizeof(T) <= 4 && "Only 32-bit value returns supported currently");
    ctx->r2 = int32_t(val);
}

// ---- librecomp/src/cont.cpp ----


#define MAXCONTROLLERS 4

extern "C" void recomp_set_current_frame_poll_id(uint8_t* rdram, recomp_context* ctx) {
    // TODO reimplement the system for tagging polls with IDs to handle games with multithreaded input polling.
}

extern "C" void recomp_measure_latency(uint8_t* rdram, recomp_context* ctx) {
    ultramodern::measure_input_latency();
}

extern "C" void osContInit_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSMesgQueue) mq = _arg<0, PTR(OSMesgQueue)>(rdram, ctx);
    PTR(u8) bitpattern = _arg<1, PTR(u8)>(rdram, ctx);
    PTR(OSContStatus) data = _arg<2, PTR(OSContStatus)>(rdram, ctx);
    u8 bitpattern_local = 0;

    s32 ret = osContInit(PASS_RDRAM mq, &bitpattern_local, data);

    MEM_B(0, bitpattern) = bitpattern_local;

    _return<s32>(ctx, ret);
}

extern "C" void osContReset_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSMesgQueue) mq = _arg<0, PTR(OSMesgQueue)>(rdram, ctx);
    PTR(OSContStatus) data = _arg<1, PTR(OSContStatus)>(rdram, ctx);

    s32 ret = osContReset(PASS_RDRAM mq, data);

    _return<s32>(ctx, ret);
}

extern "C" void osContStartReadData_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSMesgQueue) mq = _arg<0, PTR(OSMesgQueue)>(rdram, ctx);

    s32 ret = osContStartReadData(PASS_RDRAM mq);

    _return<s32>(ctx, ret);
}

extern "C" void osContGetReadData_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSContPad) data = _arg<0, PTR(OSContPad)>(rdram, ctx);

    OSContPad dummy_data[MAXCONTROLLERS];
    // ctest: libultra fix. Channels not read are marked and left alone, and every channel read
    // gets its err_no; the buttons and stick only if the pad answered.
    for (int controller = 0; controller < MAXCONTROLLERS; controller++) {
        dummy_data[controller].err_no = 0xFF;
    }

    osContGetReadData(dummy_data);

    for (int controller = 0; controller < MAXCONTROLLERS; controller++) {
        if (dummy_data[controller].err_no == 0xFF) {
            continue;
        }
        MEM_B(6 * controller + 4, data) = dummy_data[controller].err_no;
        if (dummy_data[controller].err_no == 0) {
            MEM_H(6 * controller + 0, data) = dummy_data[controller].button;
            MEM_B(6 * controller + 2, data) = dummy_data[controller].stick_x;
            MEM_B(6 * controller + 3, data) = dummy_data[controller].stick_y;
        }
    }
}

extern "C" void osContStartQuery_recomp(uint8_t * rdram, recomp_context * ctx) {
    PTR(OSMesgQueue) mq = _arg<0, PTR(OSMesgQueue)>(rdram, ctx);

    s32 ret = osContStartQuery(PASS_RDRAM mq);

    _return<s32>(ctx, ret);
}

extern "C" void osContGetQuery_recomp(uint8_t * rdram, recomp_context * ctx) {
    PTR(OSContStatus) data = _arg<0, PTR(OSContStatus)>(rdram, ctx);

    osContGetQuery(PASS_RDRAM data);
}

extern "C" void osContSetCh_recomp(uint8_t* rdram, recomp_context* ctx) {
    u8 ch = _arg<0, u8>(rdram, ctx);

    s32 ret = osContSetCh(PASS_RDRAM ch);

    _return<s32>(ctx, ret);
}

extern "C" void __osMotorAccess_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSPfs) pfs = _arg<0, PTR(OSPfs)>(rdram, ctx);
    s32 flag = _arg<1, s32>(rdram, ctx);

    s32 ret = __osMotorAccess(PASS_RDRAM pfs, flag);

    _return<s32>(ctx, ret);
}

extern "C" void osMotorInit_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSMesgQueue) mq = _arg<0, PTR(OSMesgQueue)>(rdram, ctx);
    PTR(OSPfs) pfs = _arg<1, PTR(OSPfs)>(rdram, ctx);
    int channel = _arg<2, s32>(rdram, ctx);

    s32 ret = osMotorInit(PASS_RDRAM mq, pfs, channel);

    _return<s32>(ctx, ret);
}

extern "C" void osMotorStart_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSPfs) pfs = _arg<0, PTR(OSPfs)>(rdram, ctx);

    s32 ret = osMotorStart(PASS_RDRAM pfs);

    _return<s32>(ctx, ret);
}

extern "C" void osMotorStop_recomp(uint8_t* rdram, recomp_context* ctx) {
    PTR(OSPfs) pfs = _arg<0, PTR(OSPfs)>(rdram, ctx);

    s32 ret = osMotorStop(PASS_RDRAM pfs);

    _return<s32>(ctx, ret);
}

// ---- ultramodern/src/input.cpp ----


static ultramodern::input::callbacks_t input_callbacks {};

void ultramodern::input::set_callbacks(const callbacks_t& callbacks) {
    input_callbacks = callbacks;
}

static std::chrono::high_resolution_clock::time_point input_poll_time;

static void update_poll_time() {
    input_poll_time = std::chrono::high_resolution_clock::now();
}

void ultramodern::measure_input_latency() {
#if 0
    printf("Delta: %ld micros\n", std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::high_resolution_clock::now() - input_poll_time));
#endif
}

#define MAXCONTROLLERS 4

#define CONT_NO_RESPONSE_ERROR 0x8

#define CONT_TYPE_NORMAL 0x0005
#define CONT_TYPE_MOUSE  0x0002
#define CONT_TYPE_VOICE  0x0100

static int max_controllers = 0;

/* Plain controller */

static u16 get_controller_type(ultramodern::input::Device device_type) {
    switch (device_type) {
    case ultramodern::input::Device::None:
        return 0;

    case ultramodern::input::Device::Controller:
        return CONT_TYPE_NORMAL;

#if 0
    case ultramodern::input::Device::Mouse:
        return CONT_TYPE_MOUSE;

    case ultramodern::input::Device::VRU:
        return CONT_TYPE_VOICE;
#endif
    }

    return 0;
}

static void __osContGetInitData(u8* pattern, OSContStatus *data) {
    *pattern = 0x00;

    for (int controller = 0; controller < max_controllers; controller++) {
        ultramodern::input::connected_device_info_t device_info{};

        if (input_callbacks.get_connected_device_info != nullptr) {
            device_info = input_callbacks.get_connected_device_info(controller);
        }

        if (device_info.connected_device != ultramodern::input::Device::None) {
            // Mark controller as present

            data[controller].type = get_controller_type(device_info.connected_device);
            data[controller].status = device_info.connected_pak != ultramodern::input::Pak::None;
            data[controller].err_no = 0x00;

            *pattern |= 1 << controller; // ctest: libultra fix (was `=`)
        }
        else {
            // Mark controller as not connected

            // Libultra doesn't write status or type for absent controllers
            data[controller].err_no = CONT_NO_RESPONSE_ERROR; // CHNL_ERR_NORESP >> 4
        }
    }
}

extern "C" s32 osContInit(RDRAM_ARG PTR(OSMesgQueue) mq, u8* bitpattern, PTR(OSContStatus) data_) {
    OSContStatus *data = TO_PTR(OSContStatus, data_);

    max_controllers = MAXCONTROLLERS;

    __osContGetInitData(bitpattern, data);

    return 0;
}

extern "C" s32 osContReset(RDRAM_ARG PTR(OSMesgQueue) mq, PTR(OSContStatus) data) {
    assert(false);
    return 0;
}

extern "C" s32 osContStartQuery(RDRAM_ARG PTR(OSMesgQueue) mq) {
    ultramodern::send_si_message(PASS_RDRAM1);

    return 0;
}

extern "C" s32 osContStartReadData(RDRAM_ARG PTR(OSMesgQueue) mq) {
    if (input_callbacks.poll_input != nullptr) {
        input_callbacks.poll_input();
    }
    update_poll_time();

    ultramodern::send_si_message(rdram);

    return 0;
}

extern "C" s32 osContSetCh(RDRAM_ARG u8 ch) {
    max_controllers = std::min(ch, u8(MAXCONTROLLERS));

    return 0;
}

extern "C" void osContGetQuery(RDRAM_ARG PTR(OSContStatus) data_) {
    OSContStatus *data = TO_PTR(OSContStatus, data_);
    u8 pattern;

    __osContGetInitData(&pattern, data);
}

extern "C" void osContGetReadData(OSContPad *data) {
    for (int controller = 0; controller < max_controllers; controller++) {
        uint16_t buttons = 0;
        float x = 0.0f;
        float y = 0.0f;
        bool got_response = false;

        if (input_callbacks.get_input != nullptr) {
            got_response = input_callbacks.get_input(controller, &buttons, &x, &y);
        }

        if (got_response) {
            data[controller].button = buttons;
            data[controller].stick_x = (int8_t)(127 * x);
            data[controller].stick_y = (int8_t)(127 * y);
            data[controller].err_no = 0;
        } else {
            data[controller].err_no =  CONT_NO_RESPONSE_ERROR; // CHNL_ERR_NORESP >> 4
        }
    }
}

/* Rumble */

s32 osMotorInit(RDRAM_ARG PTR(OSMesgQueue) mq, PTR(OSPfs) pfs_, int channel) {
    OSPfs *pfs = TO_PTR(OSPfs, pfs_);

    pfs->channel = channel;

    return 0;
}

s32 osMotorStop(RDRAM_ARG PTR(OSPfs) pfs) {
    return __osMotorAccess(PASS_RDRAM pfs, false);
}

s32 osMotorStart(RDRAM_ARG PTR(OSPfs) pfs) {
    return __osMotorAccess(PASS_RDRAM pfs, true);
}

s32 __osMotorAccess(RDRAM_ARG PTR(OSPfs) pfs_, s32 flag) {
    OSPfs *pfs = TO_PTR(OSPfs, pfs_);

    if (input_callbacks.set_rumble != nullptr) {
        // TODO: Should we check if the Rumble Pak is connected? Or just rumble regardless of the connected Pak?
        input_callbacks.set_rumble(pfs->channel, flag);
    }

    return 0;
}

// ---- test controls ----

// What each port's stand-in answers, shared by both sides.
struct CtestPort {
    int32_t device;
    int32_t pak;
    bool responds;
    uint16_t buttons;
    float x;
    float y;
};
static CtestPort ports[8];

// Each side's log of callback calls: kind, controller, two values.
enum CtestCall : int32_t { CALL_POLL, CALL_GET, CALL_RUMBLE, CALL_DEVICE };
static std::vector<int32_t> logs[2];

static void log_call(int side, int32_t kind, int32_t controller, int32_t a = 0, int32_t b = 0) {
    logs[side].insert(logs[side].end(), { kind, controller, a, b });
}
static void poll(int side) { log_call(side, CALL_POLL, 0); }
static bool get(int side, int controller, uint16_t* buttons, float* x, float* y) {
    log_call(side, CALL_GET, controller);
    const CtestPort& port = ports[controller & 7];
    if (!port.responds) {
        return false;
    }
    *buttons = port.buttons;
    *x = port.x;
    *y = port.y;
    return true;
}
static void rumble(int side, int controller, bool on) { log_call(side, CALL_RUMBLE, controller, on); }
static void device(int side, int controller, int32_t* device, int32_t* pak) {
    log_call(side, CALL_DEVICE, controller);
    *device = ports[controller & 7].device;
    *pak = ports[controller & 7].pak;
}

static void ref_poll() { poll(0); }
static bool ref_get(int controller, uint16_t* buttons, float* x, float* y) { return get(0, controller, buttons, x, y); }
static void ref_rumble(int controller, bool on) { rumble(0, controller, on); }
static ultramodern::input::connected_device_info_t ref_device(int controller) {
    int32_t d, p;
    device(0, controller, &d, &p);
    return { static_cast<ultramodern::input::Device>(d), static_cast<ultramodern::input::Pak>(p) };
}
} // namespace refcont

extern "C" {
// The Rust side's callbacks (crate::cxx's recomp_input_*).
void recomp_input_poll() { refcont::poll(1); }
bool recomp_input_get(int32_t controller, uint16_t* buttons, float* x, float* y) { return refcont::get(1, controller, buttons, x, y); }
void recomp_input_set_rumble(int32_t controller, bool on) { refcont::rumble(1, controller, on); }
void recomp_input_device_info(int32_t controller, int32_t* device, int32_t* pak) { refcont::device(1, controller, device, pak); }

void ctest_cont_init() {
    refcont::ultramodern::input::set_callbacks({ refcont::ref_poll, refcont::ref_get, refcont::ref_rumble, refcont::ref_device });
}
void ctest_cont_set_port(uint32_t port, int32_t device, int32_t pak, bool responds, uint16_t buttons, float x, float y) {
    refcont::ports[port & 7] = { device, pak, responds, buttons, x, y };
}
// Copies up to `max` of one side's log (0 the reference, 1 Rust) and clears it.
size_t ctest_cont_log(uint32_t side, int32_t* out, size_t max) {
    auto& log = refcont::logs[side & 1];
    size_t n = std::min(log.size(), max);
    std::memcpy(out, log.data(), n * sizeof(int32_t));
    size_t total = log.size();
    log.clear();
    return total;
}
}
