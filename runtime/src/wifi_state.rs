use std::cell::Cell;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct WifiState {
    path: Option<PathBuf>,
    powered: Cell<Option<bool>>,
}

impl WifiState {
    pub(crate) fn mount(volume: &Path) -> io::Result<Self> {
        let path = volume.join(".portquarry-wifi");
        let powered = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
        {
            Ok(file) if file.metadata()?.is_file() => {
                let mut saved = Vec::with_capacity(5);
                file.take(5).read_to_end(&mut saved)?;
                match saved.as_slice() {
                    b"on\n" => Some(true),
                    b"off\n" => Some(false),
                    _ => None,
                }
            }
            Ok(_) => None,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ELOOP) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            path: Some(path),
            powered: Cell::new(powered),
        })
    }

    pub(crate) fn powered(&self, default: bool) -> bool {
        self.powered.get().unwrap_or(default)
    }

    pub(crate) fn set_power(&self, powered: bool) -> io::Result<()> {
        if self.powered.get() == Some(powered) {
            return Ok(());
        }
        if let Some(path) = &self.path {
            let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            staged.write_all(if powered { b"on\n" } else { b"off\n" })?;
            staged.persist(path)?;
        }
        self.powered.set(Some(powered));
        Ok(())
    }
}

/// Seeds the network preferences of a new guest data volume with the one Wi-Fi service on `en0`,
/// which the iOS 6 Wi-Fi settings look up before they show the joined network. The firmware's
/// /Library/Preferences leads to /private/var/preferences, so the file lives on the data volume.
/// A guest's own preferences are left as they are.
pub(crate) fn seed_network_service(volume: &Path) -> io::Result<()> {
    let mut directory = volume.to_path_buf();
    for name in ["preferences", "SystemConfiguration"] {
        directory.push(name);
        match std::fs::create_dir(&directory) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !directory.symlink_metadata()?.is_dir() {
                    return Ok(()); // The guest put something else there.
                }
            }
            Err(error) => return Err(error),
        }
    }
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("preferences.plist"))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(error),
    };
    file.write_all(&network_service())
}

fn network_service() -> Vec<u8> {
    use plist::{Dictionary, Value};
    fn dictionary<const N: usize>(entries: [(&str, Value); N]) -> Value {
        Value::Dictionary(entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect::<Dictionary>())
    }
    fn string(text: &str) -> Value {
        Value::String(text.to_owned())
    }
    let service = "PortQuarry"; // The service the dynamic store names for en0.
    let link = dictionary([("__LINK__", Value::String(format!("/NetworkServices/{service}")))]);
    let interface = dictionary([
        ("DeviceName", string("en0")),
        ("Hardware", string("AirPort")),
        ("Type", string("Ethernet")),
    ]);
    let settings = dictionary([("Interface", interface), ("IPv4", dictionary([("ConfigMethod", string("DHCP"))]))]);
    let set = dictionary([("Network", dictionary([("Service", dictionary([(service, link)]))]))]);
    let preferences = dictionary([
        ("CurrentSet", Value::String(format!("/Sets/{service}"))),
        ("NetworkServices", dictionary([(service, settings)])),
        ("Sets", dictionary([(service, set)])),
    ]);
    let mut bytes = Vec::new();
    preferences.to_writer_binary(&mut bytes).expect("a plist in memory");
    bytes
}

#[cfg(test)]
mod tests {
    #[test]
    fn network_service_is_seeded_once() {
        let volume = tempfile::tempdir().unwrap();
        super::seed_network_service(volume.path()).unwrap();
        let path = volume.path().join("preferences/SystemConfiguration/preferences.plist");
        let seeded = plist::Value::from_file(&path).unwrap();
        let current = seeded.as_dictionary().unwrap().get("CurrentSet").unwrap().as_string().unwrap();
        assert_eq!(current, "/Sets/PortQuarry");
        std::fs::write(&path, b"guest").unwrap();
        super::seed_network_service(volume.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"guest");
    }
}
