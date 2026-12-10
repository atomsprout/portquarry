//! Type Romaji on the original iOS 6 Japanese keyboard and commit kana in Notes.

#[path = "common/notes_keyboard.rs"]
mod notes_keyboard;

use notes_keyboard::NotesKeyboard;
use std::io;
use std::time::Duration;

fn main() -> io::Result<()> {
    let mut notes = NotesKeyboard::open("romaji", "ja_JP-Romaji@sw=QWERTY-Japanese;hw=US")?;
    // n, i on the Romaji QWERTY layout compose に.
    notes.key(224.0, 403.0)?;
    notes.key(240.0, 295.0)?;
    notes.render_for(Duration::from_secs(5))?;
    notes.save("composed", Duration::from_secs(20))?;
    // Return confirms the composed kana as typed.
    notes.tap(287.0, 457.0)?;
    let title = notes.finish(|title| title.chars().any(is_japanese))?;
    println!("PASS: the Japanese Romaji keyboard committed {title} in the original Notes");
    Ok(())
}

/// Hiragana, katakana or kanji.
fn is_japanese(c: char) -> bool {
    ('\u{3041}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c)
}
