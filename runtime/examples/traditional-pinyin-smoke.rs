//! Type Pinyin on the original iOS 6 Traditional Chinese keyboard and commit a Traditional
//! character in Notes.

#[path = "common/notes_keyboard.rs"]
mod notes_keyboard;

use notes_keyboard::NotesKeyboard;
use std::io;
use std::time::Duration;

fn main() -> io::Result<()> {
    let mut notes = NotesKeyboard::open("traditional-pinyin", "zh_Hant-Pinyin@sw=Pinyin;hw=US")?;
    // g, u, o on the Pinyin QWERTY layout.
    notes.key(160.0, 349.0)?;
    notes.key(208.0, 295.0)?;
    notes.key(272.0, 295.0)?;
    notes.render_for(Duration::from_secs(5))?;
    notes.save("composed", Duration::from_secs(20))?;
    // The space bar commits the first candidate.
    notes.tap(160.0, 457.0)?;
    // Simplified Pinyin offers 国 or 过 first for guo; Traditional offers 國 or 過.
    let title = notes.finish(|title| title.contains('國') || title.contains('過'))?;
    println!("PASS: the Traditional Chinese Pinyin keyboard committed {title} in the original Notes");
    Ok(())
}
