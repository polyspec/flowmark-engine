"""The store schema: one mermaid erDiagram in the store's index.md (design §4).

A reference parser for the Rust engine: it accepts exactly the subset the design states and refuses any other line,
naming its line and column. It is written so that every rule is one place; the Rust parser ports it.
"""
import re
from dataclasses import dataclass, field

SCALARS = {'key', 'timekey', 'text', 'int', 'real', 'bool', 'date', 'datetime', 'rank', 'enum'}
NAME = r'[a-z][a-z0-9_]*'
TARGET_MARK = {'|o': 'optional', '||': 'required', '}o': 'list'}
HOLDER_MARK = {'o{': False, 'o|': True}  # o| : at most one holder names a target, so the field is unique


class SchemaError(Exception):
    def __init__(self, line, col, msg):
        super().__init__(f'{line}:{col}: {msg}')
        self.line, self.col, self.msg = line, col, msg


@dataclass
class Field:
    name: str
    type: str                 # a scalar type, or the name of the target entity for a reference
    list: bool = False
    optional: bool = False
    ref: bool = False
    values: list = None       # the values of an enum
    place: tuple = ('front',)  # ('front',) | ('heading',) | ('body',) | ('section', title)
    unique: bool = False
    default: str = None
    was: str = None
    drop: bool = False
    line: int = 0


@dataclass
class Entity:
    name: str
    path: str = None
    key: Field = None
    fields: list = field(default_factory=list)  # every field but the key, in record order
    line: int = 0

    def front(self):
        return [f for f in self.fields if f.place == ('front',)]

    def sections(self):
        return [f for f in self.fields if f.place[0] == 'section']


def fenced_schema(index_md):
    """The text and first line number of the one ```mermaid block of an index.md."""
    blocks = list(re.finditer(r'^```mermaid\n(.*?)^```$', index_md, re.M | re.S))
    if len(blocks) != 1:
        raise SchemaError(1, 1, f'an index.md holds one mermaid block, found {len(blocks)}')
    m = blocks[0]
    return m.group(1), index_md[:m.start(1)].count('\n') + 1


def clauses(text, line, col, allowed):
    out = []
    for c in text.split(', '):
        m = re.fullmatch(r'(optional|heading|body|drop)|(one of|section|default|was) (.+)', c)
        if not m:
            raise SchemaError(line, col, f'unknown clause "{c}"')
        word = m.group(1) or m.group(2)
        if word not in allowed:
            raise SchemaError(line, col, f'"{word}" is not allowed here')
        if word in [w for w, _ in out]:
            raise SchemaError(line, col, f'"{word}" twice')
        out.append((word, m.group(3)))
    return out


def parse(text, first_line=1):
    lines = text.split('\n')
    if lines and lines[-1] == '':
        lines.pop()
    if not lines or lines[0].strip() != 'erDiagram':
        raise SchemaError(first_line, 1, 'the block begins with erDiagram')
    entities, rels, cur = {}, [], None
    for i, raw in enumerate(lines[1:], start=first_line + 1):
        s = raw.strip()
        col = len(raw) - len(raw.lstrip()) + 1
        if not s:
            continue
        if cur is None:
            if s.startswith('%%'):
                continue  # a remark between blocks: free text
            m = re.fullmatch(rf'({NAME}) \{{', s)
            if m:
                if m.group(1) in entities:
                    raise SchemaError(i, col, f'entity {m.group(1)} twice')
                cur = entities[m.group(1)] = Entity(m.group(1), line=i)
                continue
            m = re.fullmatch(rf'({NAME}) (\|o|\|\||\}}o)--(o\{{|o\|) ({NAME}) : (?:({NAME})|"({NAME})((?:, [^"]*)?)")', s)
            if m:
                rels.append((i, col) + m.groups())
                continue
            raise SchemaError(i, col, 'expected an entity block, a relationship or a %% remark')
        if s == '}':
            if cur.key is None:
                raise SchemaError(i, col, f'entity {cur.name} has no PK field')
            if cur.path is None:
                raise SchemaError(i, col, f'entity {cur.name} has no "%% file" line')
            cur = None
            continue
        if s.startswith('%%'):
            m = re.fullmatch(r'%% file (\S+)', s)
            if not m or cur.path is not None:
                raise SchemaError(i, col, 'inside an entity a %% line is its one "%% file <template>"')
            cur.path = m.group(1)
            continue
        m = re.fullmatch(rf'([a-z]+)(\[\])? ({NAME})((?: (?:PK|UK))?)(?: "([^"]*)")?', s)
        if not m:
            raise SchemaError(i, col, 'expected "<type> <name> [PK|UK] ["<clauses>"]"')
        typ, lst, name, keys, comment = m.groups()
        if typ not in SCALARS:
            raise SchemaError(i, col, f'unknown type {typ}; a reference is a relationship line')
        f = Field(name, typ, list=bool(lst), line=i)
        keys = keys.strip()
        if keys == 'PK':
            if typ not in ('key', 'timekey') or lst or comment is not None or cur.key is not None:
                raise SchemaError(i, col, 'the one PK field is "key <name> PK" or "timekey <name> PK", with no clauses')
            cur.key = f
            continue
        if typ in ('key', 'timekey'):
            raise SchemaError(i, col, f'{typ} is the type of the PK field only')
        f.unique = keys == 'UK'
        for word, arg in clauses(comment, i, col, {'optional', 'heading', 'body', 'drop', 'one of', 'section',
                                                   'default', 'was'}) if comment else []:
            if word == 'optional':
                f.optional = True
            elif word in ('heading', 'body'):
                f.place = (word,)
            elif word == 'section':
                f.place = ('section', arg)
            elif word == 'one of':
                f.values = arg.split(' | ')
                if any(not re.fullmatch(r'[0-9A-Za-z][0-9A-Za-z.\-]*', v) for v in f.values) or \
                        len(set(f.values)) != len(f.values):
                    raise SchemaError(i, col, 'the values of "one of" are distinct words')
            elif word == 'default':
                f.default = arg
            elif word == 'was':
                f.was = arg
            elif word == 'drop':
                f.drop = True
        if (typ == 'enum') != (f.values is not None):
            raise SchemaError(i, col, 'an enum field, and only an enum field, has "one of"')
        if f.place != ('front',) and (typ != 'text' or lst):
            raise SchemaError(i, col, 'heading, body and section place a text field')
        if lst and f.optional:
            raise SchemaError(i, col, 'a list is never optional: no value is the empty list')
        if typ == 'rank' and any(x.type == 'rank' for x in cur.fields):
            raise SchemaError(i, col, 'one rank field per entity')
        cur.fields.append(f)
    if cur is not None:
        raise SchemaError(cur.line, 1, f'entity {cur.name} is not closed')
    for (i, col, target, tmark, hmark, holder, plain, quoted, rest) in rels:
        if target not in entities or holder not in entities:
            raise SchemaError(i, col, f'relationship between unknown entities {target} and {holder}')
        name = plain or quoted
        f = Field(name, target, ref=True, list=TARGET_MARK[tmark] == 'list',
                  optional=TARGET_MARK[tmark] == 'optional', unique=HOLDER_MARK[hmark], line=i)
        for word, arg in clauses(rest[2:], i, col, {'was', 'drop'}) if rest else []:
            setattr(f, word, arg if word == 'was' else True)
        if f.list and f.unique:
            raise SchemaError(i, col, 'a list reference cannot be unique (o|)')
        entities[holder].fields.append(f)
    for e in entities.values():
        names = [e.key.name] + [f.name for f in e.fields]
        dup = {n for n in names if names.count(n) > 1}
        if dup:
            raise SchemaError(e.line, 1, f'entity {e.name} names {sorted(dup)} twice')
        for place in ('heading', 'body'):
            if sum(f.place == (place,) for f in e.fields) > 1:
                raise SchemaError(e.line, 1, f'entity {e.name} has more than one {place} field')
        titles = [f.place[1] for f in e.sections()]
        if len(set(titles)) != len(titles):
            raise SchemaError(e.line, 1, f'entity {e.name} has two sections of one title')
        check_template(e)
    tops = [e.path.split('/')[0] for e in entities.values()]
    for e in entities.values():
        if tops.count(e.path.split('/')[0]) > 1:
            raise SchemaError(e.line, 1, f'two entities share the folder {e.path.split("/")[0]}')
    # Record order: the fields of the box, in box order, then the references, in relationship order.
    for e in entities.values():
        e.fields.sort(key=lambda f: (f.ref, f.line))
    return entities


def check_template(e):
    toks = re.findall(r'\{([^}]*)\}', e.path)
    parts = e.path.split('/')
    if not e.path.endswith('{' + e.key.name + '}.md') or len(parts) < 2 or not re.fullmatch(NAME, parts[0]):
        raise SchemaError(e.line, 1, f'the file of {e.name} is "<folder>/…/{{{e.key.name}}}.md": its collection folder '
                                     'is a plain name')
    for t in toks:
        if not re.fullmatch(rf'{e.key.name}(?::(?:bucket|\d+\.\.\d+))?', t):
            raise SchemaError(e.line, 1, f'"{{{t}}}": a template names the key only, whole, by bucket or by a slice')


def path_of(e, key):
    def one(m):
        t = m.group(1).split(':', 1)
        if len(t) == 1:
            return key
        if t[1] == 'bucket':
            mm = re.match(r'(\D*)(\d+)', key)
            return (mm.group(1) + str(int(mm.group(2)) // 100) + 'xx') if mm else key[0]
        a, b = map(int, t[1].split('..'))
        return key[a:b]
    return re.sub(r'\{([^}]*)\}', one, e.path)
