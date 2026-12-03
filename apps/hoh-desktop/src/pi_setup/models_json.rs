//! Pi's models.json accepts line comments and trailing commas. Keep the original text
//! around changed values so editing a model also works with hand-maintained profiles.
use serde::de::IgnoredAny;
use serde_json::{Deserializer, Value};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub(super) struct Document<'a> {
    source: &'a [u8],
    json: Vec<u8>,
}

impl<'a> Document<'a> {
    pub(super) fn new(source: &'a [u8]) -> Self {
        let mut json = source.to_vec();
        let mut at = 0;
        let mut comma = None;
        while at < json.len() {
            match json[at] {
                b'"' => {
                    comma = None;
                    at += 1;
                    while at < json.len() {
                        match json[at] {
                            b'\\' => at += 2,
                            b'"' => {
                                at += 1;
                                break;
                            }
                            _ => at += 1,
                        }
                    }
                    continue;
                }
                b'/' if json.get(at + 1) == Some(&b'/') => {
                    while at < json.len() && !matches!(json[at], b'\r' | b'\n') {
                        json[at] = b' ';
                        at += 1;
                    }
                    continue;
                }
                b',' => comma = Some(at),
                b'}' | b']' => {
                    if let Some(i) = comma.take() {
                        json[i] = b' ';
                    }
                }
                ch if !ch.is_ascii_whitespace() => comma = None,
                _ => {}
            }
            at += 1;
        }
        Self { source, json }
    }

    pub(super) fn parse(&self) -> Result<super::Object, String> {
        super::parse_object(&self.json, super::MODELS)
    }

    pub(super) fn encode(&self, before: &Value, after: &Value) -> Result<Vec<u8>, String> {
        if self.source == self.json {
            return super::pretty(after);
        }
        let mut edits = Vec::new();
        self.edit_value(self.next(0), before, after, &mut edits)?;
        // Edits never overlap. Copy the unchanged spans, including their original comments.
        edits.sort_by_key(|(span, _)| (span.start, span.end));
        let mut out = Vec::new();
        let mut at = 0;
        for (span, replacement) in edits {
            out.extend_from_slice(&self.source[at..span.start]);
            out.extend(replacement);
            at = span.end;
        }
        out.extend_from_slice(&self.source[at..]);
        Ok(out)
    }

    fn next(&self, mut at: usize) -> usize {
        while self.json.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    }

    fn end(&self, at: usize) -> Result<usize, String> {
        let mut values = Deserializer::from_slice(&self.json[at..]).into_iter::<IgnoredAny>();
        values
            .next()
            .and_then(Result::ok)
            .ok_or("Could not edit the existing Pi models.")?;
        Ok(at + values.byte_offset())
    }

    fn edit_value(
        &self,
        start: usize,
        old: &Value,
        new: &Value,
        edits: &mut Vec<(Range<usize>, Vec<u8>)>,
    ) -> Result<(), String> {
        if old == new {
            return Ok(());
        }
        let object = old.is_object() && new.is_object();
        let models = old.is_array() && new.is_array();
        if !object && !models {
            edits.push((start..self.end(start)?, new.to_string().into_bytes()));
            return Ok(());
        }
        let mut at = self.next(start + 1);
        // The only arrays edited by the form are provider model lists, keyed by ID.
        let new_models: HashMap<_, _> = new
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| Some((m["id"].as_str()?, m)))
            .collect();
        let mut existing_ids = HashSet::new();
        let mut last_retained_end = None;
        let mut index = 0;
        while !matches!(self.json.get(at), Some(b'}' | b']')) {
            let member_start = at;
            let (old_child, new_child) = if object {
                let key_end = self.end(at)?;
                let key: String = serde_json::from_slice(&self.json[at..key_end])
                    .map_err(|_| "Invalid Pi model field.")?;
                at = self.next(self.next(key_end) + 1); // colon
                (&old[&key], new.get(&key))
            } else {
                let child = &old[index];
                let id = child["id"]
                    .as_str()
                    .ok_or("A Pi model is missing its ID in models.json.")?;
                existing_ids.insert(id);
                (child, new_models.get(id).copied())
            };
            let end = self.end(at)?;
            if let Some(new_child) = new_child {
                last_retained_end = Some(end);
                self.edit_value(at, old_child, new_child, edits)?;
            } else {
                edits.push((member_start..end, Vec::new()));
                // A trailing comma was blanked for serde. Remove it as well when deleting its entry.
                if let Some(i) = self.separator_after(end) {
                    edits.push((i..i + 1, Vec::new()));
                }
            }
            at = self.next(end);
            if self.json.get(at) == Some(&b',') {
                at = self.next(at + 1);
            }
            index += 1;
        }
        let added: Vec<String> = if let Some(fields) = new.as_object() {
            fields
                .iter()
                .filter(|(k, _)| old.get(k).is_none())
                .map(|(k, v)| format!("{}: {}", Value::String(k.clone()), v))
                .collect()
        } else {
            new.as_array()
                .unwrap()
                .iter()
                .filter(|item| {
                    !item["id"]
                        .as_str()
                        .is_some_and(|id| existing_ids.contains(id))
                })
                .map(Value::to_string)
                .collect()
        };
        if !added.is_empty() {
            let (at, prefix) = last_retained_end.map_or((start + 1, ""), |end| (end, ", "));
            let insertion = format!("{prefix}{}", added.join(", "));
            edits.push((at..at, insertion.into_bytes()));
        }
        Ok(())
    }

    fn separator_after(&self, mut at: usize) -> Option<usize> {
        loop {
            match self.source.get(at)? {
                b',' => return Some(at),
                ch if ch.is_ascii_whitespace() => at += 1,
                b'/' if self.source[at..].starts_with(b"//") => {
                    at += 2;
                    while self
                        .source
                        .get(at)
                        .is_some_and(|ch| !matches!(ch, b'\r' | b'\n'))
                    {
                        at += 1;
                    }
                }
                _ => return None,
            }
        }
    }
}
