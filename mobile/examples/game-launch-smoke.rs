//! Opens imported games from the second Home screen page again and again, each time afresh, as
//! after the host released the suspended app. Every launch must stay open instead of falling back
//! to the Home screen (#57). Usage: game-launch-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY ROUNDS APP.ipa...
//! List one or two apps, in the order SpringBoard puts their icons on the second page. Then the
//! first app, Angry Birds Rio or Fruit Ninja: Puss in Boots, is opened, left with Home at its menu
//! and opened again: it must resume.
//!
//! With PQ_SLOW_HOST=N the guest runs about N times slower than on this Mac, as on a slow phone
//! or one in Low Power Mode: a helper stops and continues this process while the games open.
//! With PQ_HOST_OPENAL_UNAVAILABLE=1 the host's OpenAL device never opens, as on an iPhone whose
//! audio session another app holds: Flappy Bird aborted then.

mod common;

use common::{near, shows_home, slow_down, Device};
use portquarry_mobile::ScreenFrame;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// The third and fourth slots of the second page's first row, after Stocks and Utilities.
const ICONS: [(f32, f32); 2] = [(198.0, 62.0), (274.0, 62.0)];

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, rounds, apps @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: game-launch-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY ROUNDS APP.ipa..."));
    };
    let rounds: usize = rounds
        .to_str()
        .and_then(|rounds| rounds.parse().ok())
        .ok_or_else(|| io::Error::other("ROUNDS must be a number"))?;
    if apps.is_empty() || apps.len() > ICONS.len() {
        return Err(io::Error::other("give one or two .ipa files"));
    }
    let apps: Vec<PathBuf> = apps.iter().map(PathBuf::from).collect();
    let first = apps[0].file_stem().unwrap().to_string_lossy().into_owned();
    let Some(game) = Game::named(&first) else {
        return Err(io::Error::other(format!("{first} must not come first: its menu is unknown")));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(Path::new(root), output, scratch.path(), &apps)?;
    next_page(&mut device)?;
    device.save("page2")?;
    let page = device.frame.clone().unwrap();

    let slow = std::env::var("PQ_SLOW_HOST").ok().and_then(|factor| factor.parse::<u32>().ok());
    let slowdown = slow.filter(|&factor| factor > 1).map(slow_down).transpose()?;
    let mut failures = Vec::new();
    for round in 0..rounds {
        for (app, &icon) in apps.iter().zip(&ICONS) {
            let name = app.file_stem().unwrap().to_string_lossy().into_owned();
            device.tap(icon)?;
            device.wait(&name, 120, |frame| !same(frame, &page))?;
            // A launch that fails shows the second page again, at the latest once the app has
            // used up its 25 s to draw.
            let mut fell_back = false;
            for _ in 0..if slowdown.is_some() { 360 } else { 120 } {
                device.run(Duration::from_millis(250))?;
                if device.frame.as_ref().is_some_and(|frame| same(frame, &page)) {
                    fell_back = true;
                    break;
                }
            }
            device.save(&format!("{name}-{round}"))?;
            if fell_back {
                println!("FAIL: {name} fell back to the Home screen in round {round}");
                failures.push(format!("{name} in round {round}"));
                device.run(Duration::from_secs(2))?;
                continue;
            }
            println!("PASS: {name} stayed open in round {round}");
            device.session.return_home()?;
            device.wait("the second Home screen page", 120, |frame| same(frame, &page))?;
            // As when the host is short of memory: the next launch starts afresh.
            device.session.release_suspended();
            device.run(Duration::from_secs(1))?;
        }
    }
    // Home leaves the first app suspended; opening it again must bring it back where it was
    // instead of starting it afresh, which shows the game's splash or loading screen again.
    let name = first;
    device.tap(ICONS[0])?;
    let seconds = if slowdown.is_some() { 600 } else { 120 };
    let started = device.wait(&name, seconds, |frame| !same(frame, &page))?;
    device.wait(&format!("the menu of {name}"), seconds - started.as_secs(), game.menu)?;
    device.run(Duration::from_secs(if slowdown.is_some() { 30 } else { 3 }))?;
    device.save(&format!("{name}-before-home"))?;
    device.session.return_home()?;
    device.wait("the second Home screen page", 120, |frame| same(frame, &page))?;
    device.run(Duration::from_secs(1))?;
    device.tap(ICONS[0])?;
    device.wait(&name, 120, |frame| !same(frame, &page))?;
    let mut resumed = true;
    let mut menu_seen = false;
    // Starting afresh, Fruit Ninja shows its menu after about 15 s on this Mac.
    let menu_within = if slowdown.is_some() { 120 } else { 5 };
    for step in 0..if slowdown.is_some() { 360 } else { 120 } {
        device.run(Duration::from_millis(250))?;
        let Some(frame) = device.frame.as_ref() else { continue };
        menu_seen |= (game.menu)(frame);
        let splash = (game.splash)(frame) && (menu_seen || !game.launch_image_is_splash);
        let slow = game.launch_image_is_splash && !menu_seen && step >= menu_within * 4;
        if same(frame, &page) || splash || slow {
            resumed = false;
            break;
        }
    }
    device.save(&format!("{name}-reopened"))?;
    if resumed && device.frame.as_ref().is_some_and(game.menu) {
        println!("PASS: {name} came back where it was after Home");
    } else {
        println!("FAIL: {name} started afresh or fell back after Home");
        failures.push(format!("{name} did not resume"));
    }
    if let Some(mut helper) = slowdown {
        // The helper continues this process before it exits.
        Command::new("kill").arg(helper.id().to_string()).status()?;
        helper.wait()?;
    }
    if !failures.is_empty() {
        return Err(io::Error::other(format!("failed: {}", failures.join(", "))));
    }
    Ok(())
}

/// How to tell a game's menu, and what it shows only when it starts afresh.
struct Game {
    menu: fn(&ScreenFrame) -> bool,
    splash: fn(&ScreenFrame) -> bool,
    /// The launch image looks like the splash. SpringBoard zooms in with it when the app comes
    /// back, so then only a splash after the menu, or a menu that is slow to come back, means
    /// the app started afresh.
    launch_image_is_splash: bool,
}

impl Game {
    fn named(name: &str) -> Option<Self> {
        if name.starts_with("AngryBirdsRio") {
            Some(Game { menu: sky, splash, launch_image_is_splash: false })
        } else if name.starts_with("FruitNinjaPussInBoots") {
            Some(Game { menu: fruit_ninja_menu, splash: fruit_ninja_loading, launch_image_is_splash: true })
        } else {
            None
        }
    }
}

/// Fruit Ninja: Puss in Boots' menu, in landscape: the NEW GAME, STASH, MORE GAMES and EXTRAS
/// banners, which stay put while the fruit under them spins.
fn fruit_ninja_menu(frame: &ScreenFrame) -> bool {
    [
        ((115, 300), [86, 102, 128]),
        ((115, 450), [63, 82, 112]),
        ((150, 520), [209, 122, 26]),
        ((150, 680), [210, 121, 26]),
        ((110, 760), [96, 41, 104]),
        ((330, 760), [69, 104, 38]),
        ((330, 900), [70, 109, 42]),
    ]
    .iter()
    .all(|&((x, y), colour)| near(frame, x, y, colour, 30))
}

/// Fruit Ninja: Puss in Boots' dark loading screen, a night sky with fireworks, shown for about
/// 15 s on this Mac before its menu. Its launch image is the same picture.
fn fruit_ninja_loading(frame: &ScreenFrame) -> bool {
    near(frame, 115, 300, [65, 28, 26], 20) && near(frame, 150, 600, [32, 3, 4], 20) && near(frame, 600, 900, [19, 33, 61], 20)
}

/// A white splash screen, as Angry Birds shows while it starts.
fn splash(frame: &ScreenFrame) -> bool {
    [(50, 50), (590, 50), (50, 910), (590, 910)].iter().all(|&(x, y)| frame.rgb_pixel(x, y).iter().all(|&value| value > 240))
}

/// Angry Birds Rio's menu: light blue sky over much of the screen.
fn sky(frame: &ScreenFrame) -> bool {
    let mut blue = 0;
    for y in (0..960).step_by(40) {
        for x in (0..640).step_by(40) {
            let [red, green, blue_value] = frame.rgb_pixel(x, y);
            if blue_value > 200 && green > 170 && red < 190 {
                blue += 1;
            }
        }
    }
    blue > 24 * 16 / 4
}

/// Whether the frame shows the second page as it was: its first row matches, apart from a few pixels.
fn same(frame: &ScreenFrame, page: &ScreenFrame) -> bool {
    let mut changed = 0;
    for y in (60..200).step_by(4) {
        for x in (20..620).step_by(4) {
            let (a, b) = (frame.rgb_pixel(x, y), page.rgb_pixel(x, y));
            if a.iter().zip(b).any(|(&a, b)| a.abs_diff(b) > 24) {
                changed += 1;
            }
        }
    }
    changed < 100 && !shows_home(frame)
}

fn next_page(device: &mut Device) -> io::Result<()> {
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(portquarry_runtime::TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))
}
