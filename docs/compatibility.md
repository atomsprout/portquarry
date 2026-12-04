# Compatibility

## Gameplay checks for PortQuarry 0.5.0

Eleven games reached gameplay and responded to input on iPhone 14 (iOS 17.3.1) with JIT and on Pixel 6 (Android 17) with the default JIT-enabled APK. All eleven also reached gameplay on iPhone 14 in interpreter mode. The checks covered opening games and exercising their controls.

The tested versions were Beach Buggy Blitz 1.0, the bundled BuzzBee, Flappy Bird 1.2, Fruit Ninja Lite 1.8.4, Fruit Ninja: Puss in Boots 1.0.4, Jetpack Joyride 1.4.3, Subway Surfers 1.4.0, Tekken Bowl 1.0, Temple Run 1.6, Touch & Go 1.1, and Where’s My Water? Free 1.0.2.

### iPhone 14 JIT comparison

One paired test used the same development build, Fruit Ninja: Puss in Boots 1.0.4 IPA, iPhone 4 firmware (10A403), and scripted touches. Each run started with fresh guest data. LLDB was attached in both runs, and the interpreter run set `PQ_IOS_JIT=0`.

| Mean frame rate | Interpreter | JIT |
| --- | ---: | ---: |
| Main menu, 30.01 seconds | 36.4 FPS | 60.0 FPS |
| Gameplay, 3.52 seconds | 25.3 FPS | 60.0 FPS |

The rate is measured from frames delivered to the iOS host UI during those sample windows. [How the iOS and Android JIT modes work](interpreter.md#arm64-jit)

## PortQuarry 0.2.5

Rust accelerates two bitmap drawing paths in the original Core Graphics. The runtime skips intermediate frames in Settings while UIKit suspends interaction. It keeps the foreground app visible until the workspace handoff completes, so the Home Screen appears when it can accept taps. The `settings-home` device regression test covers opening General for the first time, pressing Home, and reopening Settings on the first tap.

| Scenario | 0.2.4 | 0.2.5 |
| --- | ---: | ---: |
| Pixel 6, Home Screen Settings tap to first frame | 4.66 s | 4.70 s |
| Pixel 6, Home Screen Settings tap through opening General | 10.37 s | 8.94 s |
| Pixel 6, Home press in Settings to visible icons | 1.85 s | 2.39 s |
| iPhone 14, Home Screen Settings tap to first frame | 2.52 s | 2.03 s |
| iPhone 14, Home Screen Settings tap through opening General | 5.35 s | 4.36 s |
| iPhone 14, Home press in Settings to visible icons | 0.97 s | 1.01 s |

The Pixel 6 figures are medians of three runs per version. They include screenshot capture overhead. The iPhone 14 figures are medians of two runs per version, timed using known pixels in the guest frames. Version 0.2.5 waits for the SpringBoard handoff to complete before showing the Home Screen, which adds about half a second on the Pixel 6.

## PortQuarry 0.2.4

When you open another app from the gear menu while an original app is running, SpringBoard finishes the previous transition in the background. Once Home restores the icon grid, the first tap can open another app.

The device regression test switches from the original Settings to Photos, presses Home, and immediately opens Settings. The iOS test is named `shortcut-handoff`.

## PortQuarry 0.2.3 performance retest

With a Home Screen session already running, you can open Settings, Safari, or Photos from the PortQuarry gear menu. The round Home button returns to the existing page and unlock state. An app launched from its guest Home Screen icon still uses the original SpringBoard transition.

| Scenario | 0.2.2 | 0.2.3 |
| --- | ---: | ---: |
| Pixel 6, Home press in Settings opened from the gear menu to visible icons | 15.2 s, including a second slide to unlock | 1.1 s |
| Pixel 6, Home Screen Settings tap to first frame | 4.5 s | 4.6 s |
| Pixel 6, Home Screen Settings tap to visible General screen after tapping General | 14.9 s | 10.8 s |
| Pixel 6, Home press in Settings opened from the Home Screen to visible icons | 2.7 s | 2.7 s |
| iPhone 14, Home press in Settings opened from the gear menu to visible icons | — | About 0.1 s |
| iPhone 14, Home press in the previous step to visible Settings after reopening it | — | 2.6 s |

These figures are from single scripted retests. On the Pixel 6, timings include screenshot capture and recognition. The iPhone 14 checks known pixels when the host receives guest frames. A screenshot confirmed that the General screen opened.

Both hosts now pass 32-bit frames directly. Android reuses its upload array. On iOS, Core Graphics holds the Rust framebuffer. Guest rendering pauses when the iOS host moves to the background and resumes when it returns to the foreground.

## PortQuarry 0.2.2 device retest

A Pixel 6 and an iPhone 14 each launched all 24 tested original iOS 6.0 apps from the Home Screen and displayed their interfaces. Newsstand is a folder and falls outside that count. iTunes Store and App Store launched and displayed a connection prompt. Purchases, downloads, and sign-in could not be verified. See the table below for service limits in Calendar, Maps, and Weather.

On the Pixel 6, the median time from tapping Settings on the Home Screen to seeing the original app dropped from 8.5 to 4.8 seconds over three runs of each version. Home still took about 2–3 seconds to return to the complete icon grid. Both versions used the same device and firmware, with visible screens identified from screenshots.

The next areas of work were shorter Home transitions, an Android entry point for importing IPAs, and better modern website compatibility with legacy WebKit.

The November 28, 2026 tests used iPhone3,1 firmware iOS 6.0 (10A403). “Device” in the tables below means an iPhone 14 running iOS 17.3.1 with scripted touch input. The same device checks also ran on November 29 on an iPhone 17 Pro running iOS 27.0.1. All checks passed except Camera, which was waiting for someone to grant permission. The Mac and early iPhone tests below ran on the [earlier runtime](https://github.com/atomsprout/portquarry/tree/5ea6006/docs/compatibility.md).

## Built-in apps

Each app was opened and exercised. “Mac” means the interpreter ran on macOS. “Device” means scripted touch input on an iPhone 14.

| App | Tested | Result | Environment |
| --- | --- | --- | --- |
| Settings | Scrolling, opening submenus, toggling Do Not Disturb and Wi-Fi, and typing in Name | Passed | Device |
| Calculator | 7 + 8 = | Displayed 15 | Mac, device |
| Notes | Creating a note, typing, tapping Done to save, and returning to the list | The text appeared in the note and in the Notes database after saving. The list showed “Notes (1).” Saving calls `getrusage` to query process resource usage. Earlier builds stalled at Done because that call was missing. | Mac, iPhone 14 |
| Contacts | Creating a contact, entering a name, and tapping Done | The saved contact appeared | Mac, device |
| Mail | Opening Mail and selecting an account type | The welcome screen and account form appeared. Testing stopped before connecting a real account. | Mac, device |
| Messages | Composing a message and typing in the recipient field | The keyboard and text entry worked. Phone and iMessage services are absent, so sending is unavailable. | Mac |
| Phone | Pressing digits on the keypad | The digits appeared. Calling is unavailable. | Mac |
| Safari | Opening a webpage and typing a URL in the address bar | HTTP and JavaScript worked on Mac. On iPhone 14, Safari loaded the body of `example.com` in under a minute after wireless data was allowed. | Mac, iPhone 14 |
| Photos | Opening Albums, creating an album, and naming it | The album was written to the database. The library had no photos to display. | Mac, with app launch also verified on device |
| Clock | World Clock, Stopwatch, and the Timer sound list | The interfaces were usable. The tests did not wait for an alarm to sound. | Mac |
| Weather | City list and settings on the back | The interface worked. Weather data was unavailable. | Mac |
| Stocks | Stock list and chart area | The interface worked. Market data was unavailable. | Mac |
| Compass | Opening the app | The compass appeared without heading data. | Mac |
| Voice Memos | Tapping Record | The app reported that no microphone was available. | Mac |
| Music and Videos | Opening each app | Displayed the empty library screens. | Mac |
| Passbook and Game Center | Opening each app | Displayed the introduction and sign-in screens. | Mac |
| Maps | Opening the app and tapping buttons | The interface worked. Apple no longer serves map data for this version. Buttons that access Contacts used to crash because a small list controlled privacy grants. The runtime now grants permissions to firmware apps using their code signatures. | Mac |
| iTunes and App Store | Opening each app | Showed blank pages in these tests, as the original store services were unavailable. | Mac |
| Calendar and Reminders | Opening each app and trying to add an entry | The apps appeared. Adding entries requires the calendar daemon, `calaccessd`, which was absent. | Mac |
| Camera | Opening the app, checking the viewfinder, and pressing the shutter | The aperture opened and the viewfinder showed the host feed. The shutter saved a JPEG to the Camera Roll and registered it in the photo library. On an iPhone with camera permission, the viewfinder showed the rear camera feed and the shutter saved the current frame. Video, flash, switching cameras, and zoom were unimplemented. | Mac with color bars, iPhone 14 with a live camera feed |
| Viewing a new photo in Photos | Opening the Camera Roll | The thumbnail and full-size image displayed black, though the saved JPEG was valid. | Mac |
| Nike + iPod | Opening the app | Launch failed because firmware installation skips a framework the app depends on. A physical iPhone hides the app by default. | Mac |

Mail delivery, Clock alarms, and Safari bookmarks and multiple tabs were outside these tests.

## System calls and privacy permissions

On November 29, 2026, a Mac test opened each of 25 user-accessible system apps for 40 seconds. It tapped five positions across the navigation bar, center, and tab bar, then swiped once. All apps ran to the time limit without exiting or invoking an unrecognized kernel call.

| Earlier behavior | Updated behavior |
| --- | --- |
| An unsupported BSD call, Mach trap, `proc_info` or workqueue operation, or `mmap` flag halted the app. On a phone, this looked like a freeze. Notes hit this when calling `getrusage` after tapping Done. | The kernel layer returns the expected error for an unsupported operation, such as `ENOSYS` for BSD calls and `KERN_FAILURE` for Mach traps. The app can handle the error. Each unsupported call type produces a `[kernel] … unsupported …` log entry. |
| Of the 218 BSD calls exposed by the firmware's `libsystem_kernel`, 126 were unimplemented. | Added calls apps can use, including `getrusage`, `poll`, `pathconf`, `fpathconf`, `fdatasync`, `futimes`, `writev_nocancel`, `getppid`, `getpgrp`, `sigaltstack`, `sigpending`, `getitimer`, `setitimer`, `getdtablesize`, `setrlimit`, and `mlock`. The sandbox denies `fork`, `execve`, and `posix_spawn`, and `wait4` has no children to wait for. Added Mach traps include `mach_wait_until`, `clock_sleep`, `mach_msg_overwrite`, and four semaphore operations. |
| Privacy grants for Contacts, Photos, Calendar, and Reminders depended on a hardcoded list. | Firmware apps receive permissions from the `com.apple.private.tcc.allow` entitlement in their code signatures, as on the original device. Imported apps cannot grant themselves those permissions. |

On the current Rust runtime, run `make test` for the test suite or `make notes-smoke` to verify that Notes saves and reopens a note.

## Games

| Game | Result | Environment |
| --- | --- | --- |
| BuzzBee 1.0 (bundled original game, OpenGL ES 1) | Displayed 1.5 seconds after launch from its icon. The test started the game, flew, hit a column, reached Game Over, and restarted. It ran at 60 fps. Autoplay cleared more than ten columns in a row. | Mac, iPhone 14, iPhone 17 Pro |
| Flappy Bird 1.2 (2014, OpenGL ES 2) | The test reached the title screen, started the game, flew, hit a pipe, reached Game Over, and restarted. It ran at 60 fps. Seven OpenAL sources reached the playing state on the host. | Device |
| Touch & Go 1.1 (2009, OpenGL ES 1) | The title screen ran at 30 fps. Tapping New Game opened the first level and let the player score at 60 fps. OpenAL sound effects reached playback on the host. The AudioQueue for MP3 background music started on the host and continued to receive buffers. | Device |

Flappy Bird and Touch & Go were imported by the tester. The tests verified playback state on the host. Audible output was outside the test. BuzzBee has no audio.

## Input and hardware

| Feature | Status |
| --- | --- |
| Touch | A single point with down, move, and up events. For fast taps, the runtime delivers down and up separately so the original keyboard accepts them. |
| Home button | The button below the display returns to the Home Screen in a Home Screen session. |
| Original on-screen keyboard | Tested in Settings, Notes, Contacts, Messages, and the Safari address bar. The original window server draws and animates the keyboard. It reached up to 19 fps on iPhone 14. Tapping a Mail account form field leaves the keyboard hidden. |
| Physical keyboards and host input methods | Unsupported. |
| Rotation, accelerometer, and gyroscope | Unsupported. The display stays in portrait orientation. |
| Multitouch | Unsupported. |
| Camera | With iOS camera permission, the original Camera viewfinder can show the rear camera feed. See the app results above. |
| Microphone and location | Unsupported. |
| Importing host photos into the guest | Unsupported. |
| Wi-Fi | The guest switch controls a virtual network. Joining or selecting a host Wi-Fi network from the guest is unavailable. |
| iPad | The app builds for iPhone and iPad, scaling the guest display proportionally. An iPad run has yet to be verified. |
