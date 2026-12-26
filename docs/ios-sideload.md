# Install PortQuarry on iPhone or iPad

The PortQuarry IPA is unsigned and distributed through GitHub Releases. To install it, sign it with your own Apple ID using a process called sideloading. A free Apple ID works.

You need an arm64 iPhone or iPad running iOS or iPadOS 16 or later, an Apple ID, a Mac or Windows computer, and a USB cable.

## Download the IPA

Open [GitHub Releases](https://github.com/atomsprout/portquarry/releases). Pick a release, expand **Assets**, and download `PortQuarry-<version>-iOS-arm64-unsigned.ipa`. After installation, the app downloads iPhone 4 iOS 6.0 firmware from Apple's servers and extracts it on the device.

## Option 1 — Sideloadly

Sideloadly runs on Mac and Windows and is an option for your first sideload.

1. Download and install Sideloadly from [sideloadly.io](https://sideloadly.io).
2. Connect the iPhone with a cable and tap **Trust This Computer** on the phone.
3. Drag the IPA into Sideloadly, enter your Apple ID, and click `Start`. The first installation prompts for your password and a verification code.
4. Follow the steps under [Before first launch](#before-first-launch).

## Option 2 — AltStore or SideStore

Use these tools to refresh your signature from the phone.

1. Follow the [AltStore instructions](https://altstore.io) to install AltServer on your computer and use it to install AltStore on your phone. Once [SideStore](https://sidestore.io) is set up, it can refresh apps without a computer.
2. To add the PortQuarry source, tap `+` in `Sources` and enter `https://atomsprout.com/portquarry/altstore.json`. Select `PortQuarry` in the source to install it. Later releases appear there as updates.
3. To install the IPA directly, transfer it to the phone and select it using the `+` in the upper-left corner of `My Apps`.
4. With free signing, the app expires after 7 days. Tap `Refresh All` in AltStore before then.

## Option 3 — Xcode

If you already have Xcode, generate and open the project.

```sh
rustup target add aarch64-apple-ios
cd ios && xcodegen generate && open PortQuarry.xcodeproj
```

In the target's `Signing & Capabilities` settings, select your team, change the bundle identifier to one of your own, and run the target on your device. If you already have a development provisioning profile that covers the device, you can install from the command line.

```sh
ios/scripts/install-device.sh <UDID> /path/to/profile.mobileprovision
```

## Option 4 — TrollStore

On a device and OS version supported by [TrollStore](https://github.com/opa334/TrollStore), you can install the unsigned IPA directly. It has no expiration date. Check TrollStore's instructions for supported devices and versions.

## Before first launch

1. **Enable Developer Mode.** Go to Settings → Privacy & Security → Developer Mode, turn it on, and follow the restart prompt. The option appears after installing a sideloaded app.
2. **Trust the signer.** Go to Settings → General → VPN & Device Management. Tap your Apple ID, then tap **Trust**.

## Free Apple ID limits

| Limit | What it means |
| --- | --- |
| 7-day expiration | After expiration, sign and install the app again. Keeping the same bundle identifier preserves its data. |
| 3 sideloaded apps at a time | Remove an existing sideloaded app before installing another if you reach the limit. |
| 10 App IDs per 7 days | Changing bundle identifiers frequently can use up the quota. |

A paid developer account gives signatures a one-year validity period and removes the app and App ID limits above.

## Set up iOS 6

1. On first launch, the welcome screen lists the next three steps. Tap `Download iOS 6.0` to download 930 MB. Wi-Fi is recommended. Tap `Pause` to stop the download and resume it later.
2. The app verifies the download, decrypts the system image, and extracts the firmware. This took under one minute on an iPhone 14. The app deletes the installer when extraction finishes. The firmware uses about 1.2 GB afterward. Keep about 3.2 GB free during setup.
3. The original Lock Screen opens when setup finishes. Slide to unlock and reach the iOS 6 Home Screen. The round button beneath the guest display is Home. The first launch shows a `Slide to unlock.` hint below the screen. The hint disappears after you unlock. The app opens directly to the guest on later launches.
4. Swipe to the second Home Screen page to play the included game BuzzBee. Tap to fly the bee through the gaps between honeycomb columns. To add another game, open the gear menu and choose `Add App…` in `Your apps`. Select an unencrypted `.ipa` targeting iOS 6 or earlier. Tap an entry to open it by itself. Imported apps also appear on the second Home Screen page the next time you enter it. To remove an imported copy, hold its Home Screen icon, tap the close button, and confirm. You can also swipe left on the entry in `Your apps` and tap `Remove`. Removing an app also deletes its saved data; for an app imported before PortQuarry kept each app's data apart, only its settings and caches go.
5. Press Home to leave an iOS 6 app and tap its icon to return to where you left it. PortQuarry keeps the most recent app this way, and opening another one closes it. If iOS ends PortQuarry in the background, the next launch starts from the Lock Screen.
6. In settings, use `Open one app by itself` to launch Settings, Safari, or Photos directly for faster startup. Use `Home Screen` to restart from the Lock Screen.

The app looks up the root filesystem key required for decryption in the public `api.ipsw.me` index. If the lookup fails, paste the iPhone3,1 10A403 RootFileSystem key as 72 hexadecimal characters.

To use an IPSW you downloaded separately, use the shortcuts under the main download button. `Copy Link` copies Apple's download URL, `Safari` opens it in Safari, and `Choose File` selects a downloaded IPSW for extraction. In Safari, confirm the download and find the file in the Downloads folder in Files. The Firmware section in settings also offers `Copy Link`, `Open in Safari`, and `Choose a Firmware File…`. You can download [iPhone3,1_6.0_10A403_Restore.ipsw](https://secure-appldnld.apple.com/iOS6/Restore/041-7175.20120919.wvv7Y/iPhone3,1_6.0_10A403_Restore.ipsw) on a computer and transfer it into Files for selection. If you place it in PortQuarry's folder in Files or Finder File Sharing, the app shows `Install from …`. Put any `.ipa` files in the `Apps` subfolder.

## Settings and feedback

The app opens to the iOS 6 screen. Tap the gear in the upper right to reach these controls.

| Section | What it does |
| --- | --- |
| iOS 6 | `Home Screen` restarts from the Lock Screen. |
| Open one app by itself | Opens Settings, Safari, or Photos directly. |
| Your apps | Adds, opens, or removes your `.ipa` files. |
| Options | Sets Safari's starting address, guest network access, and game audio. |
| Firmware | Shows firmware status and lets you change the firmware. |
| Report a Problem… | Opens a GitHub issue draft in your browser with the app version, OS version, device model, memory, thermal state, firmware status, and any failure from the previous run. You need a GitHub account to submit it. |
| Record diagnostic log | Writes a log of each launch on the device: PortQuarry's messages, what iOS 6 apps print, crashes, and the memory use every ten seconds. It keeps the last 10 launches and stays on until you turn it off. |
| Export Log… | Shares the newest three launch logs, the JIT log, and the crash record as one text file. If PortQuarry closed by itself, open it again and export; the previous launch is included. |

PortQuarry always keeps a short crash record on the device, in `Documents/Diagnostics/Crashes`, even while the diagnostic log is off. It notes what PortQuarry was doing and, every 30 seconds, the frame rate and memory use. If PortQuarry stops on a fatal signal, a runtime panic, or an uncaught exception, the record gets the details, and the next launch offers to share the report. If iOS ends PortQuarry without a signal, as it does when memory runs out, the notes of that launch stay in `previous.txt`. Nothing is sent unless you share the file.
| Discord and Telegram | Opens the project communities for feedback, questions, and release news. |

- [GitHub Issues](https://github.com/atomsprout/portquarry/issues)
- [Discord](https://discord.gg/eGzEaP6TzR)
- [Telegram](https://t.me/atomsprout)

## Update notifications

When the app opens, it reads the public installation source at `https://atomsprout.com/portquarry/altstore.json`. If a newer version is available, `Version x.y.z is out` appears in the About section at the bottom of settings. Tap it to open the latest release. About is the only place the notice appears. The request downloads a public file without sending device details. The notice is omitted when offline.

To update, download the new IPA, sign it, and install it as before. The firmware and imported apps are preserved with the same bundle identifier. If you installed from the AltStore or SideStore source, update there.

## Optional JIT

To use JIT with an independently installed app, sign PortQuarry for development with the `get-task-allow` debug permission. See the [JIT setup and diagnostics](interpreter.md#arm64-jit) for StikDebug, LocalDevVPN, and Xcode/LLDB. When PortQuarry runs in [Gnoix](https://github.com/oilycn/Gnoix)’s multitasking container, turn on JIT for it in Gnoix’s app details; Gnoix’s built-in JIT and automatic developer disk image mount replace that StikDebug setup.

## Troubleshooting

| Symptom | Steps |
| --- | --- |
| iOS says the developer is untrusted | Follow step 2 under [Before first launch](#before-first-launch). |
| The app fails to open or asks for Developer Mode | Follow step 1 under [Before first launch](#before-first-launch) and restart the device. |
| The app suddenly stops opening | After the free 7-day signature expires, sign and install the app again. |
| Firmware download reports no network | In iOS settings, open Wi-Fi or Cellular and allow PortQuarry to use wireless data. |
| The device is low on storage | Free about 3.2 GB for download and extraction. The installed firmware uses about 1.2 GB. |
| Firmware verification fails | The downloaded file is corrupt. The app deletes it, so tap the download button again. |
| Safari reports that it is offline | Check the device's connection and whether PortQuarry can use wireless data. |

Installation using Xcode development profiles was verified on an iPhone 14 running iOS 17.3.1 and an iPhone 17 Pro running iOS 27.0.1. The Sideloadly, AltStore, SideStore, and TrollStore instructions come from those tools' public documentation. Testing also covered the in-app download in the simulator and on an iPhone. On a clean install over Wi-Fi with wireless data allowed, the app downloaded the firmware from Apple, looked up its key, extracted the firmware, and opened Settings in about a minute. On a device that asks for wireless data access on first launch, allow it and retry the download if the app initially reports no network. Tests also covered installing an IPSW from the app's folder and the error shown when the network is unavailable.
