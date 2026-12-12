//! A keychain for the items an app keeps itself: SecItemAdd, SecItemCopyMatching, SecItemUpdate
//! and SecItemDelete, which Security.framework sends to securityd as property lists.
//!
//! Games keep device identifiers, purchase records and account tokens there, and some stop when
//! writing fails. Each imported app has a keychain of its own, saved as a property list in its
//! container, so it goes when the app is removed. Items are not encrypted and access groups are
//! not checked: one app is the only reader of its file. Other programs get a keychain that lasts
//! as long as they run.

use plist::{Dictionary, Value};
use std::io::Cursor;
use std::path::PathBuf;

const ERR_SEC_PARAM: i32 = -50;
const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// What makes two items of a class the same item.
const GENERIC_KEY: &[&str] = &["acct", "svce", "agrp"];
const INTERNET_KEY: &[&str] = &["acct", "sdmn", "srvr", "ptcl", "atyp", "port", "path", "agrp"];

#[derive(Default)]
pub(crate) struct Keychain {
    items: Vec<Dictionary>,
    file: Option<PathBuf>,
}

impl Keychain {
    /// Keeps the items in `file` from now on, starting with those already in it.
    pub(crate) fn keep_in(&mut self, file: PathBuf) {
        self.items = Value::from_file(&file)
            .ok()
            .and_then(Value::into_array)
            .map(|items| items.into_iter().filter_map(Value::into_dictionary).collect())
            .unwrap_or_default();
        self.file = Some(file);
    }

    fn save(&self) {
        if let Some(file) = &self.file {
            let items = Value::Array(self.items.iter().cloned().map(Value::Dictionary).collect());
            // A keychain that cannot be saved still serves the app until it quits.
            let _ = items.to_file_binary(file);
        }
    }

    /// Answers securityd operation 0 to 3 with the request's property list. `Ok(None)` is
    /// success without a result.
    pub(crate) fn request(&mut self, operation: u32, data: &[u8]) -> Result<Option<Value>, i32> {
        let input = Value::from_reader(Cursor::new(data)).map_err(|_| ERR_SEC_PARAM)?;
        match operation {
            0 => self.add(input.into_dictionary().ok_or(ERR_SEC_PARAM)?),
            1 => self.copy(input.as_dictionary().ok_or(ERR_SEC_PARAM)?),
            2 => {
                let [query, changes] = input.as_array().map(Vec::as_slice).ok_or(ERR_SEC_PARAM)? else {
                    return Err(ERR_SEC_PARAM);
                };
                let query = query.as_dictionary().ok_or(ERR_SEC_PARAM)?;
                let changes = changes.as_dictionary().ok_or(ERR_SEC_PARAM)?;
                self.update(query, changes)
            }
            3 => self.delete(input.as_dictionary().ok_or(ERR_SEC_PARAM)?),
            _ => Err(ERR_SEC_PARAM),
        }
    }

    fn add(&mut self, mut item: Dictionary) -> Result<Option<Value>, i32> {
        let wanted = wanted(&item);
        item.retain(|key, _| stored(key));
        let key = identity(&item);
        if self.items.iter().any(|other| identity(other) == key) {
            return Err(ERR_SEC_DUPLICATE_ITEM);
        }
        let result = result(&item, wanted);
        self.items.push(item);
        self.save();
        Ok(result)
    }

    fn copy(&self, query: &Dictionary) -> Result<Option<Value>, i32> {
        let wanted = wanted(query);
        let mut found = self.items.iter().filter(|item| matches(item, query));
        let all = match query.get("m_Limit") {
            Some(Value::String(limit)) => limit == "m_LimitAll",
            Some(Value::Integer(limit)) => limit.as_signed() != Some(1),
            _ => false,
        };
        if all {
            let results: Vec<_> = found.filter_map(|item| result(item, wanted)).collect();
            if results.is_empty() {
                // Nothing matched, or nothing was asked to be returned.
                return if self.items.iter().any(|item| matches(item, query)) { Ok(None) } else { Err(ERR_SEC_ITEM_NOT_FOUND) };
            }
            return Ok(Some(Value::Array(results)));
        }
        found.next().map(|item| result(item, wanted)).ok_or(ERR_SEC_ITEM_NOT_FOUND)
    }

    fn update(&mut self, query: &Dictionary, changes: &Dictionary) -> Result<Option<Value>, i32> {
        let mut any = false;
        for item in self.items.iter_mut().filter(|item| matches(item, query)) {
            any = true;
            for (key, value) in changes.iter().filter(|(key, _)| stored(key)) {
                item.insert(key.clone(), value.clone());
            }
        }
        if !any {
            return Err(ERR_SEC_ITEM_NOT_FOUND);
        }
        self.save();
        Ok(None)
    }

    fn delete(&mut self, query: &Dictionary) -> Result<Option<Value>, i32> {
        let before = self.items.len();
        self.items.retain(|item| !matches(item, query));
        if self.items.len() == before {
            return Err(ERR_SEC_ITEM_NOT_FOUND);
        }
        self.save();
        Ok(None)
    }
}

/// Whether a key of a request is part of the item: not a return (`r_`), match (`m_`) or use
/// (`u_`) option.
fn stored(key: &str) -> bool {
    !["r_", "m_", "u_"].iter().any(|prefix| key.starts_with(prefix))
}

fn identity(item: &Dictionary) -> Vec<Option<&Value>> {
    let class = item.get("class");
    let keys = if class.and_then(Value::as_string) == Some("inet") { INTERNET_KEY } else { GENERIC_KEY };
    std::iter::once(class).chain(keys.iter().map(|key| item.get(key))).collect()
}

/// Whether the item has every attribute the query names. The value is never searched for.
fn matches(item: &Dictionary, query: &Dictionary) -> bool {
    query
        .iter()
        .filter(|(key, _)| stored(key) && *key != "v_Data")
        .all(|(key, value)| item.get(key) == Some(value))
}

/// Whether the request asks for the data and for the attributes.
fn wanted(request: &Dictionary) -> (bool, bool) {
    let on = |key: &str| request.get(key).and_then(Value::as_boolean).unwrap_or(false);
    (on("r_Data"), on("r_Attributes"))
}

fn result(item: &Dictionary, (data, attributes): (bool, bool)) -> Option<Value> {
    match (data, attributes) {
        (true, false) => item.get("v_Data").cloned(),
        (true, true) => Some(Value::Dictionary(item.clone())),
        (false, true) => {
            let mut item = item.clone();
            item.remove("v_Data");
            Some(Value::Dictionary(item))
        }
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(entries: &[(&str, Value)]) -> Vec<u8> {
        let dictionary: Dictionary = entries.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect();
        let mut bytes = Vec::new();
        Value::Dictionary(dictionary).to_writer_binary(&mut bytes).unwrap();
        bytes
    }

    fn account(name: &str) -> Vec<(&'static str, Value)> {
        vec![("class", "genp".into()), ("svce", "game".into()), ("acct", name.into())]
    }

    #[test]
    fn adds_finds_updates_and_deletes_an_item() {
        let mut keychain = Keychain::default();
        let mut item = account("player");
        item.push(("v_Data", Value::Data(b"one".to_vec())));
        assert_eq!(keychain.request(0, &list(&item)), Ok(None));
        assert_eq!(keychain.request(0, &list(&item)), Err(ERR_SEC_DUPLICATE_ITEM));

        let mut query = account("player");
        query.push(("r_Data", true.into()));
        assert_eq!(keychain.request(1, &list(&query)), Ok(Some(Value::Data(b"one".to_vec()))));
        assert_eq!(keychain.request(1, &list(&account("other"))), Err(ERR_SEC_ITEM_NOT_FOUND));

        let mut update = Vec::new();
        let pair = Value::Array(vec![
            Value::Dictionary(account("player").into_iter().map(|(key, value)| (key.to_owned(), value)).collect()),
            Value::Dictionary([("v_Data".to_owned(), Value::Data(b"two".to_vec()))].into_iter().collect()),
        ]);
        pair.to_writer_binary(&mut update).unwrap();
        assert_eq!(keychain.request(2, &update), Ok(None));
        assert_eq!(keychain.request(1, &list(&query)), Ok(Some(Value::Data(b"two".to_vec()))));

        assert_eq!(keychain.request(3, &list(&account("player"))), Ok(None));
        assert_eq!(keychain.request(3, &list(&account("player"))), Err(ERR_SEC_ITEM_NOT_FOUND));
    }

    #[test]
    fn returns_attributes_and_all_matches() {
        let mut keychain = Keychain::default();
        for name in ["a", "b"] {
            let mut item = account(name);
            item.push(("v_Data", Value::Data(name.as_bytes().to_vec())));
            keychain.request(0, &list(&item)).unwrap();
        }
        let query = [
            ("class", Value::from("genp")),
            ("svce", "game".into()),
            ("r_Attributes", true.into()),
            ("m_Limit", "m_LimitAll".into()),
        ];
        let found = keychain.request(1, &list(&query)).unwrap().unwrap();
        let found = found.as_array().unwrap();
        assert_eq!(found.len(), 2);
        assert!(found[0].as_dictionary().unwrap().get("v_Data").is_none());
        assert_eq!(found[1].as_dictionary().unwrap().get("acct"), Some(&Value::from("b")));
    }

    #[test]
    fn keeps_items_in_its_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("keychain.plist");
        let mut keychain = Keychain::default();
        keychain.keep_in(file.clone());
        keychain.request(0, &list(&account("saved"))).unwrap();
        let mut again = Keychain::default();
        again.keep_in(file);
        let mut query = account("saved");
        query.push(("r_Attributes", true.into()));
        assert!(again.request(1, &list(&query)).unwrap().is_some());
    }
}
