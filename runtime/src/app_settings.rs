//! Compatibility settings belong to one installed guest, outside its exported saves.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{symlink, OpenOptionsExt};
use std::path::Path;

const SETTINGS: &str = ".portquarry-settings";
const GLOBAL: &str = ".GlobalPreferences.plist";
const DEVICE: &str = "../../../../Library/Preferences/.GlobalPreferences.plist";
const LOCAL: &str = "../../.portquarry-locale.plist";

#[derive(Clone, Default, Debug, PartialEq)]
pub struct AppSettings {
    pub language: String,
    pub region: String,
    pub touch: Option<bool>,
    pub disable_rio: bool,
}

fn regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Expected a settings file"));
    }
    Ok(file)
}

impl AppSettings {
    pub fn parse(input: &str) -> io::Result<Self> {
        let bad = || io::Error::other("Invalid application setting");
        let fields: Vec<_> = input.split('|').collect();
        let [lang, region, touch, rio] = fields.as_slice() else {
            return Err(bad());
        };
        if lang.len() > 20
            || !lang.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-')
            || (!region.is_empty()
                && (region.len() != 2 || !region.bytes().all(|b| b.is_ascii_uppercase())))
        {
            return Err(bad());
        }
        Ok(Self {
            language: lang.to_string(),
            region: region.to_string(),
            touch: match *touch {
                "" => None,
                "on" => Some(true),
                "off" => Some(false),
                _ => return Err(bad()),
            },
            disable_rio: match *rio {
                "" => false,
                "off" => true,
                _ => return Err(bad()),
            },
        })
    }

    pub fn fields(&self) -> Vec<String> {
        vec![
            self.language.clone(),
            self.region.clone(),
            match self.touch {
                None => "",
                Some(true) => "on",
                Some(false) => "off",
            }
            .into(),
            if self.disable_rio { "off" } else { "" }.into(),
        ]
    }

    pub fn read(home: &Path) -> Self {
        use std::io::Read;
        let mut text = String::new();
        regular(&home.join(SETTINGS))
            .and_then(|file| file.take(128).read_to_string(&mut text))
            .ok()
            .and_then(|_| Self::parse(&text).ok())
            .unwrap_or_default()
    }

    pub fn write(&self, home: &Path) -> io::Result<()> {
        let mut out = tempfile::NamedTempFile::new_in(home)?;
        out.write_all(self.fields().join("|").as_bytes())?;
        out.persist(home.join(SETTINGS))?;
        Ok(())
    }

    pub(crate) fn prepare(&self, volume: &Path, home: &Path) -> io::Result<()> {
        let active = !self.language.is_empty() || !self.region.is_empty();
        let prefs = home.join("Library/Preferences");
        let link = prefs.join(GLOBAL);
        if !active && fs::read_link(&link).ok().as_deref() != Some(Path::new(LOCAL)) {
            return Ok(());
        }
        if prefs.canonicalize()? != prefs {
            return Err(io::Error::other("Invalid app preferences directory"));
        }
        let stage = tempfile::tempdir_in(home)?;
        if active {
            let device = volume.join("mobile/Library/Preferences").join(GLOBAL);
            let mut dict = device
                .canonicalize()
                .ok()
                .filter(|p| p.starts_with(volume))
                .and_then(|p| regular(&p).ok())
                .and_then(|f| plist::Value::from_reader(f).ok())
                .and_then(plist::Value::into_dictionary)
                .unwrap_or_default();
            if !self.language.is_empty() {
                let mut values = vec![plist::Value::String(self.language.clone())];
                if self.language != "en" {
                    values.push("en".into());
                }
                dict.insert("AppleLanguages".into(), plist::Value::Array(values));
            }
            if !self.region.is_empty() {
                let lang = dict
                    .get("AppleLanguages")
                    .and_then(plist::Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(plist::Value::as_string)
                    .unwrap_or("en")
                    .replace('-', "_");
                dict.insert(
                    "AppleLocale".into(),
                    format!("{}_{}", lang, self.region).into(),
                );
            }
            let file = stage.path().join("preferences");
            plist::Value::Dictionary(dict)
                .to_file_binary(&file)
                .map_err(io::Error::other)?;
            fs::rename(file, home.join(".portquarry-locale.plist"))?;
        }
        let target = stage.path().join("link");
        symlink(if active { LOCAL } else { DEVICE }, &target)?;
        fs::rename(target, link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overrides_survive_restart_and_reset_follows_device() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let volume = tmp.path().canonicalize()?;
        let source = volume.join("mobile/Library/Preferences");
        fs::create_dir_all(&source)?;
        let mut global = plist::Dictionary::new();
        global.insert("AppleLocale".into(), "en_US".into());
        plist::Value::Dictionary(global)
            .to_file_binary(source.join(GLOBAL))
            .unwrap();
        let a = volume.join("mobile/Applications/a");
        let b = volume.join("mobile/Applications/b");
        for home in [&a, &b] {
            fs::create_dir_all(home.join("Library/Preferences"))?;
            crate::prepare_application_data_library(&home.join("Library"))?;
        }
        let settings = AppSettings::parse("fr|CA|on|off")?;
        settings.write(&a)?;
        assert_eq!(AppSettings::read(&a), settings);
        assert_eq!(AppSettings::read(&b), AppSettings::default());
        let locale = |home: &Path| {
            plist::Value::from_file(home.join("Library/Preferences").join(GLOBAL))
                .unwrap()
                .into_dictionary()
                .unwrap()
        };
        settings.prepare(&volume, &a)?;
        assert_eq!(locale(&a)["AppleLocale"].as_string(), Some("fr_CA"));
        assert_eq!(locale(&b)["AppleLocale"].as_string(), Some("en_US"));
        AppSettings::default().write(&a)?;
        AppSettings::read(&a).prepare(&volume, &a)?;
        assert_eq!(locale(&a)["AppleLocale"].as_string(), Some("en_US"));
        assert!(AppSettings::parse("../bad|CA||").is_err());
        Ok(())
    }
}
