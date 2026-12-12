# Game survey

`make game-survey` opens many apps one after another on the Mac and writes a table of what happened. It answers "does it open, stay open, keep drawing and ask for sound", for as many apps as you give it. It does not tell whether a game plays well: for that, look at the pictures it saves, then try the game.

## Which packages work

PortQuarry runs the iPhone 4's iOS 6.0. A package can run if:

- its `MinimumOSVersion` is 6.0 or lower. Most versions released before iOS 7 (September 2013) qualify; the latest version of a game usually does not.
- its program has an ARMv7 or ARMv6 slice. Arm64-only builds cannot run.
- it is decrypted. A copy straight from the App Store is encrypted.
- it is for iPhone. The guest is an iPhone 4, so iPad-only ("HD") versions cannot run.

Check a folder before surveying it:

```sh
make ipa-check IPAS="'/path/to/folder with ipas'"
```

Each line starts with `ok` or the reason the package cannot run (`needs iOS 7.0`, `no ARMv7 or ARMv6 program`, `encrypted …`). A `*` after a slice marks it encrypted.

We do not distribute games or link to copies of them. Use packages you have the right to use.

## Collecting packages

`tools/fetch-ipas.py` downloads the packages you list, checks every package in the folder and shows which candidates below are still missing:

```sh
tools/fetch-ipas.py urls.txt
```

Before a long download, `tools/fetch-ipas.py --verify urls.txt` checks the list without downloading: it asks each address for its first bytes and size and names the lines that are dead, empty, too small, duplicated or not an .ipa.

`urls.txt` has one direct address of an .ipa file per line; add ` -> Name.ipa` after an address whose last part is not a file name. You choose the addresses: the script does not search for games. Files go to `~/Desktop/PortQuarry Game IPA` (or the folder given as second argument), those already there are kept, and an interrupted download resumes on the next run. Candidates are matched by name, so "Angry Birds Rio" counts as "Angry Birds"; check odd ones by hand.

## Running a survey

```sh
make game-survey FIRMWARE_ROOT=/path/to/extracted/firmware IPAS="'/path/to/folder with ipas'"
```

`IPAS` takes files and folders. The apps run without a network connection; `SURVEY_NETWORK=1` in the environment gives them the Mac's. `SURVEY_OUTPUT` changes the output folder (`build/game-survey`). Each app takes about two minutes; packages that cannot run are skipped with the reason.

For each app the survey starts a new iOS 6 with only that app installed, opens it from the Home screen and leaves it alone for 60 seconds. Then it taps the middle of the screen twice, which gets past "tap to start" screens but may also press a menu button.

`report.md` has one row per app:

| Column | Meaning |
|---|---|
| Result | `running`: the picture kept changing in the 30 s before the taps. `still picture`: it did not, which is normal for a menu without animation. `blank`: one colour fills the screen. `quit: …`: the Home screen came back. `did not open`: the Home screen never left. `…, then quit after the taps`: it closed once tapped. `test failed …` or `test stopped …`: the runtime itself failed or hung. |
| Sound played | What the app asked to play, by audio path, with how much of it was not silence. `none` for a silent menu is normal. |
| GL functions not translated | OpenGL ES functions the app imports that PortQuarry ignores. |
| Pictures | `end`: after 60 s untouched. `tapped`: after the taps. |

Each app's folder also has `early.png` (20 s in), `guest.log` (what iOS 6 and the app printed) and `survey.log` (the runtime's own messages).

## First run

On 2026-12-11 the 17 packages we have were surveyed with PortQuarry 0.6.0 on a Mac: 11 running, 5 still picture, none blank, none quit, 1 test failure.

- Still pictures, looked at one by one. As expected: Minecraft PE 0.3.3 and Tekken Bowl wait on a menu without animation, Fruit Ninja Lite shows "ensure you have an active Internet connection to view the trailer" with a Continue sign (the survey has no network), and Shark Dash asks for the player's age with the keyboard up.
- Temple Run 1.6 is open: its start screen shows the temple gate but no title or menu on top of it. The game itself is fine: after the taps the run starts with score, coins and pause button drawn. Whether the title is missing or this version shows none has to be compared on a phone.
- Dungeon Hunter 3 1.4.0 ended the run with an abort inside macOS's own OpenGL driver (`GLDContextRec::buildPipelineStateDescriptor`, from `glDrawArrays`). This is the Mac's OpenGL-on-Metal layer and does not happen on phones, where the game has been played; on the Mac the game cannot be surveyed until the draw that triggers it is found.
- Added the same day: 乐动达人 (BeatMaster) 1.0.11: running, menu drawn with Chinese text right and loading spinners turning for song covers it cannot fetch; no sound on the menu.
- Nine more packages found on this Mac were surveyed the same day: 6 running (SPY mouse 1.0.1, 1.0.3, 1.0.5 and 1.1.1, Flappy Bird 1.0 and 1.1), 2 still picture, 1 quit.
  - Fruit Ninja Lite 1.7.4 (ARMv6 only) quits two seconds after it draws. The package is damaged, not PortQuarry: its `fileArciveFat.bin`, the index of the game's resource archive, is 0 bytes in the .ipa. The game then cannot find `xml/socialNetworks.xml`, and crashes in `strlen(NULL)` while writing the error message. Another copy of this version is needed.
  - Jetpack Joyride 1.3.5 stays on the Halfbrick loading screen ("Refuelling bad as hog…") for the whole 75 s, taps included, with the network on or off. It keeps drawing frames and no thread is stuck; the last thing it does is look up `com.apple.itunesstored.xpc` (the App Store service, for in-app purchases through OFXStore 2.0.2), which PortQuarry does not provide, and it seems to wait for an answer that never comes. A real failure, not solved; 1.4.3 reaches the game.
  - Temple Run 1.5 shows the same start screen as 1.6, see above.
- Flappy Bird and BuzzBee played no sound, which is right: both are silent until the first tap.

## 100 games

On 2026-12-11 the owner's 100 packages were surveyed with 0.6.0 plus the survey tool and again with 0.6.1 after the fixes; on 2026-12-12 again with 0.6.2. The table is in [games.md](games.md); what changed is in [compatibility.md](compatibility.md#portquarry-061-games).

- 0.6.0: 47 running, 23 still picture, 3 blank, 27 quit, 1 test failure (Dungeon Hunter 3 on the Mac's OpenGL driver).
- 0.6.1: 51 running, 24 still picture, 5 blank, 18 quit, 1 test failure, 1 not run (iPad-only package).
- Three games change between runs of the same build: Game Dev Story 1.0.0, Shark Dash 1.1.1 and Sword & Sworcery EP 1.06. Run a game three times before calling a change a regression.
- 0.6.2 (2026-12-12): 64 running, 31 still picture, 2 blank, 1 quit, 1 test failure, 1 not run. Run twice on the final code; only Shark Dash differed.
- The two halves of the list ran side by side, about 55 minutes for 100 games.

## Candidates

Games from the iOS 6 era worth surveying, beyond those already tested. Years are of first release and from memory. Games that need their servers (marked †) can only be checked up to their start.

- **Casual and arcade:** Angry Birds (2009), Angry Birds Seasons (2010), Angry Birds Space (2012), Angry Birds Star Wars (2012), Bad Piggies (2012), Cut the Rope (2010), Cut the Rope: Experiments (2011), Doodle Jump (2009), Tiny Wings (2011), Fruit Ninja (2010), Plants vs. Zombies (2010), Peggle (2009), Bejeweled 2 (2008), Tetris (2008), Pac-Man (2008), Canabalt (2009), Flight Control (2009), Paper Toss (2009), Pocket God (2009), Tiny Tower (2011), Mega Jump (2010), Ski Safari (2012), Where's My Perry? (2012), Amazing Alex (2012), Candy Crush Saga† (2012)
- **Runners and platformers:** Sonic the Hedgehog (2009, and the 2013 remaster), Sonic the Hedgehog 2 (2010), Sonic CD (2011), Sonic 4 Episode I (2010), Sonic Dash (2013), Temple Run 2 (2013), Temple Run: Brave (2012), Rayman Jungle Run (2012), Mirror's Edge (2010), Punch Quest (2012), Robot Unicorn Attack (2010), Monster Dash (2010), Mega Man X (2011), Limbo (2013), Badland (2013)
- **Action, shooters and fighting:** Infinity Blade (2010), Infinity Blade II (2011), Street Fighter IV (2010), Dead Space (2011), Mass Effect Infiltrator (2012), N.O.V.A. (2009), N.O.V.A. 2 (2010), Modern Combat 3 (2011), Shadowgun (2011), Dead Trigger (2012), Rage HD (2010), Max Payne Mobile (2012), Grand Theft Auto III (2011), Grand Theft Auto: Vice City (2012), Grand Theft Auto: Chinatown Wars (2010)
- **Racing and sports:** Real Racing (2009), Real Racing 2 (2010), Real Racing 3† (2013), Asphalt 6 (2010), Asphalt 7 (2012), Need for Speed Most Wanted (2012), Reckless Racing (2010), Riptide GP (2011), Hill Climb Racing (2012), CSR Racing† (2012), Bike Race (2012), FIFA 13 (2012), NBA Jam (2011), Flick Kick Football (2010), Touchgrind (2008)
- **Tower defence, strategy, simulation and role-playing:** Fieldrunners (2008), Kingdom Rush (2011), Bloons TD 5 (2012), geoDefense (2009), Plague Inc. (2012), Game Dev Story (2010), The Sims 3 (2009), Pocket Planes (2012), Zenonia (2009), Chaos Rings (2010), Chrono Trigger (2011), Sword & Sworcery EP (2011), Terraria (2013), Minecraft PE 0.7 and 0.8 (2013), Scribblenauts Remix (2011)
- **Puzzle, music and board games:** World of Goo (2011), Osmos (2010), Contre Jour (2011), Trainyard (2010), Flow Free (2012), Unblock Me (2009), Super Hexagon (2012), Ridiculous Fishing (2013), Cytus (2012), Tap Tap Revenge 4† (2010), Monopoly (2009)
- **From China:** 捕鱼达人 (2011), 保卫萝卜 (2012), 找你妹 (2012), 植物大战僵尸长城版 (2012)

Start with the small 2D games: they show what most people will meet. The large 3D games ask the most of the graphics bridge and will fail more often, which is what makes them useful.
