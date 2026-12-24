//! Text of servers that do not use UTF-8. Older Korean servers use EUC-KR; with Microsoft's additions it is also called
//! CP949, and that is what is meant here (as in browsers).

use encoding_rs::{DecoderResult, EncoderResult, EUC_KR};
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Charset {
    #[default]
    Utf8,
    EucKr,
}

impl Charset {
    /// The name that a session is saved with. Anything unknown is UTF-8.
    pub fn named(name: &str) -> Self {
        if name == "euc-kr" {
            Charset::EucKr
        } else {
            Charset::Utf8
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Charset::Utf8 => "utf-8",
            Charset::EucKr => "euc-kr",
        }
    }

    /// What the user typed or pasted, for the terminal. A character that the server's text cannot have becomes "_": the
    /// usual replacement (`&#128049;`) would be a command of its own for a shell, and "?" there means any character, so
    /// that a command could meet other files. Before a paste the user sees the same (`preview`).
    pub fn typed(self, text: &str) -> Cow<'_, [u8]> {
        match self {
            Charset::Utf8 => Cow::Borrowed(text.as_bytes()),
            Charset::EucKr => {
                let mut out = Vec::with_capacity(text.len());
                euc_kr(text, &mut out, |out| {
                    out.push(b'_');
                    true
                });
                Cow::Owned(out)
            }
        }
    }

    /// What `typed` makes of a text, and the characters that it has to replace.
    pub fn preview(self, text: &str) -> (String, Vec<char>) {
        let mut missing = Vec::new();
        let mut known = std::collections::HashMap::new();
        let text = text.chars().map(|c| {
            if c.is_ascii() || *known.entry(c).or_insert_with(|| self.name(c.encode_utf8(&mut [0; 4])).is_some()) {
                return c;
            }
            if !missing.contains(&c) {
                missing.push(c);
            }
            '_'
        });
        (text.collect(), missing)
    }

    /// A file name or path. `None`: it cannot be written this way. Not with a replacement: that would be another file.
    pub fn name(self, text: &str) -> Option<Cow<'_, [u8]>> {
        match self {
            Charset::Utf8 => Some(Cow::Borrowed(text.as_bytes())),
            Charset::EucKr => {
                let mut out = Vec::with_capacity(text.len());
                euc_kr(text, &mut out, |_| false).then_some(Cow::Owned(out))
            }
        }
    }

    /// Text from the server that is complete, such as a file name.
    pub fn text(self, bytes: &[u8]) -> String {
        match self {
            Charset::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Charset::EucKr => EUC_KR.decode_without_bom_handling(bytes).0.into_owned(),
        }
    }

    pub fn stream(self) -> Stream {
        Stream(match self {
            Charset::Utf8 => None,
            Charset::EucKr => Some(EUC_KR.new_decoder_without_bom_handling()),
        })
    }
}

/// `other` decides about a character that EUC-KR does not have: go on or give up. Returns whether it went to the end.
fn euc_kr(text: &str, out: &mut Vec<u8>, other: impl Fn(&mut Vec<u8>) -> bool) -> bool {
    let mut encoder = EUC_KR.new_encoder();
    let mut rest = text;
    loop {
        out.reserve(encoder.max_buffer_length_from_utf8_without_replacement(rest.len()).unwrap_or(rest.len() * 2 + 16));
        let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(rest, out, true);
        rest = &rest[read..];
        match result {
            EncoderResult::InputEmpty => return true,
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(_) => {
                if !other(out) {
                    return false;
                }
            }
        }
    }
}

/// Output of a terminal, which arrives in pieces: a character can be cut in two.
pub struct Stream(Option<encoding_rs::Decoder>);

impl Stream {
    /// The same text in UTF-8, as the terminal on the screen wants it.
    pub fn utf8<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        let Some(decoder) = &mut self.0 else { return Cow::Borrowed(bytes) };
        let mut out = String::with_capacity(bytes.len() * 2);
        let mut rest = bytes;
        loop {
            out.reserve(decoder.max_utf8_buffer_length_without_replacement(rest.len()).unwrap_or(rest.len() * 3 + 16));
            let (result, read) = decoder.decode_to_string_without_replacement(rest, &mut out, false);
            rest = &rest[read..];
            match result {
                DecoderResult::InputEmpty => return Cow::Owned(out.into_bytes()),
                DecoderResult::OutputFull => {}
                DecoderResult::Malformed(..) => out.push('\u{fffd}'),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const K: Charset = Charset::EucKr;

    #[test]
    fn korean_text_both_ways() {
        // "한글" as every EUC-KR server writes it, and a syllable that only Microsoft's version has
        assert_eq!(&*K.typed("한글 ls\r"), b"\xc7\xd1\xb1\xdb ls\r");
        assert_eq!(K.text(b"\xc7\xd1\xb1\xdb.txt"), "한글.txt");
        assert_eq!(K.text(&K.name("똠방각하").unwrap()), "똠방각하");
        assert_eq!(&*Charset::Utf8.typed("한"), "한".as_bytes());
        assert_eq!(Charset::named("euc-kr"), K);
        assert_eq!(Charset::named(""), Charset::Utf8);
    }

    /// "&#128049;" in a shell ends one command and starts the next.
    #[test]
    fn what_the_server_cannot_write_is_not_turned_into_a_command() {
        assert_eq!(&*K.typed("a🐱b漢\u{fffd}"), &[&b"a_b"[..], &K.typed("漢")[..], &b"_"[..]].concat()[..]);
        let (shown, missing) = K.preview("rm 똠🐱 a\u{a0}b🐱 漢\r");
        assert_eq!((&shown[..], &missing[..]), ("rm 똠_ a_b_ 漢\r", &['🐱', '\u{a0}'][..]));
        assert_eq!(K.typed(&shown), K.typed("rm 똠🐱 a\u{a0}b🐱 漢\r"));
        assert_eq!(Charset::Utf8.preview("🐱"), ("🐱".to_string(), vec![]));
        // whatever is typed: nothing that means something to a shell comes out of a character that is not ASCII
        for c in ('\u{80}'..=char::MAX).step_by(1) {
            let bytes = K.typed(c.encode_utf8(&mut [0; 4])).into_owned();
            assert!(bytes == b"_" || bytes.len() == 2 && bytes[0] >= 0x81 && (bytes[1] >= 0x81 || bytes[1].is_ascii_alphabetic()), "{c:?} {bytes:?}");
        }
        assert_eq!(K.name("a🐱"), None, "another file could have the name with the replacement");
        assert_eq!(K.name("\u{fffd}"), None);
    }

    /// A file is only touched if what TAC shows leads back to exactly its name. And no part of a Korean character looks
    /// like a "/": a path is cut at the same places as on the server.
    #[test]
    fn every_name_leads_back_to_the_same_file() {
        let mut good = 0;
        for a in 0x80..=0xffu8 {
            for b in 0x01..=0xffu8 {
                let text = K.text(&[a, b]);
                match K.name(&text) {
                    Some(bytes) => {
                        assert_eq!(&*bytes, [a, b], "{text}");
                        assert_eq!(text.chars().count(), 1);
                        assert!(b > 0x40);
                        good += 1;
                    }
                    None => assert!(text.contains('\u{fffd}'), "{a:x} {b:x} {text}"),
                }
            }
        }
        assert!(good > 17_000, "{good}");
        // and the other way round, for what the user types as a name
        for c in ('\0'..=char::MAX).map(String::from) {
            assert!(K.name(&c).is_none_or(|bytes| K.text(&bytes) == c), "{c:?}");
        }
    }

    #[test]
    fn a_character_cut_in_two_arrives_whole() {
        let all = K.typed("가나다 ABC 똠\r\n").into_owned();
        for cut in 0..=all.len() {
            let mut s = K.stream();
            let mut out = s.utf8(&all[..cut]).into_owned();
            out.extend_from_slice(&s.utf8(&all[cut..]));
            assert_eq!(String::from_utf8(out).unwrap(), "가나다 ABC 똠\r\n", "cut at {cut}");
        }
        // broken bytes do not swallow what follows: an escape sequence stays one
        let mut s = K.stream();
        assert_eq!(&*s.utf8(b"\xc7\x1b[0m\xff."), "\u{fffd}\x1b[0m\u{fffd}.".as_bytes());
        assert_eq!(&*Charset::Utf8.stream().utf8(&[0xed, 0x95]), [0xed, 0x95], "UTF-8 is passed on as it is");
    }
}
