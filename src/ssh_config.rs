//! Reads hosts from the user's OpenSSH client config (`~/.ssh/config`) so
//! they can be added to the Hosts page. Nothing is written, and private keys
//! are only referenced by path.
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct Entry {
    /// The `Host` alias, used as the display name.
    pub alias: String,
    pub address: String,
    pub port: u16,
    pub user: String,
    pub identity: Option<String>,
}

#[derive(Default)]
struct Block {
    alias: Option<String>,
    host_name: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    identity: Option<String>,
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// Entries of the config file; `Include` directives are not followed.
pub fn read() -> Result<Vec<Entry>, String> {
    use crate::i18n::tr;
    let home = home().ok_or_else(|| tr("Home folder was not found.", "Folder home tidak ditemukan.").to_string())?;
    let path = home.join(".ssh").join("config");
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{} {}: {error}", tr("Unable to read", "Tidak dapat membaca"), path.display()))?;
    if text.len() > 1024 * 1024 { return Err(tr("SSH config is larger than 1 MiB.", "SSH config lebih besar dari 1 MiB.").into()); }
    let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
    Ok(parse(&text, &home, &user))
}

/// As OpenSSH does, the first value wins; `Host *` and lines before the first
/// `Host` supply whatever a named block leaves out.
fn parse(text: &str, home: &Path, default_user: &str) -> Vec<Entry> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut defaults = Block::default();
    // `None` writes into the defaults.
    let mut current: Option<usize> = None;
    let mut skip = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let Some(split) = line.find(|c: char| c.is_whitespace() || c == '=') else { continue; };
        let keyword = line[..split].to_ascii_lowercase();
        let value = line[split..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim().trim_matches('"');
        if keyword == "match" { skip = true; continue; }
        if keyword == "host" {
            let patterns: Vec<&str> = value.split_whitespace().collect();
            let alias = patterns.iter().find(|pattern| !pattern.contains(['*', '?', '!']));
            current = None;
            skip = false;
            match alias {
                Some(alias) => {
                    blocks.push(Block { alias: Some((*alias).to_string()), ..Block::default() });
                    current = Some(blocks.len() - 1);
                }
                // Only `Host *` applies to everything; narrower patterns are ignored.
                None => skip = patterns != ["*"],
            }
            continue;
        }
        if skip { continue; }
        let block = match current { Some(index) => &mut blocks[index], None => &mut defaults };
        match keyword.as_str() {
            "hostname" => { block.host_name.get_or_insert_with(|| value.to_string()); }
            "user" => { block.user.get_or_insert_with(|| value.to_string()); }
            "port" => { if let Ok(port) = value.parse() { block.port.get_or_insert(port); } }
            "identityfile" => { block.identity.get_or_insert_with(|| value.to_string()); }
            _ => {}
        }
    }
    blocks.into_iter().take(200).filter_map(|block| {
        let alias = block.alias?;
        let address = block.host_name.unwrap_or_else(|| alias.clone()).replace("%h", &alias);
        let identity = block.identity.or_else(|| defaults.identity.clone()).and_then(|path| {
            let path = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")).or_else(|| path.strip_prefix("%d/"))
                .map(|rest| home.join(rest)).unwrap_or_else(|| PathBuf::from(&path));
            path.is_absolute().then(|| path.to_string_lossy().into_owned())
        });
        Some(Entry {
            alias,
            address,
            port: block.port.or(defaults.port).unwrap_or(22),
            user: block.user.or_else(|| defaults.user.clone()).unwrap_or_else(|| default_user.to_string()),
            identity,
        })
    }).collect()
}
