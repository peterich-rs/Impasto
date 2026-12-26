#ifndef IMPASTO_MACOS_H
#define IMPASTO_MACOS_H

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

/// Starts the Rust host on the AppKit main thread and returns its exit status.
uint8_t impasto_macos_run(bool (*open_url)(const char *url));

typedef struct ImpastoMacOSCallbacks {
    void *context;
    bool (*open_url)(void *context, const char *url);
    void (*service_request)(void *context, uint64_t id, const char *operation, const char *payload);
    void (*closed)(void *context);
    void (*window_ready)(void *context, uint64_t host_id, void *view);
    bool (*compositor_layers)(void *context, size_t count);
    bool (*composed_frame)(void *context, const char *frame);
    void (*drawable_resized)(void *context);
    void *(*accessibility_view)(void *context, uint64_t id);
} ImpastoMacOSCallbacks;

/// Starts the host on the AppKit main thread. Callbacks and context live until it returns.
uint8_t impasto_macos_run_host(const ImpastoMacOSCallbacks *callbacks);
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
bool impasto_macos_texture_publish(uint64_t host_id, const char *name, ImpastoNativeMetalFrame frame);
void impasto_macos_texture_geometry(uint64_t host_id, const char *name, uint32_t transform, float aspect);
void impasto_macos_texture_rejected(uint64_t host_id);
void impasto_macos_texture_unregister(uint64_t host_id, const char *name);

/// Supplies the requested overlay CAMetalLayer pointers on the AppKit thread.
bool impasto_macos_compositor_layers(uint64_t host_id, void *const *layers, size_t count);
/// Releases the frame leases after AppKit commits the matching transaction.
void impasto_macos_compositor_ack(uint64_t host_id, uint64_t serial, bool presented);
void impasto_macos_invalidate(uint64_t host_id);
bool impasto_macos_service_pending(uint64_t request_id);
bool impasto_macos_service_result(uint64_t request_id, uint32_t status, const char *payload);
bool impasto_macos_service_event(uint64_t host_id, const char *topic, const char *payload);

#endif
