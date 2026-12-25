# Managing apps and guest files

Open Settings, choose **Your apps**, then choose an installed app. Launch it once to create its private data before editing. Older apps that share the guest home do not have separate folders and cannot use these controls. Save your game first. Writing data or changing compatibility settings restarts the guest and closes suspended apps.

## App files

**App Files** opens the selected app’s Documents, Library and tmp folders. Select a folder to enter it. Use the item menu to copy, move, export a file or delete an item. After choosing Copy or Move, open the destination and choose Paste. A new name in the same folder renames a moved item. Existing names are reserved. Delete is permanent.

To install offline resources, open the destination first, then import a file or folder or choose **Extract ZIP Here**. A folder import retains the selected directory. A ZIP extracts its top-level entries into the current folder. Inspect the destination in the confirmation before proceeding. Pick a different location if a top-level name exists. PortQuarry stages the selection before publication. It rejects links, paths outside the selected directory and encrypted ZIPs. ZIP imports support up to 50,000 entries and 4 GiB of expanded content. You need enough free space for staging.

## Backups

Give each snapshot a different name. Each one includes Documents and Library, including the game’s saved preferences. Temporary files, device preference links and PortQuarry compatibility options stay separate. Restoring replaces the two directories, including files added since that backup. Keep a separate copy before restoring. The existing App Data export remains available.

Snapshots live under Backups in PortQuarry's document storage. They can contain private data. Copy important backups out of the app before uninstalling PortQuarry.

## Compatibility

Language and region inherit the emulated system defaults separately. Games that use their own language menu or lack a translation may ignore those settings. Frame-paced touch defaults to on for Minecraft PE. The Rio HD textures option applies to the supported ARMv7 2.4.0 build. Reset returns to the built-in choices. Both direct launches and launches from Home use the same options.

## Guest files

Settings also offers a read-only firmware browser and a separate guest data browser. You can edit files under mobile/Media and tmp. Use App Files for an individual app's saves. Symbolic links are omitted.

The file browser covers part of [#91](https://github.com/atomsprout/portquarry/issues/91). A writable system image would need a separate guest overlay with rollback, removal and upgrade semantics. A changed process identity alone would leave those requirements unmet. Package execution, tweaks and elevated privileges remain outside this feature.
