//! Privacy rules for shared shader data, applied before any explicit upload.
//! Findings report a rule only; never copy the matching bytes into a log.
use anyhow::Result;
use std::io::Read;

/// Identifiers common in shader code and recordings that a long account name
/// can equal.
const COMMON_WORDS: &[&str] = &[
    "binding",
    "buffer",
    "camera",
    "color",
    "colour",
    "default",
    "device",
    "diffuse",
    "driver",
    "engine",
    "float2",
    "float3",
    "float4",
    "format",
    "global",
    "layout",
    "length",
    "lighting",
    "linear",
    "master",
    "matrix",
    "nearest",
    "normal",
    "offset",
    "origin",
    "output",
    "player",
    "public",
    "render",
    "result",
    "sampler",
    "shader",
    "shadow",
    "source",
    "steamuser",
    "stride",
    "struct",
    "system",
    "target",
    "texture",
    "uniform",
    "vertex",
    "window",
];

/// Whether `text` names the account `name` as a macOS, Linux or Windows
/// home folder or, for a name of six or more
/// characters that isn't a common identifier, as a whole word.
fn names_account(text: &str, name: &str) -> bool {
    let text = text.to_lowercase();
    let name = name.to_lowercase();
    if name.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let path_char = |b: u8| word(b) || matches!(b, b'.' | b'@' | b'-');
    let separator = |b: &u8| matches!(b, b'/' | b'\\');
    let token = name.len() >= 6 && !COMMON_WORDS.contains(&name.as_str());
    text.match_indices(&name).any(|(at, _)| {
        let before = &bytes[..at];
        let after = bytes.get(at + name.len()).copied();
        let separators = before.iter().rev().take_while(|b| separator(b)).count();
        let parent = &before[..at - separators];
        let home = separators > 0
            && after.is_none_or(|b| !path_char(b))
            && [b"users".as_slice(), b"home"].iter().any(|folder| {
                parent.ends_with(folder)
                    && parent[..parent.len() - folder.len()]
                        .last()
                        .is_some_and(|b| separator(b) || *b == b':')
            });
        home || (token && before.last().is_none_or(|b| !word(*b)) && after.is_none_or(|b| !word(b)))
    })
}

/// Returns the first privacy rule the bytes break, by name only.
/// # Errors
/// Fails on an unsupported host, a malformed rule or I/O.
pub fn scan(mut source: impl Read) -> Result<Option<String>> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = &mut source;
        anyhow::bail!("shader hygiene unavailable on this host");
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{
            NSMatchingOptions, NSRange, NSRegularExpression, NSRegularExpressionOptions, NSString,
        };
        let rules: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../../config/share-privacy-rules.json"))?;
        let patterns = rules
            .into_iter()
            .map(|(name, pattern)| {
                let regex = NSRegularExpression::regularExpressionWithPattern_options_error(
                    &NSString::from_str(&pattern),
                    NSRegularExpressionOptions::empty(),
                )
                .map_err(|_| anyhow::anyhow!("invalid shader hygiene rule"))?;
                Ok((name, regex))
            })
            .collect::<Result<Vec<_>>>()?;
        let personal = std::env::var("USER").ok().filter(|v| v != "portwyn");
        let mut tail = Vec::new();
        let mut block = vec![0u8; 256 * 1024];
        let mut total = 0usize;
        loop {
            let count = source.read(&mut block)?;
            if count == 0 {
                break;
            }
            total += count;
            if total > 64 * 1024 * 1024 {
                return Ok(Some("too large".into()));
            }
            tail.extend_from_slice(&block[..count]);
            let mut views = vec![String::from_utf8_lossy(&tail).into_owned()];
            for offset in [0, 1] {
                for big in [false, true] {
                    let units = tail[offset.min(tail.len())..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| {
                            if big {
                                u16::from_be_bytes([c[0], c[1]])
                            } else {
                                u16::from_le_bytes([c[0], c[1]])
                            }
                        })
                        .collect::<Vec<_>>();
                    views.push(String::from_utf16_lossy(&units));
                }
            }
            for view in views {
                if personal.as_ref().is_some_and(|p| names_account(&view, p)) {
                    return Ok(Some("personal identifier".into()));
                }
                let string = NSString::from_str(&view);
                for (name, pattern) in &patterns {
                    if pattern.numberOfMatchesInString_options_range(
                        &string,
                        NSMatchingOptions::empty(),
                        NSRange::new(0, string.length()),
                    ) != 0
                    {
                        return Ok(Some(name.clone()));
                    }
                }
            }
            if tail.len() > 8192 {
                tail.drain(..tail.len() - 8192);
            }
        }
        Ok(None)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_names_match_in_home_paths_and_as_long_words_only() {
        for (text, name) in [
            (concat!("/Users/", "max/Library/x"), "max"),
            ("/users/Max", "max"),
            (concat!("/home/", "pos/.steam"), "pos"),
            (concat!(r"C:\Users\", r"tex\AppData"), "tex"),
            (r#""C:\\users\\tex\\x""#, "tex"),
            (r"\Users\tex", "tex"),
            (r"Z:\home\tex/", "tex"),
            ("built by jsmith77 today", "jsmith77"),
            ("owner=Jsmith77;", "jsmith77"),
        ] {
            assert!(names_account(text, name), "{text} {name}");
        }
        for (text, name) in [
            ("float max(float a, float b)", "max"),
            ("vec4 pos = texture(tex, uv);", "pos"),
            ("maxValue texcoord position", "max"),
            (concat!("/Users/", "maxwell/x"), "max"),
            (concat!("/Users/", "other/max"), "max"),
            ("susers/max", "max"),
            ("users/max", "max"),
            ("jsmith77x", "jsmith77"),
            ("uniform sampler2D shader;", "shader"),
            ("any text", ""),
        ] {
            assert!(!names_account(text, name), "{text} {name}");
        }
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn shares_use_public_rules_in_utf8_and_both_utf16_orders() {
        assert_eq!(scan(b"shader harmless payload".as_slice()).unwrap(), None);
        for text in [
            concat!("/Us", "ers/private-account/shader"),
            concat!("-----BEGIN PRIVATE", " KEY-----"),
            concat!("http://192.", "168.1.4/shaders"),
            "password = \"abcdefghijklmnopqrstuvwxyz\"",
        ] {
            assert!(scan(text.as_bytes()).unwrap().is_some());
            for big in [true, false] {
                let bytes = text
                    .encode_utf16()
                    .flat_map(|c| {
                        if big {
                            c.to_be_bytes()
                        } else {
                            c.to_le_bytes()
                        }
                    })
                    .collect::<Vec<_>>();
                assert!(scan(bytes.as_slice()).unwrap().is_some());
            }
        }
    }
}
