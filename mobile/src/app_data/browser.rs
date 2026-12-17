//! Paths from the UI are relative to the guest. Picker paths are supplied only by
//! native code, never read from archives, filenames or guest preferences.
use super::*;
use std::ffi::CString;
use std::io::Read;

fn invalid() -> io::Error {
    io::Error::other("Invalid guest path")
}
fn missing() -> io::Error {
    io::Error::other("The selected item is no longer available")
}
fn conflict() -> io::Error {
    io::Error::other("That name is already in use. Choose another name or folder.")
}

fn relative(text: &str) -> io::Result<&Path> {
    if text.is_empty()
        || text.contains(['\\', '\0'])
        || text.split('/').any(|s| matches!(s, "" | "." | ".."))
        || text.split('/').count() > 64
    {
        return Err(invalid());
    }
    Ok(Path::new(text))
}

fn component(text: &str) -> io::Result<&str> {
    if relative(text)?.components().count() != 1 {
        return Err(invalid());
    }
    Ok(text)
}

fn resolve(mut root: File, path: &Path) -> io::Result<File> {
    for part in path.iter() {
        if !root.metadata()?.is_dir() {
            return Err(invalid());
        }
        let name = CString::new(part.as_bytes()).map_err(|_| invalid())?;
        root = open_child(root.as_raw_fd(), &name, true)?.ok_or_else(missing)?;
    }
    Ok(root)
}

fn entries(folder: File, snapshots: bool) -> io::Result<Vec<String>> {
    if !folder.metadata()?.is_dir() {
        return Err(invalid());
    }
    let fd = folder.as_raw_fd();
    let mut dir = Directory::open(folder)?;
    let mut rows = Vec::new();
    'entry: while let Some(name) = dir.next()? {
        let Ok(label) = name.to_str() else { continue };
        if component(label).is_err() || (!snapshots && label.starts_with(".portquarry-")) {
            continue;
        }
        let Some(child) = open_child(fd, name, false)? else {
            continue;
        };
        let meta = child.metadata()?;
        if !(meta.is_dir() || (!snapshots && meta.is_file())) {
            continue;
        }
        let size = if snapshots {
            let mut total = 0u64;
            for key in DATA_DIRECTORIES {
                let Some(data) = child_directory(child.as_raw_fd(), key, false)? else {
                    // A partial snapshot must not hide other restorable saves.
                    continue 'entry;
                };
                total = total.saturating_add(visit(data, Path::new(file_name(key)), None, false)?);
            }
            total
        } else if meta.is_dir() {
            0
        } else {
            meta.len()
        };
        let time = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        rows.push([
            if meta.is_dir() { "d" } else { "f" }.into(),
            label.to_owned(),
            size.to_string(),
            time.to_string(),
        ]);
    }
    rows.sort();
    if snapshots {
        rows.sort_by_key(|r| std::cmp::Reverse(r[3].parse::<u64>().unwrap_or_default()));
    }
    Ok(rows.into_iter().flatten().collect())
}

fn vacant(path: &Path) -> io::Result<()> {
    if metadata(path)?.is_some() {
        return Err(conflict());
    }
    Ok(())
}

fn copy_tree(mut source: File, target: &Path, depth: usize) -> io::Result<()> {
    if depth > 64 {
        return Err(invalid());
    }
    let meta = source.metadata()?;
    if meta.is_file() {
        let mut output = File::create_new(target)?;
        io::copy(&mut source, &mut output)?;
        output.sync_all()?;
    } else if meta.is_dir() {
        fs::create_dir(target)?;
        let fd = source.as_raw_fd();
        let mut dir = Directory::open(source)?;
        while let Some(name) = dir.next()? {
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let label = component(name.to_str().map_err(|_| invalid())?)?;
            let child = open_child(fd, name, true)?.ok_or_else(missing)?;
            copy_tree(child, &target.join(label), depth + 1)?;
        }
    } else {
        return Err(invalid());
    }
    Ok(())
}

// Materialize only regular files and directories, then publish whole top-level
// entries. No existing file or save folder is replaced during resource import.
fn unpack(source: File, folder: &Path) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(source).map_err(io::Error::other)?;
    if zip.is_empty() || zip.len() > 50000 {
        return Err(invalid());
    }
    let mut remaining = 4u64 << 30;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(io::Error::other)?;
        let name = file.name().map_err(io::Error::other)?;
        let path = folder.join(relative(name.strip_suffix('/').unwrap_or(&name))?);
        if file.is_symlink() || file.encrypted() {
            return Err(invalid());
        }
        if file.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        if file.size() > remaining {
            return Err(io::Error::other("Archive exceeds 4 GiB"));
        }
        fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
        let mut out = File::create_new(path)?;
        let expected = file.size();
        let copied = io::copy(&mut file.by_ref().take(expected + 1), &mut out)?;
        if copied != expected {
            return Err(invalid());
        }
        remaining -= copied;
    }
    Ok(())
}

fn publish(stage: &Path, folder: &Path) -> io::Result<()> {
    let mut names = Vec::new();
    for entry in fs::read_dir(stage)? {
        let name = entry?.file_name();
        vacant(&folder.join(&name))?;
        names.push(name);
    }
    let mut moved = Vec::new();
    for name in names {
        let target = folder.join(&name);
        if let Err(error) = vacant(&target).and_then(|_| fs::rename(stage.join(&name), target)) {
            for previous in moved.into_iter().rev() {
                fs::rename(folder.join(&previous), stage.join(&previous))?;
            }
            return Err(error);
        }
        moved.push(name);
    }
    Ok(())
}

fn snapshots(storage: &Path, id: &str, create: bool) -> io::Result<Option<PathBuf>> {
    let mut root = storage_root(storage)?;
    for name in ["Backups", application_data_name(id)?] {
        root.push(name);
        if !directory(&root)? {
            if !create {
                return Ok(None);
            }
            fs::create_dir(&root)?;
        }
    }
    Ok(Some(root))
}

fn backup(home: &Path, storage: &Path, id: &str, name: &str) -> io::Result<()> {
    let root = snapshots(storage, id, true)?.ok_or_else(missing)?;
    let target = root.join(component(name)?);
    vacant(&target)?;
    let stage = tempfile::tempdir_in(&root)?;
    let source = open_directory(home)?;
    for key in DATA_DIRECTORIES {
        let data = child_directory(source.as_raw_fd(), key, true)?.ok_or_else(missing)?;
        visit(data, Path::new(file_name(key)), Some(stage.path()), true)?;
    }
    vacant(&target)?;
    fs::rename(stage.path(), target)
}

fn editable(path: &Path, system: bool) -> io::Result<()> {
    if system {
        return if (path.starts_with("mobile/Media") && path.components().count() > 2)
            || (path.starts_with("tmp") && path.components().count() > 1)
        {
            Ok(())
        } else {
            Err(io::Error::other(
                "Only guest Media and tmp are writable here",
            ))
        };
    }
    if path.components().count() < 2
        || !(is_application_backup_path(path) || path.starts_with("tmp"))
        || matches!(
            path.to_str(),
            Some("Library/Preferences" | "Library/Caches")
        )
    {
        return Err(io::Error::other("This location belongs to the system"));
    }
    Ok(())
}

pub(crate) fn command(
    op: &str,
    volume: &Path,
    storage: &Path,
    id: &str,
    path: &str,
    other: &str,
) -> io::Result<Vec<String>> {
    // These names cannot be app identifiers. Only the native system browser
    // supplies its firmware directory in place of the app's backup storage.
    let system = id == "/data";
    if id == "/firmware" {
        if op != "list" {
            return Err(io::Error::other("Firmware is read-only"));
        }
        let rel = if path.is_empty() {
            Path::new("")
        } else {
            relative(path)?
        };
        return entries(resolve(open_directory(storage)?, rel)?, false);
    }
    if system
        && !matches!(
            op,
            "list" | "export" | "copy" | "move" | "delete" | "import" | "mkdir" | "unzip"
        )
    {
        return Err(invalid());
    }
    if op == "settings" {
        return Ok(portquarry_runtime::AppSettings::read(&existing_home(volume, id)?).fields());
    }
    if op == "configure" {
        return with_unmounted_data_volume(volume, |volume| {
            portquarry_runtime::AppSettings::parse(other)?.write(&existing_home(volume, id)?)?;
            Ok(Vec::new())
        });
    }
    if op == "backups" {
        return match snapshots(storage, id, false)? {
            Some(folder) => entries(open_directory(&folder)?, true),
            None => Ok(Vec::new()),
        };
    }
    if op == "list" || op == "export" {
        let root = if system {
            volume.canonicalize()?
        } else {
            existing_home(volume, id)?
        };
        let rel = if path.is_empty() {
            Path::new("")
        } else {
            relative(path)?
        };
        if system && op == "export" {
            editable(rel, true)?;
        }
        let source = resolve(open_directory(&root)?, rel)?;
        if op == "list" {
            return entries(source, false);
        }
        if rel.as_os_str().is_empty() || !source.metadata()?.is_file() {
            return Err(invalid());
        }
        copy_tree(source, Path::new(other), 0)?;
        return Ok(Vec::new());
    }
    with_unmounted_data_volume(volume, |volume| {
        let home = if system {
            volume.to_path_buf()
        } else {
            existing_home(volume, id)?
        };
        let root = open_directory(&home)?;
        let rel = relative(path)?;
        match op {
            "backup" => backup(&home, storage, id, path)?,
            "restore" => {
                let folder = snapshots(storage, id, false)?.ok_or_else(missing)?;
                let source = resolve(open_directory(&folder)?, Path::new(component(path)?))?;
                for key in DATA_DIRECTORIES {
                    child_directory(source.as_raw_fd(), key, true)?.ok_or_else(missing)?;
                }
                replace_data(&home, Some(&source))?;
            }
            "delete" => {
                editable(rel, system)?;
                let entry = resolve(root, rel)?.metadata()?;
                if entry.is_dir() {
                    fs::remove_dir_all(home.join(rel))?;
                } else if entry.is_file() {
                    fs::remove_file(home.join(rel))?;
                } else {
                    return Err(invalid());
                }
            }
            "copy" | "move" | "import" | "mkdir" | "unzip" => {
                if op == "unzip" {
                    editable(&rel.join("resource"), system)?;
                } else {
                    editable(rel, system)?;
                }
                let parent = if op == "unzip" {
                    rel
                } else {
                    rel.parent().ok_or_else(invalid)?
                };
                if !resolve(root.try_clone()?, parent)?.metadata()?.is_dir() {
                    return Err(invalid());
                }
                let target = home.join(rel);
                let folder = home.join(parent);
                if op != "unzip" {
                    vacant(&target)?;
                }
                if op == "mkdir" {
                    fs::create_dir(target)?;
                } else if op == "unzip" {
                    let stage = tempfile::tempdir_in(&home)?;
                    unpack(File::open(other)?, stage.path())?;
                    publish(stage.path(), &folder)?;
                } else {
                    let stage = tempfile::tempdir_in(&home)?;
                    let item = stage.path().join("item");
                    if op == "import" {
                        let input = OpenOptions::new()
                            .read(true)
                            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                            .open(other)?;
                        copy_tree(input, &item, 0)?;
                    } else {
                        let src = relative(other)?;
                        editable(src, system)?;
                        if rel.starts_with(src) {
                            return Err(invalid());
                        }
                        let input = resolve(root, src)?;
                        if op == "move" {
                            fs::rename(home.join(src), target)?;
                            return Ok(Vec::new());
                        }
                        copy_tree(input, &item, 0)?;
                    }
                    vacant(&target)?;
                    fs::rename(item, target)?;
                }
            }
            _ => return Err(invalid()),
        }
        Ok(Vec::new())
    })
}
