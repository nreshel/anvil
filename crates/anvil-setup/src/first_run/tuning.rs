//! How a model runs, in words: what setup chose for it, for the Tuning panel
//! (Settings → Models). The numbers come from the profile, the memory from the
//! model's file, with the same sums setup ranks settings by.

use std::path::Path;

use anvil_config::Profile;

use super::GIB;
use super::gguf;
use super::kept::part_of;
use super::rank::Kv;
use crate::cores::Cores;

/// One model's settings, as rows of the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Tuning {
    /// ("Context", "32K tokens"), ("Cache", "8-bit")…
    pub rows: Vec<(&'static str, String)>,
    /// The model's files and its cache, in bytes: what loading it takes, not
    /// counting llama.cpp itself. `None` if the file can't be read.
    pub memory: Option<u64>,
}

/// The Tuning panel's rows for a model Anvil runs (`model_path`).
pub fn tuning(profile: &Profile, cores: Option<Cores>) -> Option<Tuning> {
    let path = profile.model_path.as_deref()?;
    let about = gguf::about(path);
    let shape = about.as_ref().and_then(|about| about.shape);
    let trained = shape.and_then(|shape| shape.trained_context);
    let context = profile.ctx_size.filter(|&n| n > 0).or(trained);
    let (k, v) = (
        Kv::from_cache_type(profile.cache_type_k.as_deref()),
        Kv::from_cache_type(profile.cache_type_v.as_deref()),
    );

    let mut rows = Vec::new();
    rows.push((
        "Context",
        context.map_or_else(|| "the model's own".to_string(), tokens),
    ));
    rows.push((
        "Cache",
        if k == v {
            bits(k).to_string()
        } else {
            format!("keys {}, values {}", bits(k), bits(v))
        },
    ));
    rows.push(("Placement", placement(profile)));
    if profile.batch_size.is_some() || profile.ubatch_size.is_some() {
        let batch = profile.batch_size.unwrap_or(2048);
        let ubatch = profile.ubatch_size.unwrap_or(512);
        rows.push((
            "Prompt read in",
            format!("{batch} tokens, {ubatch} at a time"),
        ));
    }
    if let Some(ahead) = profile.mtp_tokens {
        rows.push(("Guesses ahead", format!("{ahead} tokens")));
    }
    if let Some(cores) = cores {
        let used = if cores.hybrid() {
            format!("{}: the model runs on those", cores.describe())
        } else {
            cores.describe()
        };
        rows.push(("Processor", used));
    }

    let extras = [&profile.mtp_file, &profile.mmproj_file]
        .into_iter()
        .flatten()
        .filter(|file| file.is_file())
        .map(|file| size(file))
        .sum::<u64>();
    let memory = shape.zip(context).map(|(shape, context)| {
        let full = shape.cache(u64::from(context));
        model_bytes(path) + extras + k.bytes(full / 2) + v.bytes(full / 2)
    });
    Some(Tuning { rows, memory })
}

/// "Fits on the GPU", "20 layers on the GPU, the rest in RAM"…
fn placement(profile: &Profile) -> String {
    let layers = match profile.gpu_layers {
        Some(0) => "Processor and RAM only".to_string(),
        // The usual way to say "all" (99, 999): more than a model that runs
        // here has.
        Some(n) if n >= 99 => "All on the GPU".to_string(),
        Some(n) => format!("{n} layers on the GPU, the rest in RAM"),
        // `--fit`, llama.cpp's own: as much on the GPU as fits.
        None => "As much on the GPU as fits".to_string(),
    };
    if profile.experts_in_file == Some(true) {
        format!("{layers}; experts read from the file")
    } else {
        layers
    }
}

fn bits(kv: Kv) -> &'static str {
    match kv {
        Kv::Full => "16-bit",
        Kv::Q8 => "8-bit",
        Kv::Q4 => "4-bit",
    }
}

/// "32K tokens", "4,096 tokens".
fn tokens(n: u32) -> String {
    if n >= 1024 && n.is_multiple_of(1024) {
        format!("{}K tokens", n / 1024)
    } else {
        format!("{n} tokens")
    }
}

/// The model's file, and its other parts if it comes in several.
fn model_bytes(path: &Path) -> u64 {
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let Some((prefix, _, count)) = part_of(file) else {
        return size(path);
    };
    let folder = path.parent().unwrap_or(Path::new(""));
    (1..=count)
        .map(|index| size(&folder.join(format!("{prefix}-{index:05}-of-{count:05}.gguf"))))
        .sum()
}

fn size(path: &Path) -> u64 {
    path.metadata().map_or(0, |meta| meta.len())
}

/// "5.2 GB" for the panel.
pub fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_config::Config;

    fn profile(extra: &str) -> Profile {
        let text = format!(
            "{}\n[profiles.x]\nbackend = \"llama-server\"\nbase_url = \"http://127.0.0.1:8080/v1\"\nmodel = \"x\"\n{extra}",
            include_str!("defaults.toml")
        );
        let config: Config = toml::from_str(&text).unwrap();
        config.profiles["x"].clone()
    }

    #[test]
    fn a_model_s_settings_are_said_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("m.gguf");
        let header = gguf::tests::header("qwen2", "Qwen", gguf::tests::QWEN_7B);
        std::fs::write(&model, gguf::tests::whole(header, &[])).unwrap();
        let path = model.display().to_string().replace('\\', "/");
        let hybrid = Cores {
            performance: 8,
            efficiency: 4,
        };
        let tuned = profile(&format!(
            "model_path = \"{path}\"\nctx_size = 32768\ncache_type_k = \"q8_0\"\ncache_type_v = \"q4_0\"\ngpu_layers = 20\nmtp_tokens = 3\nbatch_size = 4096"
        ));
        let rows = tuning(&tuned, Some(hybrid)).unwrap().rows;
        assert_eq!(
            rows,
            [
                ("Context", "32K tokens".to_string()),
                ("Cache", "keys 8-bit, values 4-bit".to_string()),
                (
                    "Placement",
                    "20 layers on the GPU, the rest in RAM".to_string()
                ),
                ("Prompt read in", "4096 tokens, 512 at a time".to_string()),
                ("Guesses ahead", "3 tokens".to_string()),
                (
                    "Processor",
                    "8 performance cores of 12: the model runs on those".to_string()
                ),
            ]
        );

        // Left to llama.cpp: the model's own context, from its file.
        let plain = profile(&format!("model_path = \"{path}\""));
        let rows = tuning(&plain, None).unwrap().rows;
        assert_eq!(rows[0], ("Context", "32K tokens".to_string()));
        assert_eq!(rows[1], ("Cache", "16-bit".to_string()));
        assert_eq!(
            rows[2],
            ("Placement", "As much on the GPU as fits".to_string())
        );
        assert_eq!(rows.len(), 3);
        let all = profile(&format!("model_path = \"{path}\"\ngpu_layers = 99"));
        assert_eq!(tuning(&all, None).unwrap().rows[2].1, "All on the GPU");
        // Not a model Anvil runs: nothing to show.
        assert_eq!(tuning(&profile(""), None), None);
    }

    #[test]
    fn memory_counts_every_part_and_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("big-00001-of-00002.gguf");
        let header = gguf::tests::header("qwen2", "Qwen", gguf::tests::QWEN_7B);
        std::fs::write(&first, gguf::tests::whole(header, &[])).unwrap();
        std::fs::write(dir.path().join("big-00002-of-00002.gguf"), vec![0; 1000]).unwrap();
        let path = first.display().to_string().replace('\\', "/");
        let files = size(&first) + 1000;
        let at = |extra: &str| {
            tuning(&profile(&format!("model_path = \"{path}\"\n{extra}")), None)
                .unwrap()
                .memory
                .unwrap()
        };
        // 28 layers, 4 key-value heads of 128: 57,344 bytes a token in 16 bits.
        let per_token = 2 * 28 * 4 * 128 * 2;
        assert_eq!(at("ctx_size = 2048"), files + per_token * 2048);
        // 8 bits: 34 bytes for every 64.
        let q8 = "ctx_size = 2048\ncache_type_k = \"q8_0\"\ncache_type_v = \"q8_0\"";
        assert_eq!(at(q8), files + per_token * 2048 / 64 * 34);
        // No context set: the one it was trained for.
        assert_eq!(at(""), files + per_token * 32768);
        assert_eq!(gigabytes(GIB * 5 / 2), "2.5 GB");
    }
}
