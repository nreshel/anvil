//! Reads a GGUF model file's header: what model it is, and what running it takes.
//!
//! The file starts with a list of named values: first the model's name and shape
//! (layers, attention heads), then its vocabulary and chat template, then the
//! weights, which aren't read here.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Result};
use std::path::Path;

use anvil_llm::Thinking;
use serde::Deserialize;

use crate::template::in_template;

/// What running a model takes. The model list has the same numbers for models
/// that aren't here yet, from the same sums (`shape_of` in
/// scripts/model-list/build.py).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct Shape {
    /// Bytes of attention (KV) cache per token of context, at llama.cpp's
    /// default 16-bit precision.
    pub cache_per_token: u64,
    /// Bytes for the layers that only look back a little way, whatever the context.
    pub cache_fixed: u64,
    /// The longest context the model was trained for.
    #[serde(rename = "context")]
    pub trained_context: Option<u32>,
    /// A mixture of experts: how much of the model they are, and how many of
    /// them one token of a reply reads.
    pub expert_share: f64,
    pub experts_used: f64,
    /// How much of the model is tables, of which a token reads one line. Only
    /// the list says this: a file's header doesn't.
    pub table_share: f64,
    /// How often a token goes through the layers. More than 1 for models that
    /// repeat some of them.
    pub passes: f64,
    /// It has extra layers that guess the next few tokens ("multi-token
    /// prediction"). The model then checks them all at once, which is faster.
    pub mtp: bool,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            cache_per_token: 0,
            cache_fixed: 0,
            trained_context: None,
            expert_share: 0.0,
            experts_used: 0.0,
            table_share: 0.0,
            passes: 1.0,
            mtp: false,
        }
    }
}

impl Shape {
    /// Bytes the model remembers a context of this many tokens in.
    pub fn cache(&self, tokens: u64) -> u64 {
        self.cache_fixed + self.cache_per_token * tokens
    }
}

/// What a model file says about itself.
#[derive(Debug, Clone, Default)]
pub struct About {
    pub name: Option<String>,
    /// True for files you can't talk to: models that only compare or search
    /// texts, and those that only guess ahead for another one.
    pub helper: bool,
    /// How it's compressed: a number from llama.cpp's `llama_ftype`.
    pub file_type: Option<u64>,
    pub shape: Option<Shape>,
    /// True if the file leaves out how to write a conversation down. Ollama's
    /// copies often do. llama.cpp then guesses, and the model writes nonsense.
    pub no_template: bool,
    /// It brings its maker's temperature, which llama-server then uses.
    #[cfg_attr(
        not(feature = "desktop"),
        allow(dead_code, reason = "for llama-server")
    )]
    pub brings_sampling: bool,
    /// How hard it can think, from its template.
    #[cfg_attr(
        not(feature = "desktop"),
        allow(dead_code, reason = "for llama-server")
    )]
    pub thinking: Thinking,
}

/// A name in the header longer than this means the file isn't what we think.
const MAX_NAME: u64 = 1024;
/// The longest template, with plenty to spare.
const MAX_TEMPLATE: u64 = 1 << 20;
/// The same for a list: one number per layer, or per section of something.
const MAX_LIST: u64 = 4096;
/// What llama.cpp adds to a window: it reads the prompt in pieces of this size.
const PIECE: u64 = 512;

/// None if the file can't be read.
pub fn about(path: &Path) -> Option<About> {
    let file = BufReader::with_capacity(1 << 18, File::open(path).ok()?);
    let Contents {
        values,
        brings_sampling,
        template,
    } = Header(file).contents().ok()?;
    let text = |name: &str| match values.get(name) {
        Some(Value::Text(text)) => Some(text.clone()),
        _ => None,
    };
    let kind = text("general.architecture")?;
    let helper = ["bert", "embed", "t5encoder", "clip", "-assistant"]
        .iter()
        .any(|word| kind.contains(word))
        || values.contains_key(&format!("{kind}.pooling_type"));
    let file_type = match values.get("general.file_type") {
        Some(Value::Number(number)) => Some(*number),
        _ => None,
    };
    Some(About {
        name: text("general.name"),
        helper,
        file_type,
        no_template: matches!(template, Ok(None)),
        brings_sampling,
        thinking: match template {
            Ok(Some(text)) => in_template(&text),
            _ => Thinking::default(),
        },
        shape: shape(&kind, &values),
    })
}

/// None if the header leaves something out: the caller then falls back to a
/// small context.
fn shape(kind: &str, values: &BTreeMap<String, Value>) -> Option<Shape> {
    let find = |name: &str| values.get(&format!("{kind}.{name}"));
    let number = |name: &str| match find(name)? {
        Value::Number(number) => Some(*number),
        Value::List(list) => list.iter().max().copied(),
        Value::Text(_) => None,
    };
    // Extra layers at the end that guess ahead. `probe` counts their memory.
    let ahead = number("nextn_predict_layers").unwrap_or(0);
    let layers = number("block_count")?.checked_sub(ahead)?;
    if layers == 0 || layers > MAX_LIST {
        return None;
    }
    let at = |name: &str, layer: u64| match find(name)? {
        Value::List(list) => list.get(layer as usize).copied(),
        Value::Number(number) => Some(*number),
        Value::Text(_) => None,
    };
    let width = number("embedding_length")?;
    let per_head = width.checked_div(number("attention.head_count")?)?;
    let key = number("attention.key_length").unwrap_or(per_head);
    let value = number("attention.value_length").unwrap_or(per_head);
    let windowed = number("attention.key_length_swa").unwrap_or(key)
        + number("attention.value_length_swa").unwrap_or(value);
    let window = number("attention.sliding_window").unwrap_or(0);
    // Every how many layers one sees the whole context. Some kinds leave it out.
    let whole_every = match (find("attention.sliding_window_pattern"), kind) {
        (Some(Value::Number(every)), _) => *every,
        (Some(_), _) | (None, _) if window == 0 => 0,
        (None, "gemma2" | "gpt-oss") => 2,
        (None, "gemma3") => 6,
        _ => 0,
    };
    let loops = number("loop.start").unwrap_or(0)..number("loop.end").unwrap_or(0);
    let mut repeats = 0u64;
    let (mut per_token, mut fixed, mut attention) = (0u64, 0u64, 0u64);
    for layer in 0..layers {
        let heads = at("attention.head_count", layer)?;
        // Left out: every head has its own keys and values.
        let cached = at("attention.head_count_kv", layer).unwrap_or(heads);
        let sizes = heads
            .checked_mul(key)?
            .checked_add(cached.checked_mul(value)?)?;
        attention = attention.checked_add(width.checked_mul(sizes)?.checked_mul(2)?)?;
        let times = if loops.contains(&layer) {
            number("loop.count").unwrap_or(1)
        } else {
            1
        };
        repeats = repeats.checked_add(times)?;
        let every = number("full_attention_interval").unwrap_or(0);
        // Other layers keep a short summary instead of every token.
        let summary = match find("attention.recurrent_layers") {
            Some(Value::List(list)) => list.get(layer as usize) == Some(&1),
            _ => every > 0 && (layer + 1) % every != 0,
        };
        if summary {
            continue;
        }
        let in_window = match find("attention.sliding_window_pattern") {
            Some(Value::List(list)) => list.get(layer as usize) == Some(&1),
            _ => whole_every > 0 && (layer + 1) % whole_every != 0,
        };
        let cached = cached.checked_mul(times)?.checked_mul(2)?;
        if in_window {
            let cells = window.checked_add(PIECE)?;
            fixed = fixed.checked_add(cached.checked_mul(windowed)?.checked_mul(cells)?)?;
        } else {
            per_token = per_token.checked_add(cached.checked_mul(key.checked_add(value)?)?)?;
        }
    }
    let (expert_share, experts_used) =
        experts(&number, layers, width, attention).unwrap_or((0.0, 0.0));
    (per_token > 0).then_some(Shape {
        cache_per_token: per_token,
        cache_fixed: fixed,
        trained_context: number("context_length").and_then(|n| n.try_into().ok()),
        expert_share,
        experts_used,
        table_share: 0.0,
        passes: repeats as f64 / layers as f64,
        mtp: ahead > 0,
    })
}

/// How much of the model is experts, and how many of them a token reads.
fn experts(
    number: &impl Fn(&str) -> Option<u64>,
    layers: u64,
    width: u64,
    attention: u64,
) -> Option<(f64, f64)> {
    /// The header doesn't say, and it matters little.
    const VOCABULARY: u64 = 400_000;
    let (count, used) = (number("expert_count")?, number("expert_used_count")?);
    if count == 0 || used == 0 {
        return None;
    }
    let dense = number("leading_dense_block_count").unwrap_or(0).min(layers);
    let each = number("expert_feed_forward_length").or_else(|| number("feed_forward_length"))?;
    // Three matrices in each expert, and in each ordinary layer.
    let matrices = |inner: u64, layers: u64| 3.0 * width as f64 * inner as f64 * layers as f64;
    let experts = matrices(each, layers - dense) * count as f64;
    let rest = attention as f64
        + (VOCABULARY * width) as f64
        + matrices(number("feed_forward_length").unwrap_or(0), dense)
        + matrices(
            number("expert_shared_feed_forward_length").unwrap_or(0),
            layers - dense,
        );
    Some((experts / (experts + rest), used as f64 / count as f64))
}

#[derive(Debug)]
enum Value {
    Number(u64),
    List(Vec<u64>),
    Text(String),
}

struct Contents {
    /// The texts and whole numbers before the vocabulary, by name.
    values: BTreeMap<String, Value>,
    brings_sampling: bool,
    /// An error if the file ends too early to tell.
    template: Result<Option<String>>,
}

struct Header(BufReader<File>);

impl Header {
    fn contents(&mut self) -> Result<Contents> {
        let mut magic = [0; 4];
        self.0.read_exact(&mut magic)?;
        let version = self.u32()?;
        // Version 1 wrote shorter lengths; nobody publishes it any more.
        if &magic != b"GGUF" || !(2..=3).contains(&version) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.u64()?; // how many tensors
        let count = self.u64()?;
        let mut contents = Contents {
            values: BTreeMap::new(),
            brings_sampling: false,
            template: Ok(None),
        };
        for done in 0..count {
            let name = self.text(MAX_NAME)?;
            // The vocabulary comes after the shape, and is most of the header.
            if name.starts_with("tokenizer.") && !contents.values.is_empty() {
                contents.template = self.template(name, count - done);
                break;
            }
            contents.brings_sampling |= name == "general.sampling.temp";
            let kind = self.u32()?;
            if let Some(value) = self.value(kind)? {
                contents.values.insert(name, value);
            }
        }
        Ok(contents)
    }

    /// Looks for the chat template in the rest of the header: `left` values,
    /// the first of which is `name`.
    fn template(&mut self, mut name: String, left: u64) -> Result<Option<String>> {
        for value in 0..left {
            if value > 0 {
                name = self.text(MAX_NAME)?;
            }
            let kind = self.u32()?;
            if name == "tokenizer.chat_template" && kind == 8 {
                return self.text(MAX_TEMPLATE).map(Some);
            }
            self.skip_value(kind)?;
        }
        Ok(None)
    }

    fn skip_value(&mut self, kind: u32) -> Result<()> {
        match kind {
            8 => {
                let length = self.u64()?;
                self.skip(length)
            }
            9 => {
                let (kind, length) = (self.u32()?, self.u64()?);
                if kind == 8 {
                    for _ in 0..length {
                        self.skip_value(8)?;
                    }
                    return Ok(());
                }
                let bytes = length.checked_mul(size_of_kind(kind)? as u64);
                self.skip(bytes.ok_or(ErrorKind::InvalidData)?)
            }
            _ => self.skip(size_of_kind(kind)? as u64),
        }
    }

    /// Reads one value. None for fractions, long texts and other lists: they
    /// aren't part of the shape.
    fn value(&mut self, kind: u32) -> Result<Option<Value>> {
        // The kinds, in the format's order: u8 i8 u16 i16 u32 i32 f32 bool
        // string array u64 i64 f64.
        match kind {
            8 => {
                let length = self.u64()?;
                if length > MAX_NAME {
                    self.skip(length)?;
                    return Ok(None);
                }
                Ok(Some(Value::Text(self.string(length)?)))
            }
            9 => {
                let kind = self.u32()?;
                let length = self.u64()?;
                if kind == 9 {
                    return Err(ErrorKind::InvalidData.into());
                }
                let mut list = Vec::new();
                for _ in 0..length {
                    if let Some(Value::Number(number)) = self.value(kind)?
                        && length <= MAX_LIST
                    {
                        list.push(number);
                    }
                }
                Ok((!list.is_empty()).then_some(Value::List(list)))
            }
            _ => {
                let mut bytes = [0; 8];
                self.0.read_exact(&mut bytes[..size_of_kind(kind)?])?;
                let fraction = matches!(kind, 6 | 12);
                Ok((!fraction).then(|| Value::Number(u64::from_le_bytes(bytes))))
            }
        }
    }

    fn text(&mut self, longest: u64) -> Result<String> {
        let length = self.u64()?;
        if length > longest {
            return Err(ErrorKind::InvalidData.into());
        }
        self.string(length)
    }

    fn string(&mut self, length: u64) -> Result<String> {
        let mut bytes = vec![0; length as usize];
        self.0.read_exact(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn skip(&mut self, length: u64) -> Result<()> {
        let length = i64::try_from(length).map_err(|_| ErrorKind::InvalidData)?;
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

/// The bytes a number takes.
fn size_of_kind(kind: u32) -> Result<usize> {
    match kind {
        0 | 1 | 7 => Ok(1),
        2 | 3 => Ok(2),
        4..=6 => Ok(4),
        10..=12 => Ok(8),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn text(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u64).to_le_bytes());
        out.extend(text.as_bytes());
    }

    /// A model file with only a header: its kind and name, `numbers` (a list
    /// where there are more than one), then a vocabulary.
    pub fn header(kind: &str, name: &str, numbers: &[(&str, &[u32])]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out.extend((numbers.len() as u64 + 3).to_le_bytes());
        for (key, value) in [("general.architecture", kind), ("general.name", name)] {
            text(&mut out, key);
            out.extend(8u32.to_le_bytes());
            text(&mut out, value);
        }
        for (name, list) in numbers {
            text(&mut out, &format!("{kind}.{name}"));
            if list.len() > 1 {
                out.extend(9u32.to_le_bytes());
            }
            out.extend(4u32.to_le_bytes());
            if list.len() > 1 {
                out.extend((list.len() as u64).to_le_bytes());
            }
            for number in *list {
                out.extend(number.to_le_bytes());
            }
        }
        // Cut off at the vocabulary: the rest must not be needed.
        text(&mut out, "tokenizer.ggml.tokens");
        out
    }

    /// The same file, whole: a vocabulary of two words, and these texts.
    pub fn whole(mut header: Vec<u8>, more: &[(&str, &str)]) -> Vec<u8> {
        let count = u64::from_le_bytes(header[16..24].try_into().unwrap());
        header[16..24].copy_from_slice(&(count + more.len() as u64).to_le_bytes());
        header.extend([9u32, 8].map(u32::to_le_bytes).concat());
        header.extend(2u64.to_le_bytes());
        text(&mut header, "one");
        text(&mut header, "two");
        for (name, value) in more {
            text(&mut header, name);
            header.extend(8u32.to_le_bytes());
            text(&mut header, value);
        }
        header
    }

    /// Qwen2.5 7B's numbers.
    pub const QWEN_7B: &[(&str, &[u32])] = &[
        ("block_count", &[28]),
        ("context_length", &[32768]),
        ("embedding_length", &[3584]),
        ("attention.head_count", &[28]),
        ("attention.head_count_kv", &[4]),
    ];

    fn read(bytes: &[u8]) -> Option<About> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        about(file.path())
    }

    fn shape(kind: &str, numbers: &[(&str, &[u32])]) -> Shape {
        read(&header(kind, "", numbers)).unwrap().shape.unwrap()
    }

    #[test]
    fn the_cost_of_a_token_comes_from_the_models_shape() {
        let qwen = shape("qwen2", QWEN_7B);
        // 28 layers × 4 heads × (128 + 128) numbers × 2 bytes.
        assert_eq!(qwen.cache_per_token, 57344);
        assert_eq!((qwen.cache_fixed, qwen.expert_share), (0, 0.0));
        assert_eq!(qwen.trained_context, Some(32768));
    }

    #[test]
    fn only_layers_that_see_the_whole_context_cost_more_with_it() {
        // gpt-oss: every second layer has a window of 128 tokens. It names its
        // head size, and it's a mixture of experts.
        let gpt_oss = shape(
            "gpt-oss",
            &[
                ("block_count", &[24]),
                ("embedding_length", &[2880]),
                ("feed_forward_length", &[2880]),
                ("attention.head_count", &[64]),
                ("attention.head_count_kv", &[8]),
                ("attention.key_length", &[64]),
                ("attention.value_length", &[64]),
                ("attention.sliding_window", &[128]),
                ("expert_count", &[32]),
                ("expert_used_count", &[4]),
            ],
        );
        assert_eq!(gpt_oss.cache_per_token, 12 * 8 * 128 * 2);
        assert_eq!(gpt_oss.cache_fixed, 12 * 8 * 128 * 2 * (128 + 512));
        assert!((gpt_oss.expert_share - 0.914).abs() < 0.01);
        assert_eq!(gpt_oss.experts_used, 0.125);
        // Gemma 4 lists its layers, with smaller heads in the windows.
        let gemma = shape(
            "gemma4",
            &[
                ("block_count", &[3]),
                ("embedding_length", &[5376]),
                ("attention.head_count", &[32]),
                ("attention.head_count_kv", &[16, 16, 4]),
                ("attention.key_length", &[512]),
                ("attention.value_length", &[512]),
                ("attention.key_length_swa", &[256]),
                ("attention.value_length_swa", &[256]),
                ("attention.sliding_window", &[1024]),
                ("attention.sliding_window_pattern", &[1, 1, 0]),
            ],
        );
        assert_eq!(gemma.cache_per_token, 4 * 1024 * 2);
        assert_eq!(gemma.cache_fixed, 2 * 16 * 512 * 2 * (1024 + 512));
        // Qwen 3.8: three of four layers keep a summary, and the last one only
        // guesses ahead.
        let qwen = shape(
            "qwen35",
            &[
                ("block_count", &[65]),
                ("nextn_predict_layers", &[1]),
                ("embedding_length", &[5120]),
                ("attention.head_count", &[24]),
                ("attention.head_count_kv", &[4]),
                ("attention.key_length", &[256]),
                ("attention.value_length", &[256]),
                ("full_attention_interval", &[4]),
            ],
        );
        assert_eq!((qwen.cache_per_token, qwen.cache_fixed), (65536, 0));
        assert!(qwen.mtp && !gemma.mtp);
        // Inkling 2 goes through the middle of its layers three times, and
        // remembers each time apart.
        let repeats = [
            QWEN_7B,
            &[
                ("loop.start", &[7]),
                ("loop.end", &[21]),
                ("loop.count", &[3]),
            ],
        ];
        let inkling = shape("inkling2_loop", &repeats.concat());
        assert_eq!((inkling.cache_per_token, inkling.passes), (57344 * 2, 2.0));
    }

    #[test]
    fn a_file_says_which_model_it_is_and_whether_it_can_chat() {
        let qwen = read(&header("qwen2", "Qwen2.5 7B Instruct", QWEN_7B)).unwrap();
        assert_eq!(qwen.name.as_deref(), Some("Qwen2.5 7B Instruct"));
        assert!(!qwen.helper);
        assert!(read(&header("nomic-bert", "", QWEN_7B)).unwrap().helper);
        let ahead = header("gemma4-assistant", "", QWEN_7B);
        assert!(read(&ahead).unwrap().helper);
        let pooling = [QWEN_7B, &[("pooling_type", &[1])]].concat();
        assert!(read(&header("qwen3", "", &pooling)).unwrap().helper);
    }

    #[test]
    fn a_file_says_if_it_can_write_a_conversation_down() {
        let start = || header("gpt-oss", "", QWEN_7B);
        // Ollama's copy of gpt-oss.
        assert!(read(&whole(start(), &[])).unwrap().no_template);
        let template = ("tokenizer.chat_template", "{{ reasoning_effort }}");
        let about = read(&whole(
            start(),
            &[("tokenizer.ggml.pre", "o200k"), template],
        ))
        .unwrap();
        assert!(!about.no_template);
        assert_eq!(about.thinking.levels, ["low", "medium", "high"]);
        let template = ("tokenizer.chat_template", "{{ messages }}");
        let about = read(&whole(start(), &[template])).unwrap();
        assert!(about.thinking.levels.is_empty());
        // Too short to tell: not held against it.
        assert!(!read(&start()).unwrap().no_template);
    }

    #[test]
    fn a_file_without_a_usable_header_has_no_shape() {
        assert!(read(b"GGUF").is_none());
        assert!(read(b"not a model at all").is_none());
        let shape = |numbers| read(&header("qwen2", "", numbers)).unwrap().shape;
        assert_eq!(shape(&[("block_count", &[28])]), None);
        let no_heads: &[(&str, &[u32])] = &[
            ("block_count", &[28]),
            ("embedding_length", &[3584]),
            ("attention.head_count", &[0]),
        ];
        assert_eq!(shape(no_heads), None);
        // Absurd numbers must not become a panic, or hours of counting.
        let absurd: &[(&str, &[u32])] = &[
            ("block_count", &[u32::MAX]),
            ("embedding_length", &[u32::MAX]),
            ("attention.head_count", &[1]),
        ];
        assert_eq!(shape(absurd), None);
        let mut broken = b"GGUF".to_vec();
        broken.extend(3u32.to_le_bytes());
        broken.extend(0u64.to_le_bytes());
        broken.extend(1u64.to_le_bytes());
        broken.extend(u64::MAX.to_le_bytes());
        assert!(read(&broken).is_none());
    }
}
