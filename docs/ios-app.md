# iOS App

The SwiftUI host in `ios/` handles input, display, and firmware import. The statically linked Rust runtime runs the original iOS user-mode programs on a dedicated thread. It includes the [ARMv7 interpreter](interpreter.md) and a Darwin compatibility layer.

![The original Home Screen running on an iPhone](ios-device-home.png)
![The original Settings General screen running on an iPhone](ios-device-settings.png)

See the [iPhone installation guide](ios-sideload.md) for sideloading steps and the [compatibility guide](compatibility.md) for device test results.

## Build

Install Xcode, XcodeGen, and Rust with the `aarch64-apple-ios` and `aarch64-apple-ios-sim` targets.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
make ios-simulator IOS_SIMULATOR=<UDID>
make ios-ipa             # build/dist/PortQuarry-<version>-iOS-arm64-unsigned.ipa
make release             # Build the IPA and signed APK for the same version.
make release-with-ios6   # Build an IPA with the iOS 6 firmware archive, about 748 MB.
```

`make release` also builds `build/dist/PortQuarry-<version>-Android-arm64.apk`. Set `ANDROID_RELEASE_KEYSTORE`, `ANDROID_RELEASE_KEY_ALIAS`, and `ANDROID_RELEASE_STORE_PASSWORD` before running it. If the key and keystore passwords differ, also set `ANDROID_RELEASE_KEY_PASSWORD`. See the README for the [Android build requirements](../README.md#build-and-test).

`make ios-ipa` and `make ios-simulator` use the same Rust runtime.

Since 0.2.1, the Rust runtime has displayed frames submitted by the original window server on the Lock Screen and Home Screen. The iOS host forwards UIKit touch coordinates, timestamps, and cancellations to the guest. Since 0.5.10 on iOS and 0.5.12 on Android, system apps use the same output. `Window server rendering` in the host settings switches them back to bitmaps. Use `make rust-springboard-smoke FIRMWARE_ROOT=…` to verify unlocking, opening Settings from the Home Screen, and returning with Home. `make input-probe-smoke FIRMWARE_ROOT=…` builds InputProbe (`tests/input-probe/`), a small iOS 6 app that logs the input UIKit hands it. The check lands and lifts four fingers in several orders and compares each `touchesBegan`, `touchesMoved` and `touchesEnded` call with what the host sent.

### Planned work

- Port AudioQueue PCM and MP3 playback and its buffer callbacks to Rust. Verify that the original CFRunLoop invokes the callbacks. An original ARM probe has already verified OpenAL PCM playback on an iPhone 14 and a Mac.
- Port SpringBoard hibernation snapshots. Verify restoration of the original Home Screen from a persistent snapshot after quitting and reopening the host.

`make ios-ipa` produces an unsigned arm64 package. Sign it with your own identity before installing it. The project has no preconfigured team or provisioning profile. If you already have a profile that covers the device, such as your team's wildcard profile, and the associated certificate, you can sign and install with this command. It uses the existing profile and certificate.

```sh
ios/scripts/install-device.sh <UDID> /path/to/profile.mobileprovision
```

You can also run `xcodegen generate` in `ios/`, open the generated `PortQuarry.xcodeproj`, select your development team, and run the target on the device. Sideloading tools can also sign the IPA.

The build script `ios/scripts/install-runtime.sh` packages the bundled game and license files.

## Build with bundled firmware

`make ios-ipa-with-ios6` bundles `artifacts/firmware/ios6/ios6-root.tar.zst` in the IPA, so testers can install a single file. On first launch, the app extracts the archive to Application Support. On a clean iPhone 14 install, extraction took about 50 seconds and the original Settings opened afterward.

```sh
cargo run --locked --release --manifest-path mobile/Cargo.toml --bin pack-ios-firmware -- \
  /path/to/10A403/mount artifacts/firmware/ios6/ios6-root.tar
zstd -19 -T0 artifacts/firmware/ios6/ios6-root.tar     # 1.57 GB → about 737 MB
make ios-ipa-with-ios6
```

Keep this package for private testing by people who already have the Apple firmware. The archive remains in the app bundle, so total device storage use is about 2.4 GB after extraction. Sign the IPA with your own identity before installing it.

## Firmware and app import

The public app downloads firmware directly from Apple's servers. It includes the original PortQuarry game [BuzzBee](../games/buzzbee/README.md). You can supply other games yourself.

1. On the welcome screen, tap `Download iOS 6.0`. In settings, the option under Firmware is `Download iOS 6.0 from Apple`. The app downloads `iPhone3,1_6.0_10A403_Restore.ipsw` (930 MB, with resume support), verifies its size and SHA-1, looks up the root filesystem key on `api.ipsw.me`, and decrypts and extracts the firmware on the device. Enter the key manually if the lookup fails.
2. The Rust installer on iOS and Android reads the IPSW, decrypts the disk image, decompresses the UDIF blocks, and extracts the HFSX volume while preserving modification times. It skips speech models, word tokenizer dictionaries, and similar files by default, but keeps the data for every keyboard iOS 6 offers. The installed firmware uses about 1.2 GB.
3. If you already have the IPSW, put it in the app's folder in Files or Finder File Sharing and tap `Install from …`. You can also select it with `Choose File` on the welcome screen or `Choose a Firmware File…` in settings. The welcome screen's `Copy Link` and `Safari` buttons let you download the file in Safari or on a computer. The app can still import `.tar` firmware archives from the older packaging tool.
4. Open `Your apps` under the gear menu, choose `Add App…` and select an unencrypted `.ipa`. An IPA you place in the app's `Apps` folder also appears in that list.

On a Mac, use the same Rust installer with the root filesystem key in `PQ_FIRMWARE_KEY`. Choose a destination directory that does not exist yet.

```sh
cargo run --locked --release --manifest-path mobile/Cargo.toml --bin install-ios-firmware -- \
  iPhone3,1_6.0_10A403_Restore.ipsw /path/to/root
```

When debugging the simulator, use a firmware directory already mounted on the Mac.

```sh
make ios-simulator IOS_SIMULATOR=<UDID> \
  IOS_ENVIRONMENT='PQ_FIRMWARE_ROOT=/path/to/10A403/mount PQ_AUTORUN=settings'
make ios-simulator IOS_SIMULATOR=<UDID> \
  IOS_ENVIRONMENT='PQ_FIRMWARE_ROOT=/path/to/10A403/mount PQ_APP=/path/to/FlappyBird.ipa PQ_AUTORUN=app'
```

## App details and data

Open the gear menu, then choose **Your apps**. The list shows each app's icon, display name
and bundle identifier. Tap an app to see its version, minimum iOS version and the size of
its private Documents and Library. From this page you can open the app or remove an
imported copy. Swiping the row in the list still removes it too.

**Export Data** replaces the backup in **Files → On My iPhone or iPad → PortQuarry → App Data**,
in a folder named after the bundle identifier. **Import Data** replaces each of Documents and
Library that is present in that folder. **Clear Data** empties both and keeps the app installed.
Import and Clear ask for confirmation and restart Home if iOS 6 was running. Apps without a
private container show **No data yet**. This includes older apps that still use the shared home.

The **Move to Another Device** section in Settings has **Export All Records…** and **Import All
Records…**. They move the complete iOS 6 data volume and every imported app in one `.pqbackup`
file, without the firmware. Export produces a file for the share sheet (Files, AirDrop, and so
on); import replaces all guest records and imported apps after validating the complete archive.
See [managing apps and guest files](app-management.md#moving-all-records-to-another-device).

## Device tests

```sh
make ios-device-check IOS_DEVICE=<UDID>
```

Run this on a device with the current build and firmware already installed. The Rust runtime runs sixteen scenarios covering Settings navigation, scrolling, the original keyboard, Calculator, editing in Notes, Contacts, Mail, Camera, Photos, Safari, unlocking, opening an app, returning with Home, and resuming a suspended app. The imported game scenario requires an imported game. The bundled BuzzBee scenario requires at least 30 frames per second and a score of 5.

The Rust checker collects status, key frames, and guest logs for each run under `build/ios-device-check/` by default. Run individual scenarios with a command such as `ios/scripts/device-check.sh <UDID> build/device-settings settings settings-scroll`. Set `IOS_BUNDLE_ID` if the test package uses a different bundle identifier. The Camera scenario requires camera permission.

On macOS, `make notes-smoke FIRMWARE_ROOT=/path/to/10A403/mount` checks persistence in the original Notes. It types Hi on the original keyboard, verifies the title and body in `notes.sqlite`, then reopens the app using the same guest data volume. `make pinyin-smoke FIRMWARE_ROOT=...` adds the Simplified Chinese Pinyin keyboard, switches to it with the globe key, types ni, and checks that Notes saves the first candidate 你. `make handwriting-smoke`, `make traditional-pinyin-smoke`, `make romaji-smoke` and `make korean-smoke` do the same with the Simplified Chinese handwriting keyboard (one stroke for 一), Traditional Chinese Pinyin (guo for 國 or 過), Japanese Romaji (ni for に) and Korean (한).

## Automation environment variables

| Variable | Purpose |
| --- | --- |
| `PQ_FIRMWARE_ROOT` | Use an already extracted firmware directory. |
| `PQ_AUTOIMPORT` | Import the first archive in Documents if no firmware is installed. |
| `PQ_AUTORUN` | Open `home`, `settings`, `safari`, `photos`, `buzzbee`, `app`, or `system:<bundle-id>` automatically. |
| `PQ_APP` | Path to a test app, absolute or relative to Documents. |
| `PQ_URL` | Initial HTTP or HTTPS address for Safari. |
| `PQ_AUTOPLAY=buzzbee` | Enable BuzzBee autoplay. |
| `PQ_SCRIPT` | Script inputs in guest coordinates, such as `wait-frame:60;tap:87,366,500;capture:settings`, where `500` is the press duration in milliseconds. |
| `PQ_CAPTURE` | Write status, screenshots, and guest logs to `Documents/Diagnostics`. |
| `PQ_IOS_JIT=0` | Use the interpreter during a debugger-attached launch for a matched [JIT comparison](interpreter.md#arm64-jit). |
| `PQ_BENCHMARK=1` | With `PQ_CAPTURE=1`, use fresh guest data and record OpenAL stream events. Script inputs such as `benchmark:menu;wait:30;benchmark:end` save frame timestamps, touch and screen change times, and sample boundaries. |

```sh
ios/scripts/device-run.sh <UDID> 45 build/device-settings PQ_AUTORUN=settings \
  'PQ_SCRIPT=wait:30;tap:150,360'
```

## Home Screen

The app starts on the original Lock Screen. Slide to unlock, tap an icon to open an app, and press the round Home button to return to the Home Screen. BuzzBee and imported apps appear on the second page. Changes to the list refresh the guest LaunchServices cache.

The Rust session forwards touches to the foreground guest. Settings, Safari, and Photos in the gear menu share the current Home Screen session, preserving its unlock state and page when you return. Touches are delivered while the guest is running, and moves during a drag are combined until the guest has drawn the previous one.

After you press Home, the most recent app stays suspended in memory. Tapping its icon again returns to the screen you left. Opening a different app or a shortcut from the gear menu closes the suspended one, as does a low-memory warning from the host. Apps that declare `UIApplicationExitsOnSuspend` always start again. Double-press Home to show the multitasking bar; holding an icon there and tapping its red minus ends that app, so it starts afresh next time. `make app-resume-smoke FIRMWARE_ROOT=…` and `make app-switcher-kill-smoke FIRMWARE_ROOT=…` verify this on macOS.

As on iOS, each imported app keeps its data in a container of its own, `/var/mobile/Applications/<bundle identifier>` in the guest, with `Documents`, `Library/Preferences`, `Library/Caches` and `tmp`; the app starts with `HOME`, `CFFIXED_USER_HOME` and `TMPDIR` pointing there. Removing the app deletes the container, so adding it again starts with the contents of the IPA; an app deleted while the Home Screen isn't running loses its container the next time the Home Screen starts. Earlier versions gave all apps `/var/mobile` as their home. Apps already imported then keep it, with their saves: the first Home Screen on such data records them in `.portquarry-applications` at the root of the guest data. Removing one of them deletes its preferences and caches there; its documents can't be told apart from other apps' and stay. `make app-container-smoke FIRMWARE_ROOT=…` verifies this on macOS.

Some offline IPAs include a backup alongside `Payload/`. When creating a private container, PortQuarry restores `Container/Documents/` and `Container/Library/`, including saved games, app preferences and offline resources in `Library/Caches`. This can also include identifiers and other personal data from the original device. Temporary files under `Container/tmp/` and symbolic links are skipped. Global and PeoplePicker preferences stay linked to the guest device. Opening or updating an existing app never merges the backup into an existing or shared home. Removing and adding the app again restores the packaged backup **and discards current progress**.

Rendering pauses while the host is in the background and resumes in the foreground. SpringBoard restarts when you quit and relaunch the host. [Device performance results](compatibility.md#portquarry-023-performance-retest)

## Appearance and the boot screen

Settings → Appearance offers **Follow System**, **White Mode** and **Black Mode**. White mode uses a light host background and shows the iOS 6 startup screen as a black, glossy Apple logo on white; black mode uses the dark host background and a white logo on black. The round Home button below the screen follows the same choice, with a dark finish in black mode and a white finish in white mode. The choice is kept across launches. On Android, changing the appearance rebuilds the phone in place without stopping the guest.

While iOS 6 starts, both the iPhone and Android hosts show that boot screen instead of an activity spinner. As soon as the guest presents its first frame, the logo grows and fades away into the lock screen over 0.9 seconds, as the original iOS 6 startup transition does. The boot screen is drawn by the host and is not a guest animation.

The logo uses OldOS's measured LaunchScreen proportions: its square artwork sits in a 100-point frame on a 414-point-wide screen (about 24% of the width) and is centered on both axes. This draws the visible Apple at about 65 × 80 points on an iPhone 11-sized screen, matching the OldOS screenshot, rather than filling a large part of the display.

The glossy Apple artwork comes from [v15a1's OldOS boot-screen contribution](https://github.com/zzanehip/The-OldOS-Project/pull/2) to The OldOS Project, used under CC BY 4.0. Its black-on-white variant is a recolouring of the same artwork by `tools/make_boot_logo.py`. The source PNGs and attribution are in [tools/assets/oldos-boot-logo](../tools/assets/oldos-boot-logo/README.md) and [THIRD-PARTY-NOTICES](../THIRD-PARTY-NOTICES.txt).

The Home button below the screen follows OldOS's `home_bar` SwiftUI view: a 65-point glass disc with a grey ring, a 20-point rounded-square glyph, a gradient and shadow, and a pressed-in scale. Black mode uses OldOS's colours; white mode uses the same construction with white glass. It also answers a press with Taptic Engine feedback, as OldOS's `home_bar` does: a heavy impact on touch-down and a medium impact on release. Both generators are prepared ahead of the press, and the release is softened to 65% intensity so the downstroke dominates like a physical Home button click.

## Camera

The Rust runtime passes a host camera feed to the original Camera app.

| Step | Implementation |
| --- | --- |
| Launch | Camera and Photos run alongside the original photo library daemon, `assetsd`, in the same session. |
| Frame source | iOS uses `AVCaptureSession` and Android uses Camera2. The system asks for permission when you open the guest camera. The host sends 480 × 640 BGRA frames to the guest and shows moving color bars when camera frames are unavailable. |
| Viewfinder | On the guest main thread, the session calls the camera view's preview-start callback to open the aperture. A layer under the controls displays an IOSurface that the host updates every 0.1 seconds. |
| Shutter | The replacement capture method passes the current frame to guest UIKit for JPEG encoding, then calls `UIImageWriteToSavedPhotosAlbum`. The original `assetsd` saves it to the Camera Roll and records it in the photo library. |

`make camera-smoke FIRMWARE_ROOT=…` opens the original Camera on macOS and verifies the preview, captured JPEG, photo library database entry, and Camera Roll after reopening the original Photos.

The camera supports still photos. Video recording, flash, switching cameras within the guest, zoom, focus, and photo thumbnails remain unimplemented. In iOS device tests, set `PQ_CAMERA=front` to use the front camera or `PQ_CAMERA=torch` to turn on the rear camera torch.

See the [archived source and documentation](https://github.com/atomsprout/portquarry/tree/5ea6006/docs) for the previous runtime and its test results.
