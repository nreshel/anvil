//! Reads a GGUF model file's header: what one token of context costs in memory.
//!
//! The file starts with a list of named values: first the model's shape
//! (layers, attention heads), then its vocabulary, then the weights. Only the
//! shape is needed here, so reading stops well before the weights.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read, Result};
use std::path::Path;

/// What a model's context costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// Bytes of attention (KV) cache per token of context, at llama.cpp's
    /// default 16-bit precision.
    pub cache_per_token: u64,
    /// The longest context the model was trained for.
    pub trained_context: Option<u32>,
}

/// A name in the header longer than this means the file isn't what we think.
const MAX_NAME: u64 = 1024;

/// None if the file can't be read or leaves something out: the caller then
/// falls back to a small context.
pub fn shape(path: &Path) -> Option<Shape> {
    let mut reader = Header(BufReader::new(File::open(path).ok()?));
    let values = reader.numbers().ok()?;
    // The names start with the architecture: "qwen2.block_count".
    let find = |name: &str| {
        values
            .iter()
            .find(|(key, _)| key.split_once('.').is_some_and(|(_, rest)| rest == name))
            .map(|(_, value)| *value)
    };
    let layers = find("block_count")?;
    let heads = find("attention.head_count")?;
    let per_head = find("embedding_length")?.checked_div(heads)?;
    // Left out: every head has its own keys and values.
    let cached_heads = find("attention.head_count_kv").unwrap_or(heads);
    let key = find("attention.key_length").unwrap_or(per_head);
    let value = find("attention.value_length").unwrap_or(per_head);
    let cache_per_token = layers
        .checked_mul(cached_heads)?
        .checked_mul(key.checked_add(value)?)?
        .checked_mul(2)?;
    (cache_per_token > 0).then_some(Shape {
        cache_per_token,
        trained_context: find("context_length").and_then(|n| n.try_into().ok()),
    })
}

struct Header(BufReader<File>);

impl Header {
    /// The header's whole numbers, by name. A list (one number per layer)
    /// counts as its largest number.
    fn numbers(&mut self) -> Result<BTreeMap<String, u64>> {
        let mut magic = [0; 4];
        self.0.read_exact(&mut magic)?;
        let version = self.u32()?;
        // Version 1 wrote shorter lengths; nobody publishes it any more.
        if &magic != b"GGUF" || !(2..=3).contains(&version) {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        self.u64()?; // how many tensors
        let count = self.u64()?;
        let mut numbers = BTreeMap::new();
        for _ in 0..count {
            let name = self.name()?;
            // The vocabulary comes after the shape, and is most of the header.
            if name.starts_with("tokenizer.") && !numbers.is_empty() {
                break;
            }
            let kind = self.u32()?;
            if let Some(number) = self.value(kind)? {
                numbers.insert(name, number);
            }
        }
        Ok(numbers)
    }

    /// Reads past one value. Some if it's a whole number, or a list of them.
    fn value(&mut self, kind: u32) -> Result<Option<u64>> {
        // The kinds, in the format's order: u8 i8 u16 i16 u32 i32 f32 bool
        // string array u64 i64 f64.
        match kind {
            8 => {
                let length = self.u64()?;
                self.skip(length)?;
                Ok(None)
            }
            9 => {
                let kind = self.u32()?;
                let length = self.u64()?;
                if kind == 9 {
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
                let mut largest = None;
                for _ in 0..length {
                    largest = largest.max(self.value(kind)?);
                }
                Ok(largest)
            }
            _ => {
                let size = match kind {
                    0 | 1 | 7 => 1,
                    2 | 3 => 2,
                    4..=6 => 4,
                    10..=12 => 8,
                    _ => return Err(std::io::ErrorKind::InvalidData.into()),
                };
                let mut bytes = [0; 8];
                self.0.read_exact(&mut bytes[..size])?;
                // Fractions and yes/no values aren't part of the shape.
                let whole = !matches!(kind, 6 | 7 | 12);
                Ok(whole.then(|| u64::from_le_bytes(bytes)))
            }
        }
    }

    fn name(&mut self) -> Result<String> {
        let length = self.u64()?;
        if length > MAX_NAME {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let mut bytes = vec![0; length as usize];
        self.0.read_exact(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn skip(&mut self, length: u64) -> Result<()> {
        let length = i64::try_from(length).map_err(|_| std::io::ErrorKind::InvalidData)?;
        self.0.seek_relative(length)
    }

    fn u32(&mut self) -> Result<u32> {
        let mut bytes = [0; 4];
        self.0.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64> {
        let mut bytes = [0; 8];
        self.0.read_exact(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn text(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u64).to_le_bytes());
        out.extend(text.as_bytes());
    }

    /// A model file with only a header: `numbers`, then a vocabulary.
    pub fn header(numbers: &[(&str, u32)]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((numbers.len() as u64 + 2).to_le_bytes());
        text(&mut out, "general.architecture");
        out.extend(8u32.to_le_bytes());
        text(&mut out, "qwen2");
        for (name, number) in numbers {
            text(&mut out, &format!("qwen2.{name}"));
            out.extend(4u32.to_le_bytes());
            out.extend(number.to_le_bytes());
        }
        // Cut off in the middle: the vocabulary must not be read.
        text(&mut out, "tokenizer.ggml.tokens");
        out
    }

    /// Qwen2.5 7B's numbers.
    pub const QWEN_7B: [(&str, u32); 5] = [
        ("block_count", 28),
        ("context_length", 32768),
        ("embedding_length", 3584),
        ("attention.head_count", 28),
        ("attention.head_count_kv", 4),
    ];

    fn read(bytes: &[u8]) -> Option<Shape> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        shape(file.path())
    }

    #[test]
    fn the_cost_of_a_token_comes_from_the_models_shape() {
        // 28 layers × 4 heads × (128 + 128) numbers × 2 bytes.
        assert_eq!(
            read(&header(&QWEN_7B)),
            Some(Shape {
                cache_per_token: 57344,
                trained_context: Some(32768),
            })
        );
        // gpt-oss names its head size instead of deriving it.
        let gpt_oss = [
            ("block_count", 24),
            ("embedding_length", 2880),
            ("attention.head_count", 64),
            ("attention.head_count_kv", 8),
            ("attention.key_length", 64),
            ("attention.value_length", 64),
        ];
        assert_eq!(read(&header(&gpt_oss)).unwrap().cache_per_token, 49152);
    }

    #[test]
    fn a_file_without_a_usable_header_has_no_shape() {
        assert_eq!(read(b"GGUF"), None);
        assert_eq!(read(b"not a model at all"), None);
        assert_eq!(read(&header(&[("block_count", 28)])), None);
        let no_heads = [
            ("block_count", 28),
            ("embedding_length", 3584),
            ("attention.head_count", 0),
        ];
        assert_eq!(read(&header(&no_heads)), None);
        // A name with an absurd length.
        let mut broken = b"GGUF".to_vec();
        broken.extend(3u32.to_le_bytes());
        broken.extend(0u64.to_le_bytes());
        broken.extend(1u64.to_le_bytes());
        broken.extend(u64::MAX.to_le_bytes());
        assert_eq!(read(&broken), None);
    }
}
