//! What the emulated media server needs to know about a movie file: its length and the size of
//! its picture, read from the QuickTime/MPEG-4 `moov` atom.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// The observer removal in MPMoviePlayerControllerOld's `_tearDownPlayer:` (10A403).
pub(crate) const LEGACY_PLAYER_TEARDOWN: u32 = 0x36cadd6a;
pub(crate) const LEGACY_PLAYER_RELEASE_VIEW: u32 = 0x36cadd84;

pub(crate) fn legacy_player_torn_down(memory: &mut pqcpu::mem::Memory, internal: u32) -> bool {
    // The first teardown clears _videoViewController but keeps the reusable player.
    // Dealloc tears down again and would remove the player's KVO observers twice.
    const VIDEO_VIEW_CONTROLLER_IVAR: u32 = 0x3a205230;
    memory
        .read32(VIDEO_VIEW_CONTROLLER_IVAR)
        .ok()
        .and_then(|offset| internal.checked_add(offset))
        .is_some_and(|address| matches!(memory.read32(address), Ok(0)))
}

/// A `moov` atom larger than this is not read; movies in game bundles have small ones.
const MAX_MOVIE_ATOM: u64 = 16 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct MovieInfo {
    /// The length in `timescale` units.
    pub(crate) duration: u64,
    pub(crate) timescale: u32,
    /// The display size of the first video track, if there is one.
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) has_video: bool,
    pub(crate) has_audio: bool,
}

impl MovieInfo {
    pub(crate) fn seconds(&self) -> f64 {
        if self.timescale == 0 {
            0.0
        } else {
            self.duration as f64 / f64::from(self.timescale)
        }
    }
}

pub(crate) fn read_movie_info(path: &Path) -> io::Result<MovieInfo> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut offset = 0;
    while offset + 8 <= length {
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 16];
        file.read_exact(&mut header[..8])?;
        let mut size = u64::from(u32::from_be_bytes(header[..4].try_into().unwrap()));
        let mut body = 8;
        if size == 1 {
            file.read_exact(&mut header[8..])?;
            size = u64::from_be_bytes(header[8..].try_into().unwrap());
            body = 16;
        } else if size == 0 {
            size = length - offset;
        }
        if size < body {
            break;
        }
        if &header[4..8] == b"moov" {
            if size - body > MAX_MOVIE_ATOM {
                break;
            }
            let mut moov = vec![0; (size - body) as usize];
            file.read_exact(&mut moov)?;
            return parse_moov(&moov).ok_or_else(|| io::Error::other("the movie atom is malformed"));
        }
        offset += size;
    }
    Err(io::Error::other("the file has no movie atom"))
}

fn atoms(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        if data.len() < 8 {
            return None;
        }
        let size = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        let size = if size == 0 { data.len() } else { size };
        if size < 8 || size > data.len() {
            return None;
        }
        let (atom, rest) = data.split_at(size);
        data = rest;
        Some((&atom[4..8], &atom[8..]))
    })
}

fn child<'a>(data: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    atoms(data).find(|(kind, _)| *kind == name).map(|(_, body)| body)
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn be64(data: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(data.get(at..at + 8)?.try_into().ok()?))
}

fn parse_moov(moov: &[u8]) -> Option<MovieInfo> {
    let header = child(moov, b"mvhd")?;
    let (timescale, duration) = match header.first()? {
        0 => (be32(header, 12)?, u64::from(be32(header, 16)?)),
        1 => (be32(header, 20)?, be64(header, 24)?),
        _ => return None,
    };
    let mut info = MovieInfo { duration, timescale, ..MovieInfo::default() };
    for (kind, track) in atoms(moov) {
        if kind != b"trak" {
            continue;
        }
        let handler = child(track, b"mdia").and_then(|media| child(media, b"hdlr"));
        match handler.and_then(|handler| handler.get(8..12)) {
            Some(b"vide") if !info.has_video => {
                info.has_video = true;
                if let Some(header) = child(track, b"tkhd") {
                    // Width and height are the last two 16.16 fixed-point fields.
                    let end = header.len();
                    if end >= 8 {
                        info.width = be32(header, end - 8)? >> 16;
                        info.height = be32(header, end - 4)? >> 16;
                    }
                }
            }
            Some(b"soun") => info.has_audio = true,
            _ => (),
        }
    }
    Some(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut atom = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        atom.extend(kind);
        atom.extend(body);
        atom
    }

    #[test]
    fn reads_the_length_and_picture_size() {
        let mut mvhd = vec![0; 100];
        mvhd[12..16].copy_from_slice(&600u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&21504u32.to_be_bytes());
        let mut tkhd = vec![0; 84];
        tkhd[76..80].copy_from_slice(&(480u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(320u32 << 16).to_be_bytes());
        let mut hdlr = vec![0; 24];
        hdlr[8..12].copy_from_slice(b"vide");
        let video = atom(b"trak", &[atom(b"tkhd", &tkhd), atom(b"mdia", &atom(b"hdlr", &hdlr))].concat());
        hdlr[8..12].copy_from_slice(b"soun");
        let sound = atom(b"trak", &atom(b"mdia", &atom(b"hdlr", &hdlr)));
        let moov = [atom(b"mvhd", &mvhd), video, sound].concat();
        let file = [atom(b"ftyp", b"mp42"), atom(b"mdat", &[0; 32]), atom(b"moov", &moov)].concat();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("movie.mp4");
        std::fs::write(&path, file).unwrap();
        let info = read_movie_info(&path).unwrap();
        assert_eq!((info.timescale, info.duration, info.width, info.height), (600, 21504, 480, 320));
        assert!(info.has_video && info.has_audio);
        assert!((info.seconds() - 35.84).abs() < 1e-9);
    }
}
