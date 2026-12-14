//! The record codec (design §6): a record file is frontmatter, an optional `# ` heading and body, and `## ` sections.
//! `emit(parse(s)) == s` for every file in the standard form (K5); a file in another form whose meaning is clear is
//! read, and `check` reports that its form is not the standard one.

use crate::doc;
use crate::schema::{Entity, Field, Place, Shown, Type, split_inside};
use crate::value::{self, Fields, Value};

/// The title of the section that holds a record's references, one link a line (§11).
pub const LINKS: &str = "Links";

/// Why a record file cannot be read: the 1-based line and column, and a rule code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed {
    pub line: usize,
    pub col: usize,
    pub rule: &'static str,
}

fn bad<T>(line: usize, col: usize, rule: &'static str) -> Result<T, Malformed> {
    Err(Malformed { line, col, rule })
}

/// A fenced code block's opening: its character and length, when `line` opens or closes one.
fn fence(line: &str) -> Option<(u8, usize)> {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = *t.as_bytes().first()?;
    if c != b'`' && c != b'~' {
        return None;
    }
    let n = t.bytes().take_while(|&x| x == c).count();
    (n >= 3).then_some((c, n))
}

/// Follows the fenced code blocks of a text, line by line.
#[derive(Debug, Default)]
pub struct Fences(Option<(u8, usize)>);

impl Fences {
    /// Take the next line: whether it is outside every code block (the lines of the fences are not).
    pub fn outside(&mut self, l: &str) -> bool {
        match (self.0, fence(l)) {
            (None, Some(f)) => {
                self.0 = Some(f);
                false
            }
            (Some((c, len)), Some((c2, len2))) if c == c2 && len2 >= len && l.trim().bytes().all(|x| x == c) => {
                self.0 = None;
                false
            }
            (None, None) => true,
            _ => false,
        }
    }
}

/// The text of `lines` without the blank lines at either end; `None` when nothing is left.
fn trimmed(lines: &[&str]) -> Option<String> {
    let first = lines.iter().position(|l| !l.trim().is_empty())?;
    let last = lines.iter().rposition(|l| !l.trim().is_empty())?;
    Some(lines[first..=last].join("\n"))
}

/// Read a record file of entity `e`.
pub fn parse(e: &Entity, text: &str) -> Result<Fields, Malformed> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut fields = Fields::new();
    let mut i = 0;
    if lines.first() == Some(&"---") {
        i = 1;
        loop {
            // the last element is what follows the final newline: reaching it means no closing `---`
            let Some(l) = lines.get(i).filter(|_| i + 1 < lines.len() || !lines[i].is_empty()) else {
                return bad(1, 1, "front_not_closed");
            };
            i += 1;
            if *l == "---" {
                break;
            }
            let Some((name, text)) = l.split_once(": ") else { return bad(i, 1, "front_line") };
            let Some(f) = e.field(name).filter(|f| f.place == Place::Front) else {
                return bad(i, 1, "undeclared_field");
            };
            if fields.contains_key(name) {
                return bad(i, 1, "field_twice");
            }
            if e.file.owner() == Some(name) {
                return bad(i, 1, "owner_in_links");
            }
            let v = value::parse_front(f, text).or_else(|(c, rule)| bad(i, name.len() + 3 + c, rule))?;
            if !matches!(&v, Value::List(x) if x.is_empty()) {
                fields.insert(name.to_string(), v);
            }
        }
    }
    let heading = e.fields.iter().find(|f| f.place == Place::Heading);
    let body = e.fields.iter().find(|f| f.place == Place::Body);
    let section = |title: &str| {
        e.fields.iter().find(|f| matches!(&f.place, Place::Section(t) if t == title)).map(|f| f.name.clone())
    };
    // the lines before the first section, then each section: (field, its first line index)
    let mut pre: Vec<(usize, &str)> = Vec::new();
    let refs = e.fields.iter().any(|f| matches!(f.ty, Type::Ref(_)));
    let mut links: Option<Vec<(usize, &str)>> = None;
    let mut cur: Option<(String, Vec<&str>)> = None;
    let mut open: Option<(u8, usize)> = None;
    let mut done = Vec::new();
    for (j, l) in lines.iter().enumerate().skip(i) {
        let n = j + 1;
        match (open, fence(l)) {
            (None, Some(f)) => open = Some(f),
            (Some((c, len)), Some((c2, len2))) if c == c2 && len2 >= len && l.trim().bytes().all(|x| x == c) => {
                open = None
            }
            _ => {}
        }
        if open.is_none()
            && let Some(title) = l.strip_prefix("## ")
        {
            if title == LINKS && refs {
                if links.is_some() {
                    return bad(n, 1, "section_twice");
                }
                if let Some((c, buf)) = cur.take() {
                    fields.insert(c.clone(), Value::Str(trimmed(&buf).unwrap_or_default()));
                    done.push(c);
                }
                links = Some(Vec::new());
                continue;
            }
            if links.is_some() {
                // the references' section is the last
                return bad(n, 1, "links_not_last");
            }
            let Some(name) = section(title) else { return bad(n, 1, "undeclared_section") };
            if fields.contains_key(&name) || cur.as_ref().is_some_and(|(c, _)| *c == name) || done.contains(&name) {
                return bad(n, 1, "section_twice");
            }
            if let Some((c, buf)) = cur.take() {
                fields.insert(c.clone(), Value::Str(trimmed(&buf).unwrap_or_default()));
                done.push(c);
            }
            cur = Some((name, Vec::new()));
            continue;
        }
        match (&mut links, &mut cur) {
            (Some(ls), _) => ls.push((n, l)),
            (None, Some((_, buf))) => buf.push(l),
            (None, None) => pre.push((n, l)),
        }
    }
    if let Some((c, buf)) = cur.take() {
        fields.insert(c, Value::Str(trimmed(&buf).unwrap_or_default()));
    }
    for (n, l) in links.unwrap_or_default() {
        if l.trim().is_empty() {
            continue;
        }
        let (name, key) = link_line(l).ok_or(Malformed { line: n, col: 1, rule: "link_line" })?;
        let Some(f) = e.field(name).filter(|f| matches!(f.ty, Type::Ref(_))) else {
            return bad(n, 3, "undeclared_field");
        };
        // the owner's key is the path's (§4.4)
        if e.file.owner() == Some(name) {
            return bad(n, 3, "owner_in_links");
        }
        let key = key.map_err(|rule| Malformed { line: n, col: name.len() + 5, rule })?;
        match fields.get_mut(name) {
            Some(Value::List(items)) if f.list => items.push(Value::Str(key)),
            Some(_) => return bad(n, 1, "field_twice"),
            None if f.list => {
                fields.insert(name.to_string(), Value::List(vec![Value::Str(key)]));
            }
            None => {
                fields.insert(name.to_string(), Value::Str(key));
            }
        }
    }
    let mut rest: &[(usize, &str)] = &pre;
    if let Some(h) = heading {
        let first = rest.iter().position(|(_, l)| !l.trim().is_empty());
        if let Some(k) = first
            && let Some(t) = rest[k].1.strip_prefix("# ")
        {
            fields.insert(h.name.clone(), Value::Str(t.to_string()));
            rest = &rest[k + 1..];
        }
    }
    let text: Vec<&str> = rest.iter().map(|(_, l)| *l).collect();
    if let Some(t) = trimmed(&text) {
        match body {
            Some(b) => {
                fields.insert(b.name.clone(), Value::Str(t));
            }
            None => {
                let n = rest.iter().find(|(_, l)| !l.trim().is_empty()).map_or(1, |(n, _)| *n);
                return bad(n, 1, "text_before_section");
            }
        }
    }
    Ok(fields)
}

/// Write a record in the standard form: LF line ends, one blank line between blocks, one newline at the end. `path`
/// is the record's own path from the store root (`/` separated), from which its references' links are made.
pub fn emit(e: &Entity, path: &str, fields: &Fields) -> String {
    emit_with(e, path, fields, &|f, k| f.target_file.as_ref().and_then(|t| t.path_of(k)))
}

/// `parse` of the record file at `rel`: with the owner's key, which is the path's (§4.4).
pub fn parse_at(e: &Entity, rel: &str, text: &str) -> Result<Fields, Malformed> {
    let mut f = if e.is_inside() { parse_inside(e, text)? } else { parse(e, text)? };
    if let Some(name) = e.file.owner()
        && let Some((_, Some(owner))) = e.file.match_path(rel)
    {
        f.insert(name.to_string(), Value::Str(owner));
    }
    Ok(f)
}

/// `emit`, with `target` giving the path of a reference's target record (which, for a record placed under its
/// owner, the template alone cannot). The owner's reference is the path's and is not written (§4.4).
pub fn emit_with(e: &Entity, path: &str, fields: &Fields, target: &dyn Fn(&Field, &str) -> Option<String>) -> String {
    if e.is_inside() {
        return emit_inside(e, path, fields, target);
    }
    let mut blocks = Vec::new();
    let front: Vec<String> = e
        .fields
        .iter()
        .filter(|f| f.place == Place::Front && !matches!(f.ty, Type::Ref(_)))
        .filter_map(|f| match fields.get(&f.name)? {
            Value::List(x) if x.is_empty() => None,
            v => Some(format!("{}: {}", f.name, value::emit_front(&f.ty, v))),
        })
        .collect();
    if !front.is_empty() {
        blocks.push(format!("---\n{}\n---", front.join("\n")));
    }
    let text = |name: &str| match fields.get(name) {
        Some(Value::Str(s)) => Some(s.as_str()),
        _ => None,
    };
    for f in &e.fields {
        match &f.place {
            Place::Heading => {
                if let Some(t) = text(&f.name) {
                    blocks.push(format!("# {t}"));
                }
            }
            Place::Body => {
                if let Some(t) = text(&f.name).filter(|t| !t.is_empty()) {
                    blocks.push(t.to_string());
                }
            }
            _ => {}
        }
    }
    for f in &e.fields {
        if let (Place::Section(title), Some(t)) = (&f.place, text(&f.name)) {
            blocks.push(if t.is_empty() { format!("## {title}") } else { format!("## {title}\n\n{t}") });
        }
    }
    let links: Vec<String> = e
        .fields
        .iter()
        .filter(|f| matches!(f.ty, Type::Ref(_)) && e.file.owner() != Some(f.name.as_str()))
        .flat_map(|f| {
            let keys: Vec<&str> = match fields.get(&f.name) {
                Some(Value::Str(k)) => vec![k.as_str()],
                Some(Value::List(items)) => {
                    items.iter().filter_map(|v| if let Value::Str(k) = v { Some(k.as_str()) } else { None }).collect()
                }
                _ => Vec::new(),
            };
            keys.into_iter()
                .map(move |k| format!("- {}: [{k}]({})", f.name, link_to(f, target(f, k).as_deref(), path, k)))
        })
        .collect();
    if !links.is_empty() {
        blocks.push(format!("## {LINKS}\n\n{}", links.join("\n")));
    }
    if blocks.is_empty() { String::new() } else { blocks.join("\n\n") + "\n" }
}

/// Read a record kept inside a document (§6.1): its `### ` line, the list of its values and references, its body, and
/// its `#### ` sections. Another `#### ` line is text. Lines are counted from the `### ` line.
pub fn parse_inside(e: &Entity, text: &str) -> Result<Fields, Malformed> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut fields = Fields::new();
    let mut i = 1;
    if let Some(shown) = e.file.inside.as_ref().and_then(|x| x.flow.as_ref()) {
        i = parse_shown(e, shown, &lines, &mut fields)?;
    }
    while lines.get(i).is_some_and(|l| l.trim().is_empty()) {
        i += 1;
    }
    while let Some(l) = lines.get(i).filter(|l| l.starts_with("- ")) {
        let n = i + 1;
        i += 1;
        let Some((name, v)) = l[2..].split_once(": ") else { return bad(n, 1, "front_line") };
        let Some(f) = e.field(name).filter(|f| matches!(f.place, Place::Front | Place::Heading)) else {
            return bad(n, 3, "undeclared_field");
        };
        // the owner's key is the document's (§4.4)
        if e.file.owner() == Some(name) {
            return bad(n, 3, "owner_in_links");
        }
        if matches!(f.ty, Type::Ref(_)) {
            let key = link_line(l).ok_or(Malformed { line: n, col: 1, rule: "link_line" })?.1;
            let key = Value::Str(key.map_err(|rule| Malformed { line: n, col: name.len() + 5, rule })?);
            match fields.get_mut(name) {
                Some(Value::List(items)) if f.list => items.push(key),
                Some(_) => return bad(n, 1, "field_twice"),
                None => {
                    fields.insert(name.to_string(), if f.list { Value::List(vec![key]) } else { key });
                }
            }
            continue;
        }
        if fields.contains_key(name) {
            return bad(n, 1, "field_twice");
        }
        let v = value::parse_front(f, v).or_else(|(c, rule)| bad(n, name.len() + 5 + c, rule))?;
        if !matches!(&v, Value::List(x) if x.is_empty()) {
            fields.insert(name.to_string(), v);
        }
    }
    let mut body: Vec<&str> = Vec::new();
    let mut sections: Vec<(&Field, Vec<&str>)> = Vec::new();
    let mut fences = Fences::default();
    let mut first = None;
    for (j, l) in lines.iter().enumerate().skip(i) {
        if fences.outside(l)
            && let Some(title) = l.strip_prefix("#### ")
            && let Some(f) = e.fields.iter().find(|f| matches!(&f.place, Place::Section(t) if t == title))
        {
            if sections.iter().any(|(x, _)| x.name == f.name) {
                return bad(j + 1, 1, "section_twice");
            }
            sections.push((f, Vec::new()));
            continue;
        }
        match sections.last_mut() {
            Some((_, b)) => b.push(l),
            None => {
                if first.is_none() && !l.trim().is_empty() {
                    first = Some(j + 1);
                }
                body.push(l);
            }
        }
    }
    if let Some(t) = trimmed(&body) {
        let Some(b) = e.fields.iter().find(|f| f.place == Place::Body) else {
            return bad(first.unwrap_or(1), 1, "text_before_section");
        };
        fields.insert(b.name.clone(), Value::Str(t));
    }
    for (f, b) in sections {
        fields.insert(f.name.clone(), Value::Str(trimmed(&b).unwrap_or_default()));
    }
    Ok(fields)
}

/// A value as the words of a flow's line say it (§6.2).
fn said(f: &Field, v: &Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.clone()),
        Value::List(_) => None,
        v => Some(value::emit_front(&f.ty, v)),
    }
}

/// The value those words say.
fn heard(f: &Field, s: String) -> Option<Value> {
    match f.ty {
        Type::Int | Type::Real | Type::Bool => value::parse_front(f, &s).ok(),
        Type::Ref(_) => Some(Value::Str(link_key(&s)?)),
        _ => Some(Value::Str(s)),
    }
}

/// Read the title of a flow's record, its mark and the line under it into `fields`: the index of the line after them.
fn parse_shown(e: &Entity, shown: &Shown, lines: &[&str], fields: &mut Fields) -> Result<usize, Malformed> {
    let title = lines[0].strip_prefix("### ").unwrap_or_default().trim_end();
    let Some((t, v)) = shown.titles.iter().find_map(|t| Some((t, t.read(title, &shown.words)?))) else {
        return bad(1, 5, "flow_line");
    };
    let mut put = |name: &str, v: String, line: usize| {
        let f = e.field(name).and_then(|f| heard(f, v)).ok_or(Malformed { line, col: 1, rule: "flow_line" })?;
        fields.insert(name.to_string(), f);
        Ok(())
    };
    if let (Some(name), Some(v)) = (&t.part.field, v) {
        put(name, v, 1)?;
    }
    for (name, v) in &t.when {
        put(name, v.clone(), 1)?;
    }
    let Some(l) = lines.get(2).filter(|l| !l.trim().is_empty()) else { return Ok(2.min(lines.len())) };
    let Some(said) = shown.under.as_ref().and_then(|u| u.read(l.trim_end(), &shown.words)) else {
        return bad(3, 1, "flow_line");
    };
    for (name, v) in said {
        put(&name, v, 3)?;
    }
    Ok(3)
}

/// The title of a flow's record, its mark and the line under it, and the fields they say.
fn emit_shown<'a>(
    e: &Entity,
    shown: &'a Shown,
    path: &str,
    fields: &Fields,
    target: &dyn Fn(&Field, &str) -> Option<String>,
) -> (String, Vec<&'a str>) {
    let get = |name: &str| {
        let f = e.field(name)?;
        let v = said(f, fields.get(name)?)?;
        Some(if matches!(f.ty, Type::Ref(_)) { link_to(f, target(f, &v).as_deref(), path, &v) } else { v })
    };
    let holds = |(name, v): &(String, String)| get(name).as_ref() == Some(v);
    let mut head = String::new();
    let mut told = Vec::new();
    if let Some(t) = shown.titles.iter().find(|t| t.when.iter().all(holds)) {
        let v = t.part.field.as_deref().and_then(get);
        head = t.emit(v.as_deref(), &shown.words).unwrap_or_else(|| t.part.before.clone());
        told.extend(t.part.field.as_deref().into_iter().chain(t.when.iter().map(|w| w.0.as_str())));
    }
    let mut out = format!("### {head}\n{}", doc::mark(split_inside(path).1.unwrap_or_default()));
    let untold = |name: &str| if told.contains(&name) { None } else { get(name) };
    let under = shown.under.as_ref().and_then(|u| Some((u, u.emit(&untold, &shown.words)?)));
    if let Some((u, l)) = under {
        out.push('\n');
        out.push_str(&l);
        told.extend(u.0.iter().filter_map(|p| p.field.as_deref()));
    }
    (out, told)
}

/// Write a record kept inside a document in the standard form; `path` is its own, `<document>#<key>`.
fn emit_inside(e: &Entity, path: &str, fields: &Fields, target: &dyn Fn(&Field, &str) -> Option<String>) -> String {
    let (head, told) = match e.file.inside.as_ref().and_then(|x| x.flow.as_ref()) {
        Some(shown) => emit_shown(e, shown, path, fields, target),
        None => (format!("### {}", split_inside(path).1.unwrap_or_default()), Vec::new()),
    };
    let mut blocks = vec![head];
    let mut list = Vec::new();
    for f in e.fields.iter().filter(|f| matches!(f.place, Place::Front | Place::Heading)) {
        if e.file.owner() == Some(f.name.as_str()) || told.contains(&f.name.as_str()) {
            continue;
        }
        let Some(v) = fields.get(&f.name) else { continue };
        if !matches!(f.ty, Type::Ref(_)) {
            if !matches!(v, Value::List(x) if x.is_empty()) {
                list.push(format!("- {}: {}", f.name, value::emit_front(&f.ty, v)));
            }
            continue;
        }
        let keys = match v {
            Value::List(items) => items.iter().collect(),
            v => vec![v],
        };
        for k in keys {
            if let Value::Str(k) = k {
                list.push(format!("- {}: [{k}]({})", f.name, link_to(f, target(f, k).as_deref(), path, k)));
            }
        }
    }
    if !list.is_empty() {
        blocks.push(list.join("\n"));
    }
    let text = |name: &str| match fields.get(name) {
        Some(Value::Str(s)) => Some(s.as_str()),
        _ => None,
    };
    if let Some(t) =
        e.fields.iter().find(|f| f.place == Place::Body).and_then(|f| text(&f.name)).filter(|t| !t.is_empty())
    {
        blocks.push(t.to_string());
    }
    for f in &e.fields {
        if let (Place::Section(title), Some(t)) = (&f.place, text(&f.name)) {
            blocks.push(if t.is_empty() { format!("#### {title}") } else { format!("#### {title}\n\n{t}") });
        }
    }
    blocks.join("\n\n") + "\n"
}

/// The text of a record kept inside a document with its `### ` line and its list taken from `standard`, its standard
/// form: the engine's part of it (§11). The rest is left as a person wrote it.
pub fn with_list(text: &str, standard: &str) -> String {
    let end = |t: &str| {
        let lines: Vec<&str> = t.split('\n').collect();
        let mut i = 1;
        // a flow's record has its mark under its title, and may have a line under that
        if lines.get(1).copied().and_then(doc::marked).is_some() {
            i = if lines.get(2).is_some_and(|l| !l.trim().is_empty()) { 3 } else { 2 };
        }
        while lines.get(i).is_some_and(|l| l.trim().is_empty()) {
            i += 1;
        }
        while lines.get(i).is_some_and(|l| l.starts_with("- ")) {
            i += 1;
        }
        lines[..i].iter().map(|l| l.len() + 1).sum::<usize>().min(t.len())
    };
    format!("{}{}", &standard[..end(standard)], &text[end(text)..])
}

/// The anchor GitHub gives the heading of a record inside a document (§6.1): lower case, without the dots.
pub fn anchor(key: &str) -> String {
    key.to_lowercase().replace('.', "")
}

/// The link of a reference to `key` from the record at `path`: the target's path relative to the record's folder,
/// in `<…>` when it holds a space or a parenthesis. A target whose template cannot place the key (a slice past its
/// end) is linked by the key alone, which `check` reports.
pub fn link_target(f: &Field, path: &str, key: &str) -> String {
    link_to(f, f.target_file.as_ref().and_then(|t| t.path_of(key)).as_deref(), path, key)
}

fn link_to(f: &Field, target: Option<&str>, path: &str, key: &str) -> String {
    // a record of a flow has a mark of its own; GitHub makes that of another from its heading
    let flow = f.target_file.as_ref().and_then(|t| t.inside.as_ref()).is_some_and(|i| i.flow.is_some());
    let anchor = |k: &str| if flow { k.to_string() } else { anchor(k) };
    let Some(target) = target else { return format!("{key}.md") };
    let (doc, inner) = split_inside(target);
    let here = split_inside(path).0;
    let rel = match inner {
        Some(k) if doc == here => format!("#{}", anchor(k)),
        Some(k) => format!("{}#{}", link_from(here, &format!("/{doc}")), anchor(k)),
        None => link_from(here, &format!("/{target}")),
    };
    if rel.contains([' ', '(', ')', '<', '>']) { format!("<{rel}>") } else { rel }
}

/// One line of the references' section, `- field: [key](path)`: the field and the key, or the rule the line
/// breaks. The key is the link target's file name; the label is the same key (§11).
fn link_line(l: &str) -> Option<(&str, Result<String, &'static str>)> {
    let rest = l.strip_prefix("- ")?;
    let (name, link) = rest.split_once(": ")?;
    let label = link.strip_prefix('[')?;
    let (label, target) = label.split_once("](")?;
    let target = target.strip_suffix(')')?;
    let target = target.strip_prefix('<').and_then(|t| t.strip_suffix('>')).unwrap_or(target);
    // a record inside a document is named by its label: its anchor has lost the key's dots and case
    if let Some((_, frag)) = target.split_once('#') {
        let key = crate::key::nfc(label).into_owned();
        let frag = percent_decoded(frag);
        let ok = frag == anchor(&key).as_str() || frag == key.as_str();
        return Some((name, if ok { Ok(key) } else { Err("link_label") }));
    }
    let file = target.rsplit('/').next().unwrap_or(target);
    let Some(key) = file.strip_suffix(".md").filter(|k| !k.is_empty()) else { return Some((name, Err("link_path"))) };
    // the engine writes a key as it is, in NFC; a link written percent-encoded or in NFD names the same key (§11.1)
    let key = crate::key::nfc(&percent_decoded(key)).into_owned();
    Some((name, if key == crate::key::nfc(label) { Ok(key) } else { Err("link_label") }))
}

/// The key a link's target alone says: its fragment, or its file's name.
fn link_key(target: &str) -> Option<String> {
    let t = target.strip_prefix('<').and_then(|t| t.strip_suffix('>')).unwrap_or(target);
    let key = match t.split_once('#') {
        Some((_, frag)) => frag,
        None => t.rsplit('/').next()?.strip_suffix(".md")?,
    };
    (!key.is_empty()).then(|| crate::key::nfc(&percent_decoded(key)).into_owned())
}

/// `%XX` escapes decoded, when they spell UTF-8; the text as it is otherwise.
fn percent_decoded(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('%') {
        return std::borrow::Cow::Borrowed(s);
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_or(std::borrow::Cow::Borrowed(s), std::borrow::Cow::Owned)
}

/// The relative links of a text (§6): markdown links whose target is neither root-relative (`/…`), a fragment
/// (`#…`) nor a URL with a scheme. Code spans and fenced blocks are not read.
pub fn relative_links(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open: Option<(u8, usize)> = None;
    for l in text.lines() {
        match (open, fence(l)) {
            (None, Some(f)) => {
                open = Some(f);
                continue;
            }
            (Some((c, len)), Some((c2, len2))) if c == c2 && len2 >= len => {
                open = None;
                continue;
            }
            (Some(_), _) => continue,
            _ => {}
        }
        // drop code spans
        let mut plain = String::new();
        for (k, part) in l.split('`').enumerate() {
            if k % 2 == 0 {
                plain.push_str(part);
            }
        }
        let mut targets = Vec::new();
        let mut rest = plain.as_str();
        while let Some(p) = rest.find("](") {
            let t = &rest[p + 2..];
            let end = t.find(')').unwrap_or(t.len());
            targets.push(t[..end].split_whitespace().next().unwrap_or("").to_string());
            rest = &t[end..];
        }
        // a reference definition: `[x]: target`
        let lt = plain.trim_start();
        if lt.starts_with('[')
            && let Some(p) = lt.find("]: ")
        {
            targets.push(lt[p + 3..].split_whitespace().next().unwrap_or("").to_string());
        }
        for t in targets {
            let t = t.trim_start_matches('<').trim_end_matches('>');
            let scheme = t.split_once(':').is_some_and(|(s, _)| {
                !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'-' || c == b'.')
            });
            if !t.is_empty() && !t.starts_with('/') && !t.starts_with('#') && !scheme {
                out.push(t.to_string());
            }
        }
    }
    out
}

/// A root-relative link (`/docs/x.md#a`, design §6) as a link relative to the document at `from` (a path from the
/// repository root, `/` separated), for a view that a generator writes (§13). Any other link is returned as it is.
/// The fragment and query stay; a link to the document itself keeps its file name, so it reads on GitHub too.
pub fn link_from(from: &str, link: &str) -> String {
    let Some(target) = link.strip_prefix('/') else { return link.to_string() };
    let split = target.find(['#', '?']).unwrap_or(target.len());
    let (path, tail) = target.split_at(split);
    let from_dirs: Vec<&str> = from.split('/').filter(|s| !s.is_empty()).collect();
    let from_dirs = &from_dirs[..from_dirs.len().saturating_sub(1)];
    let parts: Vec<&str> = path.split('/').collect();
    // the target's folders, without its last part (a file name, or "" for a folder link)
    let (dirs, last) = parts.split_at(parts.len() - 1);
    let common = from_dirs.iter().zip(dirs).take_while(|(a, b)| a == b).count();
    let mut out: Vec<&str> = vec![".."; from_dirs.len() - common];
    out.extend(&dirs[common..]);
    out.push(last[0]);
    let mut rel = out.join("/");
    if rel.is_empty() {
        rel.push_str("./");
    }
    rel + tail
}
