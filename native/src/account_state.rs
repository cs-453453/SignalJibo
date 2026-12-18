// SPDX-License-Identifier: AGPL-3.0-only
//! Private, atomic storage for account registration. Pending data is retained if
//! the server's outcome is unknown so a retry cannot silently duplicate a device.
use std::{fs::{self, File, OpenOptions}, io::{Read, Write}, os::unix::fs::{OpenOptionsExt, PermissionsExt}, path::{Path, PathBuf}};
use serde_json::Value;

pub struct AccountState { directory: PathBuf }

impl AccountState {
    pub fn open(directory: &Path) -> Result<Self, &'static str> {
        if !directory.is_absolute() { return Err("Account data path must be absolute"); }
        fs::create_dir_all(directory).map_err(|_| "Could not create private account directory")?;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).map_err(|_| "Could not protect account directory")?;
        Ok(Self { directory: directory.to_owned() })
    }
    fn pending(&self) -> PathBuf { self.directory.join("pending-account.json") }
    fn linked(&self) -> PathBuf { self.directory.join("linked-account.json") }
    pub fn status(&self) -> &'static str {
        if self.linked().exists() { "linked" } else if self.pending().exists() { "pending" } else { "unlinked" }
    }
    fn sync_directory(&self) -> Result<(), &'static str> {
        File::open(&self.directory).and_then(|dir| dir.sync_all()).map_err(|_| "Could not sync account directory")
    }
    fn write_new(&self, path: &Path, value: &Value) -> Result<(), &'static str> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|_| "Account state already exists or cannot be written")?;
        serde_json::to_writer(&mut file, value).map_err(|_| "Could not save account")?;
        file.write_all(b"\n").and_then(|_| file.sync_all()).map_err(|_| "Could not sync account")?;
        self.sync_directory()
    }
    pub fn begin(&self, value: &Value) -> Result<(), &'static str> {
        if self.status() != "unlinked" { return Err("Existing registration requires review"); }
        self.write_new(&self.pending(), value)
    }
    pub fn complete(&self, value: &Value) -> Result<(), &'static str> {
        if self.status() != "pending" { return Err("No pending registration"); }
        let path = self.directory.join("linked-account.tmp");
        self.write_new(&path, value)?;
        fs::rename(&path, self.linked()).map_err(|_| "Could not finalize linked account")?;
        self.sync_directory()?;
        fs::remove_file(self.pending()).map_err(|_| "Could not remove pending registration")?;
        self.sync_directory()
    }
    pub fn take_attachment(&self,name:&str,max:usize)->Result<Vec<u8>,&'static str>{
        if !name.starts_with("attachment-out-") || name.len()!=47 || !name[15..].bytes().all(|b|b.is_ascii_hexdigit()) {
            return Err("Invalid attachment file");
        }
        let path=self.directory.join(name);
        let metadata=fs::symlink_metadata(&path).map_err(|_| "Attachment file missing")?;
        if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max as u64 {return Err("Attachment is empty or too large");}
        let mut data=Vec::new();
        let result=File::open(&path).and_then(|file|file.take(max as u64+1).read_to_end(&mut data));
        let _=fs::remove_file(&path);
        result.map_err(|_| "Could not read attachment")?;
        if data.len()>max{return Err("Attachment is too large");}
        Ok(data)
    }
    pub fn write_attachment(&self,data:&[u8])->Result<String,&'static str>{
        let name=format!("attachment-view-{}", format_args!("{:032x}",rand::random::<u128>()));
        let path=self.directory.join(&name);
        let mut file=OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(|_| "Could not save attachment")?;
        if file.write_all(data).is_err(){let _=fs::remove_file(path);return Err("Could not save attachment");}
        Ok(name)
    }
    pub fn lock_chat(&self) -> Result<File, &'static str> {
        let file = OpenOptions::new().read(true).write(true).create(true).mode(0o600)
            .open(self.directory.join("chat.lock")).map_err(|_| "Could not open chat lock")?;
        file.try_lock().map_err(|_| "Another Signal connection is already running")?;
        Ok(file)
    }
    pub fn load_linked(&self) -> Result<Value, &'static str> {
        serde_json::from_reader(File::open(self.linked()).map_err(|_| "Account is not linked")?).map_err(|_| "Invalid account file")
    }
    pub fn load_chat<T: serde::de::DeserializeOwned>(&self) -> Result<Option<T>, &'static str> {
        match File::open(self.directory.join("chat-state.json")) {
            Ok(file) => serde_json::from_reader(file).map(Some).map_err(|_| "Invalid chat state"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("Could not open chat state"),
        }
    }
    pub fn save_chat<T: serde::Serialize>(&self, value: &T) -> Result<(), &'static str> {
        let path = self.directory.join("chat-state.tmp");
        let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path).map_err(|_| "Could not save chat state")?;
        serde_json::to_writer(&mut file, value).map_err(|_| "Could not serialize chat state")?;
        file.write_all(b"\n").and_then(|_| file.sync_all()).map_err(|_| "Could not sync chat state")?;
        fs::rename(&path, self.directory.join("chat-state.json")).map_err(|_| "Could not finalize chat state")?;
        self.sync_directory()
    }
    // A definite rejection means the server did not register this request. The
    // caller must retain the file for timeouts and uncertain responses.
    pub fn rejected(&self) -> Result<(), &'static str> {
        if self.status() == "pending" {
            fs::remove_file(self.pending()).map_err(|_| "Could not remove rejected registration")?;
            self.sync_directory()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn chat_lock_prevents_parallel_ratchet_writers() {
        let directory = tempfile::tempdir().unwrap();
        let store = AccountState::open(directory.path()).unwrap();
        let lock = store.lock_chat().unwrap();
        assert!(store.lock_chat().is_err());
        drop(lock);
        assert!(store.lock_chat().is_ok());
    }
    #[test]
    fn pending_and_linked_registration_are_durable_and_private() {
        let directory = tempfile::tempdir().unwrap();
        let store = AccountState::open(directory.path()).unwrap();
        assert_eq!(store.status(), "unlinked");
        store.begin(&json!({"secret":"test"})).unwrap();
        assert_eq!(store.status(), "pending");
        assert!(store.begin(&json!({"secret":"other"})).is_err());
        assert_eq!(fs::metadata(store.pending()).unwrap().permissions().mode() & 0o777, 0o600);
        store.complete(&json!({"secret":"test","deviceId":4})).unwrap();
        assert_eq!(store.status(), "linked");
        assert!(!store.pending().exists());
        assert_eq!(fs::metadata(store.linked()).unwrap().permissions().mode() & 0o777, 0o600);
    }
    #[test]
    fn definite_rejection_clears_pending_registration() {
        let directory = tempfile::tempdir().unwrap();
        let store = AccountState::open(directory.path()).unwrap();
        store.begin(&json!({"secret":"test"})).unwrap();
        store.rejected().unwrap();
        assert_eq!(store.status(), "unlinked");
    }
}
