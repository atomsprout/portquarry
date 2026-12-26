# Managing apps and guest files

Open Settings, choose **Your apps**, then choose an installed app. Launch it once to create its private data before editing. Older apps that share the guest home do not have separate folders and cannot use these controls. Save your game first. Writing data or changing compatibility settings restarts the guest and closes suspended apps.

## App files

**App Files** opens the selected app’s Documents, Library and tmp folders. Select a folder to enter it. Use the item menu to copy, move, export a file or delete an item. After choosing Copy or Move, open the destination and choose Paste. A new name in the same folder renames a moved item. Existing names are reserved. Delete is permanent.

To install offline resources, open the destination first, then import a file or folder or choose **Extract ZIP Here**. A folder import retains the selected directory. A ZIP extracts its top-level entries into the current folder. Inspect the destination in the confirmation before proceeding. Pick a different location if a top-level name exists. PortQuarry stages the selection before publication. It rejects links, paths outside the selected directory and encrypted ZIPs. ZIP imports support up to 50,000 entries and 4 GiB of expanded content. You need enough free space for staging.

## Backups

Give each snapshot a different name. Each one includes Documents and Library, including the game’s saved preferences. Temporary files, device preference links and PortQuarry compatibility options stay separate. Restoring replaces the two directories, including files added since that backup. Keep a separate copy before restoring. The existing App Data export remains available.

Snapshots live under Backups in PortQuarry's document storage. They can contain private data. Copy important backups out of the app before uninstalling PortQuarry.

## Moving all records to another device

The gear menu has **Export All Records…** and **Import All Records…**. A whole-device backup is one `.pqbackup` file containing:

- The complete iOS 6 guest data volume: Notes, Contacts, Calendar, Photos, Messages, call history, Safari bookmarks and history, keyboard and system preferences, and every app's Documents, Library and other saved data under `/var`.
- The imported apps that live directly in Documents or in Documents/Apps, including `.ipa` files and `.app` bundles, so the Home screen looks the same after the move.

The iOS 6 firmware is not included. Install firmware on the new device first, then import the backup. Backups use the same format on Android and on iPhone and iPad, so guest records and `.ipa` apps can move between them; unpacked `.app` bundles in Documents are only listed by the iOS host.

**Export All Records…** stops the guest, writes the complete backup to a temporary staging file, and then hands the finished file to the system destination picker (Android) or share sheet (iPhone and iPad). A failed export never leaves a partial backup at the destination. On Android the system file picker chooses where to save it; on iPhone and iPad the share sheet can save it to Files, AirDrop it, or send it to another device. Home starts again when the export finishes. Keep the file somewhere safe; it contains private data. Media such as photos and music are stored uncompressed and the rest uses fast compression.

**Import All Records…** asks for confirmation, then replaces every guest record and all imported apps on this device with the backup. Other files in Documents (single-app exports, snapshots, diagnostics, logs) are left alone. The whole archive is extracted into a staging folder and checked against its manifest before anything is replaced. A damaged, truncated, unsupported or incomplete backup is refused and leaves the current records unchanged. If publishing the new volume or apps fails, the previous volume and apps are moved back; an unrecoverable error names the folder that kept them. The guest is stopped during import and Home starts again when it finishes. Export the current records first if you may need them.

The transfer needs temporary storage about the size of the backup while exporting, and roughly the size of the records it extracts while importing. Keep PortQuarry open while it runs.

## Compatibility

Language and region inherit the emulated system defaults separately. Games that use their own language menu or lack a translation may ignore those settings. Frame-paced touch defaults to on for Minecraft PE. The Rio HD textures option applies to the supported ARMv7 2.4.0 build. Reset returns to the built-in choices. Both direct launches and launches from Home use the same options.

## Guest files

Settings also offers a read-only firmware browser and a separate guest data browser. You can edit files under mobile/Media and tmp. Use App Files for an individual app's saves. Symbolic links are omitted.

The file browser covers part of [#91](https://github.com/atomsprout/portquarry/issues/91). A writable system image would need a separate guest overlay with rollback, removal and upgrade semantics. A changed process identity alone would leave those requirements unmet. Package execution, tweaks and elevated privileges remain outside this feature.
