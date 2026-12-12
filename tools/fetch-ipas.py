#!/usr/bin/env python3
"""Downloads the packages you list, checks them and shows how far the survey collection is.

Usage: tools/fetch-ipas.py URLS.txt [FOLDER]
       tools/fetch-ipas.py --verify URLS.txt

--verify downloads nothing: it asks each address for its first bytes and its size, and says
which lines are dead, empty or not an .ipa, so the list can be fixed before a long download.

URLS.txt has one address per line, each the direct address of an .ipa file you chose and have
the right to use; empty lines and lines starting with # are skipped. A line may end with
" -> Name.ipa" to choose the file name. FOLDER defaults to "~/Desktop/PortQuarry Game IPA".

Files already in FOLDER are not downloaded again. Afterwards every package in FOLDER is checked
(iOS 6 or lower, ARMv7 or ARMv6, decrypted; see docs/game-survey.md) and matched by name against
the candidate list in docs/game-survey.md. Nothing downloaded is opened or run.
"""

import re
import subprocess
import sys
import urllib.parse
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CHECKER = REPO / "mobile/target/release/examples/game-survey"
GOAL = 100


def main() -> int:
    if len(sys.argv) == 3 and sys.argv[1] == "--verify":
        return verify(Path(sys.argv[2]))
    if len(sys.argv) not in (2, 3):
        print(__doc__.strip(), file=sys.stderr)
        return 2
    folder = Path(sys.argv[2] if len(sys.argv) == 3 else "~/Desktop/PortQuarry Game IPA").expanduser()
    folder.mkdir(parents=True, exist_ok=True)
    failed = download(Path(sys.argv[1]), folder)
    usable, rejected = check(folder)
    progress(usable)
    print(f"\n{len(usable)} of {GOAL} packages can run here.")
    if rejected:
        print(f"\nReplace these {len(rejected)} (another version, or another game):")
        for line in rejected:
            print(f"  {line}")
    if failed:
        print(f"\nNot downloaded ({len(failed)}):")
        for line in failed:
            print(f"  {line}")
    return 0


def entries(listing: Path) -> tuple[list[tuple[str, str]], list[str]]:
    """The (address, file name) pairs of a listing, and a line for each entry that is unusable."""
    good, bad = [], []
    for line in listing.read_text().splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        address, _, name = (part.strip() for part in line.partition(" -> "))
        parts = urllib.parse.urlsplit(address)
        name = Path(name or urllib.parse.unquote(parts.path)).name
        if parts.scheme not in ("https", "http", "file"):
            bad.append(f"{address}: not an http(s) address")
        elif not name.lower().endswith(".ipa"):
            bad.append(f"{address}: the name does not end in .ipa; add ' -> Name.ipa'")
        else:
            good.append((address, name))
    return good, bad


def verify(listing: Path) -> int:
    good, bad = entries(listing)
    names = {}
    alive = 0
    for address, name in good:
        if name.lower() in names:
            bad.append(f"{address}: same file name as {names[name.lower()]}")
            continue
        names[name.lower()] = address
        # The first four bytes only; "%{size_download}" tells whether the server honoured that.
        asked = subprocess.run(
            ["curl", "--fail", "--silent", "--location", "--max-time", "60", "--range", "0-3", "--output", "-",
             "--dump-header", "-", "--", address],
            capture_output=True,
        )
        if asked.returncode != 0:
            bad.append(f"{address}: no answer or an error (curl {asked.returncode})")
            continue
        head, _, body = asked.stdout.rpartition(b"\r\n\r\n")
        if not body:
            bad.append(f"{address}: empty")
        elif body[:4] != b"PK\x03\x04":
            bad.append(f"{address}: not an .ipa (a web page?)")
        else:
            sizes = re.findall(rb"(?im)^content-range:\s*bytes\s+\d+-\d+/(\d+)", head) or re.findall(
                rb"(?im)^content-length:\s*(\d+)", head
            )
            size = int(sizes[-1]) if sizes else len(body)
            if size < 100_000:
                bad.append(f"{address}: only {size} bytes, too small for an app")
                continue
            alive += 1
            print(f"ok {size / (1 << 20):6.0f} MB  {name}")
    print(f"\n{alive} of {alive + len(bad)} addresses lead to an .ipa.")
    if bad:
        print("\nFix or remove:")
        for line in bad:
            print(f"  {line}")
    return 0 if not bad else 1


def download(listing: Path, folder: Path) -> list[str]:
    good, failed = entries(listing)
    for address, name in good:
        target = folder / name
        if target.exists():
            print(f"have {name}")
            continue
        partial = folder / (name + ".part")
        print(f"downloading {name}")
        fetched = subprocess.run(
            ["curl", "--fail", "--location", "--retry", "3", "--continue-at", "-", "--progress-bar",
             "--output", str(partial), "--", address],
        )
        if fetched.returncode != 0:
            failed.append(f"{address}: curl failed ({fetched.returncode}); run again to resume")
            continue
        # An .ipa is a zip archive; an error page saved under its name is not.
        with partial.open("rb") as file:
            if file.read(4) != b"PK\x03\x04":
                partial.unlink()
                failed.append(f"{address}: what came back is not an .ipa (a web page?)")
                continue
        partial.rename(target)
    return failed


def check(folder: Path) -> tuple[list[tuple[str, str]], list[str]]:
    """The packages that can run, as (file name, app name), and a line for each that cannot."""
    if not CHECKER.exists():
        print("building the package check (once)")
        subprocess.run(
            ["cargo", "build", "--locked", "--manifest-path", str(REPO / "mobile/Cargo.toml"), "--release",
             "--example", "game-survey"],
            check=True,
        )
    if not any(path.suffix.lower() == ".ipa" for path in folder.iterdir()):
        return [], []
    output = subprocess.run([str(CHECKER), "check", str(folder)], capture_output=True, text=True, check=True).stdout
    usable, rejected = [], []
    for line in output.splitlines():
        # "ok: File.ipa: App Name 1.2, iOS 4.3 or later, armv7, 20 MB"
        verdict, separator, rest = line.partition(": ")
        if not separator or ".ipa" not in rest:
            continue
        file_name, _, details = rest.partition(".ipa: ")
        if verdict == "ok":
            usable.append((file_name, details.split(", iOS ")[0]))
        else:
            rejected.append(f"{file_name}.ipa: {verdict}")
    return usable, rejected


def letters(text: str) -> str:
    return re.sub(r"[\W_]+", "", text.lower())


def progress(usable: list[tuple[str, str]]) -> None:
    """Prints, for each group of candidates in docs/game-survey.md, which are present."""
    document = (REPO / "docs/game-survey.md").read_text()
    section = document.split("## Candidates", 1)[-1]
    groups = []
    for group, games in re.findall(r"^- \*\*(.+?):\*\* (.+)$", section, re.MULTILINE):
        names = [re.sub(r"†?\s*\([^)]*\)$", "", game.strip()) for game in re.split(r", (?=[^)]*(?:\(|$))", games)]
        groups.append((group, names))
    # A package counts for the candidate with the longest name found in its file or app name,
    # so "Sonic the Hedgehog 2" is not taken for "Sonic the Hedgehog".
    present, others = set(), []
    for file_name, app_name in usable:
        text = letters(file_name) + " " + letters(app_name)
        hits = [name for _, names in groups for name in names if letters(name) and letters(name) in text]
        if hits:
            present.add(max(hits, key=lambda name: len(letters(name))))
        else:
            others.append(file_name)
    print("\nCandidates from docs/game-survey.md (matched by name, so check odd ones by hand):")
    for group, names in groups:
        missing = [name for name in names if name not in present]
        print(f"  {group}: {len(names) - len(missing)} of {len(names)}")
        if missing:
            print(f"    missing: {', '.join(missing)}")
    if others:
        print(f"  Not on the list ({len(others)}): {', '.join(sorted(others))}")

if __name__ == "__main__":
    sys.exit(main())
