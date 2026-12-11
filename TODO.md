# TODO

Updated for 0.5.36 (2026-12-11).

## Next release

### Audio

- [ ] Where's My Water's music is still silent. Its effects now play (RemoteIO), but FMOD decodes its compressed music with `AudioQueueOfflineRender` / `AudioQueueSetOfflineRenderFormat`, which the AudioQueue hooks don't cover, so the hooks stay off for the whole app and the firmware's AudioQueue logs "Couldn't connect to com.apple.audio.AudioQueueServer". Support offline render (decode on the host), then check other FMOD games.
- [ ] RemoteIO on slow phones and SharkDash's silent menus (RemoteIO without FMOD) are unchecked; render notifications and IsRunning listeners are never fired.
- [ ] Intro videos (SPY mouse, others) don't play: AVFoundation reports "server connection died" (1102) because there is no media server. The screen stays black until tapped. Branch `worktree-agent-a6c540985570d0293` emulates `com.apple.fig.movie` so the movie runs silently for its length and the game continues (`make intro-video-smoke`); merge it in the next release, then work on real pictures and sound (SPY mouse's movie is MPEG-4 Part 2 with AAC).

### Next version

- [ ] Keep the screen on while an iOS 6 app is in front, following the guest: forward `-[UIApplication setIdleTimerDisabled:]` (games set it) to the host (`isIdleTimerDisabled` on iOS, `FLAG_KEEP_SCREEN_ON` on Android). Today both hosts keep the screen on only while firmware downloads, so the Pixel 6 (30 s timeout) slept during intro screens and tilt play.
- [x] Make guest network state visible. With Guest network access on, the iOS 6 status bar shows full Wi-Fi bars, Settings shows the joined network `PortQuarry Host`, and SCNetworkReachability finds the internet through Wi-Fi. Changing the setting takes effect at once, without restarting iOS 6. With it off, the first time an app looks up a name or connects past the device, a note says to turn on Guest network access. `make network-status-smoke`. Check the note on the phones.

### Checks

- [ ] Angry Birds' garbled Rovio splash (#57) wasn't reproduced on the Mac or the iPhone 14. Ask the reporter for a diagnostic log.
- [ ] SPY mouse once took PortQuarry itself down on the reporter's phone (#55). Not reproduced; check with 0.5.34 on the phones.
- [ ] The emulated XPC services (workspace, tcc, distnote, …) answer messages they don't know with `SEND_INVALID_DATA`, and libxpc traps on that, which ends SpringBoard (#64 was one such message). Consider accepting and ignoring well-formed unknown messages.
- [ ] Per-app containers: check a non-English device (the `.GlobalPreferences.plist` link), and that SpringBoard's launch snapshots behave with the new `Container` key. Checked on the iPhone 14 and Pixel 6 with Flappy Bird and ContainerProbe.
- [ ] `make game-audio-smoke` once saw no OpenAL effects from SPY mouse 1.1.1 in a four-version run, then passed four times. The taps probably landed while it was loading; make the test wait for the level.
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

- [ ] [#67](https://github.com/atomsprout/portquarry/issues/67): no sound in Sonic 1 and Minecraft PE (Minecraft had sound before). Reported against 0.5.33; 0.5.34's OpenAL changes may fix it. Minecraft PE 0.3.3 plays its sounds through OpenAL (from AAC files it decodes with ExtAudioFile); on the Mac its footsteps reach the host's OpenAL (`make game-sound-smoke`). Likely cause on iOS hosts: from 0.5.25 the runtime's interface-sound stream opened a second host OpenAL device, which iOS's OpenAL probably refuses, so the game's own device failed (unverified, no phone); 0.5.34 shares the device and #70 the context. Ask for a retest on a phone; we have no Sonic 1 IPA.

- [ ] Moves (user report): "还是闪退" in 0.5.32. Ask for a diagnostic log from Export Log (iOS since 0.5.33, Android since 0.5.34).
- [ ] [#53](https://github.com/atomsprout/portquarry/issues/53): after Spotlight, icons on a Home screen page turn nearly transparent or swap places. 0.5.33 fixes dropped screen updates after Spotlight and the vanishing page-2 icons; ask for a retest.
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
