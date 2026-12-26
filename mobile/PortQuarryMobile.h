#ifndef PORTQUARRY_MOBILE_H
#define PORTQUARRY_MOBILE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef void (*pq_frame_handler)(void *context, const uint32_t *pixels,
                                 uint32_t width, uint32_t height, void *owner, bool jit_active);
typedef void (*pq_import_progress)(void *context, double fraction);
typedef void (*pq_ipsw_progress)(void *context, uint32_t stage, double fraction);

/// Unpacks and verifies a firmware archive into a new generation on the calling thread.
bool pq_install_firmware(const char *archive, const char *destination, pq_import_progress progress,
                         void *context, char *error, size_t capacity);
/// Stages 0–2 are verification, decryption and extraction. Returns 0 on success,
/// -2 for an invalid restore download, or -1 for other errors.
int32_t pq_install_ipsw(const char *archive, const char *key, const char *destination,
                        const char *scratch, pq_ipsw_progress progress, void *context,
                        char *error, size_t capacity);

/// Use these functions on a single dedicated worker thread. On failure, the functions write a
/// NUL-terminated UTF-8 error.
bool pq_guest_migrate_data(const char *root, const char *data, const char *legacy, char *error, size_t capacity);
bool pq_guest_open(const char *root, const char *executable, const char *data, bool network, char *error, size_t capacity);
/// The application list is a binary property list of host paths. Only copies in documents can be removed.
bool pq_guest_open_home(const char *root, const char *data, const char *scratch, const char *documents,
                        const uint8_t *applications, size_t length, bool network, char *error, size_t capacity);
bool pq_guest_open_system_app(const char *root, const char *data, const char *identifier, bool network, const char *url, char *error, size_t capacity);
bool pq_guest_open_shortcut(const char *identifier, bool network, const char *url, char *error, size_t capacity);
bool pq_guest_open_application(const char *root, const char *application, const char *scratch,
                               const char *data, bool network, bool autoplay, char *error, size_t capacity);
/// Returns 1 for a frame, 0 for a timeout, and -1 for an error. The callback owns the frame until
/// it passes the owner token to pq_guest_release_frame. Release may happen on another thread.
int32_t pq_guest_render(uint32_t timeout_ms, pq_frame_handler frame, void *context,
                        char *error, size_t capacity);
void pq_guest_release_frame(void *owner);
/// May be called from any thread while a session is open.
void pq_guest_touch(uint32_t finger, uint32_t phase, float x, float y, uint64_t age_millis);
/// An accelerometer reading in g along the guest screen: x right, y up, z out of the screen.
void pq_guest_acceleration(float x, float y, float z);
/// A gyroscope reading in radians a second about the guest screen's axes, counterclockwise.
void pq_guest_rotation(float x, float y, float z);
/// Seconds between the gyroscope readings the guest in front wants, or 0 when it wants none.
double pq_guest_gyro_interval(void);
/// A magnetometer reading in microtesla along the guest screen's axes.
void pq_guest_magnetic_field(float x, float y, float z);
/// Seconds between the magnetometer readings the guest in front wants, or 0 when it wants none.
double pq_guest_magnetometer_interval(void);
/// The magnetometer's reading with the device's own magnetism taken out, for headings.
void pq_guest_calibrated_magnetic_field(float x, float y, float z);
/// Seconds between the headings the guest in front wants, or 0 when it wants none.
double pq_guest_heading_interval(void);
/// The device's orientation relative to the guest screen, as a UIDeviceOrientation (1 to 6).
void pq_guest_orientation(uint32_t orientation);
/// The host's battery for the guest's status bar: the level in percent and the power source,
/// 0 unplugged, 1 charging, 2 full. Kept for sessions that start later.
void pq_guest_battery(uint32_t level, uint32_t state);
/// Seconds between the accelerometer readings the guest in front wants, or 0 when it wants none.
double pq_guest_accelerometer_interval(void);
/// Whether the guest in front set UIApplication's idleTimerDisabled, so the host keeps its screen
/// on. False without a running session.
bool pq_guest_wants_screen_on(void);
void pq_guest_set_sound(bool enabled);
/// Counts by path what iOS 6 apps have handed to the audio output since the first call, as text.
void pq_guest_audio_summary(char *output, size_t capacity);
/// Turns Guest network access on or off while the guest runs.
void pq_guest_set_network(bool enabled);
/// How many times an iOS 6 guest tried to use the network while Guest network access was off.
/// Any thread; it only grows.
uint64_t pq_guest_blocked_network_attempts(void);
void pq_guest_set_bitmap_acceleration(bool enabled);
void pq_guest_set_uikit_window_server(bool enabled);
/// Ends the app that waits behind the Home screen, to give its memory back.
void pq_guest_release_suspended(void);
void pq_guest_set_foreground(bool foreground);
bool pq_guest_wants_camera(void);
/// Offers a 480 × 640 BGRA frame. A null pointer clears the last frame.
bool pq_guest_camera_frame(const uint8_t *pixels, size_t count);
bool pq_guest_return_home(void);
/// Reads a pending SpringBoard removal request for an imported document copy.
bool pq_guest_take_application_removal(char *path, size_t capacity);
bool pq_guest_install_application(const char *application, const char *scratch, const char *documents, char *error, size_t capacity);
bool pq_guest_uninstall_application(const char *application);
typedef void (*pq_app_details_handler)(void *context, const uint8_t *bytes, size_t length);
bool pq_validate_ipa(const char *application, char *error, size_t capacity);
bool pq_app_files(const char *operation, const char *volume, const char *storage,
                  const char *identifier, const char *path, const char *other,
                  pq_app_details_handler callback, void *context, char *error, size_t capacity);
bool pq_app_details(const char *application, const char *volume, const char *storage,
                    pq_app_details_handler callback, void *context, char *error, size_t capacity);
/// Reads an app's display name, bundle identifier and icon from its IPA or .app bundle.
/// The callback receives a binary plist dictionary: "name", "identifier" and, when the
/// bundle has one, "icon" with the image data.
bool pq_app_summary(const char *application, pq_app_details_handler callback, void *context,
                    char *error, size_t capacity);
bool pq_app_data_change(uint32_t action, const char *volume, const char *storage,
                        const char *identifier, char *output, size_t capacity);
/// Writes every guest record and imported app archive to destination, after the host has
/// stopped the guest. On success result holds a short description of the backup; on failure
/// it holds the error. Returns false when the backup could not be written.
bool pq_guest_backup_export(const char *volume, const char *documents, const char *destination,
                            const char *version, char *result, size_t capacity);
/// Replaces every guest record and imported app archive with archive, after the host has
/// stopped the guest. A failed restore leaves the previous records in place. Returns false
/// on failure, with the reason in result.
bool pq_guest_backup_import(const char *volume, const char *documents, const char *archive,
                            char *result, size_t capacity);

void pq_guest_close(void);

#endif
