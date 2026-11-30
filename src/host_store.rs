//! Saved SSH profiles and their login secret live in the OS credential store:
//! Windows Credential Manager or, on Linux, the Secret Service keyring.
//! No plaintext credentials or extra runtime are required.
use anyhow::{Context, Result, bail};
use zeroize::Zeroizing;
use crate::model::{Host, HostForm};

pub fn address_key(address: &str) -> String {
    let address = address.trim();
    let address = address.strip_prefix('[').and_then(|a| a.strip_suffix(']')).unwrap_or(address);
    match address.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.to_string(),
        Ok(std::net::IpAddr::V6(ip)) => ip.to_ipv4_mapped().map(|ip| ip.to_string()).unwrap_or_else(|| ip.to_string()),
        Err(_) => address.trim_end_matches('.').to_lowercase(),
    }
}

pub struct Login {
    pub host: Host,
    pub key_path: String,
    pub secret: Zeroizing<String>,
}

#[cfg(windows)]
const PREFIX: &str = "AwanHostManager/ssh/v1/";
#[cfg(windows)]
const LEGACY_PREFIX: &str = "AwanHostRemote/ssh/v1/";
#[cfg(any(windows, target_os = "linux"))]
const MAX_BLOB: usize = 2560;

#[cfg(any(windows, target_os = "linux"))]
fn encode(host: &Host, key_path: &str, secret: &str) -> Result<Zeroizing<Vec<u8>>> {
    use crate::i18n::tr;
    let mut bytes = Zeroizing::new(b"AHSSH01\n".to_vec());
    let port = host.port.to_string();
    for field in [host.name.as_str(), host.address.as_str(), &port, host.user.as_str(),
        if host.key_auth { "key" } else { "password" }, key_path, secret] {
        if field.len() > MAX_BLOB || field.contains('\0') { bail!("{}", tr("Profile or credentials are too long or contain NUL.", "Profil atau kredensial terlalu panjang / berisi NUL.")); }
        bytes.extend_from_slice(&(field.len() as u32).to_le_bytes());
        bytes.extend_from_slice(field.as_bytes());
    }
    if bytes.len() > MAX_BLOB { bail!("{}", tr("Profile and login exceed the credential store limit (2,560 bytes). SSH can still be used without saving the login.", "Profil dan login melebihi batas penyimpanan kredensial (2.560 byte). SSH tetap dapat dipakai tanpa menyimpan login.")); }
    Ok(bytes)
}

#[cfg(any(windows, target_os = "linux"))]
fn decode(bytes: &[u8]) -> Result<Login> {
    use crate::i18n::tr;
    if bytes.len() > MAX_BLOB || !bytes.starts_with(b"AHSSH01\n") { bail!("{}", tr("Unrecognized saved profile format.", "Format profil tersimpan tidak dikenal.")); }
    let mut offset = 8;
    let mut fields = Zeroizing::new(Vec::<String>::new());
    for _ in 0..7 {
        let length_bytes: [u8; 4] = bytes.get(offset..offset+4).context(tr("Incomplete profile", "Profil tidak lengkap"))?.try_into()?;
        let length = u32::from_le_bytes(length_bytes) as usize;
        offset += 4;
        if length > MAX_BLOB { bail!("{}", tr("Invalid profile field size.", "Ukuran kolom profil tidak valid.")); }
        fields.push(std::str::from_utf8(bytes.get(offset..offset+length).context(tr("Incomplete profile", "Profil tidak lengkap"))?)?.into());
        offset += length;
    }
    if offset != bytes.len() || !["key", "password"].contains(&fields[4].as_str()) { bail!("{}", tr("Invalid profile.", "Profil tidak valid.")); }
    let mut host = HostForm {
        name: fields[0].clone(), address: fields[1].clone(), port: fields[2].clone(), user: fields[3].clone(),
        key_auth: fields[4] == "key",
    }.host().map_err(anyhow::Error::msg)?;
    host.saved = true;
    Ok(Login { host, key_path: fields[5].clone(), secret: Zeroizing::new(fields[6].clone()) })
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{ffi::c_void, ptr};
    use zeroize::Zeroize;

    // Layout and signatures match wincred.h. These buffers are owned by Windows
    // until CredFree; the only unsafe code is this small FFI boundary.
    #[repr(C)]
    struct Credential {
        flags: u32, kind: u32, target: *mut u16, comment: *mut u16,
        written: [u32; 2], blob_size: u32, blob: *mut u8,
        persist: u32, attribute_count: u32, attributes: *mut c_void,
        alias: *mut u16, username: *mut u16,
    }
    #[link(name = "Advapi32")]
    unsafe extern "system" {
        fn CredWriteW(credential: *const Credential, flags: u32) -> i32;
        fn CredReadW(target: *const u16, kind: u32, flags: u32, credential: *mut *mut Credential) -> i32;
        fn CredDeleteW(target: *const u16, kind: u32, flags: u32) -> i32;
        fn CredEnumerateW(filter: *const u16, flags: u32, count: *mut u32, credentials: *mut *mut *mut Credential) -> i32;
        fn CredFree(buffer: *mut c_void);
    }

    fn wide(value: &str) -> Result<Vec<u16>> {
        if value.contains('\0') { bail!("{}", crate::i18n::tr("Profile name contains NUL.", "Nama profil berisi NUL.")); }
        Ok(value.encode_utf16().chain(std::iter::once(0)).collect())
    }
    fn target(address: &str) -> String { format!("{PREFIX}{}", address_key(address)) }

    unsafe fn wipe(credential: *mut Credential) {
        if !credential.is_null() {
            let value = unsafe { &mut *credential };
            if !value.blob.is_null() && value.blob_size as usize <= MAX_BLOB {
                unsafe { std::slice::from_raw_parts_mut(value.blob, value.blob_size as usize) }.zeroize();
            }
        }
    }
    struct One(*mut Credential);
    impl Drop for One {
        fn drop(&mut self) { unsafe { wipe(self.0); CredFree(self.0.cast()); } }
    }
    struct Many { pointer: *mut *mut Credential, count: usize }
    impl Drop for Many {
        fn drop(&mut self) {
            unsafe {
                if !self.pointer.is_null() {
                    for index in 0..self.count { wipe(*self.pointer.add(index)); }
                    CredFree(self.pointer.cast());
                }
            }
        }
    }
    unsafe fn read_entry(pointer: *mut Credential) -> Result<Login> {
        use crate::i18n::tr;
        if pointer.is_null() { bail!("{}", tr("Credential Manager returned an empty entry.", "Credential Manager mengembalikan entri kosong.")); }
        let entry = unsafe { &*pointer };
        if entry.kind != 1 || entry.blob.is_null() || entry.blob_size as usize > MAX_BLOB || entry.target.is_null() { bail!("{}", tr("Invalid credential entry.", "Entri credential tidak valid.")); }
        let login = decode(unsafe { std::slice::from_raw_parts(entry.blob, entry.blob_size as usize) })?;
        let mut length = 0;
        while length < 32767 && unsafe { *entry.target.add(length) } != 0 { length += 1; }
        if length == 32767 { bail!("{}", tr("Credential target is too long.", "Target credential terlalu panjang.")); }
        let name = String::from_utf16(unsafe { std::slice::from_raw_parts(entry.target, length) })?;
        let expected = target(&login.host.address).to_lowercase();
        let legacy_expected = format!("{LEGACY_PREFIX}{}", address_key(&login.host.address)).to_lowercase();
        let name_lower = name.to_lowercase();
        if name_lower != expected && name_lower != legacy_expected {
            bail!("{}", tr("Profile IP does not match the credential target.", "IP profil tidak cocok dengan target credential."));
        }
        Ok(login)
    }

    pub fn save(host: &Host, key_path: &str, secret: &str) -> Result<()> {
        let mut bytes = encode(host, key_path, secret)?;
        let mut name = wide(&target(&host.address))?;
        let entry = Credential {
            flags: 0, kind: 1, target: name.as_mut_ptr(), comment: ptr::null_mut(), written: [0; 2],
            blob_size: bytes.len() as u32, blob: bytes.as_mut_ptr(), persist: 2,
            attribute_count: 0, attributes: ptr::null_mut(), alias: ptr::null_mut(), username: ptr::null_mut(),
        };
        if unsafe { CredWriteW(&entry, 0) } == 0 {
            return Err(std::io::Error::last_os_error()).context(crate::i18n::tr(
                "Login succeeded, but saving the profile to Windows Credential Manager failed",
                "Login berhasil, tetapi profil gagal disimpan ke Windows Credential Manager",
            ));
        }
        Ok(())
    }
    pub fn read(address: &str) -> Result<Login> {
        let name = wide(&target(address))?;
        let mut pointer = ptr::null_mut();
        if unsafe { CredReadW(name.as_ptr(), 1, 0, &mut pointer) } == 0 {
            let legacy_name = wide(&format!("{LEGACY_PREFIX}{}", address_key(address)))?;
            if unsafe { CredReadW(legacy_name.as_ptr(), 1, 0, &mut pointer) } == 0 {
                return Err(std::io::Error::last_os_error()).context(crate::i18n::tr(
                    "Unable to read saved login; use manual login",
                    "Login tersimpan tidak dapat dibaca; gunakan login manual",
                ));
            }
        }
        let guard = One(pointer);
        unsafe { read_entry(guard.0) }
    }
    pub fn list() -> Result<(Vec<Host>, usize)> {
        let mut hosts = Vec::new();
        let mut skipped = 0;
        for prefix in [PREFIX, LEGACY_PREFIX] {
            let filter = wide(&format!("{prefix}*"))?;
            let mut count = 0;
            let mut pointer = ptr::null_mut();
            if unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut pointer) } == 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() == Some(1168) { continue; }
                return Err(error).context(crate::i18n::tr("Unable to read saved SSH profiles", "Daftar SSH tersimpan tidak dapat dibaca"));
            }
            let guard = Many { pointer, count: count as usize };
            if guard.count > 1000 || (guard.count > 0 && guard.pointer.is_null()) { bail!("{}", crate::i18n::tr("Invalid credential list or exceeds 1,000 profiles.", "Daftar credential tidak valid atau melebihi 1.000 profil.")); }
            for index in 0..guard.count {
                match unsafe { read_entry(*guard.pointer.add(index)) } {
                    Ok(login) => hosts.push(login.host),
                    Err(_) => skipped += 1,
                }
            }
        }
        hosts.sort_by(|a, b| a.address.cmp(&b.address));
        hosts.dedup_by(|a, b| a.address == b.address);
        Ok((hosts, skipped))
    }
    pub fn delete(address: &str) -> Result<()> {
        let name = wide(&target(address))?;
        let legacy_name = wide(&format!("{LEGACY_PREFIX}{}", address_key(address)))?;
        let _ = unsafe { CredDeleteW(name.as_ptr(), 1, 0) };
        let _ = unsafe { CredDeleteW(legacy_name.as_ptr(), 1, 0) };
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod platform {
    //! freedesktop Secret Service (GNOME Keyring / KWallet). One item per
    //! normalized address, found by attributes; the item secret holds the same
    //! encoded profile + login blob as on Windows. No plaintext fallback: if no
    //! keyring is running, saving fails and manual login still works.
    use super::*;
    use std::collections::HashMap;
    use secret_service::{EncryptionType, blocking::{Item, SecretService}};

    const APP: &str = "awan-host-manager";
    const LEGACY_APP: &str = "awan-host-remote";
    const KIND: &str = "ssh-v1";

    fn connect<'a>() -> Result<SecretService<'a>> {
        SecretService::connect(EncryptionType::Dh)
            .context(crate::i18n::tr(
                "Desktop keyring (Secret Service: GNOME Keyring/KWallet) is unavailable; use manual login",
                "Keyring desktop (Secret Service: GNOME Keyring/KWallet) tidak tersedia; gunakan login manual",
            ))
    }
    fn search<'a>(service: &'a SecretService, address: Option<&str>) -> Result<Vec<Item<'a>>> {
        let key = address.map(address_key);
        let mut items = Vec::new();
        for app in [APP, LEGACY_APP] {
            let mut query = HashMap::from([("application", app), ("kind", KIND)]);
            if let Some(key) = key.as_deref() { query.insert("address", key); }
            if let Ok(found) = service.search_items(query) {
                for item in &found.locked {
                    let _ = item.unlock();
                }
                items.extend(found.unlocked);
                items.extend(found.locked);
            }
            if address.is_some() && !items.is_empty() {
                break;
            }
        }
        Ok(items)
    }
    fn read_item(item: &Item) -> Result<Login> {
        use crate::i18n::tr;
        let secret = Zeroizing::new(item.get_secret().context(tr("Unable to read saved login; use manual login", "Login tersimpan tidak dapat dibaca; gunakan login manual"))?);
        let login = decode(&secret)?;
        let attributes = item.get_attributes().context(tr("Unable to read keyring attributes", "Atribut keyring tidak dapat dibaca"))?;
        if attributes.get("address").map(String::as_str) != Some(address_key(&login.host.address).as_str()) {
            bail!("{}", tr("Profile IP does not match keyring attributes.", "IP profil tidak cocok dengan atribut keyring."));
        }
        Ok(login)
    }

    pub fn save(host: &Host, key_path: &str, secret: &str) -> Result<()> {
        use crate::i18n::tr;
        let bytes = encode(host, key_path, secret)?;
        let service = connect()?;
        let collection = service.get_default_collection().context(tr("Login succeeded, but the default keyring is unavailable", "Login berhasil, tetapi keyring default tidak tersedia"))?;
        if collection.is_locked().context(tr("Unable to read keyring status", "Status keyring tidak dapat dibaca"))? {
            collection.unlock().context(tr("Login succeeded, but the keyring is locked so the profile was not saved", "Login berhasil, tetapi keyring terkunci sehingga profil tidak disimpan"))?;
        }
        let key = address_key(&host.address);
        let attributes = HashMap::from([("application", APP), ("kind", KIND), ("address", key.as_str())]);
        // replace = true: one item per address, overwritten only after a successful login.
        collection.create_item(&format!("Awan Host Manager SSH: {key}"), attributes, &bytes, true, "application/octet-stream")
            .context(tr("Login succeeded, but saving the profile to the keyring failed", "Login berhasil, tetapi profil gagal disimpan ke keyring"))?;
        Ok(())
    }
    pub fn read(address: &str) -> Result<Login> {
        let service = connect()?;
        let items = search(&service, Some(address))?;
        read_item(items.first().context(crate::i18n::tr("Saved login not found; use manual login", "Login tersimpan tidak ditemukan; gunakan login manual"))?)
    }
    pub fn list() -> Result<(Vec<Host>, usize)> {
        let service = connect()?;
        let items = search(&service, None)?;
        if items.len() > 1000 { bail!("{}", crate::i18n::tr("Keyring list exceeds 1,000 profiles.", "Daftar keyring melebihi 1.000 profil.")); }
        let mut hosts = Vec::new();
        let mut skipped = 0;
        for item in &items {
            match read_item(item) {
                Ok(login) => hosts.push(login.host),
                Err(_) => skipped += 1,
            }
        }
        hosts.sort_by(|a, b| a.address.cmp(&b.address));
        hosts.dedup_by(|a, b| a.address == b.address);
        Ok((hosts, skipped))
    }
    pub fn delete(address: &str) -> Result<()> {
        let service = connect()?;
        for item in search(&service, Some(address))? {
            item.delete().context(crate::i18n::tr("Failed to delete saved login", "Gagal menghapus login tersimpan"))?;
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::*;
    pub fn list() -> Result<(Vec<Host>, usize)> { bail!("{}", crate::i18n::tr("Saved logins are currently supported on Windows and Linux. Use manual login on this platform.", "Penyimpanan login saat ini tersedia pada Windows dan Linux. Gunakan login manual pada platform ini.")); }
    pub fn read(_: &str) -> Result<Login> { bail!("{}", crate::i18n::tr("Saved logins are not available on this platform.", "Penyimpanan login belum tersedia pada platform ini.")); }
    pub fn save(_: &Host, _: &str, _: &str) -> Result<()> { bail!("{}", crate::i18n::tr("Saved logins are not available on this platform.", "Penyimpanan login belum tersedia pada platform ini.")); }
    pub fn delete(_: &str) -> Result<()> { bail!("{}", crate::i18n::tr("Saved logins are not available on this platform.", "Penyimpanan login belum tersedia pada platform ini.")); }
}
pub use platform::{list, read, save};

/// Rewrites the saved profile at `from` with edited connection details,
/// keeping its login. The new entry is written before the old address is
/// removed, so a failed save never loses the existing login. A changed auth
/// method makes the saved secret meaningless (a key passphrase is not a
/// password), so that login is deleted and the host stays unsaved until the
/// next remembered login. Returns the host and a warning for a stale entry.
fn update(from: &str, mut host: Host) -> Result<(Host, Option<String>)> {
    use crate::i18n::tr;
    let login = platform::read(from)?;
    if login.host.key_auth != host.key_auth {
        platform::delete(from)?;
        host.saved = false;
        return Ok((host, None));
    }
    platform::save(&host, &login.key_path, login.secret.as_str()).context(tr("Failed to update saved profile", "Profil tersimpan gagal diperbarui"))?;
    host.saved = true;
    let mut warning = None;
    if address_key(from) != host.address {
        if let Err(error) = platform::delete(from) {
            warning = Some(format!(
                "{} {from}: {error:#}",
                tr("New profile saved, but deleting the old profile failed for", "Profil baru tersimpan, tetapi gagal menghapus profil lama"),
            ));
        }
    }
    Ok((host, warning))
}

#[derive(Clone)]
pub enum Event {
    Listed(Result<(Vec<Host>, usize), String>),
    Deleted(String, Result<(), String>),
    /// Original address, then the edited host (`saved` reflects whether a
    /// login is still stored) plus an optional warning.
    Updated(String, Result<(Host, Option<String>), String>),
}
enum Job { Delete(String), Update { from: String, host: Host } }
pub struct Store {
    jobs: tokio::sync::mpsc::Sender<Job>,
    pub busy: bool,
}
impl Store {
    /// Spawns the profile-loading worker thread and returns the store handle
    /// together with its event receiver (moved out immediately, since the
    /// caller owns a GPUI `Context` and spawns the task that drains it).
    pub fn new() -> (Self, tokio::sync::mpsc::Receiver<Event>) {
        let (jobs, mut requests) = tokio::sync::mpsc::channel(1);
        let (sender, events) = tokio::sync::mpsc::channel(2);
        let fallback = sender.clone();
        let started = std::thread::Builder::new().name("awan-profiles".into()).spawn(move || {
            let result = platform::list().map_err(|error| format!("{error:#}"));
            if sender.blocking_send(Event::Listed(result)).is_err() { return; }
            while let Some(job) = requests.blocking_recv() {
                let event = match job {
                    Job::Delete(address) => {
                        let result = platform::delete(&address).map_err(|error| format!("{error:#}"));
                        Event::Deleted(address, result)
                    }
                    Job::Update { from, host } => {
                        let result = update(&from, host).map_err(|error| format!("{error:#}"));
                        Event::Updated(from, result)
                    }
                };
                if sender.blocking_send(event).is_err() { return; }
            }
        });
        if let Err(error) = started {
            let _ = fallback.try_send(Event::Listed(Err(format!("{}: {error}", crate::i18n::tr("Unable to start profile store", "Penyimpanan profil tidak dapat dimulai")))));
        }
        (Self { jobs, busy: true }, events)
    }
    /// Call once an event drained from `events` (by the `app.rs` subscription
    /// bridge) has been handled, to clear the loading indicator.
    pub fn event_received(&mut self) { self.busy = false; }
    pub fn delete(&mut self, address: String) -> Result<()> {
        use crate::i18n::tr;
        if self.busy { bail!("{}", tr("Wait for the profile store operation to finish.", "Tunggu penyimpanan profil selesai.")); }
        self.jobs.try_send(Job::Delete(address)).context(tr("Profile store worker is unavailable", "Pekerjaan penyimpanan tidak tersedia"))?;
        self.busy = true;
        Ok(())
    }
    pub fn update(&mut self, from: String, host: Host) -> Result<()> {
        use crate::i18n::tr;
        if self.busy { bail!("{}", tr("Wait for the profile store operation to finish.", "Tunggu penyimpanan profil selesai.")); }
        self.jobs.try_send(Job::Update { from, host }).context(tr("Profile store worker is unavailable", "Pekerjaan penyimpanan tidak tersedia"))?;
        self.busy = true;
        Ok(())
    }
}
