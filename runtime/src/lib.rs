#[cfg(any(target_vendor = "apple", target_os = "android"))]
mod audio_queue;
mod app_homes;
mod app_settings;
pub use app_settings::AppSettings;
mod audio_session;
mod audio_tap;
mod battery;
mod brightness;
mod bsd;
mod camera;
mod checkpoint;
mod data_volume;
mod dns;
mod events;
mod file_lock;
mod firmware;
#[cfg(target_os = "android")]
mod android_audio;
#[cfg(all(test, not(target_os = "android")))]
#[path = "android_audio/pcm.rs"]
mod android_pcm_tests;
#[cfg(any(target_vendor = "apple", target_os = "android"))]
mod fmod_output;
mod game_patches;
mod gles;
mod hash;
mod guest_call;
mod icons;
mod guest_inflate;
mod guest_pvrtc;
mod input;
mod launch_services;
mod lifecycle;
mod local_socket;
mod mach;
pub mod macho;
mod movie;
mod network;
mod notify;
mod openal;
mod openal_virtual;
mod pattern_tiles;
mod photos;
mod calendar;
mod process;
mod process_info;
mod record_lock;
#[cfg(any(target_vendor = "apple", target_os = "android"))]
mod remote_io;
mod route_interfaces;
mod semaphore;
mod shared_memory;
mod springboard_uninstall;
mod sound_file;
mod system_sound;
mod threads;
mod time_zone;
mod touch_inbox;
mod uikit;
mod ui_sound;
mod uikit_output;
mod vm;
mod wallpaper;
mod wall_clock;
mod wifi_state;
mod workspace_snapshot;
mod xattr;

pub use checkpoint::prepare_photo_device;
pub use camera::{FRAME_BYTES as CAMERA_FRAME_BYTES, HEIGHT as CAMERA_HEIGHT, WIDTH as CAMERA_WIDTH};
pub use app_homes::{
    application_data_home, application_data_name, is_application_backup_path,
    prepare_application_data_library,
};
pub use data_volume::with_unmounted_data_volume;
pub use firmware::Firmware;
pub use input::TouchPhase;
pub use launch_services::prepare_launch_services;
pub use photos::start_photo_daemon;
pub use process::{DisplayFrame, Process};
#[cfg(feature = "profile")]
pub use pqcpu::profile;
/// Compares every native drawing routine with the guest code it stands for, in guests started later.
pub fn check_native_routines() { pqcpu::mem::LOG_WRITES.store(true, std::sync::atomic::Ordering::Relaxed); }
pub use pqcpu::native::{bitmap_acceleration_enabled, set_bitmap_acceleration};
pub use audio_tap::{audio_summary, record_audio, take_audio_events, AudioEvent, AudioPath};
pub use battery::{BatteryState, HostBattery};
pub use network::blocked_network_attempts;
pub use touch_inbox::TouchInbox;
pub use uikit_output::{set_uikit_window_server, uikit_window_server_enabled};
