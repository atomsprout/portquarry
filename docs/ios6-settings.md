# iOS 6 Settings Tests

These results were recorded with the [previous runtime](https://github.com/atomsprout/portquarry/tree/5ea6006/docs/ios6-settings.md). See the [compatibility guide](compatibility.md) for current results.

The tests ran the stock `Preferences` app from iPhone 4 GSM firmware iOS 6.0 (10A403). PortQuarry delivered touch input to the original UIKit. Screenshots came from the 640 × 960 framebuffer submitted by the guest. The wallpaper restart test used a persistent guest data volume. All other tests used temporary volumes.

| Screen or action | Result |
| --- | --- |
| Settings → General → About | Both navigation attempts showed `6.0 (10A403)`. Capacity and available space came from the filesystem backing the guest data volume. |
| Airplane Mode | The original switch went from off to on and back to off. The guest has no cellular or Wi-Fi hardware. |
| Do Not Disturb | The original switch went from off to on and back to off. Notifications opened the Do Not Disturb options for scheduling, allowed calls, and repeated calls. |
| Notifications | Opened and returned successfully. Manual and chronological sorting options appeared. The guest lacks the BulletinBoard service, so the Notification Center list was empty. |
| Sounds → Vibrate on Ring | The switch went from on to off and back to on. The guest wrote the SpringBoard preferences and posted a vibration setting change notification. |
| Wi-Fi | With Guest network access off, the switch is off and the status bar has no Wi-Fi bars. With Guest network access on, the Wi-Fi row names `PortQuarry Host`, the Wi-Fi page checks it as the joined network, and the status bar shows full bars. Turning the host setting on or off while iOS 6 runs updates these at once (`make network-status-smoke`). With `NETWORK=1`, the switch went from on to off and back to on, controlling guest traffic through the Mac, and the network list removed `PortQuarry Host` when Wi-Fi was off. Joining the virtual network by tapping it, scanning physical networks, and joining other networks remain unimplemented. [Networking tests](ios6-network-games.md) · [Network list protocol and screenshots](https://github.com/atomsprout/portquarry/tree/5ea6006/docs/ios6-wifi-scan-investigation.md) |
| Bluetooth and Cellular Data | Bluetooth appeared unavailable. The Cellular Data row was absent in the tested iPhone 4 guest configuration. |
| General → VPN → Add VPN Configuration | The original form offered L2TP, PPTP, and IPSec. Cancel returned to the VPN screen. Saving a configuration and connecting a tunnel were outside the test. |
| General → Software Update | The screen showed “Checking for Update” after support was added for the ARM instruction cache invalidation call used by the original JavaScriptCore. Online checks and installation were outside the test. |
| General → Usage | Storage and battery usage entries appeared. Storage capacity came from the guest data volume. The battery entry had no real usage data. |
| General → Spotlight Search | The original list opened and the guest saved default values for the order and enabled state of search categories. |
| General → Auto-Lock | The original list opened. Applying the timeout and saving the selection still need the guest's ManagedConfiguration service. |
| General → Passcode Lock | The original screen opened. The guest could finish initializing the keyboard after support was added for its temporary-file operations. The test left the passcode disabled. |
| Settings entries for installed apps | After the runtime supplied the stock firmware app inventory, previously absent rows such as Mail, Contacts, Calendars and Phone appeared. Mail settings still lack account and network status services. |
| Brightness & Wallpaper | The original pane, system wallpaper grid, and full-screen preview all appeared. Set Lock Screen and Set Home Screen wrote `LockBackground.cpbitmap` and `HomeBackground.cpbitmap`, respectively, along with thumbnails. Settings retained the selected ocean wallpaper after restarting with the same guest data volume. The running Home Screen reloaded `HomeBackground.cpbitmap` on a wallpaper change notification and immediately displayed it with the icons intact. The desktop window also detected changes to the saved file. A non-default test image confirmed that the Lock Screen refreshed immediately. The original brightness slider reads and writes its value through BackBoard. The slider returned to the left side after it was set to about 11% and Settings was restarted with the same guest data. The desktop window dims the guest display according to that value. The Mac backlight is independent. |

The original UIKit handles taps and list scrolling. Some pages take tens of seconds to finish a transition and accept the next tap.

Settings starts the original `checkpointd` and `assetsd` for photo library permissions and wallpaper selection. Opening the wallpaper list for the first time can take tens of seconds as it initializes the library and reads the firmware thumbnails.

On the current Rust runtime, check touch input in Settings with `make rust-settings-touch-smoke FIRMWARE_ROOT=/path/to/10A403/mount`.
