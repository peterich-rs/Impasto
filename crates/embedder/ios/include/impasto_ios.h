#ifndef IMPASTO_IOS_H
#define IMPASTO_IOS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define IMPASTO_IOS_ABI_VERSION 3

typedef struct ImpastoIOSRuntime ImpastoIOSRuntime;
typedef struct ImpastoIOSWindow ImpastoIOSWindow;
typedef struct ImpastoIOSSurface ImpastoIOSSurface;
typedef struct ImpastoIOSScriptContext ImpastoIOSScriptContext;
typedef struct ImpastoIOSSharedStateGroup ImpastoIOSSharedStateGroup;

enum {
    IMPASTO_IOS_EVENT_READY = 1,
    IMPASTO_IOS_EVENT_FAILED = 2,
    IMPASTO_IOS_EVENT_FRAME_REQUESTED = 3,
    IMPASTO_IOS_EVENT_FRAME_CANCELLED = 4,
    IMPASTO_IOS_EVENT_FRAME_SUBMITTED = 5,
    IMPASTO_IOS_EVENT_FRAME_PRESENTED = 6,
    IMPASTO_IOS_EVENT_CLOSED = 7,
    IMPASTO_IOS_EVENT_IME = 8,
    IMPASTO_IOS_EVENT_SEMANTICS = 9,
    IMPASTO_IOS_EVENT_BACK_ENABLED = 10,
    IMPASTO_IOS_EVENT_PLATFORM_VIEWS = 11,
    IMPASTO_IOS_EVENT_COMPOSITOR_LAYERS = 12,
    IMPASTO_IOS_EVENT_COMPOSED_FRAME = 13,
    IMPASTO_IOS_EVENT_SERVICE_REQUEST = 20,
    IMPASTO_IOS_EVENT_RESTORATION_CHANGED = 21,
    IMPASTO_IOS_EVENT_BACK_UNHANDLED = 22,
};

typedef void (*ImpastoIOSEvent)(void *context, uint32_t kind, uint64_t value,
                               const uint8_t *bytes, size_t length);
typedef void (*ImpastoIOSRelease)(void *context);

typedef struct ImpastoNativeMetalFrame {
    void *luma;
    void *chroma;
    uint32_t width, height, transform;
    float aspect;
    uint32_t matrix;
    bool full_range, converted;
    void *context;
    void (*release)(void *);
} ImpastoNativeMetalFrame;

typedef struct ImpastoIOSPointerPoint {
    float x, y;
    double seconds;
} ImpastoIOSPointerPoint;

/* ---- ImpastoRuntime ---- */
/// `execution_policy`: 0 = MainInteractive, 1 = BackgroundPool.
/// `eviction_policy`: 0 = Never (default), 1 = Lru.
ImpastoIOSRuntime *impasto_ios_runtime_create(const char *bundle_root,
                                              uint32_t execution_policy,
                                              uint32_t max_lanes,
                                              uint32_t eviction_policy,
                                              uint32_t max_background_contexts,
                                              void *context,
                                              ImpastoIOSEvent event,
                                              ImpastoIOSRelease release);
/// `level`: 0 = Moderate, 1 = Background, 2 = Critical.
void impasto_ios_runtime_trim_memory(ImpastoIOSRuntime *runtime, uint32_t level);
bool impasto_ios_runtime_open_url(ImpastoIOSRuntime *runtime, const char *url);
bool impasto_ios_runtime_service_pending(ImpastoIOSRuntime *runtime, uint64_t request);
bool impasto_ios_runtime_service_result(ImpastoIOSRuntime *runtime, uint64_t request,
                                        uint32_t status, const char *payload);
bool impasto_ios_runtime_service_event(ImpastoIOSRuntime *runtime, const char *topic,
                                       const char *payload);
void impasto_ios_runtime_close(ImpastoIOSRuntime *runtime);

/* ---- SharedStateGroup ---- */
ImpastoIOSSharedStateGroup *impasto_ios_state_group_create(ImpastoIOSRuntime *runtime);
void impasto_ios_state_group_close(ImpastoIOSSharedStateGroup *group);

/* ---- ImpastoWindow ---- */
ImpastoIOSWindow *impasto_ios_window_create(ImpastoIOSRuntime *runtime,
                                            void *context,
                                            ImpastoIOSEvent event,
                                            ImpastoIOSRelease release);
void impasto_ios_window_frame(ImpastoIOSWindow *window, uint64_t token,
                              double timestamp_seconds, double target_seconds);
/// 0 detached, 1 resumed, 2 inactive, 3 hidden, 4 paused.
void impasto_ios_window_lifecycle(ImpastoIOSWindow *window, uint32_t state);
void impasto_ios_window_focus(ImpastoIOSWindow *window, bool focused);
void impasto_ios_window_display(ImpastoIOSWindow *window, int32_t display_id, float hz);
void impasto_ios_window_settings(ImpastoIOSWindow *window, const char *locale,
                                 float text_scale, bool dark, bool reduce_motion,
                                 bool bold_text, bool high_contrast);
void impasto_ios_window_power_source(ImpastoIOSWindow *window, bool on_external_power);
void impasto_ios_window_open_url(ImpastoIOSWindow *window, const char *url);
bool impasto_ios_window_service_pending(ImpastoIOSWindow *window, uint64_t request);
bool impasto_ios_window_service_result(ImpastoIOSWindow *window, uint64_t request,
                                       uint32_t status, const char *payload);
bool impasto_ios_window_service_event(ImpastoIOSWindow *window, const char *topic,
                                      const char *payload);
void impasto_ios_window_close(ImpastoIOSWindow *window);

/* ---- ImpastoSurface ---- */
ImpastoIOSSurface *impasto_ios_surface_create(ImpastoIOSWindow *window,
                                              float x, float y, float width, float height,
                                              float scale, uint32_t backdrop_argb,
                                              const ImpastoIOSSharedStateGroup *group,
                                              const char *restored,
                                              void *context,
                                              ImpastoIOSEvent event,
                                              ImpastoIOSRelease release);
/// Returns a nonzero surface layer ID. Retains the CAMetalLayer through retirement.
uint64_t impasto_ios_surface_attach_layer(ImpastoIOSSurface *surface, void *metal_layer,
                                          float width, float height, float scale,
                                          float left, float top, float right, float bottom);
void impasto_ios_surface_resize(ImpastoIOSSurface *surface, uint64_t layer_id,
                                float x, float y, float width, float height, float scale,
                                float left, float top, float right, float bottom);
void impasto_ios_surface_detach_layer(ImpastoIOSSurface *surface, uint64_t layer_id);
bool impasto_ios_surface_layer_dropped(ImpastoIOSSurface *surface, uint64_t layer_id);

/// Returns nonzero AttachmentGeneration on success, 0 on failure.
uint64_t impasto_ios_surface_attach_script(ImpastoIOSSurface *surface,
                                           const ImpastoIOSScriptContext *script,
                                           bool restore_from_surface_state);
/// Detaches and returns an owned script context handle (caller owns or re-attaches it).
ImpastoIOSScriptContext *impasto_ios_surface_detach_script(ImpastoIOSSurface *surface,
                                                           bool keep_snapshot);
/// Evicts the attached script context; returns revoked AttachmentGeneration.
uint64_t impasto_ios_surface_evict_script(ImpastoIOSSurface *surface, bool keep_snapshot);
/// Returns required UTF-8 byte count. Pass NULL to query size.
size_t impasto_ios_surface_export_state(ImpastoIOSSurface *surface,
                                        uint8_t *buffer, size_t capacity);
void impasto_ios_surface_import_state(ImpastoIOSSurface *surface, const char *snapshot);
/// 0 None, 1 GpuImage, 2 Bitmap05x, 3 BackdropOnly.
uint32_t impasto_ios_surface_snapshot_tier(ImpastoIOSSurface *surface);
void impasto_ios_surface_request_focus(ImpastoIOSSurface *surface);
void impasto_ios_surface_invalidate(ImpastoIOSSurface *surface);
void impasto_ios_surface_development_file(ImpastoIOSSurface *surface, uint64_t revision);

bool impasto_ios_surface_compositor_layers(ImpastoIOSSurface *surface, uint64_t layer_id,
                                           const void *const *layers, size_t count);
void impasto_ios_surface_compositor_finish(ImpastoIOSSurface *surface, uint64_t layer_id,
                                           uint64_t serial, bool submitted);

bool impasto_ios_surface_texture_publish(ImpastoIOSSurface *surface, const char *name,
                                         ImpastoNativeMetalFrame frame);
bool impasto_ios_surface_texture_frame(ImpastoIOSSurface *surface, const char *name,
                                       void *metal_texture, uint32_t width, uint32_t height,
                                       void *context, ImpastoIOSRelease release);
void impasto_ios_surface_texture_geometry(ImpastoIOSSurface *surface, const char *name,
                                          uint32_t transform, float aspect);
void impasto_ios_surface_texture_rejected(ImpastoIOSSurface *surface);
void impasto_ios_surface_texture_unregister(ImpastoIOSSurface *surface, const char *name);

void impasto_ios_surface_keyboard_geometry(ImpastoIOSSurface *surface, uint64_t layer_id,
                                           float bottom, float x, float y, float w, float h,
                                           uint32_t duration_ms, int32_t curve);
void impasto_ios_surface_ime_replace(ImpastoIOSSurface *surface, uint64_t layer_id,
                                     uint64_t client, uint64_t sequence,
                                     const uint8_t *text, size_t length,
                                     uint32_t start, uint32_t end,
                                     int32_t compose_start, int32_t compose_end);
void impasto_ios_surface_ime_dismiss(ImpastoIOSSurface *surface, uint64_t layer_id,
                                     uint64_t client);
void impasto_ios_surface_ime_action(ImpastoIOSSurface *surface, uint64_t layer_id,
                                    uint64_t client, int32_t action);
void impasto_ios_surface_key(ImpastoIOSSurface *surface, uint64_t layer_id,
                             const char *key, uint32_t modifiers);
/* Bits 0..3 are keyboard modifiers. Bit 31 marks a hardware release on the key ABI. */
static inline void impasto_ios_surface_key_up(ImpastoIOSSurface *surface, uint64_t layer_id,
                                              const char *key, uint32_t modifiers) {
    impasto_ios_surface_key(surface, layer_id, key, modifiers | (UINT32_C(1) << 31));
}
void impasto_ios_surface_semantics_enabled(ImpastoIOSSurface *surface, bool enabled,
                                           bool autofill);
void impasto_ios_surface_semantics_action(ImpastoIOSSurface *surface, uint64_t layer_id,
                                          uint64_t id, uint32_t action, float dx, float dy,
                                          uint32_t start, uint32_t end,
                                          const uint8_t *text, size_t length);
void impasto_ios_surface_back(ImpastoIOSSurface *surface, uint64_t layer_id,
                              uint32_t phase, float progress, bool from_right);
void impasto_ios_surface_pointer(ImpastoIOSSurface *surface, uint64_t pointer, uint32_t kind,
                                 uint32_t phase, float x, float y, double seconds,
                                 uint32_t button, uint32_t buttons, uint32_t modifiers,
                                 float dx, float dy, float zoom);
void impasto_ios_surface_pen(ImpastoIOSSurface *surface, uint64_t layer_id, uint64_t pointer,
                             uint32_t phase, float x, float y, double seconds, float force,
                             float radius, float altitude, float azimuth, uint32_t modifiers);
void impasto_ios_surface_pointer_move(ImpastoIOSSurface *surface, uint64_t layer_id,
                                      uint64_t pointer, uint32_t kind,
                                      ImpastoIOSPointerPoint latest, uint32_t buttons,
                                      uint32_t modifiers, float force, float radius,
                                      float altitude, float azimuth,
                                      const ImpastoIOSPointerPoint *history, size_t length);
void impasto_ios_surface_close(ImpastoIOSSurface *surface);

/* ---- ImpastoScriptContext ---- */
/// `entry_path` may be NULL or empty to use `bundle_root/app.bin` or `app.js`.
ImpastoIOSScriptContext *impasto_ios_script_create(ImpastoIOSRuntime *runtime,
                                                   const char *entry_path,
                                                   const char *initial_url,
                                                   const ImpastoIOSSharedStateGroup *group,
                                                   void *context,
                                                   ImpastoIOSEvent event,
                                                   ImpastoIOSRelease release);
void impasto_ios_script_prepare(ImpastoIOSScriptContext *script);
void impasto_ios_script_run_gc(ImpastoIOSScriptContext *script);
/// 0 Created, 1 Preparing, 2 Ready, 3 Attached, 4 Detached, 5 Failed, 6 Disposed.
uint32_t impasto_ios_script_state(ImpastoIOSScriptContext *script);
void impasto_ios_script_close(ImpastoIOSScriptContext *script);

#ifdef __cplusplus
}
#endif
#endif
