//! The readable line of a record in a flow (design §6.2): its title and the line under it, written from patterns the
//! schema gives and read back to the same values. A pattern that could be read two ways is refused with the schema,
//! so what is shown is the only place a value is kept.

/// What stands between two parts of the line under a title.
pub const SEP: &str = " · ";

/// Text around at most one value: `검토 돌려보냄 · {title}`, `{round}차`, `[질문]({answers})에 대한 답`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub before: String,
    pub field: Option<String>,
    pub after: String,
}

impl Part {
    /// Read a pattern. `None` when it holds more than one value, a stray brace, a quote or a line end.
    pub fn parse(s: &str) -> Option<Part> {
        let literal = |t: &str| !t.contains(['{', '}', '"', '\n', '\r']);
        let Some((before, rest)) = s.split_once('{') else {
            let ok = literal(s) && !s.is_empty() && s.trim() == s;
            return ok.then(|| Part { before: s.into(), field: None, after: String::new() });
        };
        let (field, after) = rest.split_once('}')?;
        let ok = literal(before) && literal(after) && !field.is_empty() && literal(field);
        let ok = ok && before.trim_start() == before && after.trim_end() == after;
        ok.then(|| Part { before: before.into(), field: Some(field.into()), after: after.into() })
    }
}

/// The words the values of a field are shown as: `by person = 사람 | lead = 리드`. A value that has none is shown as it
/// is, in quotes when it is itself one of the words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Words(pub Vec<(String, Vec<(String, String)>)>);

impl Words {
    /// Read one field's. `None` when a value or a word is twice, or holds what a line is made of.
    pub fn parse(s: &str) -> Option<(String, Vec<(String, String)>)> {
        let (field, rest) = s.split_once(' ')?;
        let pairs: Vec<(String, String)> =
            rest.split(" | ").map(|p| p.split_once(" = ").map(|(v, w)| (v.into(), w.into()))).collect::<Option<_>>()?;
        let plain = |t: &String| !t.is_empty() && t.trim() == t && !t.contains(['"', '·', '\n', '\r']);
        let once = |i: usize, (v, w): &(String, String)| pairs[..i].iter().all(|(a, b)| a != v && b != w);
        let ok = !field.is_empty() && pairs.iter().enumerate().all(|(i, p)| plain(&p.0) && plain(&p.1) && once(i, p));
        ok.then(|| (field.into(), pairs))
    }

    fn of(&self, field: &str) -> &[(String, String)] {
        self.0.iter().find(|(f, _)| f == field).map_or(&[], |(_, p)| p)
    }

    /// The word of a value, and whether the value must be quoted to be told from one.
    fn say(&self, field: &str, v: &str) -> (String, bool) {
        let of = self.of(field);
        match of.iter().find(|(x, _)| x == v) {
            Some((_, w)) => (w.clone(), false),
            None => (v.to_string(), of.iter().any(|(_, w)| w == v)),
        }
    }

    fn hear(&self, field: &str, v: String, quoted: bool) -> String {
        if quoted {
            return v;
        }
        self.of(field).iter().find(|(_, w)| *w == v).map_or(v, |(x, _)| x.clone())
    }
}

/// A value a line holds: its words, and whether it stood in quotes.
type Read<'a> = (String, bool, &'a str);

fn quoted(v: &str) -> String {
    serde_json::Value::from(v).to_string()
}

/// The value at the start of `s`, up to `after` and then `end` or the end of the text: it and what follows `after`.
fn value<'a>(s: &'a str, after: &str, end: Option<&str>) -> Option<Read<'a>> {
    if s.starts_with('"') {
        let mut it = serde_json::Deserializer::from_str(s).into_iter::<String>();
        let v = it.next()?.ok()?;
        let rest = s[it.byte_offset()..].strip_prefix(after)?;
        return (rest.is_empty() || end.is_some_and(|e| rest.starts_with(e))).then_some((v, true, rest));
    }
    let n = end.and_then(|e| s.find(e)).unwrap_or(s.len());
    let v = s[..n].strip_suffix(after)?;
    (!v.is_empty() && v.trim() == v).then(|| (v.to_string(), false, &s[n..]))
}

/// A title: its words, and what those words say of the record (`when verdict = return`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    pub part: Part,
    pub when: Vec<(String, String)>,
}

impl Title {
    /// `<pattern>[ when <field> = <value>{ and <field> = <value>}]`; the value, if any, ends the title.
    pub fn parse(s: &str) -> Option<Title> {
        let (p, when) = match s.rsplit_once(" when ") {
            Some((p, w)) => (p, w.split(" and ").map(|c| c.split_once(" = ")).collect::<Option<Vec<_>>>()?),
            None => (s, Vec::new()),
        };
        let part = Part::parse(p).filter(|p| p.after.is_empty())?;
        let mut seen: Vec<&str> = part.field.iter().map(String::as_str).collect();
        for (f, v) in &when {
            if f.is_empty() || v.is_empty() || seen.contains(f) {
                return None;
            }
            seen.push(f);
        }
        Some(Title { part, when: when.into_iter().map(|(f, v)| (f.into(), v.into())).collect() })
    }

    /// What is left of the title of a record that has no value for it: its words before ` · `. `None` when there are
    /// none, and then the record must have the value.
    pub fn bare(&self) -> Option<&str> {
        match self.part.field {
            None => Some(&self.part.before),
            Some(_) => self.part.before.strip_suffix(SEP).filter(|b| !b.is_empty()),
        }
    }

    /// Whether some text reads as both titles.
    pub fn clashes(&self, other: &Title) -> bool {
        let takes = |a: &Title, b: &Title| {
            let reads = |t: &str| a.part.field.is_some() && t.starts_with(&a.part.before);
            reads(&b.part.before) || b.bare().is_some_and(|t| reads(t) || a.bare() == Some(t))
        };
        self.part.before == other.part.before || takes(self, other) || takes(other, self)
    }

    /// The title of `v`, the value of its field; `None` when the pattern needs one and it is not given.
    pub fn emit(&self, v: Option<&str>, words: &Words) -> Option<String> {
        let (Some(field), Some(v)) = (&self.part.field, v) else { return self.bare().map(str::to_string) };
        let (w, literal) = words.say(field, v);
        let plain = format!("{}{w}", self.part.before);
        let reads = !literal && !w.contains(['\n', '\r']) && self.read(&plain, words) == Some(Some(v.to_string()));
        Some(if reads { plain } else { format!("{}{}", self.part.before, quoted(v)) })
    }

    /// Whether `s` is this title, and the value it holds.
    pub fn read(&self, s: &str, words: &Words) -> Option<Option<String>> {
        if self.bare() == Some(s) {
            return Some(None);
        }
        let field = self.part.field.as_ref()?;
        value(s.strip_prefix(&self.part.before)?, "", None).map(|(v, q, _)| Some(words.hear(field, v, q)))
    }
}

/// The line under a title: parts in order, a part without its value left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Under(pub Vec<Part>);

impl Under {
    /// Read a pattern. `None` when a part holds no value, or one value is in two.
    pub fn parse(s: &str) -> Option<Under> {
        let parts = s.split(SEP).map(Part::parse).collect::<Option<Vec<_>>>()?;
        let distinct = |i: usize, p: &Part| p.field.is_some() && parts[..i].iter().all(|q| q.field != p.field);
        parts.iter().enumerate().all(|(i, p)| distinct(i, p)).then_some(Under(parts))
    }

    /// The first part that may be absent and, when it is, could be read from the words of a later one.
    pub fn ambiguous(&self, optional: &dyn Fn(&str) -> bool) -> Option<&Part> {
        self.0.iter().enumerate().find_map(|(i, p)| {
            let takes = |q: &Part| q.before.starts_with(&p.before) && q.after.ends_with(&p.after);
            (p.field.as_deref().is_some_and(optional) && self.0[i + 1..].iter().any(takes)).then_some(p)
        })
    }

    /// The line of the values `get` gives; `None` when none is given.
    pub fn emit(&self, get: &dyn Fn(&str) -> Option<String>, words: &Words) -> Option<String> {
        let have: Vec<(&Part, &str, String)> =
            self.0.iter().filter_map(|p| p.field.as_deref().and_then(|f| Some((p, f, get(f)?)))).collect();
        if have.is_empty() {
            return None;
        }
        let line = |q: &dyn Fn(&str) -> bool| {
            let one = |(p, f, v): &(&Part, &str, String)| {
                let (w, literal) = words.say(f, v);
                format!("{}{}{}", p.before, if literal || q(&w) { quoted(v) } else { w }, p.after)
            };
            have.iter().map(one).collect::<Vec<_>>().join(SEP)
        };
        // a value that ends its part or its line by itself is quoted; all are, when the words still read as others
        let breaks = |v: &str| {
            v.is_empty() || v.trim() != v || v.starts_with('"') || v.contains(SEP) || v.contains(['\n', '\r'])
        };
        let plain = line(&breaks);
        let same = |r: Vec<(String, String)>| {
            r.len() == have.len() && r.iter().zip(&have).all(|((f, v), (_, g, w))| f == g && v == w)
        };
        Some(if self.read(&plain, words).is_some_and(same) { plain } else { line(&|_| true) })
    }

    /// The values of a line, each with its field; `None` when a part of it is none of the pattern's.
    pub fn read(&self, s: &str, words: &Words) -> Option<Vec<(String, String)>> {
        let mut out = Vec::new();
        let mut rest = s;
        let mut parts = self.0.iter();
        loop {
            let (f, v, after) = parts.by_ref().find_map(|p| {
                let (v, q, after) = value(rest.strip_prefix(&p.before)?, &p.after, Some(SEP))?;
                let f = p.field.clone()?;
                let v = words.hear(&f, v, q);
                Some((f, v, after))
            })?;
            out.push((f, v));
            if after.is_empty() {
                return Some(out);
            }
            rest = after.strip_prefix(SEP)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texts made of what could be taken for the pattern's own words.
    fn texts(seed: &mut u64) -> String {
        const BITS: [&str; 16] = [
            " · ",
            "·",
            " ",
            "\"",
            "\\",
            "차",
            "1",
            "[질문](",
            ")에 대한 답",
            "{by}",
            "결정",
            "\n",
            "가",
            "a",
            "",
            "# ",
        ];
        let mut next = || {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed >> 8) as usize
        };
        (0..next() % 6).map(|_| BITS[next() % BITS.len()]).collect()
    }

    #[test]
    fn a_line_reads_back_to_its_values() {
        let u = Under::parse("{by} · {at} · [질문]({answers})에 대한 답 · {round}차").unwrap();
        let w = Words(vec![
            Words::parse("by 가 = 사람 | a = 1").unwrap(),
            Words::parse("round 1 = 처음 | 결정 = 차").unwrap(),
            Words::parse("title 결정 = 가").unwrap(),
        ]);
        let optional = |f: &str| f == "answers" || f == "round";
        assert_eq!(u.ambiguous(&optional), None);
        let t = Title::parse("결정 · {title}").unwrap();
        let mut seed = 0x9e37_79b9_7f4a_7c15;
        for i in 0..50_000 {
            let mut want = vec![("by".to_string(), texts(&mut seed)), ("at".to_string(), texts(&mut seed))];
            for (bit, f) in [(1, "answers"), (2, "round")] {
                if i & bit != 0 {
                    want.push((f.to_string(), texts(&mut seed)));
                }
            }
            let line = u.emit(&|f| want.iter().find(|(g, _)| g == f).map(|(_, v)| v.clone()), &w).unwrap();
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(u.read(&line, &w), Some(want), "{line}");
            let v = texts(&mut seed);
            let line = t.emit(Some(&v), &w).unwrap();
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(t.read(&line, &w), Some(Some(v)), "{line}");
        }
    }

    #[test]
    fn plain_words_are_written_as_they_are() {
        let u = Under::parse("{by} · {at} · {round}차").unwrap();
        let get = |f: &str| match f {
            "by" => Some("검토자".to_string()),
            "at" => Some("12-14 18:41".to_string()),
            _ => Some("1".to_string()),
        };
        assert_eq!(u.emit(&get, &Words::default()).unwrap(), "검토자 · 12-14 18:41 · 1차");
        let t = Title::parse("검토 돌려보냄 · {title} when verdict = return").unwrap();
        assert_eq!(
            t.emit(Some("허가 알림까지 꺼진다"), &Words::default()).unwrap(),
            "검토 돌려보냄 · 허가 알림까지 꺼진다"
        );
        assert_eq!(t.when, [("verdict".to_string(), "return".to_string())]);
    }

    #[test]
    fn a_value_is_shown_in_its_word() {
        let u = Under::parse("{by} · {state}").unwrap();
        let w = Words(vec![
            Words::parse("by person = 사람 | lead = 리드").unwrap(),
            Words::parse("state asked = 답을 기다림").unwrap(),
        ]);
        for (by, line) in
            [("person", "사람 · 답을 기다림"), ("개발자", "개발자 · 답을 기다림"), ("사람", "\"사람\" · 답을 기다림")]
        {
            let get = |f: &str| Some(if f == "by" { by } else { "asked" }.to_string());
            assert_eq!(u.emit(&get, &w).unwrap(), line);
            assert_eq!(u.read(line, &w).unwrap()[0].1, by);
        }
        for s in ["by", "by a", "by a = x | b = x", "by a = x | a = y", "by a = ", "by a = x · y"] {
            assert_eq!(Words::parse(s), None, "{s}");
        }
    }

    #[test]
    fn what_reads_two_ways_is_refused() {
        let t = |s| Title::parse(s).unwrap();
        assert!(t("결정 · {title}").clashes(&t("결정 · 취소 · {title}")));
        assert!(t("결정 · {title}").clashes(&t("결정 · 끝")));
        assert!(t("완료").clashes(&t("완료")));
        assert!(t("완료").clashes(&t("완료 · {title}")), "a title without its value");
        assert!(!t("완료").clashes(&t("완료함 · {title}")));
        assert_eq!(t("완료 · {title}").emit(None, &Words::default()).as_deref(), Some("완료"));
        assert_eq!(t("완료 · {title}").read("완료", &Words::default()), Some(None));
        assert_eq!(t("{title}").emit(None, &Words::default()), None);
        let all = |_: &str| true;
        assert!(Under::parse("{a} · {b}").unwrap().ambiguous(&all).is_some());
        assert!(Under::parse("{a}차 · {b}").unwrap().ambiguous(&all).is_none());
        for s in ["{a}{b}", "{a", "a}", "\"{a}\"", "", " {a}", "{a} ", "{}"] {
            assert_eq!(Part::parse(s), None, "{s}");
        }
        for s in ["{a} · {a}", "{a} · 말"] {
            assert_eq!(Under::parse(s), None, "{s}");
        }
        for s in ["{a} 끝", "가 when x", "가 {a} when a = b"] {
            assert_eq!(Title::parse(s), None, "{s}");
        }
    }
}
