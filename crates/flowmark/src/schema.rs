//! The store schema (design §4, §4.5): the `index.md` at the root of a store holds one mermaid `erDiagram`
//! block, the schema of every entity, and one `stateDiagram-v2` block per field whose transitions the engine
//! enforces. Both are standard mermaid, so GitHub draws them; the engine reads the same blocks by the narrow
//! grammar of §4.1 and refuses any other line with its line and column.
//!
//! `tools/schema.py` is the reference this module was ported from for the erDiagram part; the state diagram,
//! `required in` and `Machine` are new here and are tested in `tests/schema.rs`.

use crate::flow::{Title, Under, Words};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

/// Why a schema was refused. The code is stable; the words a person reads are the client's (§19 A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule {
    /// The index.md holds no erDiagram block, or more than one.
    ErBlockCount,
    /// A line that the grammar does not allow where it stands.
    Syntax,
    EntityTwice,
    EntityNotClosed,
    /// An entity has no `key|timekey <name> PK` field.
    NoKey,
    /// The PK field is not `key|timekey <name> PK`, has clauses, or is not the only one.
    KeyField,
    /// `key` and `timekey` are the types of the PK field only.
    KeyTypeElsewhere,
    /// An entity has no `%% file <template>` line, or a `%%` line inside an entity is not that one line.
    FileLine,
    /// The schema's version is no whole number above 0, or is given twice.
    Version,
    UnknownType,
    UnknownClause,
    ClauseNotAllowed,
    ClauseTwice,
    /// An enum field has no values (neither `one of` nor a state diagram), a non-enum field has `one of`,
    /// or the values are not distinct words.
    EnumValues,
    /// `heading`, `body` and `section` place a single text field.
    PlaceNotText,
    /// A list is never optional: no value is the empty list.
    OptionalList,
    RankTwice,
    /// A relationship names an entity that the diagram does not declare.
    UnknownEntity,
    /// A list reference (`}o`) cannot be unique (`o|`).
    ListUnique,
    FieldTwice,
    HeadingTwice,
    /// A `slugkey` entity has no heading field to make its keys from.
    SlugWithoutHeading,
    /// A template's owner token names no required single reference of the entity.
    Owner,
    BodyTwice,
    SectionTwice,
    /// A section titled as the references' section (`## Links`, §11).
    SectionReserved,
    /// The file template does not name only the key, or does not end in `{key}.md` under a plain folder.
    Template,
    /// Two entities keep their records in one folder.
    FolderShared,
    /// A state diagram has no `title: <entity>.<field>`, or names no enum field.
    StateTitle,
    /// Two state diagrams bind one field.
    MachineTwice,
    /// A field has both `one of` and a state diagram: its values would be in two places (K1).
    EnumAndMachine,
    StateName,
    /// An edge from a state to itself: writing the same value is no transition.
    SelfEdge,
    EdgeTwice,
    /// `x --> [*]`: a final state is one with no edge out; writing it again would state one fact twice (K1).
    EndMarker,
    /// A state diagram has no `[*] --> <state>` line.
    NoStart,
    /// A state that no path from a start reaches.
    Unreachable,
    /// `required in` names a state that is not one, or the entity has no single state diagram.
    RequiredIn,
    /// `%% was <old> <new>`: `new` is not a state, or `old` still is one.
    StateRename,
    /// `UK` on a field placed in the heading, body or a section: uniqueness is checked from the index, which
    /// holds the frontmatter only.
    UniquePlaced,
    /// A `default` that does not read as a value of its field.
    Default,
    /// A `%% line` or `%% under` that does not say how its records read: a pattern of another form, a field it
    /// cannot hold, two that some text could be read as, or none where the records need one (§6.2).
    FlowLine,
}

impl Rule {
    pub fn code(self) -> &'static str {
        use Rule::*;
        match self {
            ErBlockCount => "er_block_count",
            Syntax => "syntax",
            EntityTwice => "entity_twice",
            EntityNotClosed => "entity_not_closed",
            NoKey => "no_key",
            KeyField => "key_field",
            KeyTypeElsewhere => "key_type_elsewhere",
            FileLine => "file_line",
            Version => "version",
            UnknownType => "unknown_type",
            UnknownClause => "unknown_clause",
            ClauseNotAllowed => "clause_not_allowed",
            ClauseTwice => "clause_twice",
            EnumValues => "enum_values",
            PlaceNotText => "place_not_text",
            OptionalList => "optional_list",
            RankTwice => "rank_twice",
            UnknownEntity => "unknown_entity",
            ListUnique => "list_unique",
            FieldTwice => "field_twice",
            HeadingTwice => "heading_twice",
            SlugWithoutHeading => "slug_without_heading",
            Owner => "template_owner",
            BodyTwice => "body_twice",
            SectionTwice => "section_twice",
            SectionReserved => "section_reserved",
            Template => "template",
            FolderShared => "folder_shared",
            StateTitle => "state_title",
            MachineTwice => "machine_twice",
            EnumAndMachine => "enum_and_machine",
            StateName => "state_name",
            SelfEdge => "self_edge",
            EdgeTwice => "edge_twice",
            EndMarker => "end_marker",
            NoStart => "no_start",
            Unreachable => "unreachable",
            RequiredIn => "required_in",
            StateRename => "state_rename",
            UniquePlaced => "unique_placed",
            Default => "default",
            FlowLine => "flow_line",
        }
    }
}

/// A refused schema: where, which rule, and the name the rule is about (an entity, field, clause or state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError {
    pub line: usize,
    pub col: usize,
    pub rule: Rule,
    pub subject: String,
}

impl fmt::Display for SchemaError {
    /// For developers: the code, not a sentence (§19 A).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {} {}", self.line, self.col, self.rule.code(), self.subject)
    }
}

impl std::error::Error for SchemaError {}

fn err<T>(line: usize, col: usize, rule: Rule, subject: impl Into<String>) -> Result<T, SchemaError> {
    Err(SchemaError { line, col, rule, subject: subject.into() })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Text,
    Int,
    Real,
    Bool,
    Date,
    Datetime,
    Rank,
    /// The values: from `one of`, or the states of the field's state diagram.
    Enum(Vec<String>),
    /// A reference: the name of the target entity.
    Ref(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Front,
    Heading,
    Body,
    Section(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// Given by the caller (§5).
    User,
    /// Made by the engine (§5).
    Time,
    /// Made by the engine from the record's heading, or given by the caller (§5).
    Slug,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub list: bool,
    pub optional: bool,
    pub unique: bool,
    pub place: Place,
    pub default: Option<String>,
    pub was: Option<String>,
    pub drop: bool,
    /// States in which the field must have a value (§4.5).
    pub required_in: Vec<String>,
    pub line: usize,
    /// For a reference: the target entity's file template, from which its link's path is made (§11).
    pub target_file: Option<Template>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Lit(String),
    Key,
    Bucket,
    Slice(usize, usize),
    /// The key of the record's owner: a required single reference of the entity, whose value is the path's and
    /// is written nowhere else (§4.4).
    Owner(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub raw: String,
    pub parts: Vec<Part>,
    /// For a record placed under its owner (`{owner}/…`, §4.4): the owner's template. The record's folder is the
    /// owner's file path without `.md`, so the owner and what it holds sit side by side.
    pub under: Option<Box<Template>>,
    /// For a record kept inside a document (`%% in`, §4.4): where in it.
    pub inside: Option<Inside>,
}

/// The place of a record kept inside a document: the owner's own (`%% in {owner} section T`), or one beside it, one
/// for each owner (`%% in local/{owner}.md section T`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inside {
    pub section: String,
    /// The template of the document beside the owner's; its key is the owner's. `None` for the owner's own.
    pub beside: Option<Box<Template>>,
    /// What the document holds, in declaration order.
    pub titles: Vec<Held>,
    /// For a record of a flow (`%% in {owner} flow T`, §6.2), whose section other entities share: how it reads.
    pub flow: Option<Shown>,
    /// The other templates of the document's folder, when the document is the owner's own.
    before: Vec<Template>,
    after: Vec<Template>,
}

/// The records of one entity in a document: the title of their section and the kind of their keys. Entities of one flow
/// have one title, and each its own place here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub title: String,
    pub kind: KeyKind,
    pub flow: Option<Shown>,
}

/// How a record of a flow reads (§6.2): its title, the first whose `when` holds, and the line under it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub titles: Vec<Title>,
    pub under: Option<Under>,
    pub words: Words,
}

/// The path of a record inside a document: the document's path, `#`, and the record's key. No key and no template
/// holds a `#`.
pub fn split_inside(path: &str) -> (&str, Option<&str>) {
    match path.split_once('#') {
        Some((doc, key)) => (doc, Some(key)),
        None => (path, None),
    }
}

impl Template {
    /// The template of the document that holds this entity's records, for an entity kept inside one.
    fn document(&self) -> Option<&Template> {
        let i = self.inside.as_ref()?;
        i.beside.as_deref().or(self.under.as_deref())
    }

    /// The path of the document that holds the records of the owner `owner`.
    pub fn doc_path(&self, owner: &str) -> Option<String> {
        self.document()?.path_of(owner)
    }

    /// The owner whose records the file at `rel` holds, when it is such a document. A document out of its place is
    /// still its owner's: its name is the owner's key, as it is for the owner's own record.
    pub fn owner_of_doc(&self, rel: &str) -> Option<String> {
        let (i, d) = (self.inside.as_ref()?, self.document()?);
        if rel.split('/').next()? != d.folder() {
            return None;
        }
        let ours = d.match_path(rel).is_some()
            || (i.before.is_empty() && !i.after.iter().any(|t| t.match_path(rel).is_some()));
        let key = crate::key::nfc(rel.rsplit('/').next()?.strip_suffix(".md")?).into_owned();
        ours.then_some(key)
    }

    /// The collection folder: the first segment of the template (of the owner's, for a record under its owner).
    pub fn folder(&self) -> &str {
        if let Some(d) = self.document() {
            return d.folder();
        }
        match &self.under {
            Some(u) => u.folder(),
            None => self.raw.split('/').next().unwrap_or(""),
        }
    }

    /// The template written out, an owner's token replaced by the owner's template without `.md`: what a path of
    /// this entity looks like, segment by segment.
    pub fn expanded(&self) -> String {
        match &self.under {
            Some(u) => {
                let rest = self.raw.split_once('/').map_or("", |x| x.1);
                format!("{}/{rest}", u.expanded().trim_end_matches(".md"))
            }
            None => self.raw.clone(),
        }
    }

    /// The template with its key's token named `key`, whatever the schema calls it: one template however two entities
    /// name their reference to its owner.
    fn expanded_by_key(&self) -> String {
        self.parts
            .iter()
            .map(|p| match p {
                Part::Lit(s) => s.clone(),
                Part::Key | Part::Owner(_) => "{key}".into(),
                Part::Bucket => "{key:bucket}".into(),
                Part::Slice(a, b) => format!("{{key:{a}..{b}}}"),
            })
            .collect()
    }

    /// The path of the record with this key, relative to the store root (§4.4). `None` when a slice reaches past
    /// the end of the key, or the template places a record under its owner (`path_with`).
    pub fn path_of(&self, key: &str) -> Option<String> {
        self.path_with(key, None)
    }

    /// The path of the record with this key and, for a record under its owner, the owner's key. `None` when a
    /// slice reaches past the end of the key or the owner is missing.
    pub fn path_with(&self, key: &str, owner: Option<&str>) -> Option<String> {
        if self.inside.is_some() {
            return Some(format!("{}#{key}", self.doc_path(owner?)?));
        }
        let mut out = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(s) => out.push_str(s),
                Part::Key => out.push_str(key),
                Part::Bucket => out.push_str(&bucket(key)),
                Part::Slice(a, b) => out.push_str(key.get(*a..*b)?),
                Part::Owner(_) => out.push_str(&self.owner_dir(owner?)?),
            }
        }
        Some(out)
    }

    /// The owner field, for a record placed under its owner.
    pub fn owner(&self) -> Option<&str> {
        self.parts.iter().find_map(|p| if let Part::Owner(f) = p { Some(f.as_str()) } else { None })
    }

    /// The key and the owner's key of the record file at `rel`, when `rel` is a path this template makes.
    pub fn match_path(&self, rel: &str) -> Option<(String, Option<String>)> {
        if self.inside.is_some() {
            let (doc, key) = split_inside(rel);
            return Some((crate::key::nfc(key?).into_owned(), Some(self.owner_of_doc(doc)?)));
        }
        // a path is compared in NFC: a name in NFD is the same name (§5)
        let rel = &*crate::key::nfc(rel);
        let key = rel.rsplit('/').next()?.strip_suffix(".md")?;
        let owner = match &self.under {
            None => None,
            Some(u) => {
                // the owner's path is the first segments of `rel`, as many as the owner's template has
                let n = u.expanded().split('/').count();
                let segs: Vec<&str> = rel.split('/').collect();
                if segs.len() <= n {
                    return None;
                }
                let (k, _) = u.match_path(&format!("{}.md", segs[..n].join("/")))?;
                Some(k)
            }
        };
        (self.path_with(key, owner.as_deref()).as_deref() == Some(rel)).then(|| (key.to_string(), owner))
    }

    /// The folder that holds every record of the owner `owner`: the owner's file path without `.md`.
    pub fn owner_dir(&self, owner: &str) -> Option<String> {
        if self.inside.is_some() {
            return None;
        }
        let p = self.under.as_ref()?.path_of(owner)?;
        Some(p.strip_suffix(".md")?.to_string())
    }

    /// Which section of its document holds this entity's records.
    pub fn section_at(&self) -> Option<usize> {
        let i = self.inside.as_ref()?;
        i.titles.iter().position(|h| h.title == i.section && h.flow == i.flow)
    }

    /// What moves with the owner when the owner is renamed: the folder of the records under it, or the document
    /// beside it. `None` for records inside the owner's own file, which go with it.
    pub fn owner_place(&self, owner: &str) -> Option<String> {
        match &self.inside {
            Some(i) => i.beside.as_ref()?.path_of(owner),
            None => self.owner_dir(owner),
        }
    }

    /// Whether some path could be made by both templates: the same number of segments, and no segment whose
    /// literals differ. Two entities may share a folder only when no path is theirs both (§4.4).
    pub fn overlaps(&self, other: &Template) -> bool {
        let (a, b) = (self.expanded(), other.expanded());
        let (a, b): (Vec<&str>, Vec<&str>) = (a.split('/').collect(), b.split('/').collect());
        a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| x.contains('{') || y.contains('{') || x == y)
    }
}

/// The letters before the first digit, then the number of those digits divided by 100, then `xx`:
/// `F1234` is `F12xx`. A key with no digit after its letters is bucketed by its first character.
pub fn bucket(key: &str) -> String {
    let prefix: String = key.chars().take_while(|c| !c.is_ascii_digit()).collect();
    let digits: String = key[prefix.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
    match digits.parse::<u128>() {
        Ok(n) if !digits.is_empty() => format!("{prefix}{}xx", n / 100),
        _ => key.chars().next().map(String::from).unwrap_or_default(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    pub name: String,
    pub file: Template,
    pub key_name: String,
    pub key_kind: KeyKind,
    /// Every field but the key, in record order: the box's fields in box order, then the references in
    /// relationship order (§4.1).
    pub fields: Vec<Field>,
    pub line: usize,
    /// The templates of the entities declared before this one in the same folder (§4.4): a path one of them makes
    /// is theirs. Empty when the folder is this entity's alone.
    pub before: Vec<Template>,
    /// The templates of the entities declared after this one in the same folder.
    pub after: Vec<Template>,
    /// The sections of records of other entities that this entity's file holds (`%% in`), in declaration order.
    pub holds: Vec<Held>,
}

impl Entity {
    /// Whether this entity's records are kept inside a document.
    pub fn is_inside(&self) -> bool {
        self.file.inside.is_some()
    }

    /// The sections of records in the files this entity's records are in: its own when it holds some, else those of
    /// the document it is kept in. Empty for an entity whose file is its record alone.
    pub fn titles(&self) -> &[Held] {
        match &self.file.inside {
            Some(i) => &i.titles,
            None => &self.holds,
        }
    }

    /// Whether the record file at `rel`, under this entity's folder, is this entity's: it is at this entity's
    /// template path, or at no path of another entity of the folder and this entity is the folder's first (a file
    /// out of every template's place is reported as misplaced by one entity).
    pub fn claims(&self, rel: &str) -> bool {
        if self.before.is_empty() && self.after.is_empty() {
            return true;
        }
        self.file.match_path(rel).is_some()
            || (self.before.is_empty() && !self.after.iter().any(|t| t.match_path(rel).is_some()))
    }

    /// The path of the record `key` whose fields are `fields` (the owner's key among them, for a record placed
    /// under its owner). `None` when the template cannot place it.
    pub fn path_for(&self, key: &str, fields: &crate::value::Fields) -> Option<String> {
        let owner = self.file.owner().and_then(|o| match fields.get(o) {
            Some(crate::value::Value::Str(k)) => Some(k.as_str()),
            _ => None,
        });
        self.file.path_with(key, owner)
    }

    /// Whether another entity keeps records in this entity's folder.
    pub fn shares_folder(&self) -> bool {
        !(self.before.is_empty() && self.after.is_empty())
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
}

/// The transitions of one enum field (§4.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub entity: String,
    pub field: String,
    /// In the order of first mention.
    pub states: Vec<String>,
    pub starts: Vec<String>,
    pub edges: Vec<Edge>,
    /// `(old, new)` from `%% was <old> <new>`.
    pub renames: Vec<(String, String)>,
    pub line: usize,
}

impl Machine {
    /// The states that an edge leaves `from` for.
    pub fn next(&self, from: &str) -> Vec<&str> {
        self.edges.iter().filter(|e| e.from == from).map(|e| e.to.as_str()).collect()
    }

    pub fn allows(&self, from: &str, to: &str) -> bool {
        self.edges.iter().any(|e| e.from == from && e.to == to)
    }

    /// Every state that some path of edges reaches from `from` (not `from` itself unless a cycle returns to it).
    pub fn reachable(&self, from: &str) -> HashSet<String> {
        let mut seen = HashSet::new();
        let mut queue: VecDeque<&str> = self.next(from).into_iter().collect();
        while let Some(s) = queue.pop_front() {
            if seen.insert(s.to_string()) {
                queue.extend(self.next(s));
            }
        }
        seen
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    /// In declaration order.
    pub entities: Vec<Entity>,
    pub machines: Vec<Machine>,
    /// `%% version n` between the blocks of the erDiagram; 0 when it has none (§12.1).
    pub version: u64,
}

impl Schema {
    /// Whether the records of `self` are where `other` looks for them.
    pub fn places_as(&self, other: &Schema) -> bool {
        self.entities.iter().all(|e| other.entity(&e.name).is_none_or(|o| o.file.raw == e.file.raw))
    }

    pub fn entity(&self, name: &str) -> Option<&Entity> {
        self.entities.iter().find(|e| e.name == name)
    }

    /// The entities whose records the files at `paths` hold, in declaration order; `None` when one of them is no
    /// record file, so that any may have changed.
    pub fn entities_at(&self, paths: &[String]) -> Option<Vec<&str>> {
        let mut out = vec![false; self.entities.len()];
        for p in paths {
            if !p.ends_with(".md") || !p.contains('/') || p.ends_with("/index.md") {
                return None;
            }
            let mut any = false;
            for (i, e) in self.entities.iter().enumerate() {
                let here = if e.is_inside() {
                    e.file.owner_of_doc(p).is_some()
                } else {
                    p.split('/').next() == Some(e.file.folder()) && e.claims(p)
                };
                out[i] |= here;
                any |= here;
            }
            if !any {
                return None;
            }
        }
        Some(self.entities.iter().zip(out).filter(|(_, x)| *x).map(|(e, _)| e.name.as_str()).collect())
    }

    pub fn machine(&self, entity: &str, field: &str) -> Option<&Machine> {
        self.machines.iter().find(|m| m.entity == entity && m.field == field)
    }

    /// Read the schema of a store from the text of its root `index.md`.
    pub fn from_index(text: &str) -> Result<Schema, SchemaError> {
        let blocks = mermaid_blocks(text);
        let mut er = None;
        let mut states = Vec::new();
        for (first_line, body) in &blocks {
            match block_kind(body) {
                BlockKind::Er => {
                    if er.is_some() {
                        return err(*first_line, 1, Rule::ErBlockCount, "");
                    }
                    er = Some((*first_line, body.as_str()));
                }
                BlockKind::State => states.push((*first_line, body.as_str())),
                BlockKind::StateV1 => return err(*first_line, 1, Rule::Syntax, "stateDiagram"),
                BlockKind::Other => {}
            }
        }
        let Some((line, body)) = er else { return err(1, 1, Rule::ErBlockCount, "") };
        let mut entities = parse_er(body, line)?;
        let mut machines = Vec::new();
        for (line, body) in states {
            machines.push(parse_state(body, line)?);
        }
        bind(&mut entities, &machines)?;
        check_flows(&entities)?;
        Ok(Schema { entities, machines, version: version_of(body, line)? })
    }

    /// Read only an erDiagram block (the text after the opening fence), numbering its first line `first_line`.
    pub fn from_er(text: &str, first_line: usize) -> Result<Schema, SchemaError> {
        let mut entities = parse_er(text, first_line)?;
        bind(&mut entities, &[])?;
        check_flows(&entities)?;
        Ok(Schema { entities, machines: Vec::new(), version: version_of(text, first_line)? })
    }
}

/// The one `%% version n` line of an erDiagram, outside its entities.
fn version_of(text: &str, first_line: usize) -> Result<u64, SchemaError> {
    let mut found = None;
    for (i, raw) in text.lines().enumerate() {
        let Some(v) = raw.trim().strip_prefix("%% version ") else { continue };
        match v.trim().parse::<u64>() {
            Ok(n) if n > 0 && found.is_none() => found = Some(n),
            _ => return err(first_line + i, indent(raw), Rule::Version, raw.trim()),
        }
    }
    Ok(found.unwrap_or(0))
}

enum BlockKind {
    Er,
    State,
    StateV1,
    Other,
}

fn block_kind(body: &str) -> BlockKind {
    let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let mut first = lines.next().unwrap_or("");
    if first == "---" {
        // mermaid frontmatter: skip to its closing line
        for l in lines.by_ref() {
            if l == "---" {
                break;
            }
        }
        first = lines.next().unwrap_or("");
    }
    match first {
        "erDiagram" => BlockKind::Er,
        "stateDiagram-v2" => BlockKind::State,
        "stateDiagram" => BlockKind::StateV1,
        _ => BlockKind::Other,
    }
}

/// The ```` ```mermaid ```` blocks of a markdown text: (line number of the block's first line, its text).
fn mermaid_blocks(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut cur: Option<(usize, String)> = None;
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        match &mut cur {
            None if line.trim_end() == "```mermaid" => cur = Some((n + 1, String::new())),
            None => {}
            Some(_) if line.trim_end() == "```" => out.push(cur.take().unwrap_or_default()),
            Some((_, body)) => {
                body.push_str(line);
                body.push('\n');
            }
        }
    }
    out
}

fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some('a'..='z')) && c.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

fn is_word(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(c) if c.is_ascii_alphanumeric())
        && c.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

fn indent(raw: &str) -> usize {
    raw.len() - raw.trim_start().len() + 1
}

struct Open {
    name: String,
    line: usize,
    key: Option<(String, KeyKind)>,
    file: Option<Template>,
    fields: Vec<Field>,
}

struct Rel {
    line: usize,
    col: usize,
    target: String,
    mark: String,
    hold: String,
    holder: String,
    name: String,
    clauses: Option<String>,
}

fn parse_er(text: &str, first_line: usize) -> Result<Vec<Entity>, SchemaError> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(head) = lines.iter().position(|l| !l.trim().is_empty()) else {
        return err(first_line, 1, Rule::ErBlockCount, "");
    };
    if lines[head].trim() != "erDiagram" {
        return err(first_line + head, 1, Rule::ErBlockCount, "");
    }
    let mut entities: Vec<Entity> = Vec::new();
    let mut rels = Vec::new();
    // the entity being read: name, line, key, file template, fields
    let mut cur: Option<Open> = None;
    for (i, raw) in lines.iter().enumerate().skip(head + 1) {
        let n = first_line + i;
        let s = raw.trim();
        let col = indent(raw);
        if s.is_empty() {
            continue;
        }
        let Some(Open { name, line: eline, key, file, fields }) = &mut cur else {
            if s.starts_with("%%") {
                continue; // a remark between blocks: free text
            }
            if let Some(name) = s.strip_suffix(" {") {
                if !is_name(name) {
                    return err(n, col, Rule::Syntax, s);
                }
                if entities.iter().any(|e| e.name == name) {
                    return err(n, col, Rule::EntityTwice, name);
                }
                cur = Some(Open { name: name.to_string(), line: n, key: None, file: None, fields: Vec::new() });
                continue;
            }
            rels.push(parse_rel(s, n, col)?);
            continue;
        };
        if s == "}" {
            let Some((key_name, key_kind)) = key.take() else { return err(n, col, Rule::NoKey, name.as_str()) };
            let Some(mut file) = file.take() else { return err(n, col, Rule::FileLine, name.as_str()) };
            check_template(&mut file, &key_name, *eline)?;
            entities.push(Entity {
                name: name.clone(),
                file,
                key_name,
                key_kind,
                fields: std::mem::take(fields),
                line: *eline,
                before: Vec::new(),
                after: Vec::new(),
                holds: Vec::new(),
            });
            cur = None;
            continue;
        }
        if let Some(rest) = s.strip_prefix("%%") {
            let t = rest.trim_start();
            match (t.strip_prefix("file "), t.strip_prefix("in ")) {
                (Some(tpl), _) if file.is_none() && !tpl.contains(char::is_whitespace) => {
                    *file = Some(parse_template(tpl, n, col)?);
                }
                (_, Some(rest)) if file.is_none() => {
                    *file = Some(parse_inside(rest.trim_start(), n, col)?);
                }
                _ if ["line ", "under ", "words "].iter().any(|w| t.starts_with(w)) => {
                    let Some(shown) = file.as_mut().and_then(|f| f.inside.as_mut()).and_then(|i| i.flow.as_mut())
                    else {
                        return err(n, col, Rule::FlowLine, s);
                    };
                    let read = if let Some(p) = t.strip_prefix("line ") {
                        Title::parse(p.trim()).map(|x| shown.titles.push(x))
                    } else if let Some(p) = t.strip_prefix("words ") {
                        let new = |x: &(String, _)| shown.words.0.iter().all(|y| y.0 != x.0);
                        Words::parse(p.trim()).filter(new).map(|x| shown.words.0.push(x))
                    } else {
                        let one = shown.under.is_none();
                        t.strip_prefix("under ")
                            .filter(|_| one)
                            .and_then(|p| Under::parse(p.trim()))
                            .map(|x| shown.under = Some(x))
                    };
                    if read.is_none() {
                        return err(n, col, Rule::FlowLine, s);
                    }
                }
                _ => return err(n, col, Rule::FileLine, s),
            }
            continue;
        }
        let (head, comment) = split_comment(s, n, col)?;
        let toks: Vec<&str> = head.split(' ').collect();
        let (ty, fname, keymark) = match toks.as_slice() {
            [t, f] => (*t, *f, None),
            [t, f, k] if *k == "PK" || *k == "UK" => (*t, *f, Some(*k)),
            _ => return err(n, col, Rule::Syntax, s),
        };
        if !is_name(fname) {
            return err(n, col, Rule::Syntax, fname);
        }
        let (base, list) = match ty.strip_suffix("[]") {
            Some(b) => (b, true),
            None => (ty, false),
        };
        if keymark == Some("PK") {
            let kind = match (base, list, &comment) {
                ("key", false, None) => KeyKind::User,
                ("timekey", false, None) => KeyKind::Time,
                ("slugkey", false, None) => KeyKind::Slug,
                _ => return err(n, col, Rule::KeyField, fname),
            };
            if key.is_some() {
                return err(n, col, Rule::KeyField, fname);
            }
            *key = Some((fname.to_string(), kind));
            continue;
        }
        let ty = match base {
            "text" => Type::Text,
            "int" => Type::Int,
            "real" => Type::Real,
            "bool" => Type::Bool,
            "date" => Type::Date,
            "datetime" => Type::Datetime,
            "rank" => Type::Rank,
            "enum" => Type::Enum(Vec::new()),
            "key" | "timekey" | "slugkey" => return err(n, col, Rule::KeyTypeElsewhere, base),
            _ => return err(n, col, Rule::UnknownType, base),
        };
        let mut f = Field {
            name: fname.to_string(),
            ty,
            list,
            optional: false,
            unique: keymark == Some("UK"),
            place: Place::Front,
            default: None,
            was: None,
            drop: false,
            required_in: Vec::new(),
            line: n,
            target_file: None,
        };
        let mut one_of = None;
        for (word, arg) in clauses(comment.as_deref().unwrap_or(""), n, col, ATTR_CLAUSES)? {
            match word {
                "optional" => f.optional = true,
                "heading" => f.place = Place::Heading,
                "body" => f.place = Place::Body,
                "section" => f.place = Place::Section(arg.to_string()),
                "one of" => one_of = Some(arg.split(" | ").map(str::to_string).collect::<Vec<_>>()),
                "default" => f.default = Some(arg.to_string()),
                "was" => f.was = Some(arg.to_string()),
                "drop" => f.drop = true,
                "required in" => f.required_in = arg.split(" | ").map(str::to_string).collect(),
                _ => unreachable!("clauses() returns only allowed words"),
            }
        }
        match (&mut f.ty, one_of) {
            (Type::Enum(values), Some(v)) => {
                let distinct: HashSet<&String> = v.iter().collect();
                if v.iter().any(|x| !is_word(x)) || distinct.len() != v.len() {
                    return err(n, col, Rule::EnumValues, fname);
                }
                *values = v;
            }
            (Type::Enum(_), None) => {} // its values come from a state diagram, checked in bind()
            (_, Some(_)) => return err(n, col, Rule::EnumValues, fname),
            (_, None) => {}
        }
        if f.place != Place::Front && (f.ty != Type::Text || f.list) {
            return err(n, col, Rule::PlaceNotText, fname);
        }
        if f.list && f.optional {
            return err(n, col, Rule::OptionalList, fname);
        }
        if f.unique && f.place != Place::Front {
            return err(n, col, Rule::UniquePlaced, fname);
        }
        if f.ty == Type::Rank && fields.iter().any(|x| x.ty == Type::Rank) {
            return err(n, col, Rule::RankTwice, fname);
        }
        fields.push(f);
    }
    if let Some(Open { name, line, .. }) = cur {
        return err(line, 1, Rule::EntityNotClosed, name);
    }
    for r in rels {
        let names: Vec<&str> = entities.iter().map(|e| e.name.as_str()).collect();
        if !names.contains(&r.target.as_str()) {
            return err(r.line, r.col, Rule::UnknownEntity, r.target);
        }
        if !names.contains(&r.holder.as_str()) {
            return err(r.line, r.col, Rule::UnknownEntity, r.holder);
        }
        let list = r.mark == "}o";
        let unique = r.hold == "o|";
        if list && unique {
            return err(r.line, r.col, Rule::ListUnique, r.name);
        }
        let mut f = Field {
            name: r.name.clone(),
            ty: Type::Ref(r.target.clone()),
            list,
            optional: r.mark == "|o",
            unique,
            place: Place::Front,
            default: None,
            was: None,
            drop: false,
            required_in: Vec::new(),
            line: r.line,
            target_file: None,
        };
        for (word, arg) in clauses(r.clauses.as_deref().unwrap_or(""), r.line, r.col, &["was", "drop"])? {
            match word {
                "was" => f.was = Some(arg.to_string()),
                _ => f.drop = true,
            }
        }
        if let Some(e) = entities.iter_mut().find(|e| e.name == r.holder) {
            e.fields.push(f);
        }
    }
    let files: HashMap<String, Template> = entities.iter().map(|e| (e.name.clone(), e.file.clone())).collect();
    for e in &mut entities {
        for f in &mut e.fields {
            if let Type::Ref(t) = &f.ty {
                f.target_file = files.get(t).cloned();
            }
        }
    }
    for e in &mut entities {
        // the references' section: no field takes its title
        if let Some(f) = e.fields.iter().find(|f| f.place == Place::Section(crate::record::LINKS.to_string())) {
            return err(f.line, 1, Rule::SectionReserved, crate::record::LINKS);
        }
        e.fields.sort_by_key(|f| (matches!(f.ty, Type::Ref(_)), f.line));
        let mut seen = HashSet::from([e.key_name.as_str()]);
        for f in &e.fields {
            if !seen.insert(f.name.as_str()) {
                return err(f.line, 1, Rule::FieldTwice, f.name.as_str());
            }
        }
        if e.fields.iter().filter(|f| f.place == Place::Heading).count() > 1 {
            return err(e.line, 1, Rule::HeadingTwice, e.name.as_str());
        }
        if e.key_kind == KeyKind::Slug && !e.fields.iter().any(|f| f.place == Place::Heading) {
            return err(e.line, 1, Rule::SlugWithoutHeading, e.name.as_str());
        }
        if e.fields.iter().filter(|f| f.place == Place::Body).count() > 1 {
            return err(e.line, 1, Rule::BodyTwice, e.name.as_str());
        }
        let mut titles = HashSet::new();
        for f in &e.fields {
            if let Place::Section(t) = &f.place
                && !titles.insert(t.as_str())
            {
                return err(f.line, 1, Rule::SectionTwice, t.as_str());
            }
        }
    }
    // an owner token names a required single reference of the entity, to an entity that is under no owner itself;
    // the record takes the owner's template, beside whose files it is placed
    let plain: HashMap<String, Template> = entities.iter().map(|e| (e.name.clone(), e.file.clone())).collect();
    for e in &mut entities {
        let Some(o) = e.file.owner().map(str::to_string) else { continue };
        let target = e.fields.iter().find(|f| f.name == o && !f.list && !f.optional).and_then(|f| match &f.ty {
            Type::Ref(t) => Some(t.clone()),
            _ => None,
        });
        match target.and_then(|t| plain.get(&t)) {
            Some(u) if u.owner().is_none() => e.file.under = Some(Box::new(u.clone())),
            _ => return err(e.line, 1, Rule::Owner, o.as_str()),
        }
    }
    place_inside(&mut entities)?;
    // entities may share a folder (records placed under their owner's) when no path is both theirs
    for (i, e) in entities.iter().enumerate() {
        if e.is_inside() {
            continue;
        }
        if entities[..i]
            .iter()
            .filter(|o| !o.is_inside())
            .any(|o| o.file.folder() == e.file.folder() && o.file.overlaps(&e.file))
        {
            return err(e.line, 1, Rule::FolderShared, e.file.folder());
        }
    }
    // a record inside a document has no path of its own in the folder
    let all: Vec<(String, Template)> = entities
        .iter()
        .map(|e| (if e.is_inside() { String::new() } else { e.file.folder().to_string() }, e.file.clone()))
        .collect();
    for (i, e) in entities.iter_mut().enumerate().filter(|(_, e)| !e.is_inside()) {
        let folder = e.file.folder().to_string();
        e.before = all[..i].iter().filter(|(f, _)| *f == folder).map(|(_, t)| t.clone()).collect();
        e.after = all[i + 1..].iter().filter(|(f, _)| *f == folder).map(|(_, t)| t.clone()).collect();
    }
    // what else is in the folder of an owner's own document says which of its files are the owner's
    let own: HashMap<String, (Vec<Template>, Vec<Template>)> =
        entities.iter().map(|e| (e.name.clone(), (e.before.clone(), e.after.clone()))).collect();
    for e in &mut entities {
        let target = owner_entity(e);
        if let Some(i) = e.file.inside.as_mut().filter(|i| i.beside.is_none())
            && let Some((b, a)) = target.and_then(|t| own.get(&t))
        {
            (i.before, i.after) = (b.clone(), a.clone());
        }
    }
    // last, so that a field has its target's template whole
    let files: HashMap<String, Template> = entities.iter().map(|e| (e.name.clone(), e.file.clone())).collect();
    for e in &mut entities {
        for f in &mut e.fields {
            if let Type::Ref(t) = &f.ty {
                f.target_file = files.get(t).cloned();
            }
        }
    }
    Ok(entities)
}

/// The entity an entity's owner reference names.
fn owner_entity(e: &Entity) -> Option<String> {
    match &e.field(e.file.owner()?)?.ty {
        Type::Ref(t) => Some(t.clone()),
        _ => None,
    }
}

/// Settle the entities kept inside a document (§4.4): the sections of each document, in declaration order, each title
/// once in it, and the folder of the documents beside an owner, which holds nothing else.
fn place_inside(entities: &mut [Entity]) -> Result<(), SchemaError> {
    // a document: its owner's entity, and its template when it is not the owner's own
    let doc = |e: &Entity| {
        let i = e.file.inside.as_ref()?;
        Some((owner_entity(e)?, i.beside.as_ref().map(|b| b.expanded_by_key())))
    };
    type Document = (String, Option<String>);
    let mut held: Vec<(Document, Vec<Held>)> = Vec::new();
    for e in entities.iter() {
        let (Some(d), Some(i)) = (doc(e), &e.file.inside) else { continue };
        if i.section == crate::record::LINKS {
            return err(e.line, 1, Rule::SectionReserved, i.section.as_str());
        }
        let own = entities.iter().find(|x| x.name == d.0 && d.1.is_none());
        if own.is_some_and(|o| o.fields.iter().any(|f| f.place == Place::Section(i.section.clone()))) {
            return err(e.line, 1, Rule::SectionTwice, i.section.as_str());
        }
        if let Some(b) = &i.beside {
            let taken = entities.iter().any(|o| match &o.file.inside {
                None => o.file.under.is_none() && o.file.folder() == b.folder(),
                Some(x) => x.beside.as_ref().is_some_and(|y| y.folder() == b.folder()) && doc(o) != Some(d.clone()),
            });
            if taken {
                return err(e.line, 1, Rule::FolderShared, b.folder());
            }
        }
        let row = Held { title: i.section.clone(), kind: e.key_kind, flow: i.flow.clone() };
        match held.iter_mut().find(|(k, _)| *k == d) {
            Some((_, titles)) => {
                // the records of a flow are of several entities, all of them its own
                if titles.iter().any(|h| h.title == i.section && (h.flow.is_none() || i.flow.is_none())) {
                    return err(e.line, 1, Rule::SectionTwice, i.section.as_str());
                }
                titles.push(row);
            }
            None => held.push((d, vec![row])),
        }
    }
    for e in entities.iter_mut() {
        let of = doc(e).unwrap_or((e.name.clone(), None));
        let titles = held.iter().find(|(k, _)| *k == of).map(|(_, t)| t.clone()).unwrap_or_default();
        match &mut e.file.inside {
            Some(i) => i.titles = titles,
            None => e.holds = titles,
        }
    }
    Ok(())
}

/// Every record of a flow has one title and reads back from it (§6.2). Its key is a `timekey`: a flow is in the order
/// of time, and its records are of several entities, whose keys must not meet.
fn check_flows(entities: &[Entity]) -> Result<(), SchemaError> {
    let mut all: Vec<(String, Option<String>, &str, &Title)> = Vec::new();
    for e in entities {
        let Some((i, shown)) = e.file.inside.as_ref().and_then(|i| Some((i, i.flow.as_ref()?))) else { continue };
        let bad = |what: &str| err(e.line, 1, Rule::FlowLine, what);
        if e.key_kind != KeyKind::Time {
            return bad(&e.key_name);
        }
        // a value that stands in a line of the document: one, and not the owner's key, which is the document's
        let field = |name: &str| {
            e.field(name).filter(|f| {
                !f.list && matches!(f.place, Place::Front | Place::Heading) && e.file.owner() != Some(f.name.as_str())
            })
        };
        // the last title is of every record the others leave, and only the last
        let last = shown.titles.len().checked_sub(1);
        if last.is_none() {
            return bad(&e.name);
        }
        for (n, t) in shown.titles.iter().enumerate() {
            if t.when.is_empty() != (Some(n) == last) {
                return bad(&t.part.before);
            }
            if let Some(f) = &t.part.field
                && field(f).is_none_or(|f| (f.optional && t.bare().is_none()) || matches!(f.ty, Type::Ref(_)))
            {
                return bad(f);
            }
            for (name, v) in &t.when {
                let ok = field(name).is_some_and(|f| matches!(&f.ty, Type::Enum(vs) if vs.contains(v)));
                if !ok {
                    return bad(name);
                }
            }
        }
        if let Some(u) = &shown.under {
            for p in &u.0 {
                let name = p.field.as_deref().unwrap_or_default();
                let Some(f) = field(name) else { return bad(name) };
                // a reference is a link, and only a reference is
                let link = p.before.starts_with('[') && p.before.ends_with("](") && p.after.starts_with(')');
                let said = |t: &Title| t.part.field.as_deref() == Some(name);
                // the link alone must say the key: the anchor of a record of a section has lost its dots and case
                let lost = f.target_file.as_ref().and_then(|t| t.inside.as_ref()).is_some_and(|i| i.flow.is_none());
                if link != matches!(f.ty, Type::Ref(_)) || lost || shown.titles.iter().any(said) {
                    return bad(name);
                }
            }
            // what a title says already is left out of the line under it
            let told = |name: &str| shown.titles.iter().any(|t| t.when.iter().any(|(w, _)| w == name));
            if let Some(p) = u.ambiguous(&|name| told(name) || field(name).is_some_and(|f| f.optional)) {
                return bad(p.field.as_deref().unwrap_or_default());
            }
        }
        // words for the values of a field that a line shows
        for (name, pairs) in &shown.words.0 {
            let here = |p: &crate::flow::Part| p.field.as_deref() == Some(name);
            let shows = shown.titles.iter().any(|t| here(&t.part)) || shown.under.iter().any(|u| u.0.iter().any(here));
            let known = |f: &Field| match &f.ty {
                Type::Enum(vs) => pairs.iter().all(|(v, _)| vs.contains(v)),
                t => *t == Type::Text,
            };
            if !shows || !field(name).is_some_and(known) {
                return bad(name);
            }
        }
        let beside = i.beside.as_ref().map(|b| b.raw.clone());
        for t in &shown.titles {
            let here = (owner_entity(e).unwrap_or_default(), beside.clone(), i.section.as_str());
            if all.iter().any(|(o, b, s, x)| (o, b, *s) == (&here.0, &here.1, here.2) && x.clashes(t)) {
                return bad(&t.part.before);
            }
            all.push((here.0, here.1, here.2, t));
        }
    }
    Ok(())
}

const ATTR_CLAUSES: &[&str] =
    &["optional", "heading", "body", "drop", "one of", "section", "default", "was", "required in"];

/// Split `<head> "<comment>"`: the comment is the quoted tail; a quote anywhere else is a syntax error.
fn split_comment(s: &str, n: usize, col: usize) -> Result<(&str, Option<String>), SchemaError> {
    match s.find('"') {
        None => Ok((s, None)),
        Some(q) => {
            let tail = &s[q + 1..];
            match tail.strip_suffix('"') {
                Some(c) if !c.contains('"') && s[..q].ends_with(' ') => Ok((&s[..q - 1], Some(c.to_string()))),
                _ => err(n, col, Rule::Syntax, s),
            }
        }
    }
}

fn clauses<'a>(text: &'a str, n: usize, col: usize, allowed: &[&str]) -> Result<Vec<(&'a str, &'a str)>, SchemaError> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    if text.is_empty() {
        return Ok(out);
    }
    for c in text.split(", ") {
        let (word, arg) = match c {
            "optional" | "heading" | "body" | "drop" => (c, ""),
            _ => {
                let found = ["one of ", "section ", "default ", "was ", "required in "]
                    .iter()
                    .find_map(|p| c.strip_prefix(p).filter(|a| !a.is_empty()).map(|a| (p.trim_end(), a)));
                match found {
                    Some(x) => x,
                    None => return err(n, col, Rule::UnknownClause, c),
                }
            }
        };
        if !allowed.contains(&word) {
            return err(n, col, Rule::ClauseNotAllowed, word);
        }
        if out.iter().any(|(w, _)| *w == word) {
            return err(n, col, Rule::ClauseTwice, word);
        }
        out.push((word, arg));
    }
    Ok(out)
}

/// `<target> <mark>--<hold> <holder> : <name>` or `… : "<name>[, was <old>][, drop]"`.
fn parse_rel(s: &str, n: usize, col: usize) -> Result<Rel, SchemaError> {
    let bad = || err(n, col, Rule::Syntax, s);
    let Some((left, label)) = s.split_once(" : ") else { return bad() };
    let toks: Vec<&str> = left.split(' ').collect();
    let [target, rel, holder] = toks.as_slice() else { return bad() };
    if rel.len() != 6 || !rel.is_ascii() || &rel[2..4] != "--" {
        return bad();
    }
    let (mark, hold) = (&rel[..2], &rel[4..]);
    if !matches!(mark, "|o" | "||" | "}o") || !matches!(hold, "o{" | "o|") || !is_name(target) || !is_name(holder) {
        return bad();
    }
    let (name, clauses) = match label.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
        Some(inner) => match inner.split_once(", ") {
            Some((nm, rest)) => (nm, Some(rest.to_string())),
            None => (inner, None),
        },
        None => (label, None),
    };
    if !is_name(name) {
        return bad();
    }
    Ok(Rel {
        line: n,
        col,
        target: target.to_string(),
        mark: mark.to_string(),
        hold: hold.to_string(),
        holder: holder.to_string(),
        name: name.to_string(),
        clauses,
    })
}

fn parse_template(raw: &str, n: usize, col: usize) -> Result<Template, SchemaError> {
    let mut parts = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        match rest.find('{') {
            Some(0) => {
                let Some(end) = rest.find('}') else { return err(n, col, Rule::Template, raw) };
                let tok = &rest[1..end];
                let part = match tok.split_once(':') {
                    // the key's own token, or an owner's (check_template and the fields decide)
                    None => Part::Owner(tok.to_string()),
                    Some((_, "bucket")) => Part::Bucket,
                    Some((_, slice)) => match slice.split_once("..").map(|(a, b)| (a.parse(), b.parse())) {
                        Some((Ok(a), Ok(b))) if a < b => Part::Slice(a, b),
                        _ => return err(n, col, Rule::Template, raw),
                    },
                };
                // the token's name is checked against the entity's key in check_template()
                parts.push(part);
                rest = &rest[end + 1..];
            }
            Some(i) => {
                parts.push(Part::Lit(rest[..i].to_string()));
                rest = &rest[i..];
            }
            None => {
                parts.push(Part::Lit(rest.to_string()));
                rest = "";
            }
        }
    }
    Ok(Template { raw: raw.to_string(), parts, under: None, inside: None })
}

/// `{owner} section <title>` or `<folder>/…{owner}.md section <title>` (§4.4); `flow` for `section` when entities share
/// it (§6.2).
fn parse_inside(raw: &str, n: usize, col: usize) -> Result<Template, SchemaError> {
    let bad = || err(n, col, Rule::FileLine, raw);
    let Some((place, rest)) = raw.split_once(' ') else { return bad() };
    let (title, flow) = match (rest.strip_prefix("section "), rest.strip_prefix("flow ")) {
        (Some(t), _) => (t, None),
        (_, Some(t)) => (t, Some(Shown::default())),
        _ => return bad(),
    };
    if title.is_empty() || title.trim() != title || place.contains(char::is_whitespace) {
        return bad();
    }
    let t = parse_template(place, n, col)?;
    let Some(owner) = t.owner().map(str::to_string) else { return err(n, col, Rule::Template, raw) };
    let beside = if t.parts.len() == 1 {
        None
    } else {
        let mut d = t;
        check_template(&mut d, &owner, n)?;
        Some(Box::new(d))
    };
    Ok(Template {
        raw: place.to_string(),
        parts: vec![Part::Owner(owner), Part::Key],
        under: None,
        inside: Some(Inside {
            section: title.to_string(),
            beside,
            titles: Vec::new(),
            flow,
            before: Vec::new(),
            after: Vec::new(),
        }),
    })
}

fn check_template(t: &mut Template, key: &str, line: usize) -> Result<(), SchemaError> {
    if t.inside.is_some() {
        return Ok(()); // its document's template was checked where it was read
    }
    for p in &mut t.parts {
        if matches!(p, Part::Owner(f) if f == key) {
            *p = Part::Key;
        }
    }
    let bad = || err(line, 1, Rule::Template, t.raw.as_str());
    let segs: Vec<&str> = t.raw.split('/').collect();
    // the first segment is the collection's folder, or the owner's token: `{owner}/…` places the record beside
    // its owner's file
    let owner_first = t.owner().is_some_and(|f| segs[0] == format!("{{{f}}}"));
    if segs.len() < 2 || !(is_name(segs[0]) || owner_first) || segs.iter().any(|s| s.is_empty() || *s == "..") {
        return bad();
    }
    if !t.raw.ends_with(&format!("{{{key}}}.md")) {
        return bad();
    }
    // every token names the key, but one owner token, the first segment, which the fields check
    let owners = t.parts.iter().filter(|p| matches!(p, Part::Owner(_))).count();
    if owners > 1 || (owners == 1 && !owner_first) {
        return bad();
    }
    let mut rest = t.raw.as_str();
    while let Some(i) = rest.find('{') {
        let end = rest[i..].find('}').map(|e| i + e).unwrap_or(rest.len());
        let tok = &rest[i + 1..end];
        if tok.split(':').next() != Some(key) && Some(tok) != t.owner() {
            return bad();
        }
        rest = rest.get(end + 1..).unwrap_or("");
    }
    Ok(())
}

fn parse_state(text: &str, first_line: usize) -> Result<Machine, SchemaError> {
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    let skip_blank = |i: &mut usize| {
        while *i < lines.len() && lines[*i].trim().is_empty() {
            *i += 1;
        }
    };
    skip_blank(&mut i);
    let mut title = None;
    if lines.get(i).map(|l| l.trim()) == Some("---") {
        i += 1;
        while i < lines.len() && lines[i].trim() != "---" {
            let l = lines[i].trim();
            match l.strip_prefix("title: ") {
                Some(t) if title.is_none() => title = Some((t.trim().to_string(), first_line + i)),
                _ => return err(first_line + i, indent(lines[i]), Rule::StateTitle, l),
            }
            i += 1;
        }
        i += 1;
        skip_blank(&mut i);
    }
    let block_line = first_line + i;
    let Some((title, tline)) = title else { return err(block_line, 1, Rule::StateTitle, "") };
    let Some((entity, field)) = title.split_once('.').filter(|(e, f)| is_name(e) && is_name(f)) else {
        return err(tline, 1, Rule::StateTitle, title);
    };
    let mut m = Machine {
        entity: entity.to_string(),
        field: field.to_string(),
        states: Vec::new(),
        starts: Vec::new(),
        edges: Vec::new(),
        renames: Vec::new(),
        line: tline,
    };
    let note = |m: &mut Machine, s: &str| {
        if !m.states.iter().any(|x| x == s) {
            m.states.push(s.to_string());
        }
    };
    for (j, raw) in lines.iter().enumerate().skip(i + 1) {
        let n = first_line + j;
        let s = raw.trim();
        let col = indent(raw);
        if s.is_empty() {
            continue;
        }
        if let Some(rest) = s.strip_prefix("%%") {
            let t: Vec<&str> = rest.split_whitespace().collect();
            if let ["was", old, new] = t.as_slice() {
                if !is_name(old) || !is_name(new) {
                    return err(n, col, Rule::StateName, s);
                }
                m.renames.push((old.to_string(), new.to_string()));
            }
            continue; // any other %% line is a remark
        }
        let (edge, label) = match s.split_once(" : ") {
            Some((e, l)) if !l.trim().is_empty() => (e, Some(l.trim().to_string())),
            Some(_) => return err(n, col, Rule::Syntax, s),
            None => (s, None),
        };
        let toks: Vec<&str> = edge.split(' ').collect();
        let [from, "-->", to] = toks.as_slice() else { return err(n, col, Rule::Syntax, s) };
        if *to == "[*]" {
            return err(n, col, Rule::EndMarker, *from);
        }
        if !is_name(to) {
            return err(n, col, Rule::StateName, *to);
        }
        if *from == "[*]" {
            if label.is_some() || m.starts.iter().any(|x| x == to) {
                return err(n, col, Rule::Syntax, s);
            }
            m.starts.push(to.to_string());
            note(&mut m, to);
            continue;
        }
        if !is_name(from) {
            return err(n, col, Rule::StateName, *from);
        }
        if from == to {
            return err(n, col, Rule::SelfEdge, *from);
        }
        if m.allows(from, to) {
            return err(n, col, Rule::EdgeTwice, format!("{from} {to}"));
        }
        note(&mut m, from);
        note(&mut m, to);
        m.edges.push(Edge { from: from.to_string(), to: to.to_string(), label });
    }
    if m.starts.is_empty() {
        return err(m.line, 1, Rule::NoStart, title);
    }
    let mut reached: HashSet<String> = m.starts.iter().cloned().collect();
    for s in m.starts.clone() {
        reached.extend(m.reachable(&s));
    }
    if let Some(s) = m.states.iter().find(|s| !reached.contains(*s)) {
        return err(m.line, 1, Rule::Unreachable, s.as_str());
    }
    for (old, new) in &m.renames {
        if !m.states.contains(new) || m.states.contains(old) {
            return err(m.line, 1, Rule::StateRename, format!("{old} {new}"));
        }
    }
    Ok(m)
}

/// Give each machine-bound enum field its states, and check every enum has values and every `required in`.
fn bind(entities: &mut [Entity], machines: &[Machine]) -> Result<(), SchemaError> {
    let mut bound = HashSet::new();
    for m in machines {
        if !bound.insert((m.entity.as_str(), m.field.as_str())) {
            return err(m.line, 1, Rule::MachineTwice, format!("{}.{}", m.entity, m.field));
        }
        let Some(f) = entities
            .iter_mut()
            .find(|e| e.name == m.entity)
            .and_then(|e| e.fields.iter_mut().find(|f| f.name == m.field))
        else {
            return err(m.line, 1, Rule::StateTitle, format!("{}.{}", m.entity, m.field));
        };
        if f.list {
            return err(m.line, 1, Rule::StateTitle, f.name.as_str());
        }
        match &mut f.ty {
            Type::Enum(values) if values.is_empty() => *values = m.states.clone(),
            Type::Enum(_) => return err(m.line, 1, Rule::EnumAndMachine, f.name.as_str()),
            _ => return err(m.line, 1, Rule::StateTitle, f.name.as_str()),
        }
    }
    for e in entities.iter() {
        let own: Vec<&Machine> = machines.iter().filter(|m| m.entity == e.name).collect();
        for f in &e.fields {
            if matches!(&f.ty, Type::Enum(v) if v.is_empty()) {
                return err(f.line, 1, Rule::EnumValues, f.name.as_str());
            }
            if let Some(d) = &f.default
                && !default_fits(f, d)
            {
                return err(f.line, 1, Rule::Default, d.as_str());
            }
            if f.required_in.is_empty() {
                continue;
            }
            let [m] = own.as_slice() else { return err(f.line, 1, Rule::RequiredIn, f.name.as_str()) };
            if let Some(s) = f.required_in.iter().find(|s| !m.states.contains(s)) {
                return err(f.line, 1, Rule::RequiredIn, s.as_str());
            }
        }
    }
    Ok(())
}

/// A default reads as a value of its field by the frontmatter form, and is one of the field's values.
fn default_fits(f: &Field, d: &str) -> bool {
    use crate::value::{Value, is_date, is_datetime, parse_front};
    let Ok(v) = parse_front(f, d) else { return false };
    let items = match &v {
        Value::List(x) => x.clone(),
        x => vec![x.clone()],
    };
    items.iter().all(|x| match (&f.ty, x) {
        (Type::Enum(values), Value::Str(s)) => values.contains(s),
        (Type::Date, Value::Str(s)) => is_date(s),
        (Type::Datetime, Value::Str(s)) => is_datetime(s),
        (Type::Rank, Value::Str(s)) => crate::key::is_rank(s),
        (Type::Ref(_), _) => false,
        (Type::Text, Value::Str(s)) => !s.contains('\n'),
        _ => true,
    })
}
