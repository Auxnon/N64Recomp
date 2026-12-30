/* C interface to rust/recomp-shell: a recompiled game's window, keyboard, gamepads and sound.
 *
 * Call recomp_shell_open and recomp_shell_poll from the main thread. The others can be called
 * from any thread. */
#ifndef RECOMP_SHELL_H
#define RECOMP_SHELL_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Window systems for recomp_shell_open. */
#define RECOMP_SHELL_ANY 0 /* what RECOMP_WINDOW_SYSTEM (wayland, x11) says, else what there is */
#define RECOMP_SHELL_WAYLAND 1
#define RECOMP_SHELL_X11 2

/* The game's window: only a token to pass around. */
typedef struct RecompShellWindow RecompShellWindow;

/* Opens the window, of this size in the desktop's units, and starts looking for gamepads.
 * app_id is the name the desktop knows the program by. Only once. Returns NULL (and prints
 * why) on failure. */
RecompShellWindow* recomp_shell_open(const char* title, const char* app_id, uint32_t width,
                                     uint32_t height, uint32_t window_system);
/* Takes in what happened since the last call. Returns false once the player closed the window. */
bool recomp_shell_poll(void);
/* The window's size in pixels. */
void recomp_shell_size(uint32_t* width, uint32_t* height);
bool recomp_shell_focused(void);
/* The window's Xlib Display* and Window. Returns false if it isn't on X11. */
bool recomp_shell_x11_window(void** display, uint64_t* window);

/* Keys, by where they are on the keyboard: USB HID usage numbers. */
#define RECOMP_SHELL_KEY_A 4
#define RECOMP_SHELL_KEY_C 6
#define RECOMP_SHELL_KEY_I 12
#define RECOMP_SHELL_KEY_J 13
#define RECOMP_SHELL_KEY_K 14
#define RECOMP_SHELL_KEY_L 15
#define RECOMP_SHELL_KEY_S 22
#define RECOMP_SHELL_KEY_X 27
#define RECOMP_SHELL_KEY_Z 29
#define RECOMP_SHELL_KEY_ENTER 40
#define RECOMP_SHELL_KEY_RIGHT 79
#define RECOMP_SHELL_KEY_LEFT 80
#define RECOMP_SHELL_KEY_DOWN 81
#define RECOMP_SHELL_KEY_UP 82

/* Whether a key is held. None are while the window doesn't have the focus. */
bool recomp_shell_key(uint8_t key);

/* Bits of RecompShellPad.buttons. The face buttons go by position: south is A on an Xbox
 * controller and cross on a PlayStation one. */
#define RECOMP_SHELL_PAD_SOUTH 0x0001
#define RECOMP_SHELL_PAD_EAST 0x0002
#define RECOMP_SHELL_PAD_WEST 0x0004
#define RECOMP_SHELL_PAD_NORTH 0x0008
#define RECOMP_SHELL_PAD_START 0x0010
#define RECOMP_SHELL_PAD_SELECT 0x0020
#define RECOMP_SHELL_PAD_L1 0x0040
#define RECOMP_SHELL_PAD_R1 0x0080
#define RECOMP_SHELL_PAD_UP 0x0100
#define RECOMP_SHELL_PAD_DOWN 0x0200
#define RECOMP_SHELL_PAD_LEFT 0x0400
#define RECOMP_SHELL_PAD_RIGHT 0x0800
#define RECOMP_SHELL_PAD_L2 0x1000
#define RECOMP_SHELL_PAD_R2 0x2000

/* Sticks go from -1 to 1, right and up being positive. */
typedef struct {
    uint32_t buttons;
    float left_x;
    float left_y;
    float right_x;
    float right_y;
} RecompShellPad;

/* The gamepad on a port, from 0 to 3. Also without the focus. Returns false, and leaves pad
 * alone, if there is none. pad may be NULL. */
bool recomp_shell_pad(uint32_t port, RecompShellPad* pad);

/* Opens the sound card. Without one, prints so, and the functions below do nothing. */
void recomp_shell_audio_open(void);
/* How many frames (a left and a right sample) per second the game queues. */
void recomp_shell_audio_set_rate(uint32_t rate);
/* Queues interleaved left and right samples; count is that of samples, not frames. */
void recomp_shell_audio_queue(const int16_t* samples, size_t count);
/* How many queued frames haven't been played. */
size_t recomp_shell_audio_queued_frames(void);

/* Prints an error, and shows it in a box until the player closes it. */
void recomp_shell_error(const char* title, const char* message);

#ifdef __cplusplus
}
#endif

#endif
