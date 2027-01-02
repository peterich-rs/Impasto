#ifndef IMPASTO_MACOS_H
#define IMPASTO_MACOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct ImpastoMacOSRuntime ImpastoMacOSRuntime;
typedef struct ImpastoMacOSWindow ImpastoMacOSWindow;
typedef struct ImpastoMacOSSurface ImpastoMacOSSurface;
typedef struct ImpastoMacOSScriptContext ImpastoMacOSScriptContext;
typedef struct ImpastoMacOSSharedStateGroup ImpastoMacOSSharedStateGroup;

typedef struct ImpastoNativeMetalFrame {
    void *luma;
    void *chroma;
    uint32_t width;
    uint32_t height;
    uint32_t transform;
    float aspect;
    uint32_t matrix;
    bool full_range;
    bool converted;
    void *context;
    void (*release)(void *context);
} ImpastoNativeMetalFrame;

typedef struct ImpastoMacOSWindowCallbacks {
    void *context;
    void (*back_enabled_changed)(void *context, bool enabled);
    void (*unhandled_back)(void *context);
    void (*window_drag_regions)(void *context, const char *json);
    void (*open_url)(void *context, const char *url);
    void (*service_request)(void *context, uint64_t id, const char *operation, const char *payload);
    void (*release)(void *context);
} ImpastoMacOSWindowCallbacks;

typedef struct ImpastoMacOSSurfaceCallbacks {
    void *context;
    void (*ime_update)(void *context, const char *json);
    void (*window_drag_regions)(void *context, const char *json);
    bool (*compositor_layers)(void *context, size_t count);
    bool (*composed_frame)(void *context, const char *json);
    void (*request_exit)(void *context);
    void (*release)(void *context);
} ImpastoMacOSSurfaceCallbacks;

bool impasto_macos_install_app_plugins(void);

// ---- ImpastoRuntime ----
ImpastoMacOSRuntime *impasto_macos_runtime_create(
    uint32_t execution_policy,
    uint32_t max_lanes,
    uint32_t eviction_policy,
    uint32_t max_background_contexts,
    const char *cache_dir
);
void impasto_macos_runtime_trim_memory(ImpastoMacOSRuntime *runtime, uint32_t level);
bool impasto_macos_runtime_open_url(ImpastoMacOSRuntime *runtime, const char *url);
void impasto_macos_runtime_close(ImpastoMacOSRuntime *runtime);

// ---- SharedStateGroup ----
ImpastoMacOSSharedStateGroup *impasto_macos_state_group_create(ImpastoMacOSRuntime *runtime);
void impasto_macos_state_group_close(ImpastoMacOSSharedStateGroup *group);

// ---- ImpastoWindow ----
ImpastoMacOSWindow *impasto_macos_window_create(
    ImpastoMacOSRuntime *runtime,
    const ImpastoMacOSWindowCallbacks *callbacks
);
void impasto_macos_window_set_lifecycle(ImpastoMacOSWindow *window, uint32_t lifecycle);
void impasto_macos_window_set_focus(ImpastoMacOSWindow *window, bool focused);
void impasto_macos_window_attach_display_link(
    ImpastoMacOSWindow *window,
    void *ns_window,
    uint32_t max_rate
);
void impasto_macos_window_update_display(ImpastoMacOSWindow *window, int32_t display_id, float refresh_rate);
void impasto_macos_window_update_insets(
    ImpastoMacOSWindow *window,
    float width,
    float height,
    float scale,
    float pad_left,
    float pad_top,
    float pad_right,
    float pad_bottom,
    float titlebar_x,
    float titlebar_y,
    float titlebar_w,
    float titlebar_h,
    bool fullscreen
);
void impasto_macos_window_update_settings(
    ImpastoMacOSWindow *window,
    const char *locale,
    float text_scale,
    bool dark,
    bool reduce_motion,
    bool bold_text,
    bool high_contrast
);
void impasto_macos_window_update_power(ImpastoMacOSWindow *window, bool external_power);
void impasto_macos_window_open_url(ImpastoMacOSWindow *window, const char *url);
bool impasto_macos_window_service_pending(ImpastoMacOSWindow *window, uint64_t id);
bool impasto_macos_window_service_result(
    ImpastoMacOSWindow *window,
    uint64_t id,
    uint32_t status,
    const char *payload
);
bool impasto_macos_window_service_event(
    ImpastoMacOSWindow *window,
    const char *topic,
    const char *payload
);
void impasto_macos_window_close(ImpastoMacOSWindow *window);

// ---- ImpastoSurface ----
ImpastoMacOSSurface *impasto_macos_surface_create(
    ImpastoMacOSWindow *window,
    float x,
    float y,
    float width,
    float height,
    float scale,
    uint32_t backdrop_argb,
    const ImpastoMacOSSharedStateGroup *state_group,
    const char *restored_state,
    const ImpastoMacOSSurfaceCallbacks *callbacks
);
uint64_t impasto_macos_surface_attach_layer(
    ImpastoMacOSSurface *surface,
    void *metal_layer,
    float width,
    float height,
    float scale
);
void impasto_macos_surface_update_bounds(
    ImpastoMacOSSurface *surface,
    float x,
    float y,
    float width,
    float height,
    float scale
);
void impasto_macos_surface_detach_layer(ImpastoMacOSSurface *surface, uint64_t layer_id);
uint64_t impasto_macos_surface_attach_script(
    ImpastoMacOSSurface *surface,
    const ImpastoMacOSScriptContext *script,
    bool restore_from_surface_state
);
bool impasto_macos_surface_detach_script(
    ImpastoMacOSSurface *surface,
    bool keep_snapshot
);
uint64_t impasto_macos_surface_evict_script(ImpastoMacOSSurface *surface, bool keep_snapshot);
ptrdiff_t impasto_macos_surface_export_state(
    ImpastoMacOSSurface *surface,
    uint8_t *out_buf,
    size_t capacity
);
void impasto_macos_surface_import_state(ImpastoMacOSSurface *surface, const char *snapshot);
uint32_t impasto_macos_surface_snapshot_tier(ImpastoMacOSSurface *surface);
void impasto_macos_surface_request_focus(ImpastoMacOSSurface *surface);
void impasto_macos_surface_invalidate(ImpastoMacOSSurface *surface);
bool impasto_macos_surface_compositor_layers(
    ImpastoMacOSSurface *surface,
    void *const *layers,
    size_t count
);
void impasto_macos_surface_compositor_ack(ImpastoMacOSSurface *surface, uint64_t serial, bool ok);
bool impasto_macos_surface_texture_publish(
    ImpastoMacOSSurface *surface,
    const char *name,
    ImpastoNativeMetalFrame frame
);
void impasto_macos_surface_texture_unregister(ImpastoMacOSSurface *surface, const char *name);
void impasto_macos_surface_texture_geometry(
    ImpastoMacOSSurface *surface,
    const char *name,
    uint32_t transform_bits,
    float pixel_aspect_ratio
);
void impasto_macos_surface_texture_rejected(ImpastoMacOSSurface *surface);
void impasto_macos_surface_pointer(
    ImpastoMacOSSurface *surface,
    uint32_t pointer_id,
    uint32_t phase,
    float x,
    float y,
    double time_ms,
    uint32_t button,
    uint32_t buttons,
    uint32_t modifiers,
    float delta_x,
    float delta_y,
    float zoom
);
void impasto_macos_surface_pointer_exit(
    ImpastoMacOSSurface *surface,
    float x,
    float y,
    double time_ms,
    uint32_t modifiers
);
void impasto_macos_surface_scroll(
    ImpastoMacOSSurface *surface,
    float x,
    float y,
    double time_ms,
    uint32_t modifiers,
    float delta_x,
    float delta_y,
    uint32_t scroll_phase,
    bool trackpad
);
bool impasto_macos_surface_key_down(
    ImpastoMacOSSurface *surface,
    const char *key,
    uint32_t modifiers,
    bool shift
);
bool impasto_macos_surface_key_up(
    ImpastoMacOSSurface *surface,
    const char *key,
    uint32_t modifiers,
    bool shift
);
void impasto_macos_surface_flags_changed(ImpastoMacOSSurface *surface, uint32_t modifiers);
bool impasto_macos_surface_command_by_selector(ImpastoMacOSSurface *surface, const char *selector);
void impasto_macos_surface_edit_action(ImpastoMacOSSurface *surface, uint32_t action);
void impasto_macos_surface_ime_insert(ImpastoMacOSSurface *surface, const char *text);
void impasto_macos_surface_ime_set_marked(ImpastoMacOSSurface *surface, const char *text);
void impasto_macos_surface_ime_unmark(ImpastoMacOSSurface *surface);
bool impasto_macos_surface_ime_ranges(
    ImpastoMacOSSurface *surface,
    size_t *sel_location,
    size_t *sel_length,
    size_t *marked_location,
    size_t *marked_length
);
bool impasto_macos_surface_ime_caret_rect(
    ImpastoMacOSSurface *surface,
    float *out_x,
    float *out_y,
    float *out_w,
    float *out_h
);
void impasto_macos_surface_attach_view(ImpastoMacOSSurface *surface, void *ns_view);
void impasto_macos_surface_detach_view(ImpastoMacOSSurface *surface);
void impasto_macos_surface_accessibility_queried(ImpastoMacOSSurface *surface);
void *impasto_macos_surface_accessibility_children(ImpastoMacOSSurface *surface);
void impasto_macos_surface_close(ImpastoMacOSSurface *surface);

// ---- ImpastoScriptContext ----
ImpastoMacOSScriptContext *impasto_macos_script_create(
    ImpastoMacOSRuntime *runtime,
    const char *script_path,
    const char *assets_dir,
    const char *initial_url,
    const ImpastoMacOSSharedStateGroup *state_group
);
void impasto_macos_script_prepare(
    ImpastoMacOSScriptContext *script,
    void *context,
    void (*on_ready)(void *context, int32_t code, const char *error)
);
void impasto_macos_script_run_gc(ImpastoMacOSScriptContext *script);
uint32_t impasto_macos_script_state(ImpastoMacOSScriptContext *script);
void impasto_macos_script_close(ImpastoMacOSScriptContext *script);

#ifdef __cplusplus
}
#endif

#endif
