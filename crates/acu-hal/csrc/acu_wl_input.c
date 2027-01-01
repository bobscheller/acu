#define _GNU_SOURCE
#include <errno.h>
#include <linux/input-event-codes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#include "virtual-keyboard-unstable-v1-client-protocol.h"
#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"

#define ACU_MAX_OUTPUTS 16
#define ACU_MAX_KEYS 768
#define ACU_MAX_BUTTONS 16

typedef struct {
    uint32_t global_name;
    struct wl_output *output;
    char name[128];
    struct zwlr_virtual_pointer_v1 *pointer;
} acu_output_entry_t;

typedef struct {
    uint32_t evdev_code;
    uint8_t shift;
    uint8_t valid;
} acu_ascii_entry_t;

typedef struct acu_wl_ctx {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_seat *seat;
    uint32_t seat_name;

    struct zwlr_virtual_pointer_manager_v1 *ptr_mgr;
    uint32_t ptr_mgr_version;
    uint32_t ptr_mgr_name;

    struct zwp_virtual_keyboard_manager_v1 *kbd_mgr;
    uint32_t kbd_mgr_name;
    struct zwp_virtual_keyboard_v1 *kbd;

    struct zwlr_virtual_pointer_v1 *default_ptr;
    acu_output_entry_t outputs[ACU_MAX_OUTPUTS];
    size_t num_outputs;

    struct xkb_context *xkb_ctx;
    struct xkb_keymap *base_keymap;
    struct xkb_state *base_state;
    char *base_keymap_str;
    size_t base_keymap_len;
    int keymap_uploaded;
    acu_ascii_entry_t ascii_map[128];

    uint32_t held_buttons[ACU_MAX_BUTTONS];
    size_t num_held_buttons;
    uint8_t held_keys[ACU_MAX_KEYS / 8];
    uint32_t mods_depressed;
    uint32_t mods_latched;
    uint32_t mods_locked;
    uint32_t mods_group;
} acu_wl_ctx_t;

static uint32_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint32_t)((uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000ULL));
}

static int create_shm_fd(const char *data, size_t len) {
    int fd = memfd_create("acu-xkb-keymap", MFD_CLOEXEC);
    if (fd < 0) {
        return -1;
    }
    size_t written = 0;
    while (written < len) {
        ssize_t n = write(fd, data + written, len - written);
        if (n < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return -1;
        }
        written += (size_t)n;
    }
    lseek(fd, 0, SEEK_SET);
    return fd;
}

static int upload_keymap_string(acu_wl_ctx_t *ctx, const char *str, size_t len_with_nul) {
    if (!ctx || !ctx->kbd || !str || len_with_nul == 0) {
        return -1;
    }
    int fd = create_shm_fd(str, len_with_nul);
    if (fd < 0) {
        return -1;
    }
    zwp_virtual_keyboard_v1_keymap(
        ctx->kbd,
        WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1,
        fd,
        (uint32_t)len_with_nul
    );
    close(fd);
    wl_display_roundtrip(ctx->display);
    return 0;
}

static void output_geometry(void *data, struct wl_output *wl_output, int32_t x, int32_t y,
                            int32_t phys_w, int32_t phys_h, int32_t subpixel,
                            const char *make, const char *model, int32_t transform) {
    (void)data; (void)wl_output; (void)x; (void)y; (void)phys_w; (void)phys_h;
    (void)subpixel; (void)make; (void)model; (void)transform;
}

static void output_mode(void *data, struct wl_output *wl_output, uint32_t flags,
                        int32_t width, int32_t height, int32_t refresh) {
    (void)data; (void)wl_output; (void)flags; (void)width; (void)height; (void)refresh;
}

static void output_done(void *data, struct wl_output *wl_output) {
    (void)data; (void)wl_output;
}

static void output_scale(void *data, struct wl_output *wl_output, int32_t factor) {
    (void)data; (void)wl_output; (void)factor;
}

static void output_name(void *data, struct wl_output *wl_output, const char *name) {
    (void)wl_output;
    acu_output_entry_t *entry = (acu_output_entry_t *)data;
    if (entry && name) {
        snprintf(entry->name, sizeof(entry->name), "%s", name);
    }
}

static void output_description(void *data, struct wl_output *wl_output, const char *desc) {
    (void)data; (void)wl_output; (void)desc;
}

static const struct wl_output_listener output_listener = {
    .geometry = output_geometry,
    .mode = output_mode,
    .done = output_done,
    .scale = output_scale,
    .name = output_name,
    .description = output_description,
};

static void registry_global(void *data, struct wl_registry *reg, uint32_t name,
                            const char *iface, uint32_t version) {
    acu_wl_ctx_t *ctx = (acu_wl_ctx_t *)data;
    if (strcmp(iface, wl_seat_interface.name) == 0 && !ctx->seat) {
        uint32_t v = version < 7 ? version : 7;
        ctx->seat = wl_registry_bind(reg, name, &wl_seat_interface, v);
        ctx->seat_name = name;
    } else if (strcmp(iface, zwlr_virtual_pointer_manager_v1_interface.name) == 0 && !ctx->ptr_mgr) {
        uint32_t v = version < 2 ? version : 2;
        ctx->ptr_mgr = wl_registry_bind(reg, name, &zwlr_virtual_pointer_manager_v1_interface, v);
        ctx->ptr_mgr_version = v;
        ctx->ptr_mgr_name = name;
    } else if (strcmp(iface, zwp_virtual_keyboard_manager_v1_interface.name) == 0 && !ctx->kbd_mgr) {
        ctx->kbd_mgr = wl_registry_bind(reg, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
        ctx->kbd_mgr_name = name;
    } else if (strcmp(iface, wl_output_interface.name) == 0 && ctx->num_outputs < ACU_MAX_OUTPUTS) {
        /* Skip outputs already bound */
        for (size_t i = 0; i < ctx->num_outputs; i++) {
            if (ctx->outputs[i].global_name == name) {
                return;
            }
        }
        uint32_t v = version >= 4 ? 4 : version;
        acu_output_entry_t *entry = &ctx->outputs[ctx->num_outputs++];
        memset(entry, 0, sizeof(*entry));
        entry->global_name = name;
        entry->output = wl_registry_bind(reg, name, &wl_output_interface, v);
        wl_output_add_listener(entry->output, &output_listener, entry);
    }
}

static void registry_global_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)reg;
    acu_wl_ctx_t *ctx = (acu_wl_ctx_t *)data;
    for (size_t i = 0; i < ctx->num_outputs; i++) {
        if (ctx->outputs[i].global_name == name) {
            if (ctx->outputs[i].pointer) {
                zwlr_virtual_pointer_v1_destroy(ctx->outputs[i].pointer);
            }
            if (ctx->outputs[i].output) {
                wl_output_destroy(ctx->outputs[i].output);
            }
            ctx->outputs[i] = ctx->outputs[ctx->num_outputs - 1];
            ctx->num_outputs--;
            break;
        }
    }
}

static const struct wl_registry_listener registry_listener = {
    .global = registry_global,
    .global_remove = registry_global_remove,
};

static void populate_ascii_map(acu_wl_ctx_t *ctx) {
    memset(ctx->ascii_map, 0, sizeof(ctx->ascii_map));
    if (!ctx->base_keymap) return;

    xkb_keycode_t min_kc = xkb_keymap_min_keycode(ctx->base_keymap);
    xkb_keycode_t max_kc = xkb_keymap_max_keycode(ctx->base_keymap);
    for (xkb_level_index_t level = 0; level <= 1; level++) {
        for (xkb_keycode_t kc = min_kc; kc <= max_kc; kc++) {
            if (kc < 8) continue;
            uint32_t evdev = (uint32_t)(kc - 8);
            if (evdev >= ACU_MAX_KEYS) continue;
            const xkb_keysym_t *syms = NULL;
            int nsyms = xkb_keymap_key_get_syms_by_level(ctx->base_keymap, kc, 0, level, &syms);
            if (nsyms != 1 || !syms) continue;
            uint32_t cp = xkb_keysym_to_utf32(syms[0]);
            if (cp >= 0x20 && cp <= 0x7E && !ctx->ascii_map[cp].valid) {
                ctx->ascii_map[cp].evdev_code = evdev;
                ctx->ascii_map[cp].shift = (uint8_t)level;
                ctx->ascii_map[cp].valid = 1;
            }
        }
    }
    ctx->ascii_map['\n'] = (acu_ascii_entry_t){ .evdev_code = KEY_ENTER, .shift = 0, .valid = 1 };
    ctx->ascii_map['\r'] = (acu_ascii_entry_t){ .evdev_code = KEY_ENTER, .shift = 0, .valid = 1 };
    ctx->ascii_map['\t'] = (acu_ascii_entry_t){ .evdev_code = KEY_TAB, .shift = 0, .valid = 1 };
    ctx->ascii_map[' ']  = (acu_ascii_entry_t){ .evdev_code = KEY_SPACE, .shift = 0, .valid = 1 };
}

static int init_base_keymap(acu_wl_ctx_t *ctx) {
    ctx->xkb_ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    if (!ctx->xkb_ctx) return -1;

    struct xkb_rule_names names = {
        .rules = NULL,
        .model = NULL,
        .layout = "us",
        .variant = NULL,
        .options = NULL,
    };
    ctx->base_keymap = xkb_keymap_new_from_names(ctx->xkb_ctx, &names, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!ctx->base_keymap) return -1;

    ctx->base_state = xkb_state_new(ctx->base_keymap);
    if (!ctx->base_state) return -1;

    ctx->base_keymap_str = xkb_keymap_get_as_string(ctx->base_keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
    if (!ctx->base_keymap_str) return -1;
    ctx->base_keymap_len = strlen(ctx->base_keymap_str) + 1;

    populate_ascii_map(ctx);

    if (ctx->kbd && !ctx->keymap_uploaded) {
        if (upload_keymap_string(ctx, ctx->base_keymap_str, ctx->base_keymap_len) == 0) {
            ctx->keymap_uploaded = 1;
        }
    }
    return 0;
}

static struct zwlr_virtual_pointer_v1 *get_pointer_for_output(acu_wl_ctx_t *ctx, const char *output_name) {
    if (!ctx || !ctx->ptr_mgr) return NULL;
    if (output_name && output_name[0] != '\0') {
        for (size_t i = 0; i < ctx->num_outputs; i++) {
            if (strcmp(ctx->outputs[i].name, output_name) == 0) {
                if (!ctx->outputs[i].pointer) {
                    if (ctx->ptr_mgr_version >= 2) {
                        ctx->outputs[i].pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer_with_output(
                            ctx->ptr_mgr, ctx->seat, ctx->outputs[i].output
                        );
                    } else {
                        ctx->outputs[i].pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
                            ctx->ptr_mgr, ctx->seat
                        );
                    }
                    wl_display_roundtrip(ctx->display);
                }
                return ctx->outputs[i].pointer;
            }
        }
    }
    if (!ctx->default_ptr) {
        ctx->default_ptr = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(ctx->ptr_mgr, ctx->seat);
        wl_display_roundtrip(ctx->display);
    }
    return ctx->default_ptr;
}

acu_wl_ctx_t *acu_wl_create(void) {
    acu_wl_ctx_t *ctx = calloc(1, sizeof(acu_wl_ctx_t));
    if (!ctx) return NULL;

    ctx->display = wl_display_connect(NULL);
    if (!ctx->display) {
        free(ctx);
        return NULL;
    }

    ctx->registry = wl_display_get_registry(ctx->display);
    wl_registry_add_listener(ctx->registry, &registry_listener, ctx);
    wl_display_roundtrip(ctx->display);
    wl_display_roundtrip(ctx->display);

    if (ctx->kbd_mgr && ctx->seat) {
        ctx->kbd = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(ctx->kbd_mgr, ctx->seat);
        wl_display_roundtrip(ctx->display);
    }

    if (init_base_keymap(ctx) != 0) {
        /* Proceed gracefully; keyboard ops will return error if keymap failed */
    }
    return ctx;
}

int acu_wl_has_protocols(acu_wl_ctx_t *ctx) {
    if (!ctx) return 0;
    int flags = 0;
    if (ctx->ptr_mgr) flags |= 1;
    if (ctx->kbd_mgr && ctx->kbd) flags |= 2;
    if (ctx->seat) flags |= 4;
    return flags;
}

int acu_wl_refresh_outputs(acu_wl_ctx_t *ctx) {
    if (!ctx || !ctx->display) return -1;
    wl_display_roundtrip(ctx->display);
    wl_display_roundtrip(ctx->display);
    return (int)ctx->num_outputs;
}

int acu_wl_pointer_move_abs(acu_wl_ctx_t *ctx, const char *output_name,
                            uint32_t x, uint32_t y, uint32_t width, uint32_t height) {
    struct zwlr_virtual_pointer_v1 *ptr = get_pointer_for_output(ctx, output_name);
    if (!ptr || width == 0 || height == 0) return -1;

    zwlr_virtual_pointer_v1_motion_absolute(ptr, now_ms(), x, y, width, height);
    zwlr_virtual_pointer_v1_frame(ptr);
    return wl_display_roundtrip(ctx->display) < 0 ? -1 : 0;
}

static void track_button(acu_wl_ctx_t *ctx, uint32_t button_code, uint32_t pressed) {
    if (pressed) {
        for (size_t i = 0; i < ctx->num_held_buttons; i++) {
            if (ctx->held_buttons[i] == button_code) return;
        }
        if (ctx->num_held_buttons < ACU_MAX_BUTTONS) {
            ctx->held_buttons[ctx->num_held_buttons++] = button_code;
        }
    } else {
        for (size_t i = 0; i < ctx->num_held_buttons; i++) {
            if (ctx->held_buttons[i] == button_code) {
                ctx->held_buttons[i] = ctx->held_buttons[--ctx->num_held_buttons];
                return;
            }
        }
    }
}

int acu_wl_pointer_button(acu_wl_ctx_t *ctx, const char *output_name,
                          uint32_t button_code, uint32_t pressed) {
    struct zwlr_virtual_pointer_v1 *ptr = get_pointer_for_output(ctx, output_name);
    if (!ptr) return -1;

    uint32_t state = pressed ? WL_POINTER_BUTTON_STATE_PRESSED : WL_POINTER_BUTTON_STATE_RELEASED;
    zwlr_virtual_pointer_v1_button(ptr, now_ms(), button_code, state);
    zwlr_virtual_pointer_v1_frame(ptr);
    track_button(ctx, button_code, pressed);
    return wl_display_roundtrip(ctx->display) < 0 ? -1 : 0;
}

int acu_wl_pointer_scroll(acu_wl_ctx_t *ctx, const char *output_name,
                          uint32_t axis, double value_px, int32_t discrete_steps) {
    struct zwlr_virtual_pointer_v1 *ptr = get_pointer_for_output(ctx, output_name);
    if (!ptr) return -1;

    uint32_t wl_axis = (axis == 1) ? WL_POINTER_AXIS_HORIZONTAL_SCROLL : WL_POINTER_AXIS_VERTICAL_SCROLL;
    wl_fixed_t fixed_val = wl_fixed_from_double(value_px);
    uint32_t t = now_ms();

    zwlr_virtual_pointer_v1_axis_source(ptr, WL_POINTER_AXIS_SOURCE_WHEEL);
    if (discrete_steps != 0) {
        zwlr_virtual_pointer_v1_axis_discrete(ptr, t, wl_axis, fixed_val, discrete_steps);
    } else {
        zwlr_virtual_pointer_v1_axis(ptr, t, wl_axis, fixed_val);
    }
    zwlr_virtual_pointer_v1_frame(ptr);
    return wl_display_roundtrip(ctx->display) < 0 ? -1 : 0;
}

static void sync_modifiers_from_xkb(acu_wl_ctx_t *ctx) {
    if (!ctx->kbd || !ctx->base_state) return;
    uint32_t dep = xkb_state_serialize_mods(ctx->base_state, XKB_STATE_MODS_DEPRESSED);
    uint32_t lat = xkb_state_serialize_mods(ctx->base_state, XKB_STATE_MODS_LATCHED);
    uint32_t loc = xkb_state_serialize_mods(ctx->base_state, XKB_STATE_MODS_LOCKED);
    uint32_t grp = xkb_state_serialize_layout(ctx->base_state, XKB_STATE_LAYOUT_EFFECTIVE);
    if (dep != ctx->mods_depressed || lat != ctx->mods_latched ||
        loc != ctx->mods_locked || grp != ctx->mods_group) {
        ctx->mods_depressed = dep;
        ctx->mods_latched = lat;
        ctx->mods_locked = loc;
        ctx->mods_group = grp;
        zwp_virtual_keyboard_v1_modifiers(ctx->kbd, dep, lat, loc, grp);
    }
}

int acu_wl_key_evdev(acu_wl_ctx_t *ctx, uint32_t evdev_code, uint32_t pressed) {
    if (!ctx || !ctx->kbd || !ctx->keymap_uploaded) return -1;

    uint32_t state = pressed ? WL_KEYBOARD_KEY_STATE_PRESSED : WL_KEYBOARD_KEY_STATE_RELEASED;
    zwp_virtual_keyboard_v1_key(ctx->kbd, now_ms(), evdev_code, state);

    if (evdev_code < ACU_MAX_KEYS) {
        if (pressed) {
            ctx->held_keys[evdev_code >> 3] |= (uint8_t)(1U << (evdev_code & 7U));
        } else {
            ctx->held_keys[evdev_code >> 3] &= (uint8_t)~(1U << (evdev_code & 7U));
        }
    }

    if (ctx->base_state) {
        xkb_state_update_key(
            ctx->base_state,
            evdev_code + 8U,
            pressed ? XKB_KEY_DOWN : XKB_KEY_UP
        );
        sync_modifiers_from_xkb(ctx);
    }

    return wl_display_roundtrip(ctx->display) < 0 ? -1 : 0;
}

static size_t decode_utf8(const char *s, uint32_t *out_cps, size_t max_cps) {
    size_t count = 0;
    const unsigned char *p = (const unsigned char *)s;
    while (*p && count < max_cps) {
        uint32_t cp = 0;
        if (*p < 0x80) {
            cp = *p++;
        } else if ((*p & 0xE0) == 0xC0 && (p[1] & 0xC0) == 0x80) {
            cp = ((uint32_t)(p[0] & 0x1F) << 6) | (uint32_t)(p[1] & 0x3F);
            p += 2;
        } else if ((*p & 0xF0) == 0xE0 && (p[1] & 0xC0) == 0x80 && (p[2] & 0xC0) == 0x80) {
            cp = ((uint32_t)(p[0] & 0x0F) << 12) | ((uint32_t)(p[1] & 0x3F) << 6) | (uint32_t)(p[2] & 0x3F);
            p += 3;
        } else if ((*p & 0xF8) == 0xF0 && (p[1] & 0xC0) == 0x80 && (p[2] & 0xC0) == 0x80 && (p[3] & 0xC0) == 0x80) {
            cp = ((uint32_t)(p[0] & 0x07) << 18) | ((uint32_t)(p[1] & 0x3F) << 12) |
                 ((uint32_t)(p[2] & 0x3F) << 6) | (uint32_t)(p[3] & 0x3F);
            p += 4;
        } else {
            p++;
            continue;
        }
        /* Drop invalid Unicode codepoints, UTF-16 surrogates, and non-whitespace C0 controls */
        if (cp > 0x10FFFFU || (cp >= 0xD800U && cp <= 0xDFFFU) ||
            (cp < 0x20U && cp != '\n' && cp != '\r' && cp != '\t')) {
            continue;
        }
        out_cps[count++] = cp;
    }
    return count;
}

static void keysym_name_for_cp(uint32_t cp, char *buf, size_t buf_sz) {
    if (cp == '\n' || cp == '\r') {
        snprintf(buf, buf_sz, "Return");
    } else if (cp == '\t') {
        snprintf(buf, buf_sz, "Tab");
    } else if (cp == ' ') {
        snprintf(buf, buf_sz, "space");
    } else if (cp >= 0x20 && cp <= 0xFF) {
        snprintf(buf, buf_sz, "U%04X", cp);
    } else {
        snprintf(buf, buf_sz, "U%04X", cp);
    }
}

int acu_wl_type_utf8(acu_wl_ctx_t *ctx, const char *utf8_text, uint32_t delay_us) {
    if (!ctx || !ctx->kbd || !ctx->base_keymap_str) return -1;
    if (!utf8_text || utf8_text[0] == '\0') return 0;

    size_t len = strlen(utf8_text);
    if (len > 65536U) return -1;
    uint32_t *cps = malloc((len + 1) * sizeof(uint32_t));
    if (!cps) return -1;
    size_t n_cps = decode_utf8(utf8_text, cps, len);
    if (n_cps == 0) {
        free(cps);
        return 0;
    }

    uint32_t unicode_delay = delay_us >= 2000U ? delay_us : 2000U;
    uint32_t ascii_delay = (delay_us > 0U && delay_us <= 1000U) ? delay_us : 400U;

    /* Zero-keymap-swap fast path for printable US ASCII, Enter, Tab, Space */
    int all_ascii = ctx->keymap_uploaded;
    for (size_t i = 0; i < n_cps && all_ascii; i++) {
        if (cps[i] >= 128U || !ctx->ascii_map[cps[i]].valid) {
            all_ascii = 0;
        }
    }
    if (all_ascii) {
        int shift_down = 0;
        int rc_fast = 0;
        for (size_t i = 0; i < n_cps; i++) {
            acu_ascii_entry_t ent = ctx->ascii_map[cps[i]];
            if ((int)ent.shift != shift_down) {
                if (acu_wl_key_evdev(ctx, KEY_LEFTSHIFT, ent.shift ? 1U : 0U) != 0) {
                    rc_fast = -1;
                    break;
                }
                shift_down = ent.shift ? 1 : 0;
                usleep(400);
            }
            uint32_t t = now_ms();
            zwp_virtual_keyboard_v1_key(ctx->kbd, t, ent.evdev_code, WL_KEYBOARD_KEY_STATE_PRESSED);
            wl_display_flush(ctx->display);
            usleep(350);
            zwp_virtual_keyboard_v1_key(ctx->kbd, t + 1, ent.evdev_code, WL_KEYBOARD_KEY_STATE_RELEASED);
            wl_display_flush(ctx->display);
            usleep(ascii_delay);
        }
        if (shift_down) {
            acu_wl_key_evdev(ctx, KEY_LEFTSHIFT, 0U);
        }
        if (wl_display_roundtrip(ctx->display) < 0) rc_fast = -1;
        free(cps);
        return rc_fast;
    }

    /* Unicode fallback: chunked custom XKB keymap with drain before restoring base_keymap */
    size_t idx = 0;
    int rc = 0;
    while (idx < n_cps) {
        uint32_t uniq[100];
        size_t n_uniq = 0;
        size_t chunk_end = idx;

        while (chunk_end < n_cps) {
            uint32_t cp = cps[chunk_end];
            int found = 0;
            for (size_t j = 0; j < n_uniq; j++) {
                if (uniq[j] == cp) { found = 1; break; }
            }
            if (!found) {
                if (n_uniq >= 100) break;
                uniq[n_uniq++] = cp;
            }
            chunk_end++;
        }

        /* Build custom XKB keymap string for this chunk */
        size_t cap = 4096 + n_uniq * 64;
        char *km = malloc(cap);
        if (!km) { rc = -1; break; }

        size_t pos = 0;
        pos += (size_t)snprintf(km + pos, cap - pos,
            "xkb_keymap {\n"
            "  xkb_keycodes \"acu\" {\n"
            "    minimum = 8;\n"
            "    maximum = %zu;\n", 10 + n_uniq);
        for (size_t j = 0; j < n_uniq; j++) {
            pos += (size_t)snprintf(km + pos, cap - pos, "    <K%zu> = %zu;\n", j, 9 + j);
        }
        pos += (size_t)snprintf(km + pos, cap - pos,
            "  };\n"
            "  xkb_types \"acu\" {\n"
            "    type \"ONE_LEVEL\" {\n"
            "      modifiers = none;\n"
            "      level_name[Level1] = \"Any\";\n"
            "    };\n"
            "  };\n"
            "  xkb_compatibility \"acu\" { };\n"
            "  xkb_symbols \"acu\" {\n");
        for (size_t j = 0; j < n_uniq; j++) {
            char ks[32];
            keysym_name_for_cp(uniq[j], ks, sizeof(ks));
            pos += (size_t)snprintf(km + pos, cap - pos,
                "    key <K%zu> { [ %s ] };\n", j, ks);
        }
        pos += (size_t)snprintf(km + pos, cap - pos, "  };\n};\n");

        if (upload_keymap_string(ctx, km, pos + 1) != 0) {
            free(km);
            rc = -1;
            break;
        }
        free(km);

        for (size_t k = idx; k < chunk_end; k++) {
            uint32_t cp = cps[k];
            uint32_t evdev_code = 1;
            for (size_t j = 0; j < n_uniq; j++) {
                if (uniq[j] == cp) {
                    evdev_code = (uint32_t)(1 + j); /* XKB keycode = 9 + j => evdev = 1 + j */
                    break;
                }
            }
            uint32_t t = now_ms();
            zwp_virtual_keyboard_v1_key(ctx->kbd, t, evdev_code, WL_KEYBOARD_KEY_STATE_PRESSED);
            zwp_virtual_keyboard_v1_key(ctx->kbd, t + 1, evdev_code, WL_KEYBOARD_KEY_STATE_RELEASED);
            wl_display_flush(ctx->display);
            usleep(unicode_delay);
        }
        wl_display_roundtrip(ctx->display);
        /* Why: Give target Wayland clients 30 ms to process queued key events under the
         * chunk's custom XKB keymap before restoring `base_keymap_str`; otherwise the
         * compositor/client swaps keymaps first and decodes the keycodes as US ASCII. */
        usleep(30000);
        idx = chunk_end;
    }

    /* Restore base US keymap */
    upload_keymap_string(ctx, ctx->base_keymap_str, ctx->base_keymap_len);
    free(cps);
    return rc;
}

int acu_wl_release_all(acu_wl_ctx_t *ctx) {
    if (!ctx) return -1;
    int emitted = 0;
    uint32_t t = now_ms();

    /* Release held pointer buttons on active pointers */
    for (size_t b = 0; b < ctx->num_held_buttons; b++) {
        uint32_t code = ctx->held_buttons[b];
        if (ctx->default_ptr) {
            zwlr_virtual_pointer_v1_button(ctx->default_ptr, t, code, WL_POINTER_BUTTON_STATE_RELEASED);
            zwlr_virtual_pointer_v1_frame(ctx->default_ptr);
            emitted = 1;
        }
        for (size_t i = 0; i < ctx->num_outputs; i++) {
            if (ctx->outputs[i].pointer) {
                zwlr_virtual_pointer_v1_button(ctx->outputs[i].pointer, t, code, WL_POINTER_BUTTON_STATE_RELEASED);
                zwlr_virtual_pointer_v1_frame(ctx->outputs[i].pointer);
                emitted = 1;
            }
        }
    }
    ctx->num_held_buttons = 0;

    /* Release held keyboard keys */
    if (ctx->kbd && ctx->keymap_uploaded) {
        for (uint32_t byte_i = 0; byte_i < (ACU_MAX_KEYS / 8); byte_i++) {
            uint8_t mask = ctx->held_keys[byte_i];
            if (mask == 0) continue;
            for (uint32_t bit = 0; bit < 8; bit++) {
                if (mask & (1U << bit)) {
                    uint32_t evdev_code = byte_i * 8U + bit;
                    zwp_virtual_keyboard_v1_key(ctx->kbd, t, evdev_code, WL_KEYBOARD_KEY_STATE_RELEASED);
                    if (ctx->base_state) {
                        xkb_state_update_key(ctx->base_state, evdev_code + 8U, XKB_KEY_UP);
                    }
                    emitted = 1;
                }
            }
            ctx->held_keys[byte_i] = 0;
        }

        if (ctx->mods_depressed || ctx->mods_latched || ctx->mods_locked) {
            ctx->mods_depressed = 0;
            ctx->mods_latched = 0;
            ctx->mods_locked = 0;
            zwp_virtual_keyboard_v1_modifiers(ctx->kbd, 0, 0, 0, ctx->mods_group);
            emitted = 1;
        }
    }

    if (emitted && ctx->display) {
        return wl_display_roundtrip(ctx->display) < 0 ? -1 : 0;
    }
    return 0;
}

void acu_wl_destroy(acu_wl_ctx_t *ctx) {
    if (!ctx) return;
    acu_wl_release_all(ctx);

    if (ctx->default_ptr) zwlr_virtual_pointer_v1_destroy(ctx->default_ptr);
    for (size_t i = 0; i < ctx->num_outputs; i++) {
        if (ctx->outputs[i].pointer) zwlr_virtual_pointer_v1_destroy(ctx->outputs[i].pointer);
        if (ctx->outputs[i].output) wl_output_destroy(ctx->outputs[i].output);
    }
    if (ctx->kbd) zwp_virtual_keyboard_v1_destroy(ctx->kbd);
    if (ctx->ptr_mgr) zwlr_virtual_pointer_manager_v1_destroy(ctx->ptr_mgr);
    if (ctx->kbd_mgr) zwp_virtual_keyboard_manager_v1_destroy(ctx->kbd_mgr);
    if (ctx->seat) wl_seat_destroy(ctx->seat);
    if (ctx->registry) wl_registry_destroy(ctx->registry);
    if (ctx->display) wl_display_disconnect(ctx->display);

    if (ctx->base_keymap_str) free(ctx->base_keymap_str);
    if (ctx->base_state) xkb_state_unref(ctx->base_state);
    if (ctx->base_keymap) xkb_keymap_unref(ctx->base_keymap);
    if (ctx->xkb_ctx) xkb_context_unref(ctx->xkb_ctx);
    free(ctx);
}
