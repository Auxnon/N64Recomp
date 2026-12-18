// ultramodern's VI and event code (ultramodern/src/events.cpp, with osVirtualToPhysical from
// misc_ultra.cpp), copied verbatim from N64ModernRuntime df7e820 inside namespace `refevents`,
// so recomp-runtime's sched::events and sched::tasks can be checked against it. The renderer,
// the RSP, the clock and osSendMesg are stand-ins below; the clock is the test's (a
// `high_resolution_clock` declared in the namespace), so the VI thread can be stepped one VI at
// a time, and the renderer and RSP log every call to the test. Regenerate rather than edit; the prelude above the copies and the test
// controls below them are the only hand-written parts.

#include <atomic>
#include <cassert>
#include <chrono>
#include <cinttypes>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <mutex>
#include <queue>
#include <stdexcept>
#include <string>
#include <thread>
#include <unordered_map>
#include <utility>
#include <variant>
#include "vendor/blockingconcurrentqueue.h"

// The C names would collide with the other references and the Rust exports.
#define osSetEventMesg refevents_osSetEventMesg
#define osViSetEvent refevents_osViSetEvent
#define osViSwapBuffer refevents_osViSwapBuffer
#define osViSetMode refevents_osViSetMode
#define osViSetSpecialFeatures refevents_osViSetSpecialFeatures
#define osViBlack refevents_osViBlack
#define osViRepeatLine refevents_osViRepeatLine
#define osViSetXScale refevents_osViSetXScale
#define osViSetYScale refevents_osViSetYScale
#define osViGetNextFramebuffer refevents_osViGetNextFramebuffer
#define osViGetCurrentFramebuffer refevents_osViGetCurrentFramebuffer
#define osVirtualToPhysical refevents_osVirtualToPhysical
#define osSendMesg refevents_osSendMesg

// ---- prelude: ultramodern's ultra64.h, ultramodern.hpp, renderer_context.hpp, config.hpp,
// rsp.hpp, events.hpp and error_handling.hpp, the parts used ----

typedef int32_t s32;
typedef uint8_t u8;
typedef uint32_t u32;
#define PTR(x) int32_t
#define RDRAM_ARG uint8_t *rdram,
#define RDRAM_ARG1 uint8_t *rdram
#define PASS_RDRAM rdram,
#define PASS_RDRAM1 rdram
#define TO_PTR(type, var) ((type*)(&rdram[(uint64_t)var - 0xFFFFFFFF80000000]))
#define NULLPTR (PTR(void))0
#define OS_MESG_NOBLOCK     0
#define OS_EVENT_SP               4
#define OS_EVENT_SI               5
#define OS_EVENT_AI               6
#define OS_EVENT_DP               9
#define M_GFXTASK	1
#define ULTRAMODERN_QUICK_EXIT() std::abort()

namespace refevents {
// The test's clock: nanoseconds since the start (defined with the test controls below).
uint64_t ctest_now();

// Inside this namespace `std::chrono::high_resolution_clock` is the test's clock, so the copy's
// VI timing runs on it; everything else in `std` is the real one.
namespace std {
using namespace ::std;
namespace chrono {
using namespace ::std::chrono;
struct high_resolution_clock {
    using duration = ::std::chrono::nanoseconds;
    using rep = duration::rep;
    using period = duration::period;
    using time_point = ::std::chrono::time_point<high_resolution_clock>;
    static constexpr bool is_steady = true;
    static time_point now() { return time_point{duration{static_cast<rep>(ctest_now())}}; }
};
}
}

typedef u32 OSEvent;
typedef PTR(void) OSMesg;
typedef struct OSMesgQueue OSMesgQueue;
typedef struct OSThread_t OSThread;  // only named (deleted_threads, unused)

typedef struct {
    u32	ctrl;
    u32	width;
    u32	burst;
    u32	vSync;
    u32	hSync;
    u32	leap;
    u32	hStart;
    u32	xScale;
    u32	vCurrent;
} OSViCommonRegs;

typedef struct {
    u32	origin;
    u32	yScale;
    u32	vStart;
    u32	vBurst;
    u32	vIntr;
} OSViFieldRegs;

typedef struct {
    u8 padding[3];
    u8 type;
    OSViCommonRegs comRegs;
    OSViFieldRegs  fldRegs[2];
} OSViMode;

// Only the type is read; the rest stands in for the task's other fields.
typedef struct {
    struct {
        u32 type;
        u32 rest[15];
    } t;
} OSTask;

extern "C" s32 osSendMesg(RDRAM_ARG PTR(OSMesgQueue) mq, OSMesg msg, s32 flags);
extern "C" u32 osVirtualToPhysical(PTR(void) addr);

namespace ultramodern {
enum class ThreadPriority { Low, Normal, High, VeryHigh, Critical };
// Which thread a call came from: only the RSP task thread is named this.
inline thread_local bool ctest_on_task_thread = false;
inline void set_native_thread_name(const std::string& name) { ctest_on_task_thread = name == "SP Task Thread"; }
inline void set_native_thread_priority(ThreadPriority) {}
std::chrono::high_resolution_clock::time_point get_start();
std::chrono::high_resolution_clock::duration time_since_start();
void sleep_until(const std::chrono::high_resolution_clock::time_point& time_point);
uint32_t get_speed_multiplier();
bool is_game_started();
void measure_input_latency();
uint32_t get_target_framerate(uint32_t original);
uint32_t get_display_refresh_rate();
float get_resolution_scale();
void trigger_config_action();
void submit_rsp_task(RDRAM_ARG PTR(OSTask) task);
void send_si_message(RDRAM_ARG1);
namespace error_handling {
inline void message_box(const char*) {}
}
namespace events {
struct callbacks_t {
    using vi_callback_t = void();
    using gfx_init_callback_t = void();
    vi_callback_t* vi_callback;
    gfx_init_callback_t* gfx_init_callback;
};
void set_callbacks(const callbacks_t& callbacks);
}
namespace rsp {
void init();
bool run_task(RDRAM_ARG const OSTask* task);
}
namespace renderer {
struct ViRegs {
    unsigned int VI_STATUS_REG;
    unsigned int VI_ORIGIN_REG;
    unsigned int VI_WIDTH_REG;
    unsigned int VI_INTR_REG;
    unsigned int VI_V_CURRENT_LINE_REG;
    unsigned int VI_TIMING_REG;
    unsigned int VI_V_SYNC_REG;
    unsigned int VI_H_SYNC_REG;
    unsigned int VI_LEAP_REG;
    unsigned int VI_H_START_REG;
    unsigned int VI_V_START_REG;
    unsigned int VI_V_BURST_REG;
    unsigned int VI_X_SCALE_REG;
    unsigned int VI_Y_SCALE_REG;
};
ViRegs* get_vi_regs();
using WindowHandle = void*;
enum class SetupResult { Success, DynamicLibrariesNotFound, InvalidGraphicsAPI, GraphicsAPINotFound, GraphicsDeviceNotFound };
enum class GraphicsApi { Auto };
inline std::string get_graphics_api_name(GraphicsApi) { return "auto"; }
enum class RefreshRate { Original, Display, Manual };
struct GraphicsConfig {
    bool developer_mode = false;
    RefreshRate rr_option = RefreshRate::Original;
    int rr_manual_value = 60;
};
const GraphicsConfig& get_graphics_config();
class RendererContext {
public:
    virtual ~RendererContext() = default;
    virtual bool valid() = 0;
    virtual SetupResult get_setup_result() const { return SetupResult::Success; }
    virtual GraphicsApi get_chosen_api() const { return GraphicsApi::Auto; }
    virtual bool update_config(const GraphicsConfig&, const GraphicsConfig&) = 0;
    virtual void enable_instant_present() = 0;
    virtual void send_dl(const OSTask* task) = 0;
    virtual void update_screen() = 0;
    virtual void shutdown() = 0;
    virtual uint32_t get_display_framerate() const = 0;
    virtual float get_resolution_scale() const = 0;
};
std::unique_ptr<RendererContext> create_render_context(uint8_t* rdram, WindowHandle window_handle, bool developer_mode);
}
void init_events(RDRAM_ARG renderer::WindowHandle window_handle);
void join_event_threads();
}

// ---- ultramodern/src/misc_ultra.cpp ----

#define K0BASE        0x80000000
#define K1BASE        0xA0000000
#define K2BASE        0xC0000000
#define IS_KSEG0(x)   ((u32)(x) >= K0BASE && (u32)(x) < K1BASE)
#define IS_KSEG1(x)   ((u32)(x) >= K1BASE && (u32)(x) < K2BASE)
#define K0_TO_PHYS(x) ((u32)(x)&0x1FFFFFFF)
#define K1_TO_PHYS(x) ((u32)(x)&0x1FFFFFFF)

u32 osVirtualToPhysical(PTR(void) addr) {
    uintptr_t addr_val = (uintptr_t)addr;
    if (IS_KSEG0(addr_val)) {
        return K0_TO_PHYS(addr_val);
    } else if (IS_KSEG1(addr_val)) {
        return K1_TO_PHYS(addr_val);
    } else {
        // TODO handle TLB mappings
        return (u32)addr_val;
    }
}

// ---- ultramodern/src/events.cpp ----

static ultramodern::events::callbacks_t events_callbacks{};

void ultramodern::events::set_callbacks(const ultramodern::events::callbacks_t& callbacks) {
    events_callbacks = callbacks;
}

struct SpTaskAction {
    OSTask task;
};

struct ScreenUpdateAction {
    ultramodern::renderer::ViRegs regs;
};

struct UpdateConfigAction {
};

using Action = std::variant<SpTaskAction, ScreenUpdateAction, UpdateConfigAction>;

struct ViState {
    const OSViMode* mode;
    PTR(void) framebuffer;
    PTR(OSMesg) mq;
    OSMesg msg;
    uint32_t state;
    uint32_t control;
    int retrace_count = 1;
};

#define VI_STATE_BLACK 0x20
#define VI_STATE_REPEATLINE 0x40

static struct {
    struct {
        std::thread thread;
        int cur_state;
        int field;
        ViState states[2];
        ultramodern::renderer::ViRegs regs;
        ultramodern::renderer::ViRegs update_screen_regs;

        ViState* get_next_state() {
            return &states[cur_state ^ 1];
        }
        ViState* get_cur_state() {
            return &states[cur_state];
        }
        void update_vi() {
            ViState* next_state = get_next_state();
            const OSViMode* next_mode = next_state->mode;
            const OSViCommonRegs* common_regs = &next_mode->comRegs;
            const OSViFieldRegs* field_regs = &next_mode->fldRegs[field];
            PTR(void) framebuffer = osVirtualToPhysical(next_state->framebuffer);
            PTR(void) origin = framebuffer + field_regs->origin;

            // Process the VI state flags.
            uint32_t hStart = common_regs->hStart;
            if (next_state->state & VI_STATE_BLACK) {
                hStart = 0;
            }

            uint32_t yScale = field_regs->yScale;
            if (next_state->state & VI_STATE_REPEATLINE) {
                yScale = 0;
                origin = framebuffer;
            }

            // TODO implement osViFade

            // Update VI registers.
            regs.VI_ORIGIN_REG = origin;
            regs.VI_WIDTH_REG = common_regs->width;
            regs.VI_TIMING_REG = common_regs->burst;
            regs.VI_V_SYNC_REG = common_regs->vSync;
            regs.VI_H_SYNC_REG = common_regs->hSync;
            regs.VI_LEAP_REG = common_regs->leap;
            regs.VI_H_START_REG = hStart;
            regs.VI_V_START_REG = field_regs->vStart; // TODO implement osViExtendVStart
            regs.VI_V_BURST_REG = field_regs->vBurst;
            regs.VI_INTR_REG = field_regs->vIntr;
            regs.VI_X_SCALE_REG = common_regs->xScale; // TODO implement osViSetXScale
            regs.VI_Y_SCALE_REG = yScale; // TODO implement osViSetYScale
            regs.VI_STATUS_REG = next_state->control;
            
            // Swap VI states.
            cur_state ^= 1;
            *get_next_state() = *get_cur_state();
        }
    } vi;
    struct {
        std::thread gfx_thread;
        std::thread task_thread;
        PTR(OSMesgQueue) mq = NULLPTR;
        OSMesg msg = (OSMesg)0;
    } sp;
    struct {
        PTR(OSMesgQueue) mq = NULLPTR;
        OSMesg msg = (OSMesg)0;
    } dp;
    struct {
        PTR(OSMesgQueue) mq = NULLPTR;
        OSMesg msg = (OSMesg)0;
    } ai;
    struct {
        PTR(OSMesgQueue) mq = NULLPTR;
        OSMesg msg = (OSMesg)0;
    } si;
    // The same message queue may be used for multiple events, so share a mutex for all of them
    std::mutex message_mutex;
    uint8_t* rdram;
    moodycamel::BlockingConcurrentQueue<Action> action_queue{};
    moodycamel::BlockingConcurrentQueue<OSTask*> sp_task_queue{};
    moodycamel::ConcurrentQueue<OSThread*> deleted_threads{};
} events_context{};

ultramodern::renderer::ViRegs* ultramodern::renderer::get_vi_regs() {
    return &events_context.vi.update_screen_regs;
}

extern "C" void osSetEventMesg(RDRAM_ARG OSEvent event_id, PTR(OSMesgQueue) mq_, OSMesg msg) {
    std::lock_guard lock{ events_context.message_mutex };

    switch (event_id) {
        case OS_EVENT_SP:
            events_context.sp.msg = msg;
            events_context.sp.mq = mq_;
            break;
        case OS_EVENT_DP:
            events_context.dp.msg = msg;
            events_context.dp.mq = mq_;
            break;
        case OS_EVENT_AI:
            events_context.ai.msg = msg;
            events_context.ai.mq = mq_;
            break;
        case OS_EVENT_SI:
            events_context.si.msg = msg;
            events_context.si.mq = mq_;
    }
}

extern "C" void osViSetEvent(RDRAM_ARG PTR(OSMesgQueue) mq_, OSMesg msg, u32 retrace_count) {
    std::lock_guard lock{ events_context.message_mutex };
    ViState* next_state = events_context.vi.get_next_state();
    next_state->mq = mq_;
    next_state->msg = msg;
    next_state->retrace_count = retrace_count;
}

uint64_t total_vis = 0;


extern std::atomic_bool exited;
extern moodycamel::LightweightSemaphore graphics_shutdown_ready;

void set_dummy_vi(bool odd);

void vi_thread_func() {
    ultramodern::set_native_thread_name("VI Thread");
    // This thread should be prioritized over every other thread in the application, as it's what allows
    // the game to generate new audio and gfx lists.
    ultramodern::set_native_thread_priority(ultramodern::ThreadPriority::Critical);
    using namespace std::chrono_literals;

    int remaining_retraces = 1;

    while (!exited) {
        // Determine the next VI time (more accurate than adding 16ms each VI interrupt)
        auto next = ultramodern::get_start() + (total_vis * 1000000us) / (60 * ultramodern::get_speed_multiplier());
        //if (next > std::chrono::high_resolution_clock::now()) {
        //    printf("Sleeping for %" PRIu64 " us to get from %" PRIu64 " us to %" PRIu64 " us \n",
        //        (next - std::chrono::high_resolution_clock::now()) / 1us,
        //        (std::chrono::high_resolution_clock::now() - events_context.start) / 1us,
        //        (next - events_context.start) / 1us);
        //} else {
        //    printf("No need to sleep\n");
        //}
        // Detect if there's more than a second to wait and wait a fixed amount instead for the next VI if so, as that usually means the system clock went back in time.
        if (std::chrono::floor<std::chrono::seconds>(next - std::chrono::high_resolution_clock::now()) > 1s) {
            // printf("Skipping the next VI wait\n");
            next = std::chrono::high_resolution_clock::now();
        }
        ultramodern::sleep_until(next);
        auto time_now = ultramodern::time_since_start();
        // Calculate how many VIs have passed
        uint64_t new_total_vis = (time_now * (60 * ultramodern::get_speed_multiplier()) / 1000ms) + 1;
        if (new_total_vis > total_vis + 1) {
            //printf("Skipped % " PRId64 " frames in VI interupt thread!\n", new_total_vis - total_vis - 1);
        }
        total_vis = new_total_vis;

        // If the game hasn't started yet, set a dummy VI mode and origin.
        if (!ultramodern::is_game_started()) {
            static bool odd = false;
            set_dummy_vi(odd);
            odd = !odd;
        }

        // Queue a screen update for the graphics thread with the current VI register state.
        // Doing this before the VI update is equivalent to updating the screen after the previous frame's scanout finished.
        events_context.action_queue.enqueue(ScreenUpdateAction{ events_context.vi.regs });

        // Update VI registers and swap VI modes.
        events_context.vi.update_vi();

        // If the game has started, handle sending VI and AI events.
        if (ultramodern::is_game_started()) {
            remaining_retraces--;
            
            uint8_t* rdram = events_context.rdram;
            std::lock_guard lock{ events_context.message_mutex };
            ViState* cur_state = events_context.vi.get_cur_state();
            if (remaining_retraces == 0) {
                if (cur_state->mq != NULLPTR) {
                    if (osSendMesg(PASS_RDRAM cur_state->mq, cur_state->msg, OS_MESG_NOBLOCK) == -1) {
                        //printf("Game skipped a VI frame!\n");
                    }
                }
                remaining_retraces = cur_state->retrace_count;
            }
            if (events_context.ai.mq != NULLPTR) {
                if (osSendMesg(PASS_RDRAM events_context.ai.mq, events_context.ai.msg, OS_MESG_NOBLOCK) == -1) {
                    //printf("Game skipped a AI frame!\n");
                }
            }
        }

        if (events_callbacks.vi_callback != nullptr) {
            events_callbacks.vi_callback();
        }
    }
}

void sp_complete() {
    uint8_t* rdram = events_context.rdram;
    std::lock_guard lock{ events_context.message_mutex };
    osSendMesg(PASS_RDRAM events_context.sp.mq, events_context.sp.msg, OS_MESG_NOBLOCK);
}

void dp_complete() {
    uint8_t* rdram = events_context.rdram;
    std::lock_guard lock{ events_context.message_mutex };
    osSendMesg(PASS_RDRAM events_context.dp.mq, events_context.dp.msg, OS_MESG_NOBLOCK);
}

void task_thread_func(uint8_t* rdram, moodycamel::LightweightSemaphore* thread_ready) {
    ultramodern::set_native_thread_name("SP Task Thread");
    ultramodern::set_native_thread_priority(ultramodern::ThreadPriority::Normal);

    // Notify the caller thread that this thread is ready.
    thread_ready->signal();

    while (true) {
        // Wait until an RSP task has been sent
        OSTask* task;
        events_context.sp_task_queue.wait_dequeue(task);

        if (task == nullptr) {
            return;
        }

        if (!ultramodern::rsp::run_task(PASS_RDRAM task)) {
            fprintf(stderr, "Failed to execute task type: %" PRIu32 "\n", task->t.type);
            ULTRAMODERN_QUICK_EXIT();
        }

        // Tell the game that the RSP has completed
        sp_complete();
    }
}

std::atomic_uint32_t display_refresh_rate = 60;
std::atomic<float> resolution_scale = 1.0f;

uint32_t ultramodern::get_target_framerate(uint32_t original) {
    auto& config = ultramodern::renderer::get_graphics_config();

    switch (config.rr_option) {
        case ultramodern::renderer::RefreshRate::Original:
        default:
            return original;
        case ultramodern::renderer::RefreshRate::Manual:
            return config.rr_manual_value;
        case ultramodern::renderer::RefreshRate::Display:
            return display_refresh_rate.load();
    }
}

uint32_t ultramodern::get_display_refresh_rate() {
    return display_refresh_rate.load();
}

float ultramodern::get_resolution_scale() {
    return resolution_scale.load();
}

void ultramodern::trigger_config_action() {
    events_context.action_queue.enqueue(UpdateConfigAction{});
}

std::atomic<ultramodern::renderer::SetupResult> renderer_setup_result = ultramodern::renderer::SetupResult::Success;
std::atomic<ultramodern::renderer::GraphicsApi> renderer_chosen_api = ultramodern::renderer::GraphicsApi::Auto;

void gfx_thread_func(uint8_t* rdram, moodycamel::LightweightSemaphore* thread_ready, ultramodern::renderer::WindowHandle window_handle) {
    bool enabled_instant_present = false;
    using namespace std::chrono_literals;

    ultramodern::set_native_thread_name("Gfx Thread");
    ultramodern::set_native_thread_priority(ultramodern::ThreadPriority::Normal);

    auto old_config = ultramodern::renderer::get_graphics_config();

    auto renderer_context = ultramodern::renderer::create_render_context(rdram, window_handle, ultramodern::renderer::get_graphics_config().developer_mode);

    renderer_chosen_api.store(renderer_context->get_chosen_api());
    if (!renderer_context->valid()) {
        renderer_setup_result.store(renderer_context->get_setup_result());
        // Notify the caller thread that this thread is ready.
        thread_ready->signal();
        return;
    }

    if (events_callbacks.gfx_init_callback != nullptr) {
        events_callbacks.gfx_init_callback();
    }

    ultramodern::rsp::init();

    // Notify the caller thread that this thread is ready.
    thread_ready->signal();

    while (!exited) {
        // Try to pull an action from the queue
        Action action;
        if (events_context.action_queue.wait_dequeue_timed(action, 1ms)) {
            // Determine the action type and act on it
            if (const auto* task_action = std::get_if<SpTaskAction>(&action)) {
                // Turn on instant present if the game has been started and it hasn't been turned on yet.
                if (ultramodern::is_game_started() && !enabled_instant_present) {
                    renderer_context->enable_instant_present();
                    enabled_instant_present = true;
                }
                // Tell the game that the RSP completed instantly. This will allow it to queue other task types, but it won't
                // start another graphics task until the RDP is also complete. Games usually preserve the RSP inputs until the RDP
                // is finished as well, so sending this early shouldn't be an issue in most cases.
                // If this causes issues then the logic can be replaced with responding to yield requests.
                sp_complete();
                ultramodern::measure_input_latency();

                [[maybe_unused]] auto renderer_start = std::chrono::high_resolution_clock::now();
                renderer_context->send_dl(&task_action->task);
                [[maybe_unused]] auto renderer_end = std::chrono::high_resolution_clock::now();
                dp_complete();
                // printf("Renderer ProcessDList time: %d us\n", static_cast<u32>(std::chrono::duration_cast<std::chrono::microseconds>(renderer_end - renderer_start).count()));
            }
            else if (const auto* screen_update_action = std::get_if<ScreenUpdateAction>(&action)) {
                events_context.vi.update_screen_regs = screen_update_action->regs;
                renderer_context->update_screen();
                display_refresh_rate = renderer_context->get_display_framerate();
                resolution_scale = renderer_context->get_resolution_scale();
            }
            else if (const auto* config_action = std::get_if<UpdateConfigAction>(&action)) {
                (void)config_action;
                auto new_config = ultramodern::renderer::get_graphics_config();
                if (renderer_context->update_config(old_config, new_config)) {
                    old_config = new_config;
                }
            }
        }
    }

    graphics_shutdown_ready.wait();
    renderer_context->shutdown();
}

#define VI_CTRL_TYPE_16             0x00002
#define VI_CTRL_TYPE_32             0x00003
#define VI_CTRL_GAMMA_DITHER_ON     0x00004
#define VI_CTRL_GAMMA_ON            0x00008
#define VI_CTRL_DIVOT_ON            0x00010
#define VI_CTRL_SERRATE_ON          0x00040
#define VI_CTRL_ANTIALIAS_MASK      0x00300
#define VI_CTRL_ANTIALIAS_MODE_1    0x00100
#define VI_CTRL_ANTIALIAS_MODE_2    0x00200
#define VI_CTRL_ANTIALIAS_MODE_3    0x00300
#define VI_CTRL_PIXEL_ADV_MASK      0x01000
#define VI_CTRL_PIXEL_ADV_1         0x01000
#define VI_CTRL_PIXEL_ADV_2         0x02000
#define VI_CTRL_PIXEL_ADV_3         0x03000
#define VI_CTRL_DITHER_FILTER_ON    0x10000

static const OSViMode dummy_mode = []() {
    OSViMode ret{};

    ret.type = 2;
    ret.comRegs.ctrl = VI_CTRL_TYPE_16 | VI_CTRL_GAMMA_DITHER_ON | VI_CTRL_GAMMA_ON | VI_CTRL_DIVOT_ON | VI_CTRL_ANTIALIAS_MODE_1 | VI_CTRL_PIXEL_ADV_3;
    ret.comRegs.width = 0x140;
    ret.comRegs.burst = 0x03E52239;
    ret.comRegs.vSync = 0x20D;
    ret.comRegs.hSync = 0xC15;
    ret.comRegs.leap = 0x0C150C15;
    ret.comRegs.hStart = 0x006C02EC;
    ret.comRegs.xScale = 0x200;
    ret.comRegs.vCurrent = 0x0;

    for (int field = 0; field < 2; field++) {
        ret.fldRegs[field].origin = 0x280;
        ret.fldRegs[field].yScale = 0x400;
        ret.fldRegs[field].vStart = 0x2501FF;
        ret.fldRegs[field].vBurst = 0xE0204;
        ret.fldRegs[field].vIntr = 0x2;
    }

    return ret;
}();

void set_dummy_vi(bool odd) {
    ViState* next_state = events_context.vi.get_next_state();
    next_state->mode = &dummy_mode;
    // Set up a dummy framebuffer.
    next_state->framebuffer = 0x80700000;
    if (odd) {
        next_state->framebuffer += 0x25800;
    }
}

extern "C" void osViSwapBuffer(RDRAM_ARG PTR(void) frameBufPtr) {
    std::lock_guard lock{ events_context.message_mutex };
    events_context.vi.get_next_state()->framebuffer = frameBufPtr;
}

extern "C" void osViSetMode(RDRAM_ARG PTR(OSViMode) mode_) {
    std::lock_guard lock{ events_context.message_mutex };
    OSViMode* mode = TO_PTR(OSViMode, mode_);
    ViState* next_state = events_context.vi.get_next_state();
    next_state->mode = mode;
    next_state->control = next_state->mode->comRegs.ctrl;
}

#define OS_VI_GAMMA_ON          0x0001
#define OS_VI_GAMMA_OFF         0x0002
#define OS_VI_GAMMA_DITHER_ON   0x0004
#define OS_VI_GAMMA_DITHER_OFF  0x0008
#define OS_VI_DIVOT_ON          0x0010
#define OS_VI_DIVOT_OFF         0x0020
#define OS_VI_DITHER_FILTER_ON  0x0040
#define OS_VI_DITHER_FILTER_OFF 0x0080

extern "C" void osViSetSpecialFeatures(uint32_t func) {
    std::lock_guard lock{ events_context.message_mutex };
    ViState* next_state = events_context.vi.get_next_state();
    uint32_t* control_out = &next_state->control;
    if ((func & OS_VI_GAMMA_ON) != 0) {
        *control_out |= VI_CTRL_GAMMA_ON;
    }

    if ((func & OS_VI_GAMMA_OFF) != 0) {
        *control_out &= ~VI_CTRL_GAMMA_ON;
    }

    if ((func & OS_VI_GAMMA_DITHER_ON) != 0) {
        *control_out |= VI_CTRL_GAMMA_DITHER_ON;
    }

    if ((func & OS_VI_GAMMA_DITHER_OFF) != 0) {
        *control_out &= ~VI_CTRL_GAMMA_DITHER_ON;
    }

    if ((func & OS_VI_DIVOT_ON) != 0) {
        *control_out |= VI_CTRL_DIVOT_ON;
    }

    if ((func & OS_VI_DIVOT_OFF) != 0) {
        *control_out &= ~VI_CTRL_DIVOT_ON;
    }

    if ((func & OS_VI_DITHER_FILTER_ON) != 0) {
        *control_out |= VI_CTRL_DITHER_FILTER_ON;
        *control_out &= ~VI_CTRL_ANTIALIAS_MASK;
    }

    if ((func & OS_VI_DITHER_FILTER_OFF) != 0) {
        *control_out &= ~VI_CTRL_DITHER_FILTER_ON;
        *control_out |= next_state->mode->comRegs.ctrl & VI_CTRL_ANTIALIAS_MASK;
    }
}

extern "C" void osViBlack(uint8_t active) {
    std::lock_guard lock{ events_context.message_mutex };
    ViState* next_state = events_context.vi.get_next_state();
    uint32_t* state_out = &next_state->state;
    if (active) {
        *state_out |= VI_STATE_BLACK;
    } else {
        *state_out &= ~VI_STATE_BLACK;
    }
}

extern "C" void osViRepeatLine(uint8_t active) {
    std::lock_guard lock{ events_context.message_mutex };
    ViState* next_state = events_context.vi.get_next_state();
    uint32_t* state_out = &next_state->state;
    if (active) {
        *state_out |= VI_STATE_REPEATLINE;
    } else {
        *state_out &= ~VI_STATE_REPEATLINE;
    }
}

extern "C" void osViSetXScale(float scale) {
    if (scale != 1.0f) {
        assert(false);
    }
}

extern "C" void osViSetYScale(float scale) {
    if (scale != 1.0f) {
        assert(false);
    }
}

extern "C" PTR(void) osViGetNextFramebuffer() {
    return events_context.vi.get_next_state()->framebuffer;
}

extern "C" PTR(void) osViGetCurrentFramebuffer() {
    return events_context.vi.get_cur_state()->framebuffer;
}

void ultramodern::submit_rsp_task(RDRAM_ARG PTR(OSTask) task_) {
    OSTask* task = TO_PTR(OSTask, task_);

    // Send gfx tasks to the graphics action queue
    if (task->t.type == M_GFXTASK) {
        events_context.action_queue.enqueue(SpTaskAction{ *task });
    }
    // Set all other tasks as the RSP task
    else {
        events_context.sp_task_queue.enqueue(task);
    }
}

void ultramodern::send_si_message(RDRAM_ARG1) {
    osSendMesg(PASS_RDRAM events_context.si.mq, events_context.si.msg, OS_MESG_NOBLOCK);
}

void ultramodern::init_events(RDRAM_ARG ultramodern::renderer::WindowHandle window_handle) {
    moodycamel::LightweightSemaphore gfx_thread_ready;
    moodycamel::LightweightSemaphore task_thread_ready;
    events_context.rdram = rdram;
    events_context.sp.gfx_thread = std::thread{ gfx_thread_func, rdram, &gfx_thread_ready, window_handle };
    events_context.sp.task_thread = std::thread{ task_thread_func, rdram, &task_thread_ready };

    // Wait for the two sp threads to be ready before continuing to prevent the game from
    // running before we're able to handle RSP tasks.
    gfx_thread_ready.wait();
    task_thread_ready.wait();

    ultramodern::renderer::SetupResult setup_result = renderer_setup_result.load();
    if (setup_result != ultramodern::renderer::SetupResult::Success) {
        auto show_renderer_error = [](const std::string& msg) {
            std::string error_msg = "An error has been encountered on startup: " + msg;

            ultramodern::error_handling::message_box(error_msg.c_str());
        };

        const std::string driver_os_suffix = "\nPlease make sure your GPU drivers and your OS are up to date.";
        switch (setup_result) {
            case ultramodern::renderer::SetupResult::Success:
                break;
            case ultramodern::renderer::SetupResult::DynamicLibrariesNotFound:
                show_renderer_error("Failed to load dynamic libraries. Make sure the DLLs are next to the recomp executable.");
                break;
            case ultramodern::renderer::SetupResult::InvalidGraphicsAPI:
                show_renderer_error(ultramodern::renderer::get_graphics_api_name(renderer_chosen_api.load()) + " is not supported on this platform. Please select a different graphics API.");
                break;
            case ultramodern::renderer::SetupResult::GraphicsAPINotFound:
                show_renderer_error("Unable to initialize " + ultramodern::renderer::get_graphics_api_name(renderer_chosen_api.load()) + "." + driver_os_suffix);
                break;
            case ultramodern::renderer::SetupResult::GraphicsDeviceNotFound:
                show_renderer_error("Unable to find compatible graphics device." + driver_os_suffix);
                break;
        }
        throw std::runtime_error("Failed to initialize the renderer");
    }

    events_context.vi.thread = std::thread{ vi_thread_func };
}

void ultramodern::join_event_threads() {
    events_context.sp.gfx_thread.join();
    events_context.vi.thread.join();

    // Send a null RSP task to indicate that the RSP task thread should exit.
    events_context.sp_task_queue.enqueue(nullptr);
    events_context.sp.task_thread.join();
}

// ---- test controls ----

std::atomic_bool exited = false;
moodycamel::LightweightSemaphore graphics_shutdown_ready;

struct CtestEventsHost {
    void* user;
    void (*send)(void* user, int32_t mq, int32_t msg);
    void (*vi_callback)(void* user);
    // The test's clock: nanoseconds since the start, and a wait until it reaches a time.
    uint64_t (*now)(void* user);
    void (*sleep_until)(void* user, uint64_t nanos);
    bool (*game_started)(void* user);
    uint32_t speed;
};
static CtestEventsHost host;

extern "C" s32 osSendMesg(RDRAM_ARG PTR(OSMesgQueue) mq, OSMesg msg, s32 flags) {
    (void)rdram;
    (void)flags;
    host.send(host.user, mq, msg);
    return 0;
}

std::chrono::high_resolution_clock::time_point ultramodern::get_start() {
    return std::chrono::high_resolution_clock::time_point{};
}
std::chrono::high_resolution_clock::duration ultramodern::time_since_start() {
    return std::chrono::high_resolution_clock::now() - get_start();
}
void ultramodern::sleep_until(const std::chrono::high_resolution_clock::time_point& time_point) {
    host.sleep_until(host.user, (time_point - get_start()).count());
}
uint64_t ctest_now() { return host.now(host.user); }
uint32_t ultramodern::get_speed_multiplier() { return host.speed; }
bool ultramodern::is_game_started() { return host.game_started(host.user); }

static void ctest_vi_callback() { host.vi_callback(host.user); }

// ---- test controls: the task threads ----

// What the stand-in renderer and RSP do: each call is logged as a kind and some words (with
// whether it came from the RSP task thread), and the renderer's answers are asked for.
struct CtestTasksHost {
    void* user;
    void (*log)(void* user, uint32_t kind, const uint32_t* words, uint32_t count, bool task_thread);
    uint32_t (*query)(void* user, uint32_t what);
};
static CtestTasksHost tasks_host;

enum CtestLog : uint32_t {
    LOG_CREATE, LOG_VALID, LOG_CHOSEN_API, LOG_SETUP_RESULT, LOG_GFX_INIT, LOG_RSP_INIT,
    LOG_INSTANT_PRESENT, LOG_SEND_DL, LOG_UPDATE_SCREEN, LOG_FRAMERATE, LOG_SCALE,
    LOG_UPDATE_CONFIG, LOG_SHUTDOWN, LOG_MEASURE_LATENCY, LOG_RUN_TASK, LOG_SEND, LOG_DESTROY,
};
enum CtestQuery : uint32_t {
    QUERY_VALID, QUERY_SETUP_RESULT, QUERY_CHOSEN_API, QUERY_FRAMERATE, QUERY_SCALE,
    QUERY_ACCEPT_CONFIG,
};

static void ctest_log(uint32_t kind, const uint32_t* words = nullptr, uint32_t count = 0) {
    tasks_host.log(tasks_host.user, kind, words, count, ultramodern::ctest_on_task_thread);
}
static uint32_t ctest_query(uint32_t what) { return tasks_host.query(tasks_host.user, what); }

static ultramodern::renderer::GraphicsConfig ctest_config;
const ultramodern::renderer::GraphicsConfig& ultramodern::renderer::get_graphics_config() { return ctest_config; }

class CtestRenderer : public ultramodern::renderer::RendererContext {
public:
    ~CtestRenderer() override { ctest_log(LOG_DESTROY); }
    bool valid() override { ctest_log(LOG_VALID); return ctest_query(QUERY_VALID) != 0; }
    ultramodern::renderer::SetupResult get_setup_result() const override {
        ctest_log(LOG_SETUP_RESULT);
        return static_cast<ultramodern::renderer::SetupResult>(ctest_query(QUERY_SETUP_RESULT));
    }
    ultramodern::renderer::GraphicsApi get_chosen_api() const override {
        ctest_log(LOG_CHOSEN_API);
        return static_cast<ultramodern::renderer::GraphicsApi>(ctest_query(QUERY_CHOSEN_API));
    }
    bool update_config(const ultramodern::renderer::GraphicsConfig& old_config, const ultramodern::renderer::GraphicsConfig& new_config) override {
        bool accept = ctest_query(QUERY_ACCEPT_CONFIG) != 0;
        uint32_t words[3] = { (uint32_t)old_config.rr_manual_value, (uint32_t)new_config.rr_manual_value, accept };
        ctest_log(LOG_UPDATE_CONFIG, words, 3);
        return accept;
    }
    void enable_instant_present() override { ctest_log(LOG_INSTANT_PRESENT); }
    void send_dl(const OSTask* task) override { ctest_log(LOG_SEND_DL, &task->t.type, 16); }
    void update_screen() override {
        ctest_log(LOG_UPDATE_SCREEN, &ultramodern::renderer::get_vi_regs()->VI_STATUS_REG, 14);
    }
    void shutdown() override { ctest_log(LOG_SHUTDOWN); }
    uint32_t get_display_framerate() const override { ctest_log(LOG_FRAMERATE); return ctest_query(QUERY_FRAMERATE); }
    float get_resolution_scale() const override {
        ctest_log(LOG_SCALE);
        uint32_t bits = ctest_query(QUERY_SCALE);
        float scale;
        std::memcpy(&scale, &bits, sizeof(scale));
        return scale;
    }
};

std::unique_ptr<ultramodern::renderer::RendererContext> ultramodern::renderer::create_render_context(uint8_t*, WindowHandle, bool developer_mode) {
    uint32_t dev = developer_mode;
    ctest_log(LOG_CREATE, &dev, 1);
    return std::make_unique<CtestRenderer>();
}
void ultramodern::rsp::init() { ctest_log(LOG_RSP_INIT); }
bool ultramodern::rsp::run_task(RDRAM_ARG const OSTask* task) {
    (void)rdram;
    ctest_log(LOG_RUN_TASK, &task->t.type, 16);
    return true;
}
void ultramodern::measure_input_latency() { ctest_log(LOG_MEASURE_LATENCY); }
static void ctest_gfx_init_callback() { ctest_log(LOG_GFX_INIT); }
} // namespace refevents

extern "C" {
void ctest_events_start(uint8_t* rdram, const refevents::CtestEventsHost* host) {
    refevents::host = *host;
    refevents::events_context.rdram = rdram;
    refevents::ultramodern::events::set_callbacks({refevents::ctest_vi_callback, nullptr});
    refevents::events_context.vi.thread = std::thread{refevents::vi_thread_func};
}
void ctest_events_stop() {
    refevents::exited = true;
}
void ctest_events_join() { refevents::events_context.vi.thread.join(); }
// The next screen update the VI thread queued for the graphics thread, if any.
bool ctest_events_screen_update(refevents::ultramodern::renderer::ViRegs* out) {
    refevents::Action action;
    if (!refevents::events_context.action_queue.try_dequeue(action)) {
        return false;
    }
    *out = std::get<refevents::ScreenUpdateAction>(action).regs;
    return true;
}
uint64_t ctest_events_total_vis() { return refevents::total_vis; }
void ctest_events_set_speed(uint32_t speed) { refevents::host.speed = speed; }
void ctest_events_set_event_mesg(uint8_t* rdram, uint32_t event, int32_t mq, int32_t msg) { refevents::refevents_osSetEventMesg(rdram, event, mq, msg); }
void ctest_events_vi_set_event(uint8_t* rdram, int32_t mq, int32_t msg, uint32_t count) { refevents::refevents_osViSetEvent(rdram, mq, msg, count); }
void ctest_events_vi_swap_buffer(uint8_t* rdram, int32_t fb) { refevents::refevents_osViSwapBuffer(rdram, fb); }
void ctest_events_vi_set_mode(uint8_t* rdram, int32_t mode) { refevents::refevents_osViSetMode(rdram, mode); }
void ctest_events_vi_set_special_features(uint32_t func) { refevents::refevents_osViSetSpecialFeatures(func); }
void ctest_events_vi_black(uint8_t active) { refevents::refevents_osViBlack(active); }
void ctest_events_vi_repeat_line(uint8_t active) { refevents::refevents_osViRepeatLine(active); }
int32_t ctest_events_vi_next_framebuffer() { return refevents::refevents_osViGetNextFramebuffer(); }
int32_t ctest_events_vi_current_framebuffer() { return refevents::refevents_osViGetCurrentFramebuffer(); }
void ctest_events_sp_complete() { refevents::sp_complete(); }
void ctest_events_dp_complete() { refevents::dp_complete(); }
void ctest_events_send_si(uint8_t* rdram) { refevents::ultramodern::send_si_message(rdram); }
uint32_t ctest_events_virtual_to_physical(int32_t addr) { return refevents::refevents_osVirtualToPhysical(addr); }

// Starts the graphics and RSP task threads as init_events does (without the VI thread, which
// the test stands in for with screen updates) and waits for both. Returns the setup result and
// the chosen API. Every scenario starts afresh: nothing left queued, not exited.
int32_t ctest_tasks_start(uint8_t* rdram, const refevents::CtestEventsHost* host, const refevents::CtestTasksHost* tasks_host, int32_t* chosen_api) {
    namespace re = refevents;
    re::host = *host;
    re::tasks_host = *tasks_host;
    re::exited = false;
    re::display_refresh_rate = 60;
    re::resolution_scale = 1.0f;
    re::renderer_setup_result = re::ultramodern::renderer::SetupResult::Success;
    re::renderer_chosen_api = re::ultramodern::renderer::GraphicsApi::Auto;
    re::ctest_config = {};
    re::ultramodern::events::set_callbacks({re::ctest_vi_callback, re::ctest_gfx_init_callback});
    re::ultramodern::renderer::WindowHandle window_handle = nullptr;

    // As init_events.
    moodycamel::LightweightSemaphore gfx_thread_ready;
    moodycamel::LightweightSemaphore task_thread_ready;
    re::events_context.rdram = rdram;
    re::events_context.sp.gfx_thread = std::thread{ re::gfx_thread_func, rdram, &gfx_thread_ready, window_handle };
    re::events_context.sp.task_thread = std::thread{ re::task_thread_func, rdram, &task_thread_ready };
    gfx_thread_ready.wait();
    task_thread_ready.wait();

    *chosen_api = static_cast<int32_t>(re::renderer_chosen_api.load());
    return static_cast<int32_t>(re::renderer_setup_result.load());
}
void ctest_tasks_submit(uint8_t* rdram, int32_t task) { refevents::ultramodern::submit_rsp_task(rdram, task); }
// A screen update as the VI thread queues it.
void ctest_tasks_screen_update(const refevents::ultramodern::renderer::ViRegs* regs) {
    refevents::events_context.action_queue.enqueue(refevents::ScreenUpdateAction{ *regs });
}
void ctest_tasks_trigger_config_action() { refevents::ultramodern::trigger_config_action(); }
void ctest_tasks_set_config(int32_t manual_value) { refevents::ctest_config.rr_manual_value = manual_value; }
uint32_t ctest_tasks_display_refresh_rate() { return refevents::ultramodern::get_display_refresh_rate(); }
float ctest_tasks_resolution_scale() { return refevents::ultramodern::get_resolution_scale(); }
void ctest_tasks_exit() { refevents::exited = true; }
// Whether the caller is the RSP task thread (for osSendMesg's stand-in).
bool ctest_tasks_on_task_thread() { return refevents::ultramodern::ctest_on_task_thread; }
void ctest_tasks_shutdown_ready() { refevents::graphics_shutdown_ready.signal(); }
// As join_event_threads, without the VI thread.
void ctest_tasks_join() {
    refevents::events_context.sp.gfx_thread.join();
    refevents::events_context.sp_task_queue.enqueue(nullptr);
    refevents::events_context.sp.task_thread.join();
}
}
