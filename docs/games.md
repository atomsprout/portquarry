# Games surveyed

100 game packages, opened one by one with PortQuarry 0.6.1 on a Mac (2026-12-11), offline. Each game was started afresh from the Home screen and left alone for 60 seconds, then tapped twice. Nobody played them: the table says how far a game gets by itself, not how well it plays. How the survey works: [game-survey.md](game-survey.md).

- **running**: the picture kept changing after 60 s (a menu with animation, an intro, a demo).
- **still picture**: the game is open and shows something that does not move, most often a menu or a notice waiting for a tap.
- **blank**: open, but one colour fills the screen.
- **quit**: the game ended by itself; the time is how long it lasted.
- **Sound** is "yes" when the game played something audible in that time.
- **New** marks games that 0.6.0 could not open and 0.6.1 can.

| Result | Games |
|---|---|
| running | 51 |
| still picture | 24 |
| quit | 18 |
| blank | 5 |
| test failed | 1 |
| not run | 1 |

| Game | Version | Result | Sound | Notes |
|---|---|---|---|---|
| Amazing Alex | 1.0.4 | still picture | yes | Title screen with Play button. |
| Angry Birds Seasons | 3.2.0 | running | yes |  |
| Angry Birds Space | 1.6.9 | running | yes | New in 0.6.1. |
| Angry Birds Star Wars | 1.3.0 | running | yes |  |
| Angry Birds | 3.2.0 | running | yes |  |
| Angry Birds Rio | 1.2.1 | running | yes |  |
| Bad Piggies | 1.0.0 | running | yes | New in 0.6.1. |
| Badland | 1.2 | quit after 2 s | none | Aborts after the Everyplay SDK starts: its allocator fails to map memory and `task_swap_exception_ports` is not answered. |
| Beach Buggy Blitz | 1.0 | running | yes |  |
| Bejeweled 2 | 1.5.2 | running | yes |  |
| Bike Race | 4.4 | running | yes |  |
| Bloons TD 5 | 2.12 | running | silent | New in 0.6.1. Menu behind an Everyplay notice. |
| BuzzBee | 1.0 | running | none |  |
| Canabalt | 1.0 | still picture | yes | Welcome notice over the menu. |
| Candy Crush Saga | 1.53.0 | running | yes | Facebook Connect page, offline. |
| Chaos Rings | 1.0.0 | blank | yes | Black. Imports the matrix palette functions, which are not translated. |
| Chrono Trigger | 1.0.0 | quit after 1 s | none | Crashes in `strlen(NULL)` from a C++ string assignment at start. |
| Contre Jour | 1.01 | running | yes |  |
| CSR Racing | 1.0.5 | still picture | silent | New in 0.6.1. Title picture. |
| Cut the Rope Experiments | 1.6.2 | running | yes |  |
| Cut the Rope | 2.2.2 | running | yes |  |
| Cytus | 1.1 | running | yes |  |
| Dead Space | 1.0.3 | running | yes |  |
| Dead Trigger | 1.0 | running | yes |  |
| Dungeon Hunter 3 | 1.4.0 | test failed | none | Dungeon Hunter 3. macOS's OpenGL driver aborts under `glDrawArrays`; Mac only, the game has been played on phones. |
| Doodle Jump | 3.8 | still picture | yes | Score-submission question over the menu. |
| Fieldrunners | 1.5.3 | still picture | yes | OpenFeint page. |
| Flappy Bird | 1.2 | running | none |  |
| Flick Kick Football | 1.0 | still picture | none | Title screen. |
| Flight Control | 1.9.1 | quit after 1 s | none | Assertion in its own `CreateTexture565` after "Error loading file: CC_Stat.bin". |
| Flow Free | 1.9 | running | yes | New in 0.6.1. |
| Fruit Ninja | 1.8.2 | still picture | yes | Notice: needs the Internet to view the trailer (survey is offline). |
| Fruit Ninja Lite | 1.8.4 | still picture | none | Same trailer notice. |
| Fruit Ninja: Puss in Boots | 1.0.4 | running | yes |  |
| Game Dev Story | 1.0.0 | quit after 2 s | yes | Unsteady: ran in two of three runs, once quit with a damaged heap. Also unsteady before 0.6.1. |
| geoDefense | 1.4.9 | still picture | none | New in 0.6.1. Menu. |
| GTA Chinatown Wars | 1.1.0 | quit after 14 s | none | Fault in the game after "Couldn't connect to com.apple.audio.AudioQueueServer". |
| GTA III | 1.3.5 | blank | none | Black. |
| Hill Climb Racing | 1.5.4 | still picture | yes | Vehicle menu. |
| Infinity Blade | 7630.0 | quit after 1 s | none | Fault on a worker thread right after the intro movie is set up. |
| Jetpack Joyride | 1.4.3 | running | yes |  |
| Kingdom Rush | 2.8.2 | running | yes | New in 0.6.1. |
| Limbo | 1.0.3 | still picture | none | The game's own notice: needs an iPhone 4S or newer. Right for an iPhone 4. |
| Mega Jump | 21.0.4 | quit after 9 s | none | Its start-up request fails offline, then it inserts nil into an array and iOS ends it. |
| Mega Man X | 1.03.20 | running | yes |  |
| Minecraft PE | 0.7.2 | still picture | yes | Menu. |
| Mirror's Edge | 1.4.72 | running | none |  |
| Monopoly | 2.4.29 | running | yes |  |
| Monster Dash | 1.25 | still picture | yes | OpenFeint page. |
| N.O.V.A. | 1.2.8 | running | yes |  |
| Osmos | 1.6.4 | running | yes |  |
| Pac-Man | 2.4.1 | blank | none | Black. |
| Paper Toss | 1.21 | still picture | yes | Menu. |
| Peggle | 1.6 | quit after 4 s | silent | Fault in the game 4 s after start. |
| Plague Inc | 1.8.1 | blank | yes | One colour. Before 0.6.1 it stopped at once on the `sync` system call. |
| Plants vs Zombies | 1.9 | quit after 4 s | yes | Fault on a worker thread 4 s after start. |
| Pocket God | 1.36 | still picture | yes | Welcome page. |
| Pocket Planes | 1.1.4 | running | yes |  |
| Punch Quest | 1.3.8 | running | yes |  |
| Rayman Jungle Run | 1.1.1 | running | yes |  |
| Real Racing 2 | 1.13.03 | quit after 11 s | silent | Fault on a worker thread after 11 s. |
| Real Racing | 1.24 | quit after 3 s | none | Fault in the game after 3 s. |
| Reckless Racing | 1.3.0 | quit after 6 s | none | Fault in the game after "Couldn't connect to com.apple.audio.AudioQueueServer". |
| Ridiculous Fishing | 1.2.2 | quit after 1 s | none | Ends before its first frame: "Terminating since there is no system app". |
| Riptide GP | 1.2 | running | yes |  |
| Scribblenauts Remix | 1.9 | still picture | yes | Tutorial question. |
| Shadowgun | 1.1.3 | still picture | yes | Title screen. |
| Shark Dash | 1.1.1 | blank | silent | Unsteady: its sign-in notice in some runs, black in others. Also unsteady before 0.6.1. |
| Ski Safari | 1.0 | running | yes |  |
| Sonic 4 Episode I | 1.2 | still picture | yes | Game Center notice. |
| Sonic CD | 1.0.1 | still picture | none | Game Center notice. |
| Sonic Dash | 1.3 | running | yes |  |
| Sonic the Hedgehog 2 | 2.0 | running | yes |  |
| Sonic the Hedgehog | 2.0.0 | running | yes |  |
| Street Fighter IV | 1.00.00 | still picture, then quit after the taps | yes | Intro movie does not play; the taps skip it and the movie player raises an exception. |
| Subway Surfers | 1.4.0 | running | yes |  |
| Super Hexagon | 1.3 | quit after 1 s | none | Fault in the game at start. |
| Sven | 1.4 | running | yes |  |
| Sword & Sworcery EP | 1.06 | quit after 20 s | yes | Unsteady: its audio thread reads past a buffer after 20 to 60 s. Same before 0.6.1 (two of three runs). |
| Tekken Bowl | 1.0 | still picture | yes | Menu. |
| Temple Run 2 | 1.2.1 | running | yes |  |
| Temple Run Brave | 1.1 | running | yes |  |
| Temple Run | 1.6 | still picture | yes | Temple gate; a tap starts a run. |
| Terraria | 1.1.935 | quit after 6 s | none | Exception setting up `AVAssetWriterInput` (video recording). |
| Tetris | 1.2.61 | running | yes |  |
| The Sims 3 | 1.3.86 | quit after 2 s | none | Fault in the game after 2 s. |
| Tiny Tower | 2.2.10 | still picture | yes | Tutorial step. |
| Tiny Wings | 2.0.2 | running | yes |  |
| Touch & Go | 1.1 | running | yes |  |
| Touchgrind | 1.4.0 | running | yes |  |
| Trainyard | 1.16 | running | yes |  |
| Unblock Me | 1.5.0 | still picture | yes | New in 0.6.1. Menu. |
| Robot Unicorn Attack | 4.1 | not run | none | Robot Unicorn Attack 4.1: this package is for iPad only. |
| Where's My Perry | 1.0.2 | running | yes |  |
| Where's My Water? Free | 1.0.2 | running | yes |  |
| World of Goo | 1.5 | running | yes |  |
| Zenonia | 1.3 | running | yes |  |
| 僵尸特攻队离线版 | 1.4.0 | running | yes |  |
| 找你妹 | 2.2 | running | yes |  |
| 植物大战僵尸长城版 | 1.9.12 | quit after 1 s | none | Ends before its first frame: "Terminating since there is no system app". |

All 100 end pictures were looked at. Every "running" game shows its real title, menu or game picture.
