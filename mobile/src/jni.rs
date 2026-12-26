use crate::{install_firmware, ipsw, GuestSession, InstallStage};
use jni::objects::{JByteBuffer, JClass, JIntArray, JObject, JObjectArray, JString, JValue};
use jni::sys::{jboolean, jdouble, jfloat, jint, jlong};
use jni::JNIEnv;
use portquarry_runtime::{CAMERA_FRAME_BYTES, CAMERA_HEIGHT, CAMERA_WIDTH};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, CString};
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

// Samples run on the UI thread. Only the render thread can inspect SESSION.
// -1 until the first frame, then 0 or 1 for the last visible guest.
static FRAME_JIT: AtomicI32 = AtomicI32::new(-1);

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeFrameJit(_: JNIEnv, _: JClass) -> jint {
    FRAME_JIT.load(Ordering::Relaxed)
}

thread_local! {
    static SESSION: RefCell<Option<GuestSession>> = const { RefCell::new(None) };
    static CAMERA_PIXELS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[link(name = "log")]
extern "C" {
    fn __android_log_write(priority: c_int, tag: *const c_char, message: *const c_char) -> c_int;
}

pub(super) fn log_guest_error(message: &str) {
    if let Ok(message) = CString::new(message) {
        const ANDROID_LOG_ERROR: c_int = 6;
        unsafe { __android_log_write(ANDROID_LOG_ERROR, c"PortQuarry".as_ptr(), message.as_ptr()) };
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeInstallIpsw(
    mut env: JNIEnv,
    _: JClass,
    descriptor: jint,
    key: JString,
    destination: JString,
    scratch: JString,
    progress: JObject,
) {
    let result = (|| {
        let key = string(&mut env, &key)?;
        let destination = string(&mut env, &destination)?;
        let scratch = string(&mut env, &scratch)?;
        let mut last_update = Instant::now();
        let mut last_stage = None;
        ipsw::install_file(
            duplicate(descriptor)?,
            &key,
            Path::new(&destination),
            Path::new(&scratch),
            false,
            |stage: InstallStage, done, total| {
                if last_stage == Some(stage as u32)
                    && last_update.elapsed() < Duration::from_millis(200)
                    && done != total
                {
                    return;
                }
                last_stage = Some(stage as u32);
                last_update = Instant::now();
                let _ = env.call_method(
                    &progress,
                    "update",
                    "(ID)V",
                    &[
                        JValue::Int(stage as jint),
                        JValue::Double(done as f64 / total.max(1) as f64),
                    ],
                );
            },
        )
    })();
    if let Err(error) = result {
        report(&mut env, error);
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeValidateIpa(
    mut env: JNIEnv,
    _: JClass,
    application: JString,
) {
    if let Err(error) = string(&mut env, &application)
        .and_then(|path| crate::bundle::validate_ipa(Path::new(&path)))
    {
        report(&mut env, error);
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeImport(
    mut env: JNIEnv,
    _: JClass,
    descriptor: jint,
    destination: JString,
) {
    let result = (|| {
        let destination = string(&mut env, &destination)?;
        install_firmware(duplicate(descriptor)?, Path::new(&destination))
    })();
    if let Err(error) = result {
        report(&mut env, error);
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeOpenHome(
    mut env: JNIEnv,
    _: JClass,
    root: JString,
    archives: JObjectArray,
    scratch: JString,
    data: JString,
    documents: JString,
    network: jboolean,
) {
    let result = (|| {
        let root = string(&mut env, &root)?;
        let scratch = string(&mut env, &scratch)?;
        let data = string(&mut env, &data)?;
        let documents = string(&mut env, &documents)?;
        let count = env.get_array_length(&archives).map_err(io::Error::other)?;
        if !(0..=4096).contains(&count) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid guest application list"));
        }
        let mut applications = Vec::new();
        for index in 0..count {
            let item = JString::from(env.get_object_array_element(&archives, index).map_err(io::Error::other)?);
            applications.push(PathBuf::from(string(&mut env, &item)?));
        }
        let guest = GuestSession::open_home_with_documents(
            Path::new(&root),
            Path::new(&data),
            Path::new(&scratch),
            &applications,
            network != 0,
            Some(Path::new(&documents)),
        )?;
        crate::host_touch::connect(Some(guest.touch_inbox()));
        SESSION.with(|session| session.replace(Some(guest)));
        Ok(())
    })();
    if let Err(error) = result {
        report(&mut env, error);
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeOpenApplication(
    mut env: JNIEnv,
    _: JClass,
    root: JString,
    descriptor: jint,
    scratch: JString,
    data: JString,
    network: jboolean,
) -> jboolean {
    let result = (|| {
        let mut archive = duplicate(descriptor)?;
        // ZIP needs both directions of seek. Pipe-backed providers go through
        // the existing staged-copy path in Java.
        if archive.seek(SeekFrom::End(0)).is_err() || archive.rewind().is_err() {
            return Ok(false);
        }
        let root = string(&mut env, &root)?;
        let scratch = string(&mut env, &scratch)?;
        let data = string(&mut env, &data)?;
        let guest = GuestSession::open_application_file(
            Path::new(&root),
            archive,
            Path::new(&scratch),
            Path::new(&data),
            network != 0,
        )?;
        crate::host_touch::connect(Some(guest.touch_inbox()));
        SESSION.with(|session| session.replace(Some(guest)));
        Ok(true)
    })();
    match result {
        Ok(opened) => jboolean::from(opened),
        Err(error) => {
            report(&mut env, error);
            0
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeOpenSystemApp(
    mut env: JNIEnv,
    _: JClass,
    root: JString,
    data: JString,
    identifier: JString,
    network: jboolean,
    url: JString,
) {
    let result = (|| {
        let root = string(&mut env, &root)?;
        let data = string(&mut env, &data)?;
        let identifier = string(&mut env, &identifier)?;
        let url = if url.is_null() {
            None
        } else {
            Some(string(&mut env, &url)?)
        };
        let guest = GuestSession::open_system_app(
            Path::new(&root),
            Path::new(&data),
            &identifier,
            network != 0,
            url.as_deref(),
        )?;
        crate::host_touch::connect(Some(guest.touch_inbox()));
        SESSION.with(|session| session.replace(Some(guest)));
        Ok(())
    })();
    if let Err(error) = result {
        report(&mut env, error);
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeOpenShortcut(
    mut env: JNIEnv,
    _: JClass,
    identifier: JString,
    network: jboolean,
    url: JString,
) -> jboolean {
    let result = (|| {
        let identifier = string(&mut env, &identifier)?;
        let url = if url.is_null() { None } else { Some(string(&mut env, &url)?) };
        SESSION.with(|session| match session.borrow_mut().as_mut() {
            Some(guest) => guest.open_shortcut(&identifier, network != 0, url.as_deref()),
            None => Ok(false),
        })
    })();
    match result {
        Ok(accepted) => jboolean::from(accepted),
        Err(error) => {
            report(&mut env, error);
            0
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeRender(
    mut env: JNIEnv,
    _: JClass,
    millis: jint,
    output: JIntArray,
) -> jboolean {
    let result = (|| {
        let timeout = Duration::from_millis(millis.clamp(1, 45_000) as u64);
        let frame = SESSION.with(|session| {
            let mut session = session.borrow_mut();
            let guest = session
                .as_mut()
                .ok_or_else(|| io::Error::other("no active guest session"))?;
            let rendered = if crate::diagnostics::active() {
                // What the guest apps print goes to the diagnostic log along with the runtime's.
                guest.render_with_output(timeout, &mut io::stdout(), &mut io::stderr())
            } else {
                guest.render(timeout)
            }?;
            Ok::<_, io::Error>(rendered.map(|frame| (frame, guest.jit_active())))
        })?;
        let Some((frame, jit_active)) = frame else {
            return Ok(false);
        };
        // jint and u32 have the same layout, and every ARGB bit pattern is a valid jint.
        let pixels = unsafe {
            std::slice::from_raw_parts(frame.argb.as_ptr().cast::<jint>(), frame.argb.len())
        };
        env.set_int_array_region(&output, 0, pixels)
            .map_err(io::Error::other)?;
        FRAME_JIT.store(i32::from(jit_active), Ordering::Relaxed);
        Ok(true)
    })();
    match result {
        Ok(rendered) => jboolean::from(rendered),
        Err(error) => {
            report(&mut env, error);
            0
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeTouch(
    _: JNIEnv,
    _: JClass,
    finger: jint,
    phase: jint,
    x: jfloat,
    y: jfloat,
    age_millis: jlong,
) {
    let age = Duration::from_millis(age_millis.max(0) as u64);
    crate::host_touch::post(finger as u32, phase as u32, x, y, age);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeAcceleration(
    _: JNIEnv,
    _: JClass,
    x: jfloat,
    y: jfloat,
    z: jfloat,
) {
    crate::host_touch::post_acceleration(x, y, z);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeRotation(
    _: JNIEnv,
    _: JClass,
    x: jfloat,
    y: jfloat,
    z: jfloat,
) {
    crate::host_touch::post_rotation(x, y, z);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeGyroInterval(_: JNIEnv, _: JClass) -> jdouble {
    crate::host_touch::gyro_interval()
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeMagneticField(
    _: JNIEnv,
    _: JClass,
    x: jfloat,
    y: jfloat,
    z: jfloat,
) {
    crate::host_touch::post_magnetic_field(x, y, z);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeMagnetometerInterval(_: JNIEnv, _: JClass) -> jdouble {
    crate::host_touch::magnetometer_interval()
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeOrientation(_: JNIEnv, _: JClass, orientation: jint) {
    crate::host_touch::post_orientation(orientation as u32);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeBattery(_: JNIEnv, _: JClass, level: jint, state: jint) {
    crate::host_touch::post_battery(level.max(0) as u32, state.max(0) as u32);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeGuestWantsScreenOn(_: JNIEnv, _: JClass) -> jboolean {
    crate::host_touch::guest_wants_screen_on().into()
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeAccelerometerInterval(_: JNIEnv, _: JClass) -> jdouble {
    crate::host_touch::accelerometer_interval()
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeWantsCamera(
    _: JNIEnv,
    _: JClass,
) -> jni::sys::jboolean {
    SESSION.with(|session| {
        session
            .borrow()
            .as_ref()
            .is_some_and(GuestSession::wants_camera)
            .into()
    })
}

struct CameraPlane<'image> {
    bytes: &'image [u8],
    row: usize,
    pixel: usize,
}

impl<'image> CameraPlane<'image> {
    fn read(
        env: &JNIEnv,
        buffer: &'image JByteBuffer,
        rows: usize,
        columns: usize,
        row: jint,
        pixel: jint,
    ) -> Option<Self> {
        let row = usize::try_from(row).ok().filter(|&value| value != 0)?;
        let pixel = usize::try_from(pixel).ok().filter(|&value| value != 0)?;
        let last = (rows - 1)
            .checked_mul(row)?
            .checked_add((columns - 1).checked_mul(pixel)?)?;
        let required = last.checked_add(1)?;
        if env.get_direct_buffer_capacity(buffer).ok()? < required {
            return None;
        }
        let ptr = env.get_direct_buffer_address(buffer).ok()?;
        // The Java Image holds the direct buffers until this JNI call returns.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, required) };
        Some(Self { bytes, row, pixel })
    }

    fn sample(&self, x: usize, y: usize) -> i32 {
        i32::from(self.bytes[y * self.row + x * self.pixel])
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeCameraFrame(
    env: JNIEnv,
    _: JClass,
    width: jint,
    height: jint,
    rotation: jint,
    y: JByteBuffer,
    y_row: jint,
    y_pixel: jint,
    u: JByteBuffer,
    u_row: jint,
    u_pixel: jint,
    v: JByteBuffer,
    v_row: jint,
    v_pixel: jint,
) {
    if !(2..=8192).contains(&width) || !(2..=8192).contains(&height) {
        return;
    }
    let (width, height) = (width as usize, height as usize);
    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let (Some(y), Some(u), Some(v)) = (
        CameraPlane::read(&env, &y, height, width, y_row, y_pixel),
        CameraPlane::read(&env, &u, chroma_height, chroma_width, u_row, u_pixel),
        CameraPlane::read(&env, &v, chroma_height, chroma_width, v_row, v_pixel),
    ) else {
        return;
    };
    SESSION.with(|session| {
        let mut session = session.borrow_mut();
        let Some(guest) = session.as_mut().filter(|guest| guest.wants_camera()) else {
            return;
        };
        CAMERA_PIXELS.with(|pixels| {
            let mut pixels = pixels.borrow_mut();
            pixels.resize(CAMERA_FRAME_BYTES, 0);
            convert_camera_frame(&mut pixels, [y, u, v], width, height, rotation);
            guest.camera_frame(Some(&pixels));
        });
    });
}

fn convert_camera_frame(
    pixels: &mut [u8],
    [luma, blue_chroma, red_chroma]: [CameraPlane<'_>; 3],
    width: usize,
    height: usize,
    rotation: jint,
) {
    let rotation = rotation.rem_euclid(360);
    let (upright_width, upright_height) = if matches!(rotation, 90 | 270) {
        (height, width)
    } else {
        (width, height)
    };
    let crop_width = upright_width
        .min(upright_height * CAMERA_WIDTH / CAMERA_HEIGHT)
        .max(1);
    let crop_height = upright_height
        .min(upright_width * CAMERA_HEIGHT / CAMERA_WIDTH)
        .max(1);
    let left = (upright_width - crop_width) / 2;
    let top = (upright_height - crop_height) / 2;
    for (row, output) in pixels.chunks_exact_mut(CAMERA_WIDTH * 4).enumerate() {
        let y = top + row * crop_height / CAMERA_HEIGHT;
        for (column, pixel) in output.chunks_exact_mut(4).enumerate() {
            let x = left + column * crop_width / CAMERA_WIDTH;
            let (x, y) = match rotation {
                90 => (y, height - 1 - x),
                180 => (width - 1 - x, height - 1 - y),
                270 => (width - 1 - y, x),
                _ => (x, y),
            };
            let luma = luma.sample(x, y);
            let blue = blue_chroma.sample(x / 2, y / 2) - 128;
            let red = red_chroma.sample(x / 2, y / 2) - 128;
            // Camera2's default JFIF full-range YUV to RGB conversion.
            pixel.copy_from_slice(&[
                (luma + ((454 * blue) >> 8)).clamp(0, 255) as u8,
                (luma - ((88 * blue + 183 * red) >> 8)).clamp(0, 255) as u8,
                (luma + ((359 * red) >> 8)).clamp(0, 255) as u8,
                255,
            ]);
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeClearCamera(
    _: JNIEnv,
    _: JClass,
) {
    CAMERA_PIXELS.with(|pixels| *pixels.borrow_mut() = Vec::new());
    SESSION.with(|session| {
        if let Some(guest) = session.borrow_mut().as_mut() {
            guest.camera_frame(None);
        }
    });
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeReturnHome(
    mut env: JNIEnv,
    _: JClass,
) -> jni::sys::jboolean {
    let result = SESSION.with(|session| match session.borrow_mut().as_mut() {
        Some(guest) => guest.return_home(),
        None => Ok(false),
    });
    match result {
        Ok(returned) => returned.into(),
        Err(error) => {
            report(&mut env, error);
            0
        }
    }
}

/// Adds an imported app to the running Home screen.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeInstallApplication(
    mut env: JNIEnv,
    _: JClass,
    archive: JString,
    scratch: JString,
    documents: JString,
) {
    let result = (|| {
        let archive = string(&mut env, &archive)?;
        let scratch = string(&mut env, &scratch)?;
        let documents = string(&mut env, &documents)?;
        SESSION.with(|session| match session.borrow_mut().as_mut() {
            Some(guest) => guest
                .install_application(Path::new(&archive), Path::new(&scratch), Some(Path::new(&documents)))
                .map(drop),
            None => Err(io::Error::other("no guest is running")),
        })
    })();
    if let Err(error) = result {
        report(&mut env, error);
    }
}

/// Takes the app imported from `archive` off the running Home screen.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeUninstallApplication(
    mut env: JNIEnv,
    _: JClass,
    archive: JString,
) -> jboolean {
    let result = string(&mut env, &archive).and_then(|archive| {
        SESSION.with(|session| match session.borrow_mut().as_mut() {
            Some(guest) => guest.uninstall_imported_application(Path::new(&archive)),
            None => Ok(false),
        })
    });
    match result {
        Ok(removed) => jboolean::from(removed),
        Err(error) => {
            report(&mut env, error);
            0
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeAppFiles<'local>(
    mut env: JNIEnv<'local>,
    _: JClass,
    operation: JString,
    volume: JString,
    storage: JString,
    identifier: JString,
    path: JString,
    other: JString,
) -> JObjectArray<'local> {
    let result = (|| {
        let operation = string(&mut env, &operation)?;
        let volume = string(&mut env, &volume)?;
        let storage = string(&mut env, &storage)?;
        let fields = crate::app_data::browser::command(
            &operation, Path::new(&volume), Path::new(&storage), &string(&mut env, &identifier)?,
            &string(&mut env, &path)?, &string(&mut env, &other)?,
        )?;
        let output = env.new_object_array(fields.len() as jint, "java/lang/String", JObject::null())
            .map_err(io::Error::other)?;
        for (index, field) in fields.iter().enumerate() {
            let value = env.new_string(field).map_err(io::Error::other)?;
            env.set_object_array_element(&output, index as jint, &value).map_err(io::Error::other)?;
        }
        Ok(output)
    })();
    match result {
        Ok(output) => output,
        Err(error) => {
            report(&mut env, error);
            JObjectArray::from(JObject::null())
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeAppDetails<'local>(
    mut env: JNIEnv<'local>,
    _: JClass,
    application: JString,
    volume: JString,
    storage: JString,
) -> JObjectArray<'local> {
    let result = (|| {
        let application = string(&mut env, &application)?;
        let volume = string(&mut env, &volume)?;
        let storage = string(&mut env, &storage)?;
        let fields = crate::app_data::details(Path::new(&application), Path::new(&volume), Path::new(&storage))?;
        let output = env.new_object_array(fields.len() as jint, "java/lang/String", JObject::null())
            .map_err(io::Error::other)?;
        for (index, field) in fields.iter().enumerate() {
            let value = env.new_string(field).map_err(io::Error::other)?;
            env.set_object_array_element(&output, index as jint, &value).map_err(io::Error::other)?;
        }
        Ok(output)
    })();
    match result {
        Ok(output) => output,
        Err(error) => {
            report(&mut env, error);
            JObjectArray::from(JObject::null())
        }
    }
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeAppDataChange<'local>(
    mut env: JNIEnv<'local>,
    _: JClass,
    action: jint,
    volume: JString,
    storage: JString,
    identifier: JString,
) -> JString<'local> {
    let result = (|| {
        let action = crate::app_data::Action::try_from(action as u32)?;
        let volume = string(&mut env, &volume)?;
        let storage = string(&mut env, &storage)?;
        let identifier = string(&mut env, &identifier)?;
        let output = crate::app_data::change(action, Path::new(&volume), Path::new(&storage), &identifier)?;
        env.new_string(output.as_deref().map(|path| path.to_string_lossy()).unwrap_or_default())
            .map_err(io::Error::other)
    })();
    match result {
        Ok(output) => output,
        Err(error) => {
            report(&mut env, error);
            JString::from(JObject::null())
        }
    }
}

/// Writes every guest record and imported app archive to `output`. The caller has stopped
/// the guest. Returns a short description of the backup.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeExportAll<'local>(
    mut env: JNIEnv<'local>,
    _: JClass,
    volume: JString,
    documents: JString,
    output: JString,
    version: JString,
) -> JString<'local> {
    let result = (|| {
        let volume = string(&mut env, &volume)?;
        let documents = string(&mut env, &documents)?;
        let output = string(&mut env, &output)?;
        let version = string(&mut env, &version)?;
        let summary = crate::guest_backup::export(
            Path::new(&volume),
            Path::new(&documents),
            Path::new(&output),
            &version,
        )?;
        env.new_string(summary).map_err(io::Error::other)
    })();
    match result {
        Ok(output) => output,
        Err(error) => {
            report(&mut env, error);
            JString::from(JObject::null())
        }
    }
}

/// Replaces every guest record and imported app archive with a backup. The caller has
/// stopped the guest. Returns a short description of what was restored.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeImportAll<'local>(
    mut env: JNIEnv<'local>,
    _: JClass,
    volume: JString,
    documents: JString,
    archive: JString,
) -> JString<'local> {
    let result = (|| {
        let volume = string(&mut env, &volume)?;
        let documents = string(&mut env, &documents)?;
        let archive = string(&mut env, &archive)?;
        let summary = crate::guest_backup::import(
            Path::new(&volume),
            Path::new(&documents),
            Path::new(&archive),
        )?;
        env.new_string(summary).map_err(io::Error::other)
    })();
    match result {
        Ok(output) => output,
        Err(error) => {
            report(&mut env, error);
            JString::from(JObject::null())
        }
    }
}

/// The imported app the user asked SpringBoard to delete, or null.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeTakeApplicationRemoval<'local>(
    env: JNIEnv<'local>,
    _: JClass,
) -> JString<'local> {
    let path = SESSION.with(|session| session.borrow_mut().as_mut().and_then(GuestSession::take_application_removal));
    path.and_then(|path| path.to_str().and_then(|path| env.new_string(path).ok()))
        .unwrap_or_else(|| JString::from(JObject::null()))
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeSetNetwork(
    _: JNIEnv,
    _: JClass,
    enabled: jboolean,
) {
    SESSION.with(|session| {
        if let Some(guest) = session.borrow_mut().as_mut() {
            guest.set_network(enabled != 0);
        }
    });
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeBlockedNetworkAttempts(
    _: JNIEnv,
    _: JClass,
) -> jlong {
    portquarry_runtime::blocked_network_attempts() as jlong
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeSetSound(
    _: JNIEnv,
    _: JClass,
    enabled: jboolean,
) {
    SESSION.with(|session| {
        if let Some(guest) = session.borrow_mut().as_mut() {
            guest.set_sound(enabled != 0);
        }
    });
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeSetWindowServer(
    _: JNIEnv,
    _: JClass,
    enabled: jboolean,
) {
    portquarry_runtime::set_uikit_window_server(enabled != 0);
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeSetForeground(
    _: JNIEnv,
    _: JClass,
    foreground: jboolean,
) {
    SESSION.with(|session| {
        if let Some(guest) = session.borrow_mut().as_mut() {
            if crate::diagnostics::active() {
                guest.set_foreground_with_output(foreground != 0, &mut io::stdout(), &mut io::stderr());
            } else {
                guest.set_foreground(foreground != 0);
            }
        }
    });
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeReleaseSuspended(_: JNIEnv, _: JClass) {
    SESSION.with(|session| {
        if let Some(guest) = session.borrow_mut().as_mut() {
            guest.release_suspended();
        }
    });
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeClose(_: JNIEnv, _: JClass) {
    FRAME_JIT.store(-1, Ordering::Relaxed);
    crate::host_touch::connect(None);
    SESSION.with(|session| {
        if let Some(mut guest) = session.take() {
            guest.set_foreground(false);
        }
    });
}

/// Sends the app's standard output and error, and what guest apps print, to the diagnostic log.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeDiagnosticsStart(
    mut env: JNIEnv,
    _: JClass,
    path: JString,
) -> jboolean {
    let started = string(&mut env, &path).and_then(|path| crate::diagnostics::start(Path::new(&path)));
    jboolean::from(started.is_ok())
}

#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeDiagnosticsStop(_: JNIEnv, _: JClass) {
    crate::diagnostics::stop();
}

/// Starts this launch's crash record. Returns the report the previous launch left, or null.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeCrashInstall<'local>(
    mut env: JNIEnv<'local>,
    _: JClass<'local>,
    directory: JString<'local>,
    header: JString<'local>,
) -> JString<'local> {
    let report = string(&mut env, &directory)
        .and_then(|directory| Ok((directory, string(&mut env, &header)?)))
        .and_then(|(directory, header)| crate::crash::install(Path::new(&directory), &header));
    match report {
        Ok(Some(path)) => env.new_string(path.to_string_lossy()).unwrap_or_default(),
        _ => JString::default(),
    }
}

/// Notes in the crash record what PortQuarry is doing; `fatal` marks a failure the app caught.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeCrashNote(
    mut env: JNIEnv,
    _: JClass,
    message: JString,
    fatal: jboolean,
) {
    if let Ok(message) = string(&mut env, &message) {
        if fatal != 0 {
            crate::crash::fatal(&message);
        } else {
            crate::crash::note(&message);
        }
    }
}

/// What guests have played since the first call; see `audio_summary`.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeAudioSummary<'local>(
    env: JNIEnv<'local>,
    _: JClass<'local>,
) -> JString<'local> {
    env.new_string(portquarry_runtime::audio_summary()).unwrap_or_default()
}

/// Crashes on purpose ("panic" or "signal"), to check the crash record on a device.
#[no_mangle]
extern "system" fn Java_dev_portquarry_android_NativeRuntime_nativeCrashTest(
    mut env: JNIEnv,
    _: JClass,
    kind: JString,
) {
    if let Ok(kind) = string(&mut env, &kind) {
        crate::crash::test(&kind);
    }
}

fn string(env: &mut JNIEnv, value: &JString) -> io::Result<String> {
    env.get_string(value)
        .map(Into::into)
        .map_err(io::Error::other)
}

fn duplicate(descriptor: jint) -> io::Result<File> {
    // Java retains its descriptor for the duration of the call; Rust owns only the duplicate.
    let copy = unsafe { libc::fcntl(descriptor, libc::F_DUPFD_CLOEXEC, 0) };
    if copy == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(copy) }))
}

fn report(env: &mut JNIEnv, error: io::Error) {
    let _ = env.throw_new("java/io/IOException", error.to_string());
}
