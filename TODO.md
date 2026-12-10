# TODO

## Waiting on others

- [ ] Test two-finger input on the Pixel 6 in Minecraft PE with 0.5.23: hold the D-pad with one finger and drag to look with another. adb can't inject two fingers at once, so Android multi-touch has only been tested with one finger.
- [ ] [#39](https://github.com/atomsprout/portquarry/issues/39): fingers took turns in 0.5.22. 0.5.23 fixes it; waiting for the reporter to confirm.
- [ ] [#36](https://github.com/atomsprout/portquarry/issues/36): entity lighting in Minecraft PE 0.8.0 and later. Waiting for a retest on 0.5.22, plus the log line that lists the untranslated OpenGL ES functions.
- [ ] [#2](https://github.com/atomsprout/portquarry/issues/2): slow on the iPhone 16 Pro Max. Waiting for a retest on the latest release.

## Next release

- [x] Compass app and `CLLocationManager` headings: the runtime now serves `locationd`'s `com.apple.locationd.registration` for headings, worked out from the magnetometer and accelerometer. `make compass-smoke` checks Compass on the Mac.
- [ ] Open Compass on the phones (iPhone 14, Pixel 6), turn them, and check the heading against a real compass, lying flat and tilted. On the iPhone 14 the heading uses Core Motion's calibrated field; check it turns the magnetometer off again when Compass goes Home.

## Known gaps

See [docs/compatibility.md](docs/compatibility.md) for details.

- [ ] Spotlight search ([#41](https://github.com/atomsprout/portquarry/issues/41)) finds only apps, by name. Contacts, mail, notes, music and other content aren't searched.
- [ ] Sounds that apps create from their own files with `AudioServicesCreateSystemSoundID` don't play.
- [ ] Camera has no video recording, flash, or camera switching.
- [ ] Turn the phones (iPhone 14, Pixel 6) by hand in InputProbe and watch the gyroscope, device motion's attitude and the magnetometer follow. Lying still, all of them already read right on both.
- [ ] Turn the phones (iPhone 14, Pixel 6) to landscape and upside down in InputProbe or a tilt game. Face up, the readings, and the rate the guest asks for are already checked on both.
- [ ] Hardware keyboard input and importing photos from the host aren't supported.
- [ ] Joining or selecting a host Wi-Fi network from the guest isn't supported.
- [ ] No one has tested PortQuarry on an iPad yet.
- [ ] SpringBoard takes about 18 seconds to boot on the iPhone 14 without a saved session.
- [ ] Host graphics use OpenGL ES, not Metal.
