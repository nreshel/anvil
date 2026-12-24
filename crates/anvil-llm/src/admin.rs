//! Which model a server has open, and opening and closing it (per-task model
//! routing). Not part of the OpenAI API: llama-server and Ollama each have
//! their own endpoints for it.

use std::time::Duration;

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use serde_json::json;

use crate::openai::{innermost_cause, shorten};
use crate::{LlmError, Thinking};

/// A model Ollama has open.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OllamaModel {
    pub name: String,
    /// All of it, in bytes: weights and KV cache.
    #[serde(default)]
    pub size: u64,
    /// The part on the GPU. The rest is in RAM.
    #[serde(default)]
    pub size_vram: u64,
}

impl OllamaModel {
    /// Bytes of RAM that closing it frees.
    pub fn ram(&self) -> u64 {
        self.size.saturating_sub(self.size_vram)
    }
}

/// The models Ollama has open now (`GET /api/ps`). `base_url` is the
/// profile's, e.g. `http://127.0.0.1:11434/v1`.
pub async fn ollama_open(base_url: &str) -> Result<Vec<OllamaModel>, LlmError> {
    #[derive(Deserialize)]
    struct Reply {
        #[serde(default)]
        models: Vec<OllamaModel>,
    }
    let url = format!("{}/api/ps", root(base_url));
    let request = http()?.get(&url).timeout(Duration::from_secs(5));
    let reply: Reply = read(&url, request.send().await).await?;
    Ok(reply.models)
}

/// The names of all models Ollama has, open or not (`GET /api/tags`).
pub async fn ollama_models(base_url: &str) -> Result<Vec<String>, LlmError> {
    #[derive(Deserialize)]
    struct Reply {
        models: Vec<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        name: String,
    }
    let url = format!("{}/api/tags", root(base_url));
    let request = http()?.get(&url).timeout(Duration::from_secs(5));
    let reply: Reply = read(&url, request.send().await).await?;
    Ok(reply.models.into_iter().map(|model| model.name).collect())
}

/// What Ollama says about one of its models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaAbout {
    pub thinking: Thinking,
    /// The most tokens it holds at once, as Ollama opens it.
    pub context: Option<u32>,
}

/// Asks Ollama about a model (`POST /api/show`). That doesn't load it.
pub async fn ollama_about(base_url: &str, model: &str) -> Result<OllamaAbout, LlmError> {
    #[derive(Deserialize)]
    struct Reply {
        thinking: Option<Values>,
        #[serde(default)]
        capabilities: Vec<String>,
        serving_context_length: Option<u32>,
        #[serde(default)]
        details: Details,
    }
    /// Each value is true, false or a word.
    #[derive(Deserialize)]
    struct Values {
        #[serde(default)]
        values: Vec<serde_json::Value>,
        default: Option<serde_json::Value>,
    }
    #[derive(Default, Deserialize)]
    struct Details {
        #[serde(default)]
        family: String,
    }
    let word = |value: &serde_json::Value| match value {
        serde_json::Value::Bool(false) => Some("off".to_string()),
        serde_json::Value::Bool(true) => Some("on".to_string()),
        serde_json::Value::String(word) => Some(word.clone()),
        _ => None,
    };
    let words = |list: &[&str], default: &str| Thinking {
        levels: list.iter().map(|word| word.to_string()).collect(),
        default: Some(default.to_string()),
    };

    let url = format!("{}/api/show", root(base_url));
    let request = http()?
        .post(&url)
        .json(&json!({ "model": model }))
        .timeout(Duration::from_secs(5));
    let reply: Reply = read(&url, request.send().await).await?;
    let thinking = match reply.thinking {
        Some(told) => Thinking {
            levels: told.values.iter().filter_map(word).collect(),
            default: told.default.as_ref().and_then(word),
        },
        // An older Ollama only says that it can think.
        None if !reply.capabilities.iter().any(|can| can == "thinking") => Thinking::default(),
        None if matches!(reply.details.family.as_str(), "gpt-oss" | "gptoss") => {
            words(&["low", "medium", "high"], "medium")
        }
        None => words(&["off", "on"], "on"),
    };
    Ok(OllamaAbout {
        thinking,
        context: reply.serving_context_length,
    })
}

/// Loads a model into Ollama, and returns once it's ready.
///
/// Dropping the future closes the connection, and Ollama then gives the load
/// up by itself: that's how a load is stopped.
pub async fn ollama_load(base_url: &str, model: &str) -> Result<(), LlmError> {
    // A request without a prompt only loads the model.
    generate(base_url, json!({ "model": model, "stream": false }), None).await
}

/// Unloads a model from Ollama. The reply comes at once; the model's memory is
/// free a few seconds later.
pub async fn ollama_unload(base_url: &str, model: &str) -> Result<(), LlmError> {
    let body = json!({ "model": model, "keep_alive": 0, "stream": false });
    generate(base_url, body, Some(Duration::from_secs(10))).await
}

async fn generate(
    base_url: &str,
    body: serde_json::Value,
    limit: Option<Duration>,
) -> Result<(), LlmError> {
    let url = format!("{}/api/generate", root(base_url));
    let mut request = http()?.post(&url).json(&body);
    if let Some(limit) = limit {
        request = request.timeout(limit);
    }
    // Read to the end, but nothing in the reply matters: no error, so it worked.
    let _: serde_json::Value = read(&url, request.send().await).await?;
    Ok(())
}

/// The model file llama-server was started with (`GET /props`). `None` if
/// it's still loading, or if what answers there isn't llama-server.
pub async fn llama_server_model(base_url: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Props {
        model_path: String,
    }
    let url = format!("{}/props", root(base_url));
    let request = http().ok()?.get(&url).timeout(Duration::from_secs(5));
    let props: Props = read(&url, request.send().await).await.ok()?;
    Some(props.model_path)
}

/// Whether a llama-server has loaded its model (`GET /health`).
pub async fn is_ready(base_url: &str) -> bool {
    let url = format!("{}/health", root(base_url));
    let Ok(client) = http() else {
        return false;
    };
    let request = client.get(&url).timeout(Duration::from_secs(5));
    request
        .send()
        .await
        .is_ok_and(|reply| reply.status().is_success())
}

/// What's said in `wav`, by a model that listens
/// (`POST /v1/audio/transcriptions`). Nothing said is no text, not an error.
pub async fn transcribe(base_url: &str, wav: Vec<u8>) -> Result<String, LlmError> {
    #[derive(Deserialize)]
    struct Reply {
        text: String,
    }
    let url = format!("{}/v1/audio/transcriptions", root(base_url));
    let sound = Part::bytes(wav).file_name("speech.wav");
    let form = Form::new()
        .text("response_format", "json")
        .part("file", sound);
    let request = http()?
        .post(&url)
        .multipart(form)
        .timeout(Duration::from_secs(120));
    let reply: Reply = read(&url, request.send().await).await?;
    Ok(reply.text.trim().to_string())
}

/// A prompt cache llama-server wrote to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SavedPrompt {
    #[serde(rename = "n_saved")]
    pub tokens: u64,
    /// The file's size.
    #[serde(rename = "n_written")]
    pub bytes: u64,
}

/// Has llama-server write what its first slot has read to `file`, a plain name
/// in its `--slot-save-path` folder. It waits for a reply that's going on: put
/// a limit on it.
pub async fn save_prompt_cache(base_url: &str, file: &str) -> Result<SavedPrompt, LlmError> {
    slot(base_url, "save", file).await
}

/// Has llama-server read `file` back. Returns how many tokens it held.
///
/// Only a file it wrote itself: llama-server crashes on one that's cut short.
pub async fn restore_prompt_cache(base_url: &str, file: &str) -> Result<u64, LlmError> {
    #[derive(Deserialize)]
    struct Restored {
        n_restored: u64,
    }
    let restored: Restored = slot(base_url, "restore", file).await?;
    Ok(restored.n_restored)
}

async fn slot<T: serde::de::DeserializeOwned>(
    base_url: &str,
    action: &str,
    file: &str,
) -> Result<T, LlmError> {
    let url = format!("{}/slots/0?action={action}", root(base_url));
    let request = http()?.post(&url).json(&json!({ "filename": file }));
    read(&url, request.send().await).await
}

/// The server's address without the OpenAI API's `/v1`.
fn root(base_url: &str) -> &str {
    base_url.trim_end_matches('/').trim_end_matches("/v1")
}

fn http() -> Result<reqwest::Client, LlmError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .map_err(LlmError::Setup)
}

/// The reply's JSON as a `T`, or what went wrong.
async fn read<T: serde::de::DeserializeOwned>(
    url: &str,
    sent: Result<reqwest::Response, reqwest::Error>,
) -> Result<T, LlmError> {
    let response = sent.map_err(|error| {
        if error.is_connect() {
            LlmError::Connect {
                url: url.to_string(),
                reason: innermost_cause(&error),
            }
        } else {
            LlmError::Stream(innermost_cause(&error))
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(LlmError::Http {
            url: url.to_string(),
            status: status.as_u16(),
            body: shorten(&body, 500),
        });
    }
    response
        .json()
        .await
        .map_err(|error| LlmError::BadResponse(innermost_cause(&error)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    /// Answers one request with `status` and `body`. The handle gives back
    /// the request as it came in.
    async fn server(status: &'static str, body: &'static str) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            // Our requests end with "}" (JSON) or an empty line (GET).
            while !request.ends_with(b"}") && !request.ends_with(b"\r\n\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                assert!(read > 0, "the request ended early");
                request.extend_from_slice(&buffer[..read]);
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (url, seen)
    }

    #[tokio::test]
    async fn speech_comes_back_as_text() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            // A form ends with its boundary and two dashes.
            while !request.ends_with(b"--\r\n") {
                let read = socket.read(&mut buffer).await.unwrap();
                assert!(read > 0, "the request ended early");
                request.extend_from_slice(&buffer[..read]);
            }
            let body = r#"{"type":"transcript.text.done","text":" Hello there. "}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        let text = transcribe(&url, b"RIFF sound".to_vec()).await.unwrap();
        assert_eq!(text, "Hello there.");
        let request = seen.await.unwrap();
        assert!(request.starts_with("POST /v1/audio/transcriptions "));
        assert!(request.contains("name=\"file\"; filename=\"speech.wav\""));
        assert!(request.contains("RIFF sound"));
    }

    #[tokio::test]
    async fn open_models_are_listed_with_their_ram() {
        let (url, seen) = server(
            "200 OK",
            r#"{"models":[{"name":"q:latest","size":37,"size_vram":12,"digest":"x"}]}"#,
        )
        .await;
        let open = ollama_open(&url).await.unwrap();
        assert_eq!(
            (open.len(), &*open[0].name, open[0].ram()),
            (1, "q:latest", 25)
        );
        // /api sits at the root, not under /v1.
        assert!(seen.await.unwrap().starts_with("GET /api/ps "));
    }

    /// Replies as Ollama 0.40.21 gave them, other fields left out.
    #[tokio::test]
    async fn ollama_says_how_hard_a_model_can_think() {
        let ask = async |body: &'static str| {
            let (url, seen) = server("200 OK", body).await;
            let about = ollama_about(&url, "m").await.unwrap();
            assert!(seen.await.unwrap().starts_with("POST /api/show "));
            let default = about.thinking.default.unwrap_or_default();
            (about.thinking.levels.join(" "), default, about.context)
        };
        let is = |levels: &str, default: &str, context| {
            (levels.to_string(), default.to_string(), context)
        };
        let qwen = r#"{"thinking":{"values":[false,"low","high","max"],"default":"high"},
            "capabilities":["completion","thinking"],"serving_context_length":131072}"#;
        assert_eq!(
            ask(qwen).await,
            is("off low high max", "high", Some(131072))
        );
        let switch = r#"{"thinking":{"values":[true,false],"default":true}}"#;
        assert_eq!(ask(switch).await, is("on off", "on", None));
        let never = r#"{"thinking":{"values":[false],"default":false}}"#;
        assert_eq!(ask(never).await, is("off", "off", None));
        // Older ones.
        let gpt = r#"{"capabilities":["thinking"],"details":{"family":"gptoss"}}"#;
        assert_eq!(ask(gpt).await, is("low medium high", "medium", None));
        let other = r#"{"capabilities":["thinking"],"details":{"family":"qwen3"}}"#;
        assert_eq!(ask(other).await, is("off on", "on", None));
        assert_eq!(ask(r#"{"capabilities":["tools"]}"#).await, is("", "", None));
    }

    #[tokio::test]
    async fn every_model_ollama_has_is_listed() {
        let body = r#"{"models":[{"name":"a:latest","size":1},{"name":"b:20b"}]}"#;
        let (url, seen) = server("200 OK", body).await;
        assert_eq!(ollama_models(&url).await.unwrap(), ["a:latest", "b:20b"]);
        assert!(seen.await.unwrap().starts_with("GET /api/tags "));
    }

    /// Replies as llama-server b13636 gave them.
    #[tokio::test]
    async fn a_prompts_cache_is_saved_and_restored_by_name() {
        let saved = r#"{"id_slot":0,"filename":"a.part","n_saved":3721,"n_written":85792148,
            "timings":{"save_ms":28.954}}"#;
        let (url, seen) = server("200 OK", saved).await;
        let saved = save_prompt_cache(&url, "a.part").await.unwrap();
        assert_eq!((saved.tokens, saved.bytes), (3721, 85_792_148));
        let request = seen.await.unwrap();
        assert!(
            request.starts_with("POST /slots/0?action=save "),
            "{request}"
        );
        assert!(request.ends_with(r#"{"filename":"a.part"}"#), "{request}");

        let restored = r#"{"id_slot":0,"filename":"a.bin","n_restored":3721,"n_read":85792148}"#;
        let (url, seen) = server("200 OK", restored).await;
        assert_eq!(restore_prompt_cache(&url, "a.bin").await.unwrap(), 3721);
        let request = seen.await.unwrap();
        assert!(
            request.starts_with("POST /slots/0?action=restore "),
            "{request}"
        );
    }

    #[tokio::test]
    async fn unloading_asks_for_no_keep_alive() {
        let (url, seen) = server("200 OK", r#"{"done":true,"done_reason":"unload"}"#).await;
        ollama_unload(&url, "q:latest").await.unwrap();
        let request = seen.await.unwrap();
        assert!(request.starts_with("POST /api/generate "), "{request}");
        assert!(request.contains(r#""keep_alive":0"#), "{request}");
    }

    #[tokio::test]
    async fn a_failed_load_says_why() {
        let (url, _seen) = server(
            "500 Internal Server Error",
            r#"{"error":"model requires more system memory"}"#,
        )
        .await;
        let error = ollama_load(&url, "q").await.unwrap_err().to_string();
        assert!(error.contains("more system memory"), "{error}");
    }

    #[tokio::test]
    async fn llama_servers_model_is_its_file() {
        let (url, _seen) = server("200 OK", r#"{"model_path":"C:\\m\\a.gguf","slots":1}"#).await;
        assert_eq!(
            llama_server_model(&url).await.as_deref(),
            Some(r"C:\m\a.gguf")
        );
        // Something else that answers there.
        let (url, _seen) = server("404 Not Found", "{}").await;
        assert_eq!(llama_server_model(&url).await, None);
    }
}
