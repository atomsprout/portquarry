# Apple boot artwork from The OldOS Project

These three PNGs are the unmodified `apple_logo` imageset from
[v15a1's `old-boot-screen` pull request #2](https://github.com/zzanehip/The-OldOS-Project/pull/2),
*Changing the Launch screen to the old iOS boot screen*, for
[The OldOS Project](https://github.com/zzanehip/The-OldOS-Project) by Zane Kleinberg.
They were committed to the PR at
`4385b2870660dfd6af3d239080478e8fa08560d8`.

- Original: `apple-logo.png` (76×76), `apple-logo@2x.png` (152×152), `apple-logo@3x.png` (228×228)
- Author: v15a1
- License: [Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/), the license of The OldOS Project
- The Apple name and logo are trademarks of Apple Inc.

`tools/make_boot_logo.py` copies the silver artwork for the black boot screen
and recolours its luminance map to make the black logo used on the white boot
screen. The original PNGs in this directory stay unmodified.
