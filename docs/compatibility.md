# Compatibility

## PortQuarry 0.9.6

**Settings > General > About no longer crashes with an existing photo library.** The original PhotoLibraryServices builds its format table from `ImageSpecifications` in the checkpoint photo cache. When About needed that table before the original checkpointd had written the cache, `__formatInfoForFormat` dereferenced a null table and took Settings down. Settings now prepares the cache while launching, without starting assetsd early. A cache is accepted only when it has `PhotoVideosSupported` and a non-empty `ImageSpecifications` list, so an incomplete or old cache is generated again by checkpointd. The Settings smoke test now seeds an incomplete cache and checks that About opens and that the cache was repaired; a checkpoint unit test verifies the stricter cache validation.

## PortQuarry 0.8.2

**Minecraft PE 0.7.2 ([#100](https://github.com/atomsprout/portquarry/issues/100)).** Moving the direction pad no longer starts a frame wait for the camera finger. Each finger keeps its own deadline until a frame appears or 33 ms elapse. This addresses a delay when walking and turning together. Slow pans can still stutter.

With the same world and four camera sweeps, iPhone 14 averaged 37 FPS with the interpreter in both 0.8.1 and 0.8.2. With JIT enabled, 0.8.2 averaged 40 FPS on iPhone 14. Pixel 10 Pro with JIT showed 178 distinct frames during a three-second two-finger drag. The Android measurement counts visible changes, so it can miss identical frames.

## PortQuarry 0.8.1

**Sword & Sworcery EP 1.06 ([#120](https://github.com/atomsprout/portquarry/issues/120)).** PortQuarry requests smaller audio buffers for this game to reduce unexpected returns to Home during startup. The game reached its title screen and responded to a tap on iPhone 14 with the interpreter and Pixel 10 Pro with JIT.

**Minecraft PE 0.7.2 ([#100](https://github.com/atomsprout/portquarry/issues/100)).** PortQuarry checks an empty UIKit layer less often while the camera moves. With the same world and gestures, iPhone 14 averaged about 36 FPS in place of 33. Pixel 10 Pro maintained about 60 FPS while walking and turning together. Slow pans can still stutter on the interpreter.

**Launch diagnostics on iOS and Android.** Turn on **Record diagnostic log** before reproducing a startup problem. The `Guest launch` line identifies the imported app by bundle ID, version, build and minimum iOS version. It also shows whether you opened it directly or from the simulated Home screen. A `?` means the field was missing or invalid. If the import failed before the executable was selected, there may be no launch entry. Review logs for personal information before sharing.

**Android diagnostics.** The diagnostic log and crash notes now report the visible guest's JIT status at the last frame. Before the first frame the status is unknown. Include a sample taken during gameplay when reporting a slowdown.

**Shadow Fight 2 1.9.21 ([#104](https://github.com/atomsprout/portquarry/issues/104)).** Build 817345949 can show error 576 even on first launch on Pixel 10 Pro. On iPhone 14 the intro played but the error appeared on the next launch. Tapping Reload after error 576 can stop the game. This also happened in a desktop comparison with 0.8.0. Keep your save and avoid reinstalling.

## PortQuarry 0.7.1

**Sonic 1 with JIT ([#66](https://github.com/atomsprout/portquarry/issues/66)).** Dragging the virtual controls no longer triggers an extra UIKit capture on every move when the overlay is transparent. Touch down, up and cancellation still trigger a check. The overlay is checked at least every 66 ms while rendering, and visible controls keep updating every frame. Pixel 10 Pro testing used Sonic 1 international 2.0.0. The original release still needs a separate check.

**Minecraft PE ([#100](https://github.com/atomsprout/portquarry/issues/100)).** When you keep one finger on the movement controls and lift the camera finger, a new drag can start immediately. A pending move from the previous drag used to delay the first move of the new one. Continuous panning is still under investigation.

**Fruit Ninja Classic ([#107](https://github.com/atomsprout/portquarry/issues/107)).** The guest keychain supplies an app-specific access group when a game omits it. The modified 2.3.0 build used to crash reading this attribute at startup. Existing saves gain the missing attribute in memory on load.

**Guest storage ([#104](https://github.com/atomsprout/portquarry/issues/104)).** An empty data folder now receives the same defaults as a newly created folder. Existing nonempty data folders keep their layout. Shadow Fight 2 can still report error 576 on a later launch.

## PortQuarry 0.7.0

**IPA import.** Add App checks the main executable before replacing a saved IPA. If the ARMv7 or ARMv6 slice that PortQuarry would run is encrypted, the app explains which kind of IPA to choose. On a Pixel 10 Pro, the encrypted Minecraft PE 0.1.2 sample displayed the warning and the installed game kept running. An encrypted import under the same filename left the existing IPA byte-for-byte intact. Direct launch on an iPhone 11 reported the encryption error. All 100 IPAs in the local compatibility set passed the import check.

**Minecraft PE 0.7.2 ([#100](https://github.com/atomsprout/portquarry/issues/100)).** The guest receives drag coordinates on its pixel grid. The next drag sample can reach the guest as soon as a frame finishes. A stationary finger stays in the touch event while the other finger moves. We verified simultaneous forward movement and turning with scripted touches on a Pixel 10 Pro with JIT and an iPhone 11 on iOS 26.0.1 without JIT. Panning in both directions worked on the right side of the screen. Dragging back into the movement controls can still interrupt turning even while the guest receives continuous coordinates.

## PortQuarry 0.6.11

**Super Hexagon 1.3** gets past LOADING. On a Pixel 10 Pro running Android 17 with JIT, the title screen, stage selection, tutorial, gameplay and retry worked. AudioQueue received non-silent samples. The runtime matches the ARMv7 startup sequence in memory before skipping a second rotation by Adobe AIR and keeping the game's screen framebuffer bound. The installed IPA is unchanged.

OpenGL ES now supports `glCopyTexImage2D`, `glCopyTexSubImage2D` and queries for the maximum renderbuffer and cube map sizes. A Mac test checks pixel values after both copies in ES 1.1 and 2.0 contexts. AudioQueue playback supports volume queries even when the app also links recording APIs. Recording remains unavailable.

The Mac launch survey covered 100 packages. After individual reruns, 68 kept drawing, 29 showed a still picture, one was blank and one was iPad-only. Dungeon Hunter 3 1.4.0 aborted in the macOS OpenGL driver on both 0.6.10 and 0.6.11. The survey checks launch and animation. It does not establish playability. No iOS device test was run for this patch.

## PortQuarry 0.6.10

**Sonic 1 with JIT ([#66](https://github.com/atomsprout/portquarry/issues/66)).** The ARM64 JIT now compiles conditional Thumb memory accesses in the palette lookup loop. On a Pixel 10 Pro running Android 17, Sonic 1 international 2.0.0 reached 60.00 and 59.95 fps in two Green Hill demo runs. The same 20-second window starting seven seconds after the first level screenshot measured 49.95 fps on 0.6.9.

In a separate 60-second sample with a short move, jumps and time standing still, the Android view received 3,597 distinct pictures (59.95 fps). Frame intervals reached 22 ms at the 95th percentile and 29 ms at most. The level timer advanced from 0:10 to 1:10. These measurements exclude level restarts and count updates to the view, not physical screen refreshes. The original `com.sega.sonic1` build and other devices still need testing.

## PortQuarry 0.6.9

- **Minecraft PE 0.14.1** now renders the world without the green screen or terrain seams reported in [#97](https://github.com/atomsprout/portquarry/pull/97). OpenGL ES 2 draws use only the attributes read by the current program. The runtime also handles shader precision queries and shared GL state calls. Thanks to dreampiggy for the fix and the 0.14.1 checks.
- **Sonic 1** advances one tick per frame. When its UIKit layer is transparent, PortQuarry waits up to 66 ms before checking it again. Input requests a fresh check and visible overlays still update every pass. This applies to `com.sega.sonic1` and `com.sega.sonic1international`.

On a Pixel 10 Pro with Android 17 and JIT, the Green Hill demo in Sonic 1 international 2.0.0 showed 44.5 fps on 0.6.8 and 49.8 fps on 0.6.9 in back-to-back 20-second samples starting at 0:07. An earlier 0.6.8 run reached 48.6 fps. The measurement counts distinct pictures sent to the Android view. The game clock still trails real time, so [#66](https://github.com/atomsprout/portquarry/issues/66) remains open. The other bundle identifier still needs a device test.

The release checks included `make test`, Where’s My Water? Free 1.0.2 with and without host audio, and a Mac survey of 100 packages. After retesting the differences with native graphics and audio, 69 kept drawing, 29 showed a still picture, one was blank and one was iPad-only. The survey checks launch and animation. It does not establish playability.

## PortQuarry 0.6.8

- **Settings > General > About opens:** it waited forever for configd's `Plugin:InterfaceNamer` key, which iOS publishes once its network interfaces are named. The store now has it from the start.
- **Setting the date and time by hand:** changing them in Settings > General > Date & Time crashed Settings, as `settimeofday` was missing. iOS 6 now keeps its own clock: an offset from the real time, saved with its data and followed by the status bar, apps and timers, so a game that needs another date can have it. The phone's or computer's own clock is never changed. Turning Set Automatically back on returns to the real time. Thanks to Moves. for both reports.

Checked: `make test`; `make settings-smoke` (About opens; changing the year and hour moves the guest clock and the status bar; Set Automatically clears it); `make network-status-smoke` and `make region-smoke`; on an iPhone 11 (iOS 26) About opened and the year could be changed without a crash.

## PortQuarry 0.6.7

- **Sharper Angry Birds Rio (#87):** Angry Birds Rio 2.4.0 used its 480×320 textures and stretched them over the Retina screen. Two causes: UIKit could set up the main screen before PortQuarry's display existed and then kept a scale of 1.0 (now 2.0 from the start, as on an iPhone 4, for every app), and the game's 32-bit program reports its device as "iPod4" to its own scripts, which picks the SD textures on any 32-bit device. A compatibility patch makes that one function report the virtual device instead. It applies only when the bundle identifier, the whole function and the string match this build exactly; other versions run unchanged. Thanks to Moves. for the report and the IPA.

Checked: `make test`; `make game-sound-smoke` (4 PASS); Angry Birds Rio 2.4.0 on the Mac read only the 960×640 and HD in-game textures and a level was played to the end; on an iPhone 11 (iOS 26, interpreter) it reached the first level with HD textures; a 99-game survey on the Mac matched 0.6.3 for 95 games and did better for 4 (Bloons TD 5, Touchgrind and Sword & Sworcery keep running; SharkDash no longer shows a single colour); none lost sound.

## PortQuarry 0.6.6

- **A page per app (#90):** tap an app under "Your apps" in the gear menu to see its name, bundle identifier, version, minimum iOS and the size of its data, and to open or remove it. **Export Data** copies its Documents and Library to a folder you can reach from outside (iOS: Files > On My iPhone > PortQuarry > App Data; Android: `Android/data/dev.portquarry.android/files/App Data`), **Import Data** puts that folder back, **Clear Data** empties both. Import and Clear restart the Home screen. Tapping an app in the list no longer opens it at once; "Open" is on its page.

Checked: `make test`; the page, export, import, clear and open in the iOS Simulator; the same on an Android 15 emulator with the release APK, where Where's My Water? also opened from its page. Not driven on a real phone: the build was installed on an iPhone 11, and the Pixel 6 was in use.

## PortQuarry 0.6.5

Fixes from a week of reports in the Telegram group. There is no 0.6.4.

- **Taps ignored (Zombies 1.4.0, #86):** the game's buttons went dead from the 64th tap until the 256th. PortQuarry numbered touches from 1 to 255 and the game ignores a touch numbered 64 or more. The numbers now stay between 1 and 31. On the Mac, 151 taps in a row all worked.
- **No music from the Home screen (#82, #89):** a pause such as the Home screen's launch animation could empty the host's sound queue and leave playback stopped for good. It starts again now. Seen with IronWars 1.5; Where's My Water? 1.0.2 is not confirmed yet.
- **Packages with a backup (#84):** some offline IPAs carry `Container/Documents` and `Container/Library` next to `Payload`. They are restored into the app's container when it is first installed (saves, offline resources). An app that is already installed keeps its data; remove and add it again to restore.

Both pull requests are by @dreampiggy. Checked: `make test`, `make game-sound-smoke`, four games reopened on the Mac, and the release APK on a Pixel 6. The contributor tested both changes on an iPhone 16 Pro.

After the release, on an iPhone 11 (iOS 26.0.1) with JIT: Zombies 1.4.0 opens on its packaged save, and after 71 taps in a row the next tap still opens its settings page (#86). Where's My Water? Free 1.0.2 opened from the Home screen reaches its menu at 60 fps and puts out sound; the phone's volume was at zero, so nobody listened to it.

## PortQuarry 0.6.3

One fix, found by playing. Ten games were played through their second level on a Mac with a script (see [game-survey.md](game-survey.md)): Angry Birds 3.2.0, Bejeweled 2, Cut the Rope 2.2.2, Flow Free 1.9, Peggle 1.6, Plants vs Zombies 1.9, Trainyard 1.16, Unblock Me 1.5.0 and Where's My Water? Free 1.0.2 did; World of Goo 1.5 quit after its first level in about one run of seven.

- **World of Goo:** the game releases a sound's player when the sound should be over. AVFoundation's audio thread was at that moment passing "finished" to the main thread and had not retained the player yet, so the main thread later called a freed object. The player is now retained before the event is passed on. The same taps were replayed 48 times without a quit.
- **Diagnostics:** `PQ_TRACE_AUDIO_QUEUE=1` prints the AudioQueue calls and callbacks.

The 100-game survey was run again on the final code: 61 running, 33 still picture, 2 blank, 1 quit, as in 0.6.2 but for two games counted as still instead of running. Bloons TD 5 ran in three reruns; Touchgrind ran in two of three and showed a still picture in one, so its result is unsteady (it does not use the code that changed). `make test` and `make game-sound-smoke` passed. Games that need quick reactions cannot be played by the script yet, because the game's clock does not stop between commands.

## PortQuarry 0.6.2 games

We went through the games that quit or stayed blank in 0.6.1. The full table is in [games.md](games.md).

| Result after 60 s | 0.6.0 | 0.6.1 | 0.6.2 |
|---|---|---|---|
| Running | 47 | 51 | 64 |
| Still picture (a menu or a notice) | 23 | 24 | 31 |
| Blank | 3 | 5 | 2 |
| Quit | 27 | 18 | 1 |
| Not surveyed (Mac driver abort; iPad-only package) | 1 | 2 | 2 |

- **Now open:** Badland 1.2, Chrono Trigger 1.0.0, Flight Control 1.9.1, GTA Chinatown Wars 1.1.0, Mega Jump 21.0.4, Peggle 1.6, Plants vs Zombies 1.9, 植物大战僵尸长城版 1.9.12, Real Racing 1.24, Real Racing 2 1.13.03, Reckless Racing 1.3.0, Ridiculous Fishing 1.2.2, Terraria 1.1.935 and The Sims 3 1.3.86 quit in 0.6.1. Chaos Rings 1.0.0, Pac-Man 2.4.1 and Plague Inc. 1.8.1 were blank. CSR Racing 1.0.5 gets past its title picture. Street Fighter IV no longer quits when tapped.
- **Open but not fixed:** Infinity Blade no longer quits but shows black with a pause icon. Super Hexagon no longer quits but stays on "LOADING".
- **Mach exceptions:** a thread can set its exception ports, and a bad memory access is delivered to the app's own handler. Games with a crash-guard or a managed runtime (Mono, Everyplay) rely on this.
- **Memory mapping:** anonymous `mmap` accepts the hint flags allocators pass.
- **Sockets and files:** `listen` and `accept` work on the loopback address. `dup` works on files. A `read` larger than 1 MiB returns all of it.
- **OpenGL ES:** fixed-point vertex arrays, multisampled renderbuffers with resolve, `glGetFramebufferAttachmentParameteriv`, paletted compressed textures, and the extension list games check before using these. `#extension` lines in shaders no longer break the compile.
- **Video textures:** `CVOpenGLESTextureCache` is provided, so games that set up a camera or recording texture start.
- **UIKit over OpenGL:** views in the same window as the game's GL layer (alerts, text fields, banners) are drawn on top of the game picture.
- **VFP short vectors:** the FPSCR vector length and stride are honoured. Old ARMv6-style maths code uses them.
- **Movie player:** tearing down a movie that never played no longer raises an exception.
- **Still failing:** GTA III is black for its first minutes (the intro movies are not shown). Sword & Sworcery EP still quits after 20 to 60 s in most runs, and Shark Dash is black in some runs; both were unsteady before. Dungeon Hunter 3 still aborts on the Mac's OpenGL driver only.

The survey ran twice on the final code on a Mac, offline, without playing. On the Mac we also ran `make test` and `make game-sound-smoke` (Where's My Water, Minecraft PE 0.3.3). On a Pixel 6, the release APK opened Where's My Water to its menu with JIT on and no crash. After the release, 0.6.2 was put on an iPhone 11 (iOS 26.0.1): the Home screen, Where's My Water (56 fps, with sound), and two of the newly opened games, Peggle (title, then name entry with the keyboard after a tap) and Ridiculous Fishing (intro, taps move it on; also with JIT on through StikDebug). The other newly opened games were not tried on a phone.

## PortQuarry 0.6.1 games

We opened 100 iOS 6-era games one by one and fixed what stopped the most of them. The full table is in [games.md](games.md).

| Result after 60 s | 0.6.0 | 0.6.1 |
|---|---|---|
| Running | 47 | 51 |
| Still picture (a menu or a notice) | 23 | 24 |
| Blank | 3 | 5 |
| Quit | 27 | 18 |
| Not surveyed (Mac driver abort; iPad-only package) | 1 | 2 |

- **Now open:** Angry Birds Space 1.6.9, Bad Piggies 1.0.0, Bloons TD 5 2.12, Flow Free 1.9, Kingdom Rush 2.8.2, CSR Racing 1.0.5, Unblock Me 1.5.0 and geoDefense 1.4.9 quit at start in 0.6.0. Plague Inc. 1.8.1 no longer quits, but shows one colour.
- **Keychain:** each app has its own keychain, kept with its data. Games that save a player ID or a purchase receipt there no longer fail.
- **Old Unity games:** games that look for their data next to the app folder (`/Applications/Documents`, `Library`, `tmp`) now find their own container.
- **System calls:** `getppid`, `sigaltstack`, `open_dprotected_np` and `sync` are answered. An app's crash reporter that sets up a signal stack no longer stops the app.
- **Memory statistics:** `host_statistics` answers with the iPhone 4's memory. Games ask it to pick texture quality.
- **OpenGL ES:** 31 more functions are translated: the fixed-point ES 1 calls (`glColor4x`, `glTranslatex`, `glTexEnvx`, `glLightx`, and the like), `glPointSize`, `glIsEnabled`, `glGetBooleanv`, `glUniform2f`, `glUniform2i` and `glValidateProgram`.
- **IPA check:** packages made for iPad only are named as such instead of being opened.
- **Still failing:** 18 games quit and 5 stay blank; each has its cause in the table. Three games are unsteady from run to run (Game Dev Story, Shark Dash, Sword & Sworcery), in 0.6.0 as well.

The survey ran on a Mac, offline, without playing. On the Mac we also ran `make test` and `make game-sound-smoke`. On a Pixel 6, the release APK opened Where's My Water to its menu with JIT on and no crash. The iPhone 14 was out of reach (off the cable, battery low), so this release was not checked on an iPhone.

## PortQuarry 0.5.28 device motion and the magnetometer

- **Device motion:** `CMMotionManager`'s device motion now reports attitude, gravity, user acceleration and rotation rate. Core Motion works these out inside the app from the accelerometer and gyroscope, and it reads the gyroscope 200 times a second. The runtime now wakes the app for each reading it is due, instead of only when something else woke it. Before, readings came too far apart and device motion delivered nothing.
- **Magnetometer:** apps get the phone's magnetometer through `CMMotionManager`, in microtesla. The runtime offers it as a third sensor, the compass service an iPhone 4 has. The iOS and Android apps run the magnetometer only while the app in front reads it. Like iOS, the readings are raw and include the phone's own magnetic bias. The Compass app still has no heading: iOS 6 gets that from `locationd`.
- `make input-probe-smoke` now checks that device motion finds gravity and that the magnetometer reading arrives. On the iPhone 14, InputProbe read gravity, a steady attitude and the magnetometer from the phone. On the Pixel 6, it turned on the gyroscope at 200 Hz, the accelerometer at 100 Hz and the magnetometer at 40 Hz, as Core Motion asked, and going Home turned them off.

## PortQuarry 0.5.27 Photos, Mail, Calendar, and motion

- **New Camera photos in Photos:** a photo taken with the Camera app now shows in the Camera Roll and at full size. Before, both were black, though the saved JPEG was fine. The photo daemon, `assetsd`, has no screen of its own, so it believed it ran at the non-Retina scale and wrote small thumbnails. Photos looks for Retina thumbnails, found none, and reset the thumbnail files each time it opened. The runtime now gives `assetsd` the iPhone 4's Retina scale. It also no longer reports the JPEG hardware that the runtime doesn't have, so `assetsd` decodes photos in software. `make camera-smoke` now also opens the photo in Photos and checks that the thumbnail and the full-size photo show the captured frame.
- **Calendar and Reminders:** both apps now add entries. Tap + in Calendar, type a title and tap Done, and the event shows in the day view. Add a reminder and it stays in the list. Both apps keep their data through the original calendar daemon, `calaccessd`, which the runtime now starts when Calendar or Reminders first asks for it. The runtime passes the apps' Mach messages to the daemon and back, with the ports and memory they carry. A new test, `make calendar-smoke`, adds an event in Calendar and a reminder in Reminders. The first Add Event sheet takes several seconds to appear on the Mac and up to half a minute on a phone. The Pixel 6 and the iPhone 14 both added an event this way.
- **Mail account form:** tapping a field in the Mail account form brings up the keyboard, and typing works. A new test, `make mail-smoke`, checks this. This already worked in 0.5.26; earlier notes said the keyboard stayed hidden.
- **Core Motion and the gyroscope:** apps that use `CMMotionManager` now get the accelerometer and the gyroscope. On an iPhone, Core Motion reads both sensors from the HID event system that backboardd serves. The runtime now serves that system for each app: it lists the two sensors, follows the rate the app asks for, and puts the host's readings in the event queue the app shares with it. The iOS and Android apps run the phone's gyroscope only while the app in front reads it. `make input-probe-smoke` now also checks Core Motion: InputProbe reads both sensors, and the test checks that the accelerometer matches `UIAccelerometer` and that turning about each axis shows on the matching gyroscope axis. On the Pixel 6, opening InputProbe turned the phone's gyroscope on at the rate it asked for, and going Home turned it off. On the iPhone 14, InputProbe read gravity and the gyroscope's resting noise from the phone. Nobody has turned a phone by hand with this yet. Device motion (attitude) and the magnetometer report themselves available but deliver no readings yet.
- **Settings page transitions on Android:** opening General in Settings and going back slides between pages, as on an iPhone. We recorded both on a Pixel 6 with 0.5.26: the screen moved through the slide at about 40 frames a second. Earlier notes said the pages jumped.

## PortQuarry 0.5.26 search

- **Spotlight search ([issue #41](https://github.com/atomsprout/portquarry/issues/41)):** the search page now finds apps. Type part of an app's name, and the app is listed with its icon. Tapping it opens the app. Before, the search page found nothing, because SpringBoard's search daemon, `searchd`, wasn't running. The runtime now answers SpringBoard's search requests itself. It looks for matches at the start of the app's name or of any word in it, as iOS does. It searches only the names of the apps on the Home screen. Contacts, mail, notes, music and other content aren't searched yet.

We checked this on the Mac with a new test, `make search-smoke`. It types "no" on the original SpringBoard search page, checks that Notes is listed with its icon, then taps the result and checks that Notes opens. We did the same on an iPhone 14 and a Pixel 6: Notes was listed with its icon, and tapping it opened Notes.

## PortQuarry 0.5.25 battery, system sounds, and search

- **Battery in the status bar ([issue #43](https://github.com/atomsprout/portquarry/issues/43)):** the status bar now shows the phone's battery level, with the percentage, and whether it's charging or full. SpringBoard hears of each change through IOKit, as on an iPhone. Plugging the phone in shows the large charging battery on the lock screen and plays the connected-to-power sound, and a low battery turns the icon red.
- **System sounds ([issue #42](https://github.com/atomsprout/portquarry/issues/42)):** iOS 6's own interface sounds now play: the keyboard click, the lock and unlock sounds, the camera shutter, the connected-to-power beep, and the others the system plays by their system sound IDs. They come from the firmware's original sound files. Sounds that apps create from their own files still don't play.
- **Search page ([issue #41](https://github.com/atomsprout/portquarry/issues/41)):** not fixed yet. Spotlight finds nothing because its search daemon, `searchd`, isn't running. The first visit to the search page pauses for about 0.2 s on the Mac while SpringBoard's connection to `searchd` fails and the keyboard loads. Later visits were smooth.

We checked the battery on the Mac with a new test, `make battery-smoke`. It changes the battery while the original Notes app and SpringBoard's lock screen are open, and checks what each one draws. On an iPhone 14 and a Pixel 6, the status bar matched each phone's battery. We checked the sounds on the Mac: typing two keys in Notes played the keyboard click twice, and switching the test battery to charging on the lock screen played the connected-to-power beep. Nobody has listened to them on a phone yet.

## PortQuarry 0.5.24 accelerometer and rotation

- **Accelerometer:** apps that use `UIAccelerometer` now get the phone's accelerometer, at the rate they ask for. The host runs the sensor only while the app in front wants readings. On Android, the readings are converted to iOS axes and units.
- **Device orientation:** apps now learn which way the phone is turned, through `UIDevice`, and can rotate their own interface. As on an iPhone 4, the PortQuarry screen itself stays in portrait.
- **Not yet:** apps that read motion through Core Motion (`CMMotionManager`) still get nothing, and there's no gyroscope.

On iOS 6, apps ask SpringBoard for these, and SpringBoard sends them back as GraphicsServices events. Each app in PortQuarry runs without SpringBoard, so the runtime now answers those requests itself. We checked this with the test app from 0.5.23, which now also logs orientation changes and accelerometer readings. On the Mac, every orientation change arrived once, and readings came at the rate the app asked for. On an iPhone 14 lying flat, the app saw face up and about 30 readings a second of (0, 0, −1). On a Pixel 6, the sensor ran at 30 Hz while the app asked for it and stopped when the screen turned off. We haven't yet turned either phone to landscape during a test.

## PortQuarry 0.5.23 multi-touch fix

- **Fingers no longer take turns ([issue #39](https://github.com/atomsprout/portquarry/issues/39)):** in 0.5.22, when a second finger landed, UIKit ended the first finger's touch. In Minecraft PE, that meant you still couldn't walk while looking around. The touch events now match the original digitizer's reports:
  - Every event lists every finger that is down. A finger that didn't move is listed where it was last.
  - A finger that lands or lifts while others stay down is sent as GraphicsServices event type 5, a change in the fingers. Type 6 is used only when the last finger lifts, because type 6 ends every touch.

We checked this with a small test app that logs UIKit's `touchesBegan`, `touchesMoved` and `touchesEnded` calls. On the Mac, we landed and lifted up to four fingers in several orders. Each call reported the right finger, and each event's touch count matched the fingers that were down. On an iPhone 14, the same test app showed the same calls with two fingers. Android uses the same event code.

## PortQuarry 0.5.22 multi-touch and app icon

- **Multi-touch ([issue #36](https://github.com/atomsprout/portquarry/issues/36)):** apps now get every finger on the screen, up to five. Before, a second finger was dropped while the first was down. In Minecraft PE, that meant you couldn't look around while walking. iOS 6 UIKit keys each touch by the path index in the GraphicsServices hand event, so each finger now gets its own path index. Its down, move and up events carry its path. Moves of several fingers are sent in one event. A cancel ends all the fingers, as it does in UIKit.
- **App icon:** the new icon is based on [east2-west's design](https://github.com/atomsprout/portquarry/issues/19). It has the iOS 6 gloss, pinstripes and a brushed-metal P. We made the stripes softer and gave the letter a soft dark edge.

We checked Minecraft PE 0.3.3 on an iPhone 14 with scripted fingers. One finger held the D-pad while a second finger dragged, and the camera tilted while the player walked. We checked the same on the Mac. On the Pixel 6, adb can't inject two fingers at once, so we only checked single-finger taps and drags with the new Android touch code.

## PortQuarry 0.5.21 OpenGL ES coverage

We scanned the game IPAs we test with for imported OpenGL ES functions that had no translation. Calls to those functions silently did nothing. The ones these games use are now passed to the host GL:

- **Lighting and materials (OpenGL ES 1.1):** `glLightf`, `glLightfv`, `glLightModelf`, `glLightModelfv`, `glMaterialf`, `glMaterialfv` and `glTexEnvfv`.
- **Stencil and blending:** `glStencilOp`, `glStencilMask`, `glStencilFuncSeparate`, `glClearStencil`, `glBlendColor`, `glBlendEquation` and `glBlendEquationSeparate`.
- **Textures:** `glTexParameterf` and `glIsTexture`.
- **Shaders (OpenGL ES 2.0):** `glUniformMatrix2fv`, `glUniformMatrix3fv`, `glUniform2iv`, `glUniform3iv`, `glUniform4iv`, `glDetachShader` and `glVertexAttrib4f`.
- **Other:** `glFlush` and `glSampleCoverage`.

The functions that exist only in OpenGL ES 2.0 set GL_INVALID_OPERATION on an ES 1.1 context, as the iOS driver does.

When an imported app draws its first frame, the guest log now has one line that lists the OpenGL ES functions it imports that are still not translated. A game that is missing part of its drawing can be checked this way. The games we test with still import a few untranslated functions: `glCopyTexSubImage2D`, `glCompressedTexSubImage2D`, `glGetShaderSource`, `glGetFramebufferAttachmentParameterivOES`, `glPointSizePointerOES` and the `GL_APPLE_framebuffer_multisample` calls. PortQuarry doesn't advertise that extension.

We checked Subway Surfers, from the menu into a run, on an iPhone 14, and Angry Birds Rio on a Pixel 6. On the Mac we checked Subway Surfers, Tekken Bowl and Flappy Bird. All of them drew as before.

## PortQuarry 0.5.20 fixes

- **Minecraft PE 0.3.3 worlds ([issue #23](https://github.com/atomsprout/portquarry/issues/23)):** the 3D world now draws. The game builds its view frustum from the matrices that `glGetFloatv` returns. That call was not translated, so every chunk was culled and only the sky and the held block appeared. `glGetFloatv` now reads the host GL state. `glDepthRangef`, `glPolygonOffset`, `glLineWidth`, `glNormal3f` and `glFogx` are now passed to the host GL too.

We checked a new world with guest network access off on an iPhone 14 (interpreter) and a Pixel 6. Terrain, trees and the sky drew on both.

## PortQuarry 0.5.19 fixes

- **Minecraft PE 0.3.3 ([issue #23](https://github.com/atomsprout/portquarry/issues/23)):** it now starts with guest network access off. With access off, AF_INET and AF_INET6 sockets used to fail with EAFNOSUPPORT. They now work on the host loopback only, and other destinations are unreachable, as on a phone with no connection.
- **UIKit pages over GL views:** pages that replace a GL view, such as Minecraft PE's Settings page, are now drawn. The backmost window is left out only while it still holds the GL drawable.
- **Android:** opening iOS 6 waits up to five seconds for the guest data lock. Before, it could fail with "os error 11" right after the app had been killed.

We checked Minecraft PE 0.3.3 with guest network access off on an iPhone 14 (interpreter) and a Pixel 6. On both, the title screen and the Settings page appeared, and Done returned to the title screen.

## PortQuarry 0.5.18 render server routines

PortQuarry 0.5.18 runs more of the render server natively: the rasterizer taking up its next edges, the quad emitter for scaled, turned and flipped layers, and the region intersection and subtraction. On a Mac with the JIT off, a Settings frame now runs about 883,000 interpreted instructions instead of 979,000. We ran 0.5.17 and 0.5.18 in turn, using the same scripted drags as for 0.5.17.

| Device | Settings list, 0.5.17 | Settings list, 0.5.18 | Home pages, 0.5.17 | Home pages, 0.5.18 |
| --- | ---: | ---: | ---: | ---: |
| iPhone 14 (iOS 17.3.1), interpreter, CPU time for a frame | 10.5 to 10.6 ms | 10.1 ms | 9.6 ms | 9.2 to 9.3 ms |
| Pixel 6 (Android 17), JIT, CPU ticks for eight scrolls | 2,740 to 2,776 | 2,690 to 2,708 | 774 to 781 | 771 to 783 |

The iPhone 14 frame rates did not change: about 58.7 fps in the Settings list and 56.5 fps on the Home pages. [Performance plan](performance-plan.md)

## PortQuarry 0.5.17 interpreter and presentation

PortQuarry 0.5.17 gives most decoded instructions handlers of their own, copies the clipper's vertices natively, fires the guest's vsync when a frame is committed, and on iOS presents each frame from the guest's thread. We compared it with 0.5.16 in interpreter mode on an iPhone 14 with iOS 17.3.1. Each run made four slow scripted drags with 60 Hz touches. First frame is the time from the start of a drag to the first frame that moves. Catch-up is how long the screen kept moving after the finger stopped while still held down. Each cell gives the median of each run.

| Drag | FPS, 0.5.16 | FPS, 0.5.17 | First frame, 0.5.16 | First frame, 0.5.17 | Catch-up, 0.5.16 | Catch-up, 0.5.17 | CPU time for a frame, 0.5.16 | CPU time for a frame, 0.5.17 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| iPhone 14, Home pages | 56.2 | 56.5 and 56.5 | 132 ms | 120 and 124 ms | 11 ms | 9 and 9 ms | about 10.5 ms | about 9.6 ms |
| iPhone 14, Settings list | 58.2 | 58.7 and 59.3 | 64 ms | 27 and 23 ms | 12 ms | 15 and 10 ms | about 12.2 ms | about 10.7 ms |

On a Pixel 6 with Android 17 and the JIT, 0.5.16 and 0.5.17 ran the same drags in turn twice each while other processes loaded the phone. Both reached 29 to 34 fps in the Settings list, and 0.5.17 reached 36 and 43 fps on the Home pages against 44 and 43 for 0.5.16.

The minimum iOS version is now 15.0. We have not tested PortQuarry on iOS 15. [Performance plan](performance-plan.md)

## PortQuarry 0.5.16 render server geometry

PortQuarry 0.5.16 runs more of the render server's geometry natively: quad emission, the pattern tiles behind grouped tables, and part of the polygon setup. We compared it with 0.5.15 in interpreter mode on an iPhone 14 with iOS 17.3.1 and an iPhone XR with iOS 16.1.1. Each run made four slow scripted drags with 60 Hz touches. Catch-up is how long the screen kept moving after the finger stopped while still held down. Each cell gives the median of each run.

| Drag | FPS, 0.5.15 | FPS, 0.5.16 | Catch-up, 0.5.15 | Catch-up, 0.5.16 | CPU time for a frame, 0.5.15 | CPU time for a frame, 0.5.16 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| iPhone 14, Home pages | 56.5 and 56.2 | 56.5 and 56.2 | 11 and 11 ms | 11 and 11 ms | about 11.1 ms | about 10.5 to 13 ms |
| iPhone 14, Settings list | 58.2 and 57.9 | 58.7 and 58.8 | 16 and 13 ms | 13 and 14 ms | about 13.7 ms | about 12.2 ms |
| iPhone XR, Home pages | 56.5 and 56.5 | 56.5 and 56.2 | 13 and 13 ms | 12 and 13 ms | about 11 to 13 ms | about 11 to 12.6 ms |
| iPhone XR, Settings list | 48.8 and 48.8 | 55.0 and 54.5 | 50 and 54 ms | 42 and 34 ms | about 19.6 ms | about 17.5 ms |

On a Mac with the JIT off, `drag-benchmark` fell from about 8.6 ms to 7.6 ms of CPU time for a Settings frame. [Performance plan](performance-plan.md)

## PortQuarry 0.5.15 interpreter

PortQuarry 0.5.15 decodes straight runs of guest instructions once and executes a run at a time when the JIT is off. We compared it with 0.5.14 on an iPhone 14 with iOS 17.3.1 in interpreter mode. Each run made four slow scripted drags with 60 Hz touches. Catch-up is how long the screen kept moving after the finger stopped while still held down. The 0.5.14 figures are the two 0.5.13 runs below, whose drawing code 0.5.14 shares. Each cell gives the median of each run.

| Drag | FPS, 0.5.14 | FPS, 0.5.15 | Catch-up, 0.5.14 | Catch-up, 0.5.15 |
| --- | ---: | ---: | ---: | ---: |
| Home pages | 55.9 and 56.2 | 56.5 and 56.2 | 16 and 16 ms | 11 and 11 ms |
| Settings list | 51.0 and 50.8 | 58.2 and 57.9 | 47 and 44 ms | 16 and 13 ms |

The guest thread used about 13.7 ms of CPU time for a Settings frame and about 11.1 ms for a Home frame. Instruments showed about 19.5 ms for a Settings frame in 0.5.14. On a Mac with the JIT off, `drag-benchmark` fell from 12.1 ms to 8.5 ms of CPU time for a Settings frame and from 7.5 ms to 6.7 ms for a Home frame. [Performance plan](performance-plan.md)

On an iPhone XR with iOS 16.1.1, 0.5.15 ran the same drags twice in interpreter mode.

| Drag | FPS | Catch-up | CPU time for a frame |
| --- | ---: | ---: | ---: |
| Home pages | 56.5 and 56.5 | 13 and 13 ms | about 11 to 13 ms |
| Settings list | 48.8 and 48.8 | 50 and 54 ms | about 19.6 ms |

## PortQuarry 0.5.13 system app drawing

PortQuarry 0.5.13 draws the compositor's spans a row at a time and runs its polygon setup natively. We compared it with 0.5.12 on an iPhone 14 with iOS 17.3.1 in interpreter mode and on a Pixel 6 with Android 17 and the default JIT. The iPhone ran 0.5.12 twice and then the 0.5.13 code twice. The Pixel alternated the two builds. Each run made four slow scripted drags with 60 Hz touches. Catch-up is how long the screen kept moving after the finger stopped while still held down. Each cell gives the median of each run.

| Drag | FPS, 0.5.12 | FPS, 0.5.13 | Catch-up, 0.5.12 | Catch-up, 0.5.13 |
| --- | ---: | ---: | ---: | ---: |
| iPhone 14, Home pages | 43.1 and 42.5 | 55.9 and 56.2 | 43 and 40 ms | 16 and 16 ms |
| iPhone 14, Settings list | 37.1 and 37.1 | 51.0 and 50.8 | 63 and 58 ms | 47 and 44 ms |
| Pixel 6, Home pages | 46.2 and 46.1 | 54.9 and 54.8 | 42 and 41 ms | 24 and 24 ms |
| Pixel 6, Settings list | 33.1 and 33.0 | 53.2 and 52.9 | 79 and 83 ms | 44 and 35 ms |

The first new frame after the finger started moving came about 15 to 25 ms sooner on Home pages. In Settings it varied between runs by more than any difference between the builds.

## PortQuarry 0.5.12 system apps on Android

Android system apps now use the original window server, as on iOS. We compared 0.5.11 with 0.5.12 on a Pixel 6 with Android 17 and the default JIT, alternating the two builds twice. Each run made four slow scripted drags in the Settings list with 60 Hz and again with 120 Hz touches. The table gives the range of the four run medians. Catch-up is how long the screen kept moving after the finger stopped while still held down.

| Pixel 6, Settings list | 0.5.11 | 0.5.12 |
| --- | ---: | ---: |
| FPS during the drag | 4.8 | 32.5 to 33.0 |
| Catch-up | 187 to 263 ms | 75 to 82 ms |

Home page drags measured about the same in both versions. Nineteen stock apps on the first Home page and in the Dock opened and drew their interfaces on the Pixel 6. The camera preview was checked with the test pattern.

Maps showed only a blank background with window server rendering, which 0.5.11 used on iOS. Its controls appear again on the iPhone 14 and the Pixel 6. Very short taps in lists could be missed in 0.5.11. On the Pixel 6, 5 of 12 near-instant taps on General opened it in 0.5.11 and 12 of 12 in 0.5.12. Taps of 80 ms worked every time in both.

## PortQuarry 0.5.11 touch and app switching

We compared 0.5.11 with 0.5.10 on an iPhone 14 with iOS 17.3.1 and a Pixel 6 with Android 17, alternating the two builds twice. The 0.5.10 build added only timing records. The iPhone ran the interpreter and the Pixel its default JIT. Each run made four slow scripted drags. Catch-up is how long the screen kept moving after the finger stopped while still held down. Each cell gives the median of each run.

| Drag | Catch-up, 0.5.10 | Catch-up, 0.5.11 | FPS, 0.5.10 | FPS, 0.5.11 |
| --- | ---: | ---: | ---: | ---: |
| iPhone 14, Home pages | 88 and 70 ms | 27 and 40 ms | 42.2 and 41.4 | 43.1 and 42.5 |
| iPhone 14, Settings list | 68 and 73 ms | 68 and 69 ms | 35.4 and 36.5 | 36.8 and 36.2 |
| Pixel 6, Home pages, 60 Hz touches | 38 and 43 ms | 35 and 38 ms | 43.3 and 42.2 | 46.4 and 46.7 |
| Pixel 6, Home pages, 120 Hz touches | 64 and 63 ms | 37 and 45 ms | 46.9 and 46.7 | 48.1 and 48.5 |
| Pixel 6, Settings list | No movement until the finger stopped | 247 to 287 ms | None | 4.8 |

In 0.5.11, Settings on the Pixel 6 moved during a drag and was still slow, because system apps on Android drew through a bitmap.

After Home, reopening the most recent app returned to the screen it was left on. This was checked with Settings and BuzzBee on both phones, and with Temple Run, Flappy Bird, and Subway Surfers on the iPhone 14.

## Dungeon Hunter 3 JIT comparison

PortQuarry 0.5.9 ran Dungeon Hunter 3 (DH3-140) on an iPhone 11 with iOS 26.0.1. Both modes used the same standalone development-signed build, firmware, and save. Each row averages two runs. Loading ended when the first arena became playable. The gameplay measurement covered about 13.5 seconds of scripted movement in each run.

| iPhone 11 mode | Mean load time | Mean gameplay FPS |
| --- | ---: | ---: |
| Interpreter | 90.1 s | 36.9 |
| JIT | 46.3 s | 59.8 |

JIT was enabled with StikDebug 3.2.2, LocalDevVPN, and StikDebug’s bundled `universal.js`. The phone used an imported USB pairing file and required **Always Run Scripts** in StikDebug’s Behavior settings for this test. PortQuarry’s log confirmed that the first compiled ARMv7 block executed. Occasional long frames still occurred with JIT enabled.

On a Pixel 6 with Android 17, the official PortQuarry 0.5.9 arm64 APK used its default JIT and reached the first playable arena in 46.5 seconds. In a separate PortQuarry 0.5.8 test on the same phone, the default JIT build loaded the arena in 46.7 seconds and the interpreter-only build took 110.0 seconds. [JIT setup and diagnostics](interpreter.md#arm64-jit)

### iPhone 17 Pro standalone comparison

On an iPhone 17 Pro with iOS 27.0.1, we ran DH3-140 twice per mode with the same standalone development-signed PortQuarry 0.5.9 build and save. Load time was measured to the arena’s “Touch screen to continue” prompt. Gameplay FPS covered about 13.5 seconds of scripted movement in the Quarry.

| Mode | Mean load time | Mean gameplay FPS |
| --- | ---: | ---: |
| Interpreter | 56.7 s | 58.2 |
| JIT | 35.7 s | 60.1 |

StikDebug 3.2.2 used on-device pairing, LocalDevVPN, and its bundled `universal.js`. For both JIT runs, the log confirmed that executable memory was prepared and the first compiled ARMv7 block executed. The load was about 37% shorter in this test. Long frames still occurred in the gameplay sample.

LiveContainer 3.8.0 imported the app and stopped at signing setup when launched without JIT. Both LiveContainer measurements are pending. [LiveContainer signing setup](https://livecontainer.github.io/docs/faq/jit-less-mode-setup)

### iPhone XR JIT comparison

On an iPhone XR with iOS 16.1.1, we ran Dungeon Hunter 3 1.4.0 (DH3-140) with a standalone development-signed PortQuarry 0.5.10 (build 39) and iPhone 4 firmware 10A403. We restored and verified the same Quarry save before each run. The runs used the same offline settings and scripted joystick movement, with JIT enabled, disabled, disabled, then enabled.

| Mode | Load time by run | Mean load time | Gameplay FPS by run | Mean gameplay FPS |
| --- | ---: | ---: | ---: | ---: |
| Interpreter | 106.4 s, 106.1 s | 106.2 s | 38.6, 35.6 | 37.1 |
| JIT | 47.3 s, 50.3 s | 48.8 s | 58.5, 58.2 | 58.3 |

Load time ended at the Quarry’s “Touch screen to continue” prompt. Gameplay FPS is the number of frames delivered to the host UI during the approximately 12-second interval between the first and last samples within the scripted movement. A USB debugger enabled JIT on iOS 16. PortQuarry’s log confirmed that the first compiled ARMv7 block executed in both JIT runs.

[Per-run measurements](benchmarks/iphone-xr-dh3-0.5.10/runs.csv) · [Frame samples](benchmarks/iphone-xr-dh3-0.5.10/frame-samples.csv) · [Screenshots from all four runs](benchmarks/iphone-xr-dh3-0.5.10/)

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
| Compass | Opening the app and turning a synthetic magnetic field | The dial and the heading text followed the field: 0° N, 90° E, 225° SW. The runtime serves `locationd`'s headings from the magnetometer and accelerometer. `make compass-smoke` checks this. | Mac |
| Voice Memos | Tapping Record | The app reported that no microphone was available. | Mac |
| Music and Videos | Opening each app | Displayed the empty library screens. | Mac |
| Passbook and Game Center | Opening each app | Displayed the introduction and sign-in screens. | Mac |
| Maps | Opening the app and tapping buttons | The interface worked. Apple no longer serves map data for this version. Buttons that access Contacts used to crash because a small list controlled privacy grants. The runtime now grants permissions to firmware apps using their code signatures. | Mac |
| iTunes and App Store | Opening each app | Showed blank pages in these tests, as the original store services were unavailable. | Mac |
| Calendar and Reminders | Opening each app and adding an entry | Calendar added an event and showed it in the day view. Reminders added a reminder. Both go through the original calendar daemon, `calaccessd` (0.5.27). | Mac, Pixel 6, iPhone 14 (Calendar) |
| Camera | Opening the app, checking the viewfinder, and pressing the shutter | The aperture opened and the viewfinder showed the host feed. The shutter saved a JPEG to the Camera Roll and registered it in the photo library. On an iPhone with camera permission, the viewfinder showed the rear camera feed and the shutter saved the current frame. Video, flash, switching cameras, and zoom were unimplemented. | Mac with color bars, iPhone 14 with a live camera feed |
| Viewing a new photo in Photos | Opening the Camera Roll and the photo | The thumbnail and the full-size photo showed the captured frame. Before 0.5.27 both were black. | Mac |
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
| Touch | Several fingers at once (tested with up to four), with down, move, and up events for each. For fast taps, the runtime delivers down and up separately so the original keyboard accepts them. |
| Home button | The button below the display returns to the Home Screen in a Home Screen session. |
| Original on-screen keyboard | Tested in Settings, Notes, Contacts, Messages, and the Safari address bar. The original window server draws and animates the keyboard. It reached up to 19 fps on iPhone 14. The Mail account form also brings it up and takes typing. |
| Physical keyboards and host input methods | Unsupported. |
| Accelerometer | Apps that use `UIAccelerometer` or Core Motion's `CMMotionManager` get the phone's accelerometer at the rate they ask for, as on an iPhone 4. The host runs the sensor only while the app in front asks for readings. |
| Rotation | Apps get the device orientation through `UIDevice` and rotate their own interface, as on an iPhone 4. Like that phone's screen, the PortQuarry screen itself stays in portrait. |
| Gyroscope | Apps that use `CMMotionManager` get the phone's gyroscope, in radians a second, at the rate they ask for (0.5.27), up to 200 a second for device motion (0.5.28). The host runs the sensor only while the app in front reads it. |
| Device motion | `CMMotionManager`'s attitude, gravity, user acceleration and rotation rate, which Core Motion works out from the accelerometer and gyroscope (0.5.28). |
| Magnetometer | Apps that use `CMMotionManager` get the phone's magnetometer in microtesla, raw as on iOS (0.5.28). The host runs it only while the app in front reads it or wants headings. |
| Headings | The Compass app and apps that call `CLLocationManager`'s `startUpdatingHeading` get headings from the runtime's `locationd`, which works them out from the magnetometer and accelerometer, tilt compensated, about 20 times a second. With no location, the true heading is the magnetic one, and the accuracy is reported as 10°, so Compass doesn't ask for calibration. The iOS app passes on the field with the iPhone's own magnetism taken out; Android's magnetometer reads it that way already. |
| Camera | With iOS camera permission, the original Camera viewfinder can show the rear camera feed. See the app results above. |
| Battery | The status bar shows the phone's battery level, with the percentage, and whether it's charging or full. SpringBoard is told when the battery changes, as on an iPhone. |
| Spotlight search | The search page finds apps by name, shows each with its icon, and opens the one you tap. Other content, such as contacts, mail and notes, isn't searched yet. |
| System sounds | The original interface sounds play on the host: the keyboard click, the lock and unlock sounds, the camera shutter, and the other sounds iOS 6 plays by their system sound IDs. Sounds that apps create from their own files with `AudioServicesCreateSystemSoundID` don't play yet. |
| Microphone and location | Unsupported. Headings work; see above. |
| Importing host photos into the guest | Unsupported. |
| Wi-Fi | The guest switch controls a virtual network. Joining or selecting a host Wi-Fi network from the guest is unavailable. |
| iPad | The app builds for iPhone and iPad, scaling the guest display proportionally. An iPad run has yet to be verified. |
