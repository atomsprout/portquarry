#!/usr/bin/env python3
"""Prepare the glossy Apple logos used by the host iOS 6 boot screen.

The artwork is not redrawn here. It is the `apple_logo` imageset contributed
to The OldOS Project by v15a1 in PR #2, "Changing the Launch screen to the old
iOS boot screen":

    https://github.com/zzanehip/The-OldOS-Project/pull/2

The OldOS project is licensed under Creative Commons Attribution 4.0. The
unmodified source PNGs (76, 152 and 228 pixels square) are kept in
tools/assets/oldos-boot-logo/. The silver artwork is the dark-screen logo.
For the white-screen logo, this script recolours the same artwork's luminance
map to near-black while keeping its gloss and shadow.

Run with a Python that has Pillow and numpy:

    python tools/make_boot_logo.py
"""

from pathlib import Path

import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SOURCE = HERE / "assets" / "oldos-boot-logo"
SCALES = ("", "@2x", "@3x")


def black_on_white(source: Image.Image) -> Image.Image:
    """Recolour OldOS's silver-on-transparent Apple artwork for a white screen."""
    pixels = np.asarray(source.convert("RGBA"), dtype=np.float32)
    rgb = pixels[..., :3]
    alpha = pixels[..., 3]
    luminance = (0.2126 * rgb[..., 0] + 0.7152 * rgb[..., 1] + 0.0722 * rgb[..., 2]) / 255.0
    # In the source, the bright body is about 0.75-1.0 and the outline is near
    # 0.35. Squash that range into a near-black tone so the white highlight,
    # diagonal gloss and outline survive as a black skeuomorphic logo.
    tone = np.clip((luminance - 70.0 / 255.0) / (1.0 - 70.0 / 255.0), 0.0, 1.0)
    gray = 1.0 + 40.0 * tone ** 2.6
    out = np.empty_like(pixels)
    out[..., 0] = gray
    out[..., 1] = gray
    out[..., 2] = gray
    out[..., 3] = alpha
    return Image.fromarray(np.clip(out + 0.5, 0, 255).astype(np.uint8), "RGBA")


def main():
    assets = ROOT / "ios" / "PortQuarry" / "Assets.xcassets"
    white_assets = assets / "BootAppleWhite.imageset"
    black_assets = assets / "BootAppleBlack.imageset"
    android_assets = ROOT / "android" / "assets"
    white_assets.mkdir(parents=True, exist_ok=True)
    black_assets.mkdir(parents=True, exist_ok=True)
    android_assets.mkdir(parents=True, exist_ok=True)

    for suffix in SCALES:
        white = Image.open(SOURCE / f"apple-logo{suffix}.png").convert("RGBA")
        black = black_on_white(white)
        white.save(white_assets / f"boot-apple-white{suffix}.png", optimize=True)
        black.save(black_assets / f"boot-apple-black{suffix}.png", optimize=True)

    white = Image.open(SOURCE / "apple-logo@3x.png").convert("RGBA")
    black = black_on_white(white)
    white.save(android_assets / "boot_apple_white.png", optimize=True)
    black.save(android_assets / "boot_apple_black.png", optimize=True)

    # A quick side-by-side sheet for reviewing the two colour variants.
    preview = Image.new("RGB", (456, 228), (128, 128, 128))
    for index, (image, background) in enumerate(((white, (0, 0, 0)), (black, (255, 255, 255)))):
        panel = Image.new("RGBA", (228, 228), background + (255,))
        panel.alpha_composite(image)
        preview.paste(panel.convert("RGB"), (index * 228, 0))
    destination = ROOT / "build" / "boot-logo-preview.png"
    destination.parent.mkdir(parents=True, exist_ok=True)
    preview.save(destination)
    print("Wrote OldOS boot logos for iOS, Android and build/boot-logo-preview.png")


if __name__ == "__main__":
    main()
