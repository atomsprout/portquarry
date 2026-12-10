# TODO

Updated after 0.5.33 (2026-12-10).

## Next release

Ordered by priority.

### Crashes reported by users

- [ ] [#57](https://github.com/atomsprout/portquarry/issues/57): Flappy Bird sometimes drops back to the Home screen when opened. Angry Birds does the same, and its Rovio title is garbled for about a second first.
- [ ] [#55](https://github.com/atomsprout/portquarry/issues/55): SPY mouse 1.0.3, 1.0.5 and 1.1.1 abort with SIGABRT, sometimes taking PortQuarry down with them; 1.1.1 gets past its loading screen first. In 1.0.1, which plays, sound effects are silent and the music plays only in short bursts, when a sound effect should play. That points at app-created sounds, below.
- [ ] Moves (user report): "还是闪退" in 0.5.32. Ask for a diagnostic log from 0.5.33's Export Log.

### Bugs found while testing 0.5.33

- [ ] `make calendar-smoke` times out waiting for its expected frame, on 0.5.32 as well; find out whether the date or the check changed.
- [ ] Searching "abc" in Spotlight lists the Search Web / Search Wikipedia group twice.
- [ ] Region Format changes aren't sent to running apps; apps opened afterwards read the new format. Language changes already restart the Home screen and its apps.

### Features

- [ ] Sounds that apps create from their own files with `AudioServicesCreateSystemSoundID` don't play (#42, #55).
- [ ] Traditional Chinese, Japanese and other non-English keyboards fall back to English: the reduced firmware keeps only the Simplified Chinese keyboards (Pinyin, handwriting).
- [ ] Diagnostic log and Export Log are on iOS only; add them to Android.

### Checks on the phones

- [ ] Check Compass headings against a real compass, lying flat and tilted. The Pixel 6 and the iPhone 14 both show a live heading (东南 118–119° at the desk); neither has been compared with a real compass.
- [ ] Turn the phones (iPhone 14, Pixel 6) by hand in InputProbe and watch the gyroscope, device motion's attitude and the magnetometer follow. Lying still, all of them already read right on both.
- [ ] Turn the phones to landscape and upside down in InputProbe or a tilt game. Face up, the readings, and the rate the guest asks for are already checked on both.
- [ ] Test two-finger input on the Pixel 6 in Minecraft PE: hold the D-pad with one finger and drag to look with another. adb can't inject two fingers at once, so Android multi-touch has only been tested with one finger.

## Waiting on reporters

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
