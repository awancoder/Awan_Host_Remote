//! Tab characters in the File Editor. On Windows the editor draws them with no
//! width (gpui drops DirectWrite's tab stops), so they are shown as spaces and
//! put back before saving. A line that was not touched is written byte for byte.

use std::collections::HashMap;

/// Spaces shown per tab.
pub const TAB_WIDTH: usize = 4;

/// How far from the expected line to look for the one an edited line came from.
const SEARCH_LINES: usize = 64;

pub struct TabText {
    /// The file as last read from, or written to, the server.
    raw: String,
    /// New lines are indented with tabs.
    indents: bool,
}

impl TabText {
    /// `None` when saving needs no conversion: no tabs, and not a Makefile.
    pub fn new(path: &str, raw: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
        let makefile = matches!(name.as_str(), "makefile" | "gnumakefile") || name.ends_with(".mk");
        if !makefile && !raw.contains('\t') {
            return None;
        }
        let tabbed = raw.lines().filter(|line| line.starts_with('\t')).count();
        // One space is left out: it is how block comments (` * `) line up.
        let spaced = raw.lines().filter(|line| line.starts_with("  ")).count();
        Some(Self { raw: raw.to_string(), indents: makefile || (tabbed > 0 && tabbed >= spaced) })
    }

    /// What the editor shows.
    pub fn shown(&self) -> String {
        show(&self.raw)
    }

    pub fn indents(&self) -> bool {
        self.indents
    }

    /// Size of the file on the server.
    pub fn saved_len(&self) -> usize {
        self.raw.len()
    }

    /// Records what was written to the server.
    pub fn saved(&mut self, raw: String) {
        self.raw = raw;
    }

    /// The content to write for the `edited` draft.
    pub fn restore(&self, edited: &str) -> String {
        let raw: Vec<&str> = self.raw.split('\n').collect();
        let shown: Vec<String> = raw.iter().map(|line| show(line)).collect();
        let mut by_shown: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, line) in shown.iter().enumerate() {
            by_shown.entry(line).or_default().push(index);
        }
        let mut out = String::with_capacity(edited.len());
        // The line of the file the next line of the draft is expected to match.
        let mut next = 0;
        for (number, line) in edited.split('\n').enumerate() {
            if number > 0 {
                out.push('\n');
            }
            if let Some(found) = by_shown.get(line) {
                // Unchanged: of the lines shown this way, the nearest one.
                let after = found.partition_point(|&index| index < next);
                let index = [found.get(after), after.checked_sub(1).and_then(|before| found.get(before))]
                    .into_iter()
                    .flatten()
                    .copied()
                    .min_by_key(|index| index.abs_diff(next))
                    .unwrap_or(found[0]);
                out.push_str(raw[index]);
                next = index + 1;
                continue;
            }
            let near = next.saturating_sub(SEARCH_LINES)..raw.len().min(next + SEARCH_LINES);
            let origin = near
                .filter_map(|index| likeness(&shown[index], line).map(|score| (score, index)))
                .max_by_key(|&(score, index)| (score, usize::MAX - index.abs_diff(next)))
                .map(|(_, index)| index);
            match origin {
                Some(index) => {
                    out.push_str(&self.merge(raw[index], &shown[index], line));
                    next = index + 1;
                }
                // A new line.
                None => out.push_str(&self.indented(line)),
            }
        }
        out
    }

    /// An edited line: the tabs in the start and end that stayed the same are
    /// kept, and what lies between is written as typed.
    fn merge(&self, raw: &str, shown: &str, line: &str) -> String {
        let prefix = common_prefix(shown, line);
        let suffix = common_suffix(&shown[prefix..], &line[prefix..]);
        let (head_end, head) = leading_within(raw, prefix);
        let (tail_start, tail) = trailing_within(raw, suffix);
        let typed = &line[head..line.len() - tail];
        let typed = if raw[..head_end].bytes().all(|byte| byte == b'\t') { self.indented(typed) } else { typed.to_string() };
        format!("{}{typed}{}", &raw[..head_end], &raw[tail_start..])
    }

    /// Turns each full tab width of leading spaces into a tab, if the file is
    /// indented that way.
    fn indented(&self, text: &str) -> String {
        if !self.indents {
            return text.to_string();
        }
        let tabs = (text.len() - text.trim_start_matches(' ').len()) / TAB_WIDTH;
        format!("{}{}", "\t".repeat(tabs), &text[tabs * TAB_WIDTH..])
    }
}

fn show(text: &str) -> String {
    text.replace('\t', &" ".repeat(TAB_WIDTH))
}

/// How much of two lines' content matches at both ends, or `None` when too
/// little does to treat one as an edit of the other.
fn likeness(old: &str, new: &str) -> Option<usize> {
    let (old, new) = (old.trim(), new.trim());
    let prefix = common_prefix(old, new);
    let score = prefix + common_suffix(&old[prefix..], &new[prefix..]);
    (score > 0 && score * 2 >= old.len().min(new.len())).then_some(score)
}

/// Bytes shared at the start, ending on a character boundary.
fn common_prefix(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum()
}

fn common_suffix(a: &str, b: &str) -> usize {
    a.chars().rev().zip(b.chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum()
}

fn shown_len(c: char) -> usize {
    if c == '\t' { TAB_WIDTH } else { c.len_utf8() }
}

/// The longest start of `raw` shown in at most `limit` bytes: where it ends in
/// `raw`, and how many shown bytes it covers.
fn leading_within(raw: &str, limit: usize) -> (usize, usize) {
    let mut shown = 0;
    for (index, c) in raw.char_indices() {
        if shown + shown_len(c) > limit {
            return (index, shown);
        }
        shown += shown_len(c);
    }
    (raw.len(), shown)
}

/// Same for the end of `raw`: where it starts, and the shown bytes it covers.
fn trailing_within(raw: &str, limit: usize) -> (usize, usize) {
    let mut shown = 0;
    for (index, c) in raw.char_indices().rev() {
        if shown + shown_len(c) > limit {
            return (index + c.len_utf8(), shown);
        }
        shown += shown_len(c);
    }
    (0, shown)
}
