//! The kinds of model this llama.cpp can run (`general.architecture`). The
//! phone's model list offers only these.
//!
//! From `LLM_ARCH_NAMES` in llama-cpp-sys-2's llama.cpp (src/llama-arch.cpp),
//! without "clip", which is no model to talk to. Update it with llama-cpp-2;
//! `the_list_matches_llama_cpp` checks it where that source is at hand.

pub const ARCHITECTURES: &[&str] = &[
    "afmoe",
    "apertus",
    "arcee",
    "arctic",
    "arwkv7",
    "baichuan",
    "bailingmoe",
    "bailingmoe2",
    "bailingmoe3",
    "bert",
    "bitnet",
    "bloom",
    "chameleon",
    "chatglm",
    "clef",
    "codeshell",
    "cogvlm",
    "cohere2",
    "cohere2moe",
    "command-r",
    "dbrx",
    "deci",
    "deepseek",
    "deepseek2",
    "deepseek2-ocr",
    "deepseek32",
    "deepseek4",
    "dflash",
    "dots1",
    "dots3note",
    "dream",
    "eagle3",
    "ernie4_5",
    "ernie4_5-moe",
    "eurobert",
    "exaone",
    "exaone-moe",
    "exaone4",
    "falcon",
    "falcon-h1",
    "gemma",
    "gemma-embedding",
    "gemma2",
    "gemma3",
    "gemma3n",
    "gemma4",
    "gemma4-assistant",
    "glm-dsa",
    "glm4",
    "glm4moe",
    "glm5-next",
    "gpt-oss",
    "gpt2",
    "gptj",
    "gptneox",
    "granite",
    "granite_swa",
    "granitehybrid",
    "granitemoe",
    "graniteswitch",
    "grok",
    "grovemoe",
    "hrm_text",
    "hunyuan-dense",
    "hunyuan-moe",
    "hunyuan_vl",
    "hy_v3",
    "hy_v4",
    "internlm2",
    "jais",
    "jais2",
    "jamba",
    "jina-bert-v2",
    "jina-bert-v3",
    "kimi-k3",
    "kimi-linear",
    "laguna",
    "lfm2",
    "lfm2moe",
    "llada",
    "llada-moe",
    "llama",
    "llama-embed",
    "llama4",
    "maincoder",
    "mamba",
    "mamba2",
    "maple",
    "mellum",
    "mimo2",
    "minicpm",
    "minicpm3",
    "minimax-01",
    "minimax-m2",
    "minimax-m3",
    "mistral3",
    "mistral4",
    "modern-bert",
    "mpt",
    "muse-glimmer",
    "nanbeige",
    "nemotron",
    "nemotron_h",
    "nemotron_h_moe",
    "neo-bert",
    "nomic-bert",
    "nomic-bert-moe",
    "olmo",
    "olmo2",
    "olmoe",
    "openelm",
    "orion",
    "paddleocr",
    "pangu-embedded",
    "phi2",
    "phi3",
    "phimoe",
    "plamo",
    "plamo2",
    "plamo3",
    "plm",
    "pockettts",
    "qwen",
    "qwen2",
    "qwen2moe",
    "qwen2vl",
    "qwen3",
    "qwen35",
    "qwen35moe",
    "qwen3moe",
    "qwen3next",
    "qwen3tts",
    "qwen3vl",
    "qwen3vlmoe",
    "qwen4exp",
    "refact",
    "rnd1",
    "rwkv6",
    "rwkv6qwen2",
    "rwkv7",
    "seed_oss",
    "smallthinker",
    "smollm3",
    "spark2_5",
    "stablelm",
    "starcoder",
    "starcoder2",
    "step35",
    "t5",
    "t5encoder",
    "talkie",
    "wavtokenizer-dec",
    "xverse",
];

#[cfg(test)]
mod tests {
    use super::ARCHITECTURES;

    /// Reads llama.cpp's own list, if cargo's copy of the source can be found.
    #[test]
    fn the_list_matches_llama_cpp() {
        let Some(home) = std::env::var_os("CARGO_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".cargo")))
        else {
            return;
        };
        // The version Cargo.lock has.
        let lock = include_str!("../../../Cargo.lock");
        let at = lock
            .find("name = \"llama-cpp-sys-2\"\nversion = \"")
            .unwrap();
        let version = lock[at..].split('"').nth(3).unwrap();
        let sources = std::fs::read_dir(home.join("registry/src"))
            .into_iter()
            .flatten();
        let file = sources.flatten().map(|dir| {
            dir.path()
                .join(format!("llama-cpp-sys-2-{version}"))
                .join("llama.cpp/src/llama-arch.cpp")
        });
        let Some(text) = file
            .into_iter()
            .find_map(|file| std::fs::read_to_string(file).ok())
        else {
            return;
        };
        let start = text.find("LLM_ARCH_NAMES").unwrap();
        let end = start + text[start..].find("};").unwrap();
        let mut names: Vec<&str> = text[start..end]
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|name| !matches!(*name, "(unknown)" | "clip"))
            .collect();
        names.sort_unstable();
        assert_eq!(names, ARCHITECTURES);
    }
}
