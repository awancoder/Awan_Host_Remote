//! Saved shell commands, kept on this computer next to the other preferences.
//! The file is plain text, so it is not a place for passwords or tokens.
use std::path::PathBuf;

const MAX_SNIPPETS: usize = 200;
pub const MAX_COMMAND: usize = 8192;

#[derive(Clone, PartialEq, Eq)]
pub struct Snippet {
    pub name: String,
    pub command: String,
}

fn path() -> Option<PathBuf> {
    crate::i18n::settings_path().map(|path| path.with_file_name("snippets"))
}

/// One snippet per line: `name<TAB>command`, with `\\`, `\n`, `\t` escaped.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t").replace('\r', "")
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' { out.push(character); continue; }
        match characters.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

pub fn load() -> Vec<Snippet> {
    let Some(text) = path().and_then(|path| std::fs::read_to_string(path).ok()) else { return Vec::new(); };
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(name, command)| Snippet { name: unescape(name), command: unescape(command) })
        .take(MAX_SNIPPETS)
        .collect()
}

pub fn save(snippets: &[Snippet]) -> std::io::Result<()> {
    let Some(path) = path() else { return Err(std::io::Error::from(std::io::ErrorKind::NotFound)); };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text: String = snippets.iter().take(MAX_SNIPPETS)
        .map(|snippet| format!("{}\t{}\n", escape(&snippet.name), escape(&snippet.command)))
        .collect();
    // Written beside the file first, so an interrupted save keeps the old list.
    let partial = path.with_extension("part");
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, &path)
}
