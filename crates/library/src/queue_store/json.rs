//! Each immutable page remembers only its row boundaries. A random revisit
//! can decode just the requested row. Edits, scans and prefetch use all rows.
use super::{Item, PAGE, ResourceKey};
use std::hash::{DefaultHasher, Hasher};

#[derive(Default)]
pub(super) struct Decoder {
    starts: Vec<u32>,
    fingerprint: u64,
}

impl Decoder {
    pub(super) fn decode(
        &mut self,
        data: &str,
        len: usize,
        index: Option<usize>,
    ) -> serde_json::Result<Vec<Item>> {
        // Even if an external writer changes an ID in place, do not apply
        // stale offsets to different JSON. Page IDs are normally immutable.
        let mut hash = DefaultHasher::new();
        hash.write(data.as_bytes());
        let fingerprint = hash.finish();
        if let Some(i) = index
            && self.starts.len() == len + 1
            && self.fingerprint == fingerprint
            && let Some(row) = data.get(self.starts[i] as usize..self.starts[i + 1] as usize - 1)
            && let Ok(item) = serde_json::from_str(row)
        {
            return Ok(vec![item]);
        }
        self.starts.clear();
        self.fingerprint = fingerprint;
        if u32::try_from(data.len()).is_ok()
            && let Some(items) = self.index(data, len)
        {
            return Ok(items);
        }
        // Preserve the original decoder's validation, errors and legacy
        // support for noncanonical pages, including whitespace.
        self.starts.clear();
        let items: Vec<Item> = serde_json::from_str(data)?;
        if items.len() != len {
            return Err(serde::de::Error::custom("invalid queue page length"));
        }
        Ok(items)
    }

    fn index(&mut self, data: &str, len: usize) -> Option<Vec<Item>> {
        self.starts.reserve_exact(len + 1);
        let mut fields = Fields(data.strip_prefix('[')?);
        let mut items = Vec::with_capacity(len.min(PAGE));
        for _ in 0..len {
            self.starts.push((data.len() - fields.0.len()) as u32);
            let start = fields.0;
            if let Some(item) = fields.plain() {
                items.push(item);
            } else {
                // Uncommon fields, escaped paths and aliases only require
                // the general decoder for this song, not its neighbors.
                let mut stream = serde_json::Deserializer::from_str(start).into_iter::<Item>();
                items.push(stream.next()?.ok()?);
                fields.0 = &start[stream.byte_offset()..];
            }
            if items.len() < len {
                fields.0 = fields.0.strip_prefix(',')?;
            }
        }
        if fields.0 != "]" {
            return None;
        }
        self.starts.push(data.len() as u32);
        Some(items)
    }
}

struct Fields<'a>(&'a str);

impl<'a> Fields<'a> {
    fn take(&mut self, prefix: &str, end: char) -> Option<&'a str> {
        let (value, rest) = self.0.strip_prefix(prefix)?.split_once(end)?;
        self.0 = rest;
        Some(value)
    }

    fn text(&mut self, prefix: &str) -> Option<String> {
        let s = self.take(prefix, '"')?;
        if s.bytes().any(|b| b < b' ' || b == b'\\') {
            return None;
        }
        Some(s.to_owned())
    }

    fn duration(&mut self) -> Option<u64> {
        let digits = self.take(r#","duration_ms":"#, ',')?;
        // u64::from_str alone also accepts leading '+' and redundant zeros.
        match digits.as_bytes() {
            [b'0'] | [b'1'..=b'9', ..] => digits.parse().ok(),
            _ => None,
        }
    }

    // Only accept the exact compact layout emitted by the queue writer.
    fn plain(&mut self) -> Option<Item> {
        let item = Item {
            key: ResourceKey {
                source: self.text(r#"{"key":{"source":""#)?,
                id: self.text(r#","id":""#)?,
            },
            kind: self.text(r#"},"kind":""#)?,
            title: self.text(r#","title":""#)?,
            subtitle: self.text(r#","subtitle":""#)?,
            cover: self.text(r#","cover":""#)?,
            duration_ms: self.duration()?,
            unavailable: self.take(r#""unavailable":"#, ',')?.parse().ok()?,
            license: self.text(r#""license":""#)?,
            album: self.text(r#","album":""#)?,
            artist: self.text(r#","artist":""#)?,
            ..Default::default()
        };
        self.0 = self.0.strip_prefix('}')?;
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_pages_use_the_exact_layout() {
        let items = vec![
            Item::default(),
            Item {
                key: ResourceKey {
                    source: "local".into(),
                    id: "42".into(),
                },
                kind: "track".into(),
                title: "A, }], { \u{97f3}".into(),
                duration_ms: u64::MAX,
                unavailable: true,
                artist: "Artist".into(),
                ..Default::default()
            },
        ];
        let raw = serde_json::to_string(&items).unwrap();
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(&raw, 2, None).unwrap(), items);
        assert_eq!(decoder.starts.len(), 3);
        assert_eq!(decoder.decode(&raw, 2, Some(1)).unwrap(), items[1..]);
    }

    #[test]
    fn other_layouts_and_invalid_tokens_follow_serde() {
        let fallback = |data: &str| {
            let parse = serde_json::from_str::<Vec<Item>>(data);
            let len = parse.as_ref().map_or(1, Vec::len);
            assert_eq!(
                Decoder::default()
                    .decode(data, len, None)
                    .map_err(|e| e.to_string()),
                parse.map_err(|e| e.to_string())
            );
        };
        let raw = serde_json::to_string(&[Item::default()]).unwrap();
        for c in 0..=31u8 {
            fallback(&raw.replace(r#""id":"""#, &format!("\"id\":\"{}\"", char::from(c))));
        }
        for number in ["+1", "01", "18446744073709551616", "1e0", "1.0", "-1"] {
            fallback(&raw.replace(":0,", &format!(":{number},")));
        }
        fallback(&raw.replace("false", "False"));
        fallback(&raw.replace("}]", "},]"));
        fallback(&raw.replace("}]", "},{\"search_aliases\":[\"one\"]}]"));
        fallback(&raw.replace(r#""title":"""#, r#""title":"a\"b\\c\n""#));
        fallback(&format!("{raw} garbage"));
    }

    #[test]
    fn indexed_mixed_rows_revalidate_page_identity_and_length() {
        let mut items = vec![Item::default(); 3];
        items[1].title = "quote \" \u{97f3} \\path\n".into();
        items[1].search_aliases = vec!["alias".into()];
        items[2].title = "last".into();
        let raw = serde_json::to_string(&items).unwrap();
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(&raw, 3, None).unwrap(), items);
        assert_eq!(decoder.decode(&raw, 3, Some(1)).unwrap(), items[1..2]);
        let changed = raw.replace("last", "next");
        items[2].title = "next".into();
        assert_eq!(decoder.decode(&changed, 3, Some(0)).unwrap(), items);
        assert!(
            decoder
                .decode(&changed.replace("next", "n\ttt"), 3, Some(0))
                .is_err()
        );
        assert!(decoder.decode(&raw, 2, Some(0)).is_err());
        let pretty = serde_json::to_string_pretty(&items).unwrap();
        assert_eq!(decoder.decode(&pretty, 3, Some(1)).unwrap(), items);
    }
}
