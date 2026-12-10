use super::disk::Image;
use super::{be16, be32, be64, field, invalid, le32};
use flate2::read::ZlibDecoder;
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

const HFS_EPOCH: u32 = 2_082_844_800;
const MAX_TREE_SIZE: u64 = 128 * 1024 * 1024;

type Extent = (u32, u32);
type Overflow = HashMap<(u32, u8, u32), Vec<Extent>>;

struct Fork {
    size: u64,
    extents: Vec<Extent>,
}

impl Fork {
    fn parse(
        record: &[u8],
        id: u32,
        kind: u8,
        block: u32,
        overflow: &Overflow,
    ) -> io::Result<Self> {
        let size = be64(record, 0)?;
        let mut extents = parse_extents(field(record, 16, 64)?)?;
        let mut blocks = extent_blocks(&extents)?;
        if size.div_ceil(u64::from(block)) > u64::from(be32(record, 12)?) {
            return Err(invalid("HFS fork size exceeds the allocated blocks"));
        }
        while u64::from(blocks) < size.div_ceil(u64::from(block)) {
            let more = overflow
                .get(&(id, kind, blocks))
                .filter(|more| !more.is_empty())
                .ok_or_else(|| invalid(format!("HFS file {id} has missing extents")))?;
            blocks = blocks
                .checked_add(extent_blocks(more)?)
                .ok_or_else(|| invalid("HFS fork size overflow"))?;
            extents.extend_from_slice(more);
        }
        Ok(Self { size, extents })
    }

    fn copy(
        &self,
        disk: &mut Image,
        block: u32,
        output: &mut impl Write,
        buffer: &mut [u8],
    ) -> io::Result<()> {
        let mut remaining = self.size;
        for &(start, count) in &self.extents {
            let mut offset = u64::from(start) * u64::from(block);
            let mut length = (u64::from(count) * u64::from(block)).min(remaining);
            while length > 0 {
                let take = length.min(buffer.len() as u64) as usize;
                disk.read_exact_at(offset, &mut buffer[..take])?;
                output.write_all(&buffer[..take])?;
                offset += take as u64;
                length -= take as u64;
                remaining -= take as u64;
            }
            if remaining == 0 {
                return Ok(());
            }
        }
        if remaining != 0 {
            return Err(invalid("incomplete HFS fork"));
        }
        Ok(())
    }

    fn read(&self, disk: &mut Image, block: u32, limit: u64) -> io::Result<Vec<u8>> {
        if self.size > limit {
            return Err(invalid("HFS fork exceeds the size limit"));
        }
        let mut bytes = Vec::with_capacity(self.size as usize);
        let mut buffer = vec![0; self.size.min(1024 * 1024) as usize];
        self.copy(disk, block, &mut bytes, &mut buffer)?;
        Ok(bytes)
    }
}

fn parse_extents(record: &[u8]) -> io::Result<Vec<Extent>> {
    let mut extents = Vec::new();
    for extent in record.chunks_exact(8) {
        let start = be32(extent, 0)?;
        let count = be32(extent, 4)?;
        if count > 0 {
            extents.push((start, count));
        }
    }
    Ok(extents)
}

fn extent_blocks(extents: &[Extent]) -> io::Result<u32> {
    extents.iter().try_fold(0u32, |blocks, &(_, next)| {
        blocks
            .checked_add(next)
            .ok_or_else(|| invalid("HFS extent size overflow"))
    })
}

struct Compressed {
    kind: u32,
    size: u64,
    inline: Vec<u8>,
    resource: Fork,
}

impl Compressed {
    fn parse(attribute: &[u8], resource: Fork) -> io::Result<Self> {
        if field(attribute, 0, 4)? != b"fpmc" {
            return Err(invalid("invalid HFS compression attribute"));
        }
        let size = u64::from_le_bytes(field(attribute, 8, 8)?.try_into().unwrap());
        Ok(Self {
            kind: le32(attribute, 4)?,
            size,
            inline: attribute[16..].to_vec(),
            resource,
        })
    }

    fn copy(&self, disk: &mut Image, block: u32, mut output: impl Write) -> io::Result<()> {
        let mut writer = BoundedOutput {
            output: &mut output,
            remaining: self.size,
        };
        match self.kind {
            1 => writer.write_all(field(
                &self.inline,
                0,
                usize::try_from(self.size).map_err(io::Error::other)?,
            )?)?,
            3 => expand(&self.inline, &mut writer)?,
            4 => {
                let resource = self.resource.read(disk, block, MAX_TREE_SIZE)?;
                let start = be32(&resource, 0)? as usize;
                let table = resource
                    .get(start..)
                    .ok_or_else(|| invalid("invalid HFS resource offset"))?;
                let count = le32(table, 4)? as usize;
                if count > (table.len() - 8) / 8 {
                    return Err(invalid("truncated HFS compression table"));
                }
                let data = &table[4..];
                for index in 0..count {
                    let record = 8 + index * 8;
                    let offset = le32(table, record)? as usize;
                    let length = le32(table, record + 4)? as usize;
                    expand(field(data, offset, length)?, &mut writer)?;
                }
            }
            kind => return Err(invalid(format!("unsupported HFS compression type {kind}"))),
        }
        if writer.remaining != 0 {
            return Err(invalid("HFS compressed file is shorter than specified"));
        }
        Ok(())
    }
}

struct BoundedOutput<W> {
    output: W,
    remaining: u64,
}

impl<W: Write> Write for BoundedOutput<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(invalid("HFS file expands beyond its specified size"));
        }
        let count = self.output.write(bytes)?;
        self.remaining -= count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn expand(bytes: &[u8], output: &mut impl Write) -> io::Result<()> {
    if bytes.first().is_some_and(|first| first & 0xf == 0xf) {
        output.write_all(&bytes[1..])
    } else {
        io::copy(&mut ZlibDecoder::new(bytes), output).map(|_| ())
    }
}

fn for_each_leaf(
    tree: &[u8],
    mut visit: impl FnMut(&[u8], &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut index = be32(tree, 24)? as usize;
    let size = be16(tree, 32)? as usize;
    if size < 256 || !size.is_power_of_two() {
        return Err(invalid("invalid HFS B-tree node size"));
    }
    let mut visited = HashSet::new();
    while index != 0 {
        if !visited.insert(index) || index >= tree.len() / size {
            return Err(invalid("invalid HFS B-tree leaf link"));
        }
        let node = field(tree, index * size, size)?;
        if node[8] != 0xff {
            return Err(invalid("invalid HFS B-tree leaf"));
        }
        let records = be16(node, 10)? as usize;
        if records >= (size - 14) / 2 {
            return Err(invalid("too many records in an HFS B-tree node"));
        }
        let base = size - 2 * (records + 1);
        for record in 0..records {
            let start = be16(node, size - 2 * (record + 1))? as usize;
            let end = be16(node, size - 2 * (record + 2))? as usize;
            if start < 14 || end <= start || end > base {
                return Err(invalid("invalid HFS B-tree record positions"));
            }
            let bytes = &node[start..end];
            let length = be16(bytes, 0)? as usize;
            let data = bytes
                .get(2 + length.next_multiple_of(2)..)
                .ok_or_else(|| invalid("truncated HFS B-tree key"))?;
            visit(field(bytes, 2, length)?, data)?;
        }
        index = be32(node, 0)? as usize;
    }
    Ok(())
}

fn name(key: &[u8], offset: usize) -> io::Result<String> {
    let length = be16(key, offset)? as usize * 2;
    let utf16: Vec<_> = field(key, offset + 2, length)?
        .chunks_exact(2)
        .map(|value| u16::from_be_bytes(value.try_into().unwrap()))
        .collect();
    String::from_utf16(&utf16).map_err(invalid)
}

enum Contents {
    Directory,
    File(Fork),
    Compressed(Compressed),
    Link(u32),
}

impl Contents {
    fn size(&self) -> u64 {
        match self {
            Self::File(fork) => fork.size,
            Self::Compressed(fork) => fork.size,
            _ => 0,
        }
    }

    fn copy(
        &self,
        disk: &mut Image,
        block: u32,
        mut output: impl Write,
        buffer: &mut [u8],
    ) -> io::Result<()> {
        match self {
            Self::File(fork) => fork.copy(disk, block, &mut output, buffer),
            Self::Compressed(fork) => fork.copy(disk, block, output),
            _ => Err(invalid("HFS file has no data fork")),
        }
    }
}

struct Entry {
    name: String,
    mode: u16,
    modified: u32,
    contents: Contents,
}

pub(super) struct Volume {
    disk: Image,
    block: u32,
    entries: HashMap<u32, Entry>,
    children: HashMap<u32, Vec<u32>>,
    inodes: HashMap<u32, u32>,
}

impl Volume {
    pub(super) fn read(mut disk: Image) -> io::Result<Self> {
        let mut header = [0; 512];
        disk.read_exact_at(1024, &mut header)?;
        if !matches!(&header[..2], b"H+" | b"HX") {
            return Err(invalid("expected an HFS Plus or HFSX partition"));
        }
        let block = be32(&header, 40)?;
        if block < 512 || !block.is_power_of_two() {
            return Err(invalid("invalid HFS allocation block size"));
        }

        let mut overflow = Overflow::new();
        let extents = Fork::parse(&header[192..272], 3, 0, block, &overflow)?.read(
            &mut disk,
            block,
            MAX_TREE_SIZE,
        )?;
        if !extents.is_empty() {
            for_each_leaf(&extents, |key, data| {
                overflow.insert(
                    (be32(key, 2)?, field(key, 0, 1)?[0], be32(key, 6)?),
                    parse_extents(field(data, 0, 64)?)?,
                );
                Ok(())
            })?;
        }
        let mut compression = HashMap::new();
        let attributes = Fork::parse(&header[352..432], 8, 0, block, &overflow)?.read(
            &mut disk,
            block,
            MAX_TREE_SIZE,
        )?;
        if !attributes.is_empty() {
            for_each_leaf(&attributes, |key, data| {
                if name(key, 10)? == "com.apple.decmpfs" && be32(data, 0)? == 0x10 {
                    compression.insert(
                        be32(key, 2)?,
                        field(data, 16, be32(data, 12)? as usize)?.to_vec(),
                    );
                }
                Ok(())
            })?;
        }
        drop(attributes);
        drop(extents);
        let catalog = Fork::parse(&header[272..352], 4, 0, block, &overflow)?.read(
            &mut disk,
            block,
            MAX_TREE_SIZE,
        )?;
        let mut entries = HashMap::new();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for_each_leaf(&catalog, |key, data| {
            let kind = be16(data, 0)?;
            if !matches!(kind, 1 | 2) {
                return Ok(());
            }
            let parent = be32(key, 0)?;
            let id = be32(data, 8)?;
            let name = name(key, 4)?.replace('/', ":");
            let contents = if kind == 1 {
                Contents::Directory
            } else if field(data, 48, 8)? == b"hlnkhfs+" {
                Contents::Link(be32(data, 44)?)
            } else if let Some(attribute) = compression.remove(&id) {
                let resource = Fork::parse(field(data, 168, 80)?, id, 0xff, block, &overflow)?;
                Contents::Compressed(Compressed::parse(&attribute, resource)?)
            } else {
                Contents::File(Fork::parse(field(data, 88, 80)?, id, 0, block, &overflow)?)
            };
            let entry = Entry {
                name,
                mode: be16(data, 42)?,
                modified: be32(data, 16)?.saturating_sub(HFS_EPOCH),
                contents,
            };
            if entries.insert(id, entry).is_some() {
                return Err(invalid("duplicate HFS catalog record"));
            }
            children.entry(parent).or_default().push(id);
            Ok(())
        })?;

        let mut inodes = HashMap::new();
        if let Some(private) = children.get(&2).into_iter().flatten().find(|id| {
            let entry = &entries[id];
            matches!(entry.contents, Contents::Directory)
                && entry.name.contains("HFS+ Private Data")
        }) {
            for id in children.get(private).into_iter().flatten() {
                if let Some(number) = entries[id]
                    .name
                    .strip_prefix("iNode")
                    .and_then(|value| value.parse().ok())
                {
                    inodes.insert(number, *id);
                }
            }
        }
        Ok(Self {
            disk,
            block,
            entries,
            children,
            inodes,
        })
    }

    pub(super) fn extract(
        &mut self,
        root: &Path,
        full: bool,
        mut progress: impl FnMut(u64, u64),
    ) -> io::Result<()> {
        let mut files = Vec::new();
        let mut pending = vec![(2, PathBuf::new())];
        let mut total = 0;
        while let Some((parent, prefix)) = pending.pop() {
            for id in self.children.get(&parent).into_iter().flatten() {
                let entry = &self.entries[id];
                let name = &entry.name;
                if name.starts_with('\0')
                    || name.starts_with(".journal")
                    || name.starts_with(".HFS+ Private")
                {
                    continue;
                }
                if matches!(name.as_str(), "" | "." | "..") || name.contains('\0') {
                    return Err(invalid("invalid HFS catalog name"));
                }
                let path = prefix.join(name);
                if !full && !essential(&path) {
                    continue;
                }
                let source = if let Contents::Link(number) = entry.contents {
                    *self
                        .inodes
                        .get(&number)
                        .ok_or_else(|| invalid("missing HFS hard link target"))?
                } else {
                    *id
                };
                let entry = &self.entries[&source];
                total += entry.contents.size();
                if matches!(entry.contents, Contents::Directory) {
                    if source != *id {
                        return Err(invalid("unsupported HFS directory hard link"));
                    }
                    pending.push((*id, path.clone()));
                }
                files.push((path, source));
            }
        }
        let mut buffer = vec![0; 1024 * 1024];
        let mut dirs = Vec::new();
        let mut links = Vec::new();
        let mut done = 0;
        for (path, id) in files {
            let entry = &self.entries[&id];
            let target = root.join(&path);
            let mode = u32::from(entry.mode & 0o777);
            match entry.mode & 0o170000 {
                _ if matches!(entry.contents, Contents::Directory) => {
                    fs::create_dir(&target)?;
                    fs::set_permissions(&target, fs::Permissions::from_mode(mode | 0o700))?;
                    dirs.push((target, entry.modified));
                }
                0o120000 => {
                    if entry.contents.size() > 4096 {
                        return Err(invalid("HFS symbolic link target is too long"));
                    }
                    let mut bytes = Vec::new();
                    entry
                        .contents
                        .copy(&mut self.disk, self.block, &mut bytes, &mut buffer)?;
                    let link = crate::archive::link_inside_root(
                        &path,
                        Path::new(OsStr::from_bytes(&bytes)),
                    )?;
                    links.push((target, link, entry.modified));
                }
                0 | 0o100000 => {
                    let file = File::create_new(&target)?;
                    entry
                        .contents
                        .copy(&mut self.disk, self.block, &file, &mut buffer)
                        .map_err(|error| {
                            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
                        })?;
                    file.set_permissions(fs::Permissions::from_mode(mode | 0o600))?;
                    set_modified(&target, entry.modified)?;
                }
                _ => (),
            }
            done += entry.contents.size();
            progress(done, total);
        }
        // Directory creation and file output finish before any symlinks are installed.
        for (target, link, modified) in links {
            symlink(link, &target)?;
            set_modified(&target, modified)?;
        }
        for (target, modified) in dirs.into_iter().rev() {
            set_modified(&target, modified)?;
        }
        Ok(())
    }
}

fn essential(path: &Path) -> bool {
    let path = path.to_str().unwrap();
    // Every keyboard Settings offers stays: each language's TextInput bundle (layouts,
    // dictionaries, and for Chinese, Japanese and Korean the input-method data), the Mecabra
    // dictionaries Chinese and Japanese conversion reads, and the Chinese language model. Without
    // them UIKit drops the input mode and falls back to English. The handwriting keyboard needs
    // all of CoreHandwriting's models (both its CDModel-bin and hant-unicode sets, even for
    // Simplified Chinese); without them the recognizer hands NULL to CoreFoundation, whose NULL
    // check traps (udf) and stops the app. The word tokenizer dictionaries are not used by any
    // keyboard.
    const OPTIONAL: &[&str] = &[
        "private/var/mobile/Library/PreinstalledAssets",
        "usr/standalone",
        "usr/share/tokenizer",
        "System/Library/PrivateFrameworks/VoiceServices.framework/TTSResources",
        "System/Library/PrivateFrameworks/VoiceServices.framework/RecognitionResources",
        "System/Library/PrivateFrameworks/SportsWorkout.framework",
    ];
    !OPTIONAL.iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.starts_with('/'))
    })
}

fn set_modified(path: &Path, seconds: u32) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(invalid)?;
    let time = libc::timespec {
        tv_sec: seconds.into(),
        tv_nsec: 0,
    };
    if unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            path.as_ptr(),
            [time, time].as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == -1
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::essential;
    use std::path::Path;

    #[test]
    fn keeps_the_keyboard_data() {
        for path in [
            "System/Library/TextInput/TextInput_en.bundle/Unigrams-en_US.dat",
            "System/Library/TextInput/TextInput_zh.bundle",
            "System/Library/TextInput/TextInput_zh.bundle/TextInput_zh",
            "System/Library/TextInput/TextInput_zh.bundle/Keyboard-zh_Hans.plist",
            "System/Library/TextInput/TextInput_ja.bundle/Keyboard-ja.plist",
            "System/Library/TextInput/TextInput_ko.bundle/Unigrams-ko.dat",
            "System/Library/TextInput/TextInput_fr.bundle/Unigrams-fr.dat",
            "System/Library/TextInput/TextInput_emoji.bundle/Info.plist",
            "usr/share/mecabra",
            "usr/share/mecabra/common/reading-lookup.dat",
            "usr/share/mecabra/zh/Hans/sys.dic",
            "usr/share/mecabra/zh/Hant/sys.dic",
            "usr/share/mecabra/ja/sys.dic",
            "System/Library/LinguisticData/zh/lm.dat",
            "System/Library/PrivateFrameworks/CoreHandwriting.framework/Info.plist",
            "System/Library/PrivateFrameworks/CoreHandwriting.framework/TNG.config",
            "System/Library/PrivateFrameworks/CoreHandwriting.framework/CDModel-bin/RecognizerTest",
            "System/Library/PrivateFrameworks/CoreHandwriting.framework/hant-unicode/FTQTables.dat",
        ] {
            assert!(essential(Path::new(path)), "{path} was dropped");
        }
        for path in [
            "usr/share/tokenizer/ja/dicrc",
            "usr/share/tokenizer/zh/Hans/sys.dic",
            "usr/standalone",
        ] {
            assert!(!essential(Path::new(path)), "{path} was kept");
        }
    }
}
