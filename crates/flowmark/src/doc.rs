//! A file that holds records of other entities in its sections (design §4.4 `%% in`, §6.1), cut into its own text
//! and the text of each record, and put together again. What the texts say is `record`'s: a text that does not read
//! is carried as it is, so a write to one record never loses another.

use crate::key;
use crate::record::Fences;
use crate::schema::{Held, KeyKind, Shown};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    /// What stands before the first record: no record's, and nothing the engine writes.
    pub stray: String,
    /// Each record's key and its text, from its `### ` line, with one newline at the end.
    pub rows: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doc {
    /// The file without its sections of records.
    pub own: String,
    /// One for each title, in the order of the titles.
    pub sections: Vec<Section>,
}

/// The lines without the blank ones at either end, as a text that ends with one newline; empty when none is left.
fn block(lines: &[&str]) -> String {
    let Some(a) = lines.iter().position(|l| !l.trim().is_empty()) else { return String::new() };
    let b = lines.iter().rposition(|l| !l.trim().is_empty()).unwrap_or(a);
    lines[a..=b].join("\n") + "\n"
}

/// The line under the title of a record of a flow: where a link to the record goes, and its key (§6.2).
pub fn mark(key: &str) -> String {
    format!("<a id=\"{key}\"></a>")
}

/// The key of a `mark`.
pub fn marked(line: &str) -> Option<&str> {
    line.trim_end().strip_prefix("<a id=\"")?.strip_suffix("\"></a>")
}

/// Cut a file whose sections of records are `titles`. A record of a flow starts at a `### ` line with its mark under it,
/// and is of the entity its title reads as; one that reads as none is given to the first, whose record it then breaks. A section starts at its `## ` line and ends at the next `## `
/// line; a record starts at `### <key>`. Lines in a fenced code block are text.
pub fn split(titles: &[Held], text: &str) -> Doc {
    let lf;
    let text = if text.contains("\r\n") {
        lf = text.replace("\r\n", "\n");
        lf.as_str()
    } else {
        text
    };
    let mut doc = Doc { own: String::new(), sections: vec![Section::default(); titles.len()] };
    let mut own: Vec<Vec<&str>> = vec![Vec::new()];
    let mut held: Vec<(usize, Option<String>, Vec<&str>)> = Vec::new();
    let mut at: Option<usize> = None;
    let mut fences = Fences::default();
    let mut any = false;
    let mut lines = text.split('\n').peekable();
    while let Some(l) = lines.next() {
        if fences.outside(l) {
            if let Some(t) = l.strip_prefix("## ") {
                at = titles.iter().position(|h| h.title == t.trim_end());
                if let Some(i) = at {
                    any = true;
                    held.push((i, None, Vec::new()));
                    continue;
                }
                own.push(Vec::new());
            } else if let (Some(i), Some(t)) = (at, l.strip_prefix("### "))
                && titles[i].flow.is_some()
            {
                if let Some(k) = lines.peek().copied().and_then(marked).filter(|k| key::is_timekey(k)) {
                    let reads = |h: &Held| {
                        let shows = |f: &Shown| f.titles.iter().any(|x| x.read(t.trim_end(), &f.words).is_some());
                        h.title == titles[i].title && h.flow.as_ref().is_some_and(shows)
                    };
                    held.push((titles.iter().position(reads).unwrap_or(i), Some(k.to_string()), vec![l]));
                    continue;
                }
            } else if let (Some(i), Some(k)) = (at, l.strip_prefix("### ")) {
                let k = key::nfc(k.trim_end());
                if key::check(titles[i].kind, &k).is_ok() {
                    held.push((i, Some(k.into_owned()), vec![l]));
                    continue;
                }
            }
        }
        match at {
            Some(_) => {
                if let Some((_, _, b)) = held.last_mut() {
                    b.push(l);
                }
            }
            None => {
                if let Some(b) = own.last_mut() {
                    b.push(l);
                }
            }
        }
    }
    if !any {
        doc.own = text.to_string();
        return doc;
    }
    doc.own = own.iter().map(|b| block(b)).filter(|b| !b.is_empty()).collect::<Vec<_>>().join("\n");
    for (i, k, lines) in held {
        let t = block(&lines);
        let s = &mut doc.sections[i];
        match k {
            Some(k) => s.rows.push((k, t)),
            None if t.is_empty() => {}
            None if s.stray.is_empty() => s.stray = t,
            None => s.stray = format!("{}\n{t}", s.stray),
        }
    }
    // a flow is in the order of time, whatever the order in the file
    for (h, s) in titles.iter().zip(&mut doc.sections) {
        if h.flow.is_some() {
            s.rows.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }
    doc
}

/// The file of a cut one: its own text, then each section that holds something.
pub fn join(titles: &[Held], doc: &Doc) -> String {
    let mut blocks: Vec<String> = Vec::new();
    if !doc.own.is_empty() {
        blocks.push(doc.own.clone());
    }
    for (i, h) in titles.iter().enumerate() {
        // the entities of a flow are one section, at the first of them
        if titles[..i].iter().any(|x| x.title == h.title) {
            continue;
        }
        let of: Vec<&Section> =
            titles.iter().zip(&doc.sections).filter(|(x, _)| x.title == h.title).map(|x| x.1).collect();
        let mut rows: Vec<&(String, String)> = of.iter().flat_map(|s| &s.rows).collect();
        let stray: Vec<String> = of.iter().filter(|s| !s.stray.is_empty()).map(|s| s.stray.clone()).collect();
        if rows.is_empty() && stray.is_empty() {
            continue;
        }
        if h.flow.is_some() {
            rows.sort_by(|a, b| a.0.cmp(&b.0));
        }
        blocks.push(format!("## {}\n", h.title));
        blocks.extend(stray);
        blocks.extend(rows.into_iter().map(|(_, t)| t.clone()));
    }
    blocks.join("\n")
}

impl Doc {
    /// Whether it holds no record and no text in their sections.
    pub fn is_bare(&self) -> bool {
        self.sections.iter().all(|s| s.rows.is_empty() && s.stray.is_empty())
    }

    /// The text of the record `key` of the section `i`.
    pub fn row(&self, i: usize, key: &str) -> Option<&str> {
        self.sections.get(i)?.rows.iter().find(|(k, _)| k == key).map(|(_, t)| t.as_str())
    }

    /// Put the record in its place, in key order among the others, or over the one that is there.
    pub fn put(&mut self, i: usize, key: &str, text: &str) {
        let rows = &mut self.sections[i].rows;
        match rows.iter_mut().find(|(k, _)| k == key) {
            Some((_, t)) => *t = text.to_string(),
            None => {
                let at = rows.iter().position(|(k, _)| k.as_str() > key).unwrap_or(rows.len());
                rows.insert(at, (key.to_string(), text.to_string()));
            }
        }
    }

    pub fn take(&mut self, i: usize, key: &str) {
        let rows = &mut self.sections[i].rows;
        if let Some(at) = rows.iter().position(|(k, _)| k == key) {
            rows.remove(at);
        }
    }
}

/// Whether a file's own text keeps clear of the records after it: no section of records in it, and no code block
/// left open, which would take them in.
pub fn own_stands(titles: &[Held], own: &str) -> bool {
    let title = titles.first().map(|t| t.title.clone()).unwrap_or_default();
    let after = Held { title, kind: KeyKind::User, flow: None };
    let probe = Doc {
        own: own.to_string(),
        sections: vec![Section { stray: String::new(), rows: vec![("k".into(), "### k\n".into())] }],
    };
    let mut seen = titles.to_vec();
    if let Some(t) = seen.first_mut() {
        *t = after.clone();
    }
    let back = split(&seen, &join(&[after], &probe));
    back.own == own && back.sections.iter().map(|s| s.rows.len()).sum::<usize>() == 1
}

/// Whether a record's text is one record to whoever reads the file: between two others of its section, it neither
/// takes the next in nor is cut.
pub fn row_stands(held: &Held, text: &str) -> bool {
    let titles = [
        Held { title: "T".to_string(), ..held.clone() },
        Held { title: "U".to_string(), kind: KeyKind::User, flow: None },
    ];
    let row = |t: &str| Section { stray: String::new(), rows: vec![("x".into(), t.to_string())] };
    let probe = Doc { own: String::new(), sections: vec![row(text), row("### x\n")] };
    let back = split(&titles, &join(&titles, &probe));
    back.sections[0].rows.len() == 1 && back.sections[0].rows[0].1 == text && back.sections[1] == probe.sections[1]
}
