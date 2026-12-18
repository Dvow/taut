/*
 * taut.h - Minimal C99 ABI header for embedding taut as an overlay DLL/shared library.
 *
 * Build the library with:
 *   cargo build -p taut --example overlay --release
 *
 * Pixels returned by `overlay_frame` are premultiplied BGRA (`0xAARRGGBB` in native
 * little-endian u32 words), transparent wherever the overlay draws nothing.
 */
#ifndef TAUT_H
#define TAUT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct TautOverlay TautOverlay;

/* Key codes accepted by `overlay_key`. */
typedef enum TautKey {
    TAUT_KEY_TAB       = 0,
    TAUT_KEY_SPACE     = 1,
    TAUT_KEY_ENTER     = 2,
    TAUT_KEY_LEFT      = 3,
    TAUT_KEY_RIGHT     = 4,
    TAUT_KEY_UP        = 5,
    TAUT_KEY_DOWN      = 6,
    TAUT_KEY_ESCAPE    = 7,
    TAUT_KEY_BACKSPACE = 8
} TautKey;

/* Gamepad buttons accepted by `overlay_gamepad`. */
typedef enum TautGamepadButton {
    TAUT_PAD_UP    = 0,
    TAUT_PAD_DOWN  = 1,
    TAUT_PAD_LEFT  = 2,
    TAUT_PAD_RIGHT = 3,
    TAUT_PAD_SOUTH = 4,
    TAUT_PAD_EAST  = 5,
    TAUT_PAD_LB    = 6,
    TAUT_PAD_RB    = 7,
    TAUT_PAD_START = 8
} TautGamepadButton;

/* Opens a new overlay surface (`width` x `height` pixels at DPI `scale`). */
TautOverlay *overlay_open(uint32_t width, uint32_t height, float scale);

/* Destroys an overlay returned by `overlay_open`. */
void overlay_close(TautOverlay *overlay);

/* Resizes the overlay surface in pixels and updates DPI `scale`. */
void overlay_resize(TautOverlay *overlay, uint32_t width, uint32_t height, float scale);

/* Moves the pointer to `(x, y)` in overlay pixels. */
void overlay_pointer(TautOverlay *overlay, float x, float y);

/* Left mouse button state: `down != 0` pressed, `0` released. */
void overlay_button(TautOverlay *overlay, uint32_t down);

/* Mouse wheel scroll delta in logical units. */
void overlay_wheel(TautOverlay *overlay, float dx, float dy);

/* Key press (see `TautKey`). */
void overlay_key(TautOverlay *overlay, uint32_t key);

/* UTF-8 text input (`len` bytes, need not be NUL-terminated). */
void overlay_text(TautOverlay *overlay, const char *utf8, size_t len);

/* Routes a gamepad button press into focus navigation / activation (see `TautGamepadButton`). */
void overlay_gamepad(TautOverlay *overlay, uint32_t button);

#ifdef _WIN32
/* Feeds a raw Win32 window message (`WM_MOUSEMOVE`, `WM_KEYDOWN`, etc.) directly to taut. */
void overlay_message(TautOverlay *overlay, uint32_t msg, uintptr_t wparam, intptr_t lparam);
#endif

/*
 * Updates and redraws only the changed region since the last call.
 * Writes `[left, top, right, bottom]` in pixels into `changed` (all zeros if unchanged).
 * Returns a pointer to the premultiplied BGRA framebuffer (valid until next resize or close).
 */
const uint32_t *overlay_frame(TautOverlay *overlay, int32_t changed[4]);

/* Returns 1 if the overlay currently owns pointer input, 0 if the host should receive it. */
uint32_t overlay_wants_pointer(const TautOverlay *overlay);

/* Returns 1 if the overlay currently owns keyboard input, 0 if the host should receive it. */
uint32_t overlay_wants_keyboard(const TautOverlay *overlay);

#ifdef __cplusplus
}
#endif

#endif /* TAUT_H */
