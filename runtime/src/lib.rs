#[cfg(any(target_vendor = "apple", target_os = "android"))]
mod audio_queue;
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
mod gles;
mod hash;
mod guest_call;
mod icons;
mod guest_inflate;
mod input;
mod launch_services;
mod local_socket;
mod mach;
pub mod macho;
mod network;
mod notify;
mod openal;
mod pattern_tiles;
mod photos;
mod process;
mod process_info;
mod record_lock;
mod route_interfaces;
mod semaphore;
mod shared_memory;
mod springboard_uninstall;
mod system_sound;
mod threads;
mod uikit;
mod vm;
mod wallpaper;
mod wifi_state;
mod workspace_snapshot;
mod xattr;

pub use checkpoint::prepare_photo_device;
pub use camera::{FRAME_BYTES as CAMERA_FRAME_BYTES, HEIGHT as CAMERA_HEIGHT, WIDTH as CAMERA_WIDTH};
pub use firmware::Firmware;
pub use input::TouchPhase;
pub use launch_services::prepare_launch_services;
pub use photos::start_photo_daemon;
pub use process::{DisplayFrame, Process};
