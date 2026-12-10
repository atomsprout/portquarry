//! Type on the original iOS 6 Korean keyboard and commit a Hangul syllable in Notes.

#[path = "common/notes_keyboard.rs"]
mod notes_keyboard;

use notes_keyboard::NotesKeyboard;
use std::io;
use std::time::Duration;

fn main() -> io::Result<()> {
    let mut notes = NotesKeyboard::open("korean", "ko_KO@sw=Korean;hw=2SetHangul")?;
    // ㅎ, ㅏ, ㄴ on the two-set layout (the H, K and S keys) compose 한.
    notes.key(192.0, 349.0)?;
    notes.key(256.0, 349.0)?;
    notes.key(64.0, 349.0)?;
    notes.render_for(Duration::from_secs(5))?;
    notes.save("composed", Duration::from_secs(20))?;
    let title = notes.finish(|title| title.chars().any(is_hangul))?;
    println!("PASS: the Korean keyboard committed {title} in the original Notes");
    Ok(())
}

fn is_hangul(c: char) -> bool {
    ('\u{ac00}'..='\u{d7a3}').contains(&c)
}
