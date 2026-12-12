# TODO

Updated for 0.5.38 (2026-12-11).

## Next release

### Audio

- [ ] Check FMOD music (offline AudioQueue render) by ear on the phones and with Tekken Bowl, Beach Buggy Blitz and Subway Surfers. On Android it decodes with MediaCodec, which may lag behind and cause glitches.
- [ ] RemoteIO on slow phones and SharkDash's silent menus (RemoteIO without FMOD) are unchecked; render notifications and IsRunning listeners are never fired.
- [ ] Intro videos (SPY mouse, others) play without picture or sound: an emulated `com.apple.fig.movie` (mediaserverd's movie player) runs them for their length and ends them, so the game goes on by itself (`make intro-video-smoke`). Showing them needs host decoding (SPY mouse's is MPEG-4 Part 2) and a way to draw into the app's AVPlayerLayer.

### Checks

- [ ] Angry Birds' garbled Rovio splash (#57) wasn't reproduced on the Mac or the iPhone 14. Ask the reporter for a diagnostic log.
- [ ] SPY mouse once took PortQuarry itself down on the reporter's phone (#55). Not reproduced; check with 0.5.34 on the phones.
- [ ] The emulated XPC services (workspace, tcc, distnote, …) answer messages they don't know with `SEND_INVALID_DATA`, and libxpc traps on that, which ends SpringBoard (#64 was one such message). Consider accepting and ignoring well-formed unknown messages.
- [ ] Per-app containers: check a non-English device (the `.GlobalPreferences.plist` link), and that SpringBoard's launch snapshots behave with the new `Container` key. Checked on the iPhone 14 and Pixel 6 with Flappy Bird and ContainerProbe.
- [ ] SPY mouse 1.1.1 sometimes stops at its "touch to continue" title screen and ignores every tap (seen to t=76 s). This is what makes `spymouse-smoke` and `game-audio-smoke` flaky: 3 of 6 four-version runs, 2 of about 30 single runs, then 16 passes in a row with thread dumps, a 2–4× slowed guest and an unskipped intro movie. The movie server and guest log are identical in passing and failing runs. Next time it happens, check UIKit's touch path in 10A403: `-[UIApplication beginIgnoringInteractionEvents]` 0x34e04220, `endIgnoringInteractionEvents` 0x34e0c160, `_UIApplicationHandleEvent` 0x34d8b918, `-[UIApplication sendEvent:]` 0x34d8d68c, `-[UIWindow _sendTouchesForEvent:]` 0x34da03ec (an unmatched begin, touches not reaching the window, or the game dropping them).
- [ ] Next version: run the "Add App…" picker test on the iPhone XR (iOS 16.1.1) for #72. It passed end to end on the iPhone 14 (iOS 17.3.1) with a throwaway XCUITest; iOS 14–16 is where two `.fileImporter`s broke. The reporter was asked for their iOS version.
- [ ] Keyboards with kept data but no check of their own: Zhuyin, Cangjie, Stroke, Japanese Kana, emoji and the European keyboards.
- [ ] Check Compass headings against a real compass, lying flat and tilted. The Pixel 6 and the iPhone 14 both show a live heading; neither has been compared with a real compass.
- [ ] Turn the phones (iPhone 14, Pixel 6) by hand in InputProbe and watch the gyroscope, device motion's attitude and the magnetometer follow. Lying still, all of them already read right on both.
- [ ] Turn the phones to landscape and upside down in InputProbe or a tilt game. Face up, the readings, and the rate the guest asks for are already checked on both.
- [ ] Test two-finger input on the Pixel 6 in Minecraft PE: hold the D-pad with one finger and drag to look with another. adb can't inject two fingers at once, so Android multi-touch has only been tested with one finger.

## Planned: virtual jailbreak

PortQuarry can't get root on the phone itself: apps on iOS and Android are sandboxed, and root there needs a kernel exploit or an unlocked bootloader. Inside the emulated iOS 6 it can, because every guest system call is answered by the runtime and no real kernel enforces anything. It only reaches the guest, never the host.

- [ ] Root mode: a setting that makes `getuid`/`geteuid`/`getgid`/`getegid` answer 0 instead of `MOBILE_ID` (501) (runtime/src/process.rs, syscalls 24/25/43/47), and lets guest processes write anywhere in the guest file system. Check SpringBoard and system apps still behave as root.
- [ ] File browser: show the whole guest file system (firmware plus data volume), and import and export files through the host's Files app / Android documents.
- [ ] Tweak injection: load extra dylibs into apps at launch, like MobileSubstrate (`DYLD_INSERT_LIBRARIES` or loading them from our dyld path), with function hooking (`MSHookFunction`, `MSHookMessageEx`) so iOS 6-era tweaks run.
- [ ] Install Cydia-era `.deb` packages for ARMv7 iOS 6: unpack into the guest data volume and run their scripts as root.
- Limits: tweaks that need kernel patches or kernel extensions can't work (there is no real XNU kernel), and FairPlay-encrypted App Store IPAs still can't be decrypted (the keys are in real Apple hardware).

## Game survey (after 0.6.0, not released)

- `make ipa-check` says which .ipa files can run (iOS 6 or lower, ARMv7/ARMv6, decrypted); `make game-survey` opens each app afresh on the Mac and writes `build/game-survey/report.md`. See `docs/game-survey.md`, which also lists about 100 candidate games. 27 packages surveyed so far, 19 different games: 18 running, 7 still picture, 1 quit, 1 test failure.
- [ ] Dungeon Hunter 3 1.4.0 aborts the Mac runtime in macOS's OpenGL driver (`GLDContextRec::buildPipelineStateDescriptor` under `glDrawArrays`). Mac only; find which draw state triggers it so the game can be surveyed.
- [ ] Temple Run 1.6 in the survey: the start screen shows the temple gate with no title or menu over it for 60 s; a tap starts a normal run. Compare with a phone to see whether an overlay is missing on the Mac.
- [x] Fruit Ninja Lite 1.7.4 quitting after 2 s is the package's fault: `fileArciveFat.bin` is 0 bytes in the .ipa, so the game finds none of its resources and crashes in `strlen(NULL)` writing the error. Nothing to fix here; a guest fault now reports the registers and the top of the stack, which is how this was found.
- [ ] Jetpack Joyride 1.3.5 never leaves its loading screen (network on or off). It keeps presenting frames, its HTTP thread idles, and its last system call of note is a failed lookup of `com.apple.itunesstored.xpc` (twice), after OFXStore 2.0.2 starts. Likely an `SKProductsRequest` that gets neither products nor an error. Next: answer that service (what iOS 6 StoreKit sends and expects has to be read from StoreKit and StoreServices), starting with "no products". Would help every game that asks the store at launch.
- [ ] Temple Run's start screen (see above) could not be compared on the iPhone 14: the game is not installed there and the phone was at 20 % battery, off the cable (2026-12-11). An earlier test saved the same gate picture as its reference (`build/ios-save-touch-retest/temple-reference.png`), so this is probably how the game looks.
- [ ] Waiting for more packages from the owner; we do not download games ourselves.

### Plan: survey 100 games

Goal: a compatibility table of 100 iOS 6-era games, and fixes for the failures most of them share. Not started; 17 of 100 surveyed so far.

1. **Collect packages (owner).** Take games from the candidate list in `docs/game-survey.md` into `~/Desktop/PortQuarry Game IPA`, a version from before iOS 7 each. Small 2D games first, the large 3D ones last. Run `make ipa-check` on the folder and replace what it rejects. Substitutes are fine when a title cannot be found: the aim is 100 packages that pass the check, spread over the seven groups.
2. **Survey in batches of about 20.** `make game-survey` after each batch, so problems in the tool or the runtime show early. Keep each batch's `report.md`.
3. **Look at every picture.** The result column cannot tell a working menu from a broken one. For each game note by hand: menu right, picture wrong (what), or stuck (where).
4. **Sort the failures by cause, not by game:** did not open or quit (missing system call, framework or entitlement: read `guest.log`), blank or wrong picture (GL functions not translated, shaders, texture formats), no sound although the game should have some (`sound played`), test failure on the Mac only (the macOS OpenGL driver, as with Dungeon Hunter 3: recheck on a phone before counting it).
5. **Fix by reach.** A cause shared by five games comes before one game's own problem. Each fix gets the game that showed it as a test where the package is small enough to keep running locally.
6. **Recheck on phones.** Every game that fails on the Mac but is not explained, and a sample of ten that pass, on the iPhone 14 and the Pixel 6, with touch: the survey never plays a game.
7. **Publish.** The table goes into `docs/compatibility.md` (game, version, result, sound, notes), with the PortQuarry version it was made with. Rerun the whole survey before a release that changes graphics, audio or the kernel layer, and compare with the last table.

Done means: 100 packages surveyed and looked at, every failure has a cause written down, the shared causes are fixed or listed here as open items, and the table is published.

Known limits of the survey: it runs on the Mac (no phone frame rates, and macOS's OpenGL driver can abort where a phone would not), it does not play, and games that need their servers only show their start.

## Done in 0.6.0

- The version moves to 0.6.0 after 42 releases in the 0.5 series; later fixes are 0.6.1 and up.
- The crash record's 30-second note says what iOS 6 apps played, by audio path (#67).
- Checked before release: `make test`, `make game-sound-smoke` (Where's My Water, Minecraft PE 0.3.3); iPhone 14 (iOS 17.3.1) with and without JIT, Where's My Water at 59–60 fps with audio rendered; Pixel 6 with the release APK, Where's My Water menu, JIT lines in logcat, an active audio track, no crash.

## Done in 0.5.41

- The crash prompt says where to send the report (Discord, Telegram or a GitHub issue).
- When StikDebug attaches without its script and JIT stays off, the JIT section points to StikDebug's **Always Run Scripts** setting. Reproduced on the iPhone 11 (iOS 26.0.1) with StikDebug's default settings; the JIT log recorded the new line. The wording in the gear menu was not looked at on a phone.
- Checked before release: `make test`; iPhone 14 (iOS 17.3.1) with JIT, Where's My Water at 61 fps with audio rendered; Pixel 6 with the release APK, Where's My Water menu, JIT line in logcat, no crash.

## Done in 0.5.40

- Crash record, always on, in `Diagnostics/Crashes` on both apps (`mobile/src/crash.rs`): notes of what PortQuarry was doing with a sample every 30 seconds; a fatal signal adds the fault address, registers and return addresses, a runtime panic its message and backtrace, an uncaught exception its stack. The next launch offers to share the report and Export Log includes it. Checked on the iPhone 14 and Pixel 6 with `PQ_CRASH_TEST=panic|signal` (iOS environment) and `--es pq_crash_test panic|signal` (Android intent). To find a function from a return address, subtract "Code loaded at" and look the offset up in that release's binary.
- The device check's `status.json` reports what iOS 6 apps played (`audio_played`, per audio path with how many events carried sound) and the output route and volume (`audio_output`).
- JIT through StikDebug, checked after the release on the iPhone 11 (iOS 26.0.1, StikDebug 3.2.2, LocalDevVPN) with the 0.5.40 code: with **Always Run Scripts** on, `universal.js` prepared the mapping, the log recorded the first compiled block, and BuzzBee and Where's My Water ran at 59–60 fps with the game's audio rendered. With StikDebug's default settings it attaches without the script on this phone and PortQuarry stays on the interpreter ("iOS did not grant execute access to the JIT mapping"). StikDebug needs iOS 17.4 or later, so it cannot be used on the iPhone 14 (17.3.1).
- The run was driven without taps: `localdevvpn://enable` as the launch URL connects the VPN, StikDebug takes `-overrideTXMForScripts YES -confirmExternalJITRequests NO` as launch arguments for one run, and `PQ_STIKDEBUG=1` now sends the request when the view appears, so a system alert over the app no longer holds it back.

## Done in 0.5.39

- The diagnostic and JIT logs say whether PortQuarry runs on its own or inside LiveContainer, and each diagnostic sample says whether compiled code is running, for the PinOut report of JIT being slower.
- `make spotlight-icons-smoke` (in `firmware-ios6-smoke`) goes in and out of Spotlight five ways, three rounds, and checks that both Home pages stay pixel for pixel the same (#53); it also passes with `PQ_SLOW_HOST=4`.

## Done in 0.5.38

- Windows of apps built with an SDK older than iOS 6 are read in their real bitmap layout, so their solid colours are right and the UIKit overlay over GL games no longer takes red for alpha.
- `game-launch-smoke` recognises Fruit Ninja: Puss in Boots' menu and its resume.

## Done in 0.5.37

- Where's My Water's music plays: FMOD's MP3 music is decoded through `AudioQueueOfflineRender` (AudioConverter on Apple hosts, MediaCodec on Android) and mixed into its RemoteIO output. `make game-sound-smoke` checks it.
- Intro videos run for their length without picture or sound, so games go on by themselves (`make intro-video-smoke`).
- The host screen stays on while the app in front has turned off its idle timer (`SBSetApplicationIdleTimerDisabled`), on iOS and Android (`make screen-on-smoke`).
- Guest network access is visible: Wi-Fi bars, the `PortQuarry Host` network in Settings, live switching, and a note when an app is blocked (`make network-status-smoke`). Checked on the Pixel 6.
- Adding an .ipa works from every picker and from Open In (#72).
- FruitNinjaPussInBoots no longer falls back to the Home screen at launch (PR #71 by dreampiggy).
- `game-launch-smoke` knows FruitNinjaPussInBoots' menu (it waited for Angry Birds Rio's sky): run alone, it reaches the menu in about 15 s on the Mac and resumes there after Home.

## Done in 0.5.36

- [x] [#66](https://github.com/atomsprout/portquarry/issues/66): fixed-step games (Flappy Bird) ran at half speed at a normal frame rate: each frame came back to the host twice and the host waited 1/60 s after each, so the display link fired every other refresh. `make game-speed-smoke`.
- [x] RemoteIO output units are emulated: Where's My Water's effects, Tekken Bowl, Beach Buggy Blitz and Subway Surfers sound through them (`make game-sound-smoke`).
- [x] AudioQueue and every host output fall back to silent, on-time playback when the host can't open audio (`PQ_HOST_AUDIO_UNAVAILABLE=1`, `make silent-audio-smoke`).
- [x] [#70](https://github.com/atomsprout/portquarry/pull/70) (dreampiggy): one host OpenAL context for every guest output, with separate gains, so effects don't stall; guest file writes over 1 MiB complete (BeatMaster2012's music).

## Done in 0.5.35

- [x] Removing an app also removes its data. Apps added from 0.5.35 on get their own container (`/var/mobile/Applications/<bundle id>`); apps added before keep the shared home and their saves, and lose only their preferences and caches when removed.
- [x] Settings → Firmware has a one-tap **Reinstall iOS 6.0…** (iOS and Android); installing firmware on iOS now stops the running guest first and keeps the old copy if the install fails.
- [x] [#64](https://github.com/atomsprout/portquarry/issues/64): dismissing the Low Battery alert stopped SpringBoard (`unexpected CPU stop Undefined at 0x3564ea38`, a libxpc trap); `make low-battery-smoke`.
- [x] [#68](https://github.com/atomsprout/portquarry/pull/68) (dreampiggy): VLD4.32 with 128-bit alignment loaded the wrong elements, which striped PNG textures (BeatMaster2012).
- [x] The iOS app builds for the simulator again.

## Done in 0.5.34

- [x] [#57](https://github.com/atomsprout/portquarry/issues/57): Flappy Bird fell back to Home. Its OpenAL device failed to open on iOS hosts, and slow phones also hit the launch limit, which counted host time. Guests now always get an OpenAL device (silent if the host has none), and launch and Home limits count guest time.
- [x] [#55](https://github.com/atomsprout/portquarry/issues/55): SPY mouse 1.0.3, 1.0.5 and 1.1.1 aborted; 1.0.1 had no sound effects and choppy music. AudioQueue properties and packet descriptions, OpenAL context attributes, and thread time slices are fixed; all four reach their menu with sound.
- [x] Sounds apps create from their own files (`AudioServicesCreateSystemSoundID`, CAF/WAV/AIFF/IMA4) play, with completion callbacks; AudioSession calls succeed.
- [x] Calendar and Reminders hung waiting on accountsd; `make calendar-smoke` passes again.
- [x] Spotlight listed Search Web / Search Wikipedia twice.
- [x] Region Format changes reach running apps; app status bars follow the region and 24-Hour Time; the Weather icon has its Celsius version.
- [x] Every keyboard iOS 6 offers keeps its data (Traditional Chinese, Japanese, Korean, …); firmware is about 1.2 GB.
- [x] Diagnostic log and Export Log on Android.

## Waiting on reporters

- [ ] [#67](https://github.com/atomsprout/portquarry/issues/67): no sound in Sonic 1 and Minecraft PE (Minecraft had sound before). Reported against 0.5.33; 0.5.34's OpenAL changes may fix it. Minecraft PE 0.3.3 plays its sounds through OpenAL (from AAC files it decodes with ExtAudioFile); on the Mac its footsteps reach the host's OpenAL (`make game-sound-smoke`). Likely cause on iOS hosts: from 0.5.25 the runtime's interface-sound stream opened a second host OpenAL device, which iOS's OpenAL probably refuses, so the game's own device failed (unverified, no phone); 0.5.34 shares the device and #70 the context. Ask for a retest on a phone; we have no Sonic 1 IPA. The reporter retested on 2026-12-11: Minecraft has sound, Sonic 1 still has none. Still no Sonic 1 IPA, so it is not reproduced. The crash record's 30-second note now ends with what iOS 6 apps played by audio path ("sound played: AudioQueue buffers 30 (30 audible), …" or "none"), on both platforms, so an exported log from the reporter shows whether Sonic 1 asks for sound at all; checked with Where's My Water on the iPhone 14 and the Pixel 6.

- [ ] PinOut 0.9.0 (Discord, iPhone SE 2020, PortQuarry inside LiveContainer): slower with JIT than without, and crashes halfway through checkpoint 1. Adding the .ipa works now (#72). LiveContainer 3.8.0 needs JIT-less mode (a signing certificate) on iOS 26 and later and reports JIT off there, so PortQuarry only gets JIT if StikDebug attaches to LiveContainer itself; on an A13 (iPhone12,8) on iOS 26 PortQuarry then tries debugger-only JIT, which left the interpreter active on our iPhone 11. Asked for the iOS version, the diagnostic log and the JIT log (Share JIT Log…), and the IPA. A LiveContainer run on the iPhone 11 (iOS 26.0.1) on 2026-12-11 stopped before PortQuarry started: that LiveContainer has no signing certificate imported, and 3.8.0 refuses to run any app on iOS 26 without one; its launch then opened `sidestore://`, which another app on the phone answers. Importing the certificate (LiveContainer Settings → Import Certificate, a .p12 and its password) is left to the owner. Without taps, `livecontainer://install?url=file://<LiveContainer data path>/Documents/<name>.ipa` installs an IPA copied into its Documents (a new bundle id avoids the replace prompt), `livecontainer://livecontainer-launch?bundle-name=<folder>.app` starts it, and the guest's data is at `Documents/Data/Application/<UUID>` in LiveContainer's container; a 0.5.41 test copy `dev.portquarry.ios.lcqa.app` is installed there. LiveContainer passes no environment to the guest, so a scripted run needs a build that reads its options from a file. A LiveContainer run on the iPhone 14 (iOS 17) was abandoned: launched with `-selected`, LiveContainer exited and then emptied its Applications folder; iOS 17 wouldn't show the iOS 26 path anyway.
- [ ] Moves (user report): "还是闪退" in 0.5.32. Ask for a diagnostic log from Export Log (iOS since 0.5.33, Android since 0.5.34).
- [ ] [#53](https://github.com/atomsprout/portquarry/issues/53): after Spotlight, icons on a Home screen page turn nearly transparent or swap places. 0.5.33 fixes dropped screen updates after Spotlight and the vanishing page-2 icons. Not reproducible since: `make spotlight-icons-smoke` goes in and out of Spotlight five ways (swipe, typing, Home, opening a result, Home from page 2), three rounds, also with `PQ_SLOW_HOST=4`, and both pages stay pixel for pixel the same. Asked the reporter (iPad) for their version and steps.
- [ ] [#66](https://github.com/atomsprout/portquarry/issues/66): slow Sonic 1 and Flappy Bird at a normal frame rate. Flappy Bird was fixed in 0.5.36 (`make game-speed-smoke`: 60 steps/s; on a 1/4-speed host every frame shown is a new step, so the fps badge then shows the real lower rate). No Sonic 1 IPA; asked for a retest.
- [ ] [#39](https://github.com/atomsprout/portquarry/issues/39): fingers took turns in 0.5.22. Fixed in 0.5.23; waiting for confirmation.
- [ ] [#36](https://github.com/atomsprout/portquarry/issues/36): entity lighting in Minecraft PE 0.8.0 and later. Waiting for a retest, plus the log line that lists the untranslated OpenGL ES functions.
- [ ] [#2](https://github.com/atomsprout/portquarry/issues/2): slow on the iPhone 16 Pro Max. Waiting for a retest on the latest release.
- [ ] [#41](https://github.com/atomsprout/portquarry/issues/41), [#42](https://github.com/atomsprout/portquarry/issues/42), [#43](https://github.com/atomsprout/portquarry/issues/43): answered (search, system sounds, real battery in the status bar). Close them once the reporter is happy; what's left of #41 and #42 is listed here.

## Known gaps

See [docs/compatibility.md](docs/compatibility.md) for details.

- [ ] Spotlight ([#41](https://github.com/atomsprout/portquarry/issues/41)) finds only apps, by name. Contacts, mail, notes, music and other content aren't searched.
- [ ] Camera has no video recording, flash, or camera switching.
- [ ] Hardware keyboard input and importing photos from the host aren't supported.
- [ ] Joining or selecting a host Wi-Fi network from the guest isn't supported.
- [ ] iPad: one user runs it on an iPad Air 5 (iOS 27); we haven't tested an iPad ourselves.
- [ ] SpringBoard takes about 18 seconds to boot on the iPhone 14 without a saved session.
- [ ] Host graphics use OpenGL ES, not Metal.
