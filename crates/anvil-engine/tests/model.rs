//! With a real model. Set ANVIL_TEST_MODEL to a small chat model's GGUF file
//! (SmolLM2 135M Instruct is enough) and run:
//!
//!     cargo test -p anvil-engine -- --ignored --test-threads 1
//!
//! ANVIL_THINKING_MODEL, a model that thinks with `enable_thinking` in its
//! template (Qwen3 0.6B), also tests switching that off.
//!
//! ANVIL_SEEING_MODEL and ANVIL_SEEING_PROJECTOR, a model that sees and its
//! projector (SmolVLM 256M Instruct and its mmproj), test pictures.

// The helpers outside #[test] functions panic too: that's a failed test here.
#![allow(clippy::unwrap_used, clippy::expect_used)]
// Windows has no engine (see Cargo.toml).
#![cfg(not(windows))]

use std::path::PathBuf;

use anvil_engine::{Cache, LocalEngine, Settings};
use anvil_llm::{
    Backend, CancellationToken, ChatRequest, FinishReason, Message, Output, Picture, Sampling,
    StreamEvent, ToolSpec,
};
use serde_json::json;

fn engine() -> LocalEngine {
    let path = PathBuf::from(std::env::var("ANVIL_TEST_MODEL").expect("set ANVIL_TEST_MODEL"));
    let settings = Settings {
        ctx: 2048,
        cache: Cache::Q8,
        batch: 256,
        ..Settings::default()
    };
    LocalEngine::load(&path, &settings).expect("the model loads")
}

fn request(messages: Vec<Message>, output: Output) -> ChatRequest {
    ChatRequest {
        messages,
        max_tokens: Some(48),
        sampling: Sampling {
            temperature: Some(0.0),
            ..Default::default()
        },
        output,
    }
}

#[tokio::test]
#[ignore = "needs ANVIL_TEST_MODEL"]
async fn it_answers_streams_and_remembers_the_conversation() {
    let engine = engine();
    assert_eq!(engine.info().context, 2048);
    assert!(engine.info().trained_context >= 2048);
    let mut streamed = String::new();
    let mut on_event = |event: StreamEvent| {
        if let StreamEvent::Content(text) = event {
            streamed.push_str(&text);
        }
    };
    let mut messages = vec![
        Message::system("You are brief."),
        Message::user("What is the capital of France?"),
    ];
    let cancel = CancellationToken::new();
    let first = engine
        .chat(
            &request(messages.clone(), Output::Text),
            &cancel,
            &mut on_event,
        )
        .await
        .unwrap();
    println!("{:?} {:?}", first.content, first.stats);
    assert!(!first.content.trim().is_empty());
    assert_eq!(first.content, streamed);
    assert!(matches!(
        first.finish,
        FinishReason::Stop | FinishReason::Length
    ));
    assert!(first.stats.generated_tokens.unwrap() > 0);
    assert!(first.stats.tokens_per_second.unwrap() > 0.0);
    assert_eq!(first.stats.cached_tokens, Some(0));

    // The next turn reads only what's new.
    messages.push(Message::assistant(first.content.clone()));
    messages.push(Message::user("And of Italy?"));
    let second = engine
        .chat(&request(messages, Output::Text), &cancel, &mut |_| {})
        .await
        .unwrap();
    println!("{:?} {:?}", second.content, second.stats);
    let (prompt, cached) = (
        second.stats.prompt_tokens.unwrap(),
        second.stats.cached_tokens.unwrap(),
    );
    assert!(cached > 10 && cached < prompt, "{cached} of {prompt}");
}

#[tokio::test]
#[ignore = "needs ANVIL_TEST_MODEL"]
async fn a_schema_makes_the_reply_fit_it() {
    let engine = engine();
    let schema = json!({
        "type": "object",
        "properties": {"city": {"type": "string"}, "people": {"type": "integer"}},
        "required": ["city", "people"],
    });
    let output = Output::Json {
        name: "answer".into(),
        schema,
    };
    let messages = vec![Message::user(
        "Name a large city and how many people live there, as JSON.",
    )];
    let reply = engine
        .chat(
            &request(messages, output),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .unwrap();
    println!("{}", reply.content);
    let value: serde_json::Value = serde_json::from_str(&reply.content).unwrap();
    assert!(
        value["city"].is_string() && value["people"].is_i64(),
        "{value}"
    );
}

#[tokio::test]
#[ignore = "needs ANVIL_TEST_MODEL"]
async fn a_tool_call_names_one_of_the_tools() {
    let engine = engine();
    let tools = ["read_file", "list_dir"].map(|name| ToolSpec {
        name: name.into(),
        description: format!("{name} in the project"),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    });
    let messages = vec![Message::user("Show me what's in src/main.rs")];
    let mut ask = request(messages, Output::ToolCall(tools.to_vec()));
    ask.max_tokens = Some(64);
    let reply = engine
        .chat(&ask, &CancellationToken::new(), &mut |_| {})
        .await
        .unwrap();
    println!("{:?}", reply.tool_calls);
    assert_eq!(reply.finish, FinishReason::ToolCalls);
    assert!(["read_file", "list_dir"].contains(&reply.tool_calls[0].name.as_str()));
    let arguments: serde_json::Value =
        serde_json::from_str(&reply.tool_calls[0].arguments).unwrap();
    assert!(arguments["path"].is_string());
}

#[tokio::test]
#[ignore = "needs ANVIL_TEST_MODEL"]
async fn cancelling_keeps_what_was_written_and_counting_works() {
    let engine = engine();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let mut pieces = 0;
    let mut ask = request(
        vec![Message::user("Write a long story about a ship.")],
        Output::Text,
    );
    ask.max_tokens = Some(500);
    let reply = engine
        .chat(&ask, &cancel, &mut |_| {
            pieces += 1;
            if pieces == 5 {
                stop.cancel();
            }
        })
        .await
        .unwrap();
    assert_eq!(reply.finish, FinishReason::Cancelled);
    assert!(!reply.content.is_empty());
    assert!(reply.stats.generated_tokens.unwrap() < 20);
    let count = engine
        .count_tokens("Hello world, how are you?")
        .await
        .unwrap()
        .unwrap();
    assert!((3..15).contains(&count), "{count}");
}

/// Off and on go to the model's template, which writes them into the prompt.
#[tokio::test]
#[ignore = "needs ANVIL_THINKING_MODEL"]
async fn thinking_is_switched_off_and_on() {
    let Ok(path) = std::env::var("ANVIL_THINKING_MODEL") else {
        return;
    };
    let settings = Settings {
        ctx: 2048,
        batch: 256,
        ..Settings::default()
    };
    let engine = LocalEngine::load(&PathBuf::from(path), &settings).expect("the model loads");
    let cancel = CancellationToken::new();
    for (effort, thinks) in [(Some("off"), false), (Some("on"), true), (None, true)] {
        let mut asked = request(vec![Message::user("What is 2+2?")], Output::Text);
        asked.max_tokens = Some(64);
        asked.sampling.reasoning_effort = effort.map(str::to_owned);
        let reply = engine.chat(&asked, &cancel, &mut |_| {}).await.unwrap();
        assert_eq!(
            !reply.reasoning.trim().is_empty(),
            thinks,
            "{effort:?}: {reply:?}"
        );
        if !thinks {
            assert!(reply.content.contains('4'), "{reply:?}");
        }
    }
}

/// A model that thinks still gives the JSON asked for: the answer, not the
/// thinking, is what has to fit the schema.
#[tokio::test]
#[ignore = "needs ANVIL_THINKING_MODEL"]
async fn a_thinking_model_still_fits_a_schema() {
    let Ok(path) = std::env::var("ANVIL_THINKING_MODEL") else {
        return;
    };
    let settings = Settings {
        ctx: 4096,
        batch: 256,
        ..Settings::default()
    };
    let engine = LocalEngine::load(&PathBuf::from(path), &settings).expect("the model loads");
    let schema = json!({
        "oneOf": [
            {"type": "object", "properties": {"tool": {"const": "web_search"}, "query": {"type": "string"}},
             "required": ["tool", "query"]},
            {"type": "object", "properties": {"tool": {"const": "answer"}}, "required": ["tool"]},
        ]
    });
    for effort in [None, Some("on")] {
        let mut asked = request(
            vec![
                Message::system("You are a helpful assistant. You can search the web."),
                Message::user(
                    "What will the weather be in Toronto tomorrow?\n\nBefore you answer: \
                     is there something to look up? Reply with one JSON object.",
                ),
            ],
            Output::Json {
                name: "next".into(),
                schema: schema.clone(),
            },
        );
        asked.max_tokens = Some(400);
        asked.sampling.reasoning_effort = effort.map(str::to_owned);
        let reply = engine
            .chat(&asked, &CancellationToken::new(), &mut |_| {})
            .await
            .unwrap();
        println!("{effort:?}: {reply:?}");
        let value: serde_json::Value = serde_json::from_str(reply.content.trim())
            .unwrap_or_else(|error| panic!("{effort:?}: {error}: {reply:?}"));
        assert!(value["tool"].is_string(), "{value}");
    }
}

fn thinking_engine(ctx: u32) -> Option<LocalEngine> {
    let path = std::env::var("ANVIL_THINKING_MODEL").ok()?;
    let settings = Settings {
        ctx,
        batch: 256,
        ..Settings::default()
    };
    Some(LocalEngine::load(&PathBuf::from(path), &settings).expect("the model loads"))
}

/// A question small models think about for a long time.
fn long_question() -> ChatRequest {
    let question = "Check every whole number from 2 to 400, one by one, and tell me how \
                    many of them are prime.";
    let mut asked = request(vec![Message::user(question)], Output::Text);
    asked.sampling.reasoning_effort = Some("on".into());
    asked
}

/// Thinking that goes on past its budget is ended for the model, which
/// then answers in the room that's left, instead of thinking to the limit.
#[tokio::test]
#[ignore = "needs ANVIL_THINKING_MODEL"]
async fn thinking_past_its_budget_is_ended_and_answered() {
    let Some(engine) = thinking_engine(4096) else {
        return;
    };
    let mut asked = long_question();
    asked.max_tokens = Some(1024);
    let reply = engine
        .chat(&asked, &CancellationToken::new(), &mut |_| {})
        .await
        .unwrap();
    // The budget is a quarter of the reply, and at least 512 tokens.
    assert_eq!(anvil_llm::thinking_budget(1024), 512);
    assert!(
        reply.reasoning.contains(anvil_llm::ENOUGH_THINKING.trim()),
        "{reply:?}"
    );
    assert!(!reply.content.trim().is_empty(), "{reply:?}");
    assert!(!reply.content.contains("</think>"), "{reply:?}");
}

/// "Answer now" ends the thinking where it is.
#[tokio::test]
#[ignore = "needs ANVIL_THINKING_MODEL"]
async fn answer_now_ends_the_thinking_where_it_is() {
    let Some(engine) = thinking_engine(4096) else {
        return;
    };
    let mut asked = long_question();
    asked.max_tokens = Some(2048);
    let answer_now = engine.answer_now();
    let mut pieces = 0;
    let mut on_event = |event: StreamEvent| {
        if let StreamEvent::Reasoning(_) = event {
            pieces += 1;
            if pieces == 40 {
                answer_now.now();
            }
        }
    };
    let reply = engine
        .chat(&asked, &CancellationToken::new(), &mut on_event)
        .await
        .unwrap();
    assert!(
        reply.reasoning.contains(anvil_llm::ENOUGH_THINKING.trim()),
        "{reply:?}"
    );
    assert!(!reply.content.trim().is_empty(), "{reply:?}");
    // Well before the budget of 512: it stopped when asked.
    let thought = reply.reasoning.split_whitespace().count();
    assert!(thought < 200, "{thought} words: {}", reply.reasoning);
    // The next reply starts afresh: the switch was for that one only.
    let mut short = request(vec![Message::user("What is 2+2?")], Output::Text);
    short.max_tokens = Some(256);
    short.sampling.reasoning_effort = Some("on".into());
    let next = engine
        .chat(&short, &CancellationToken::new(), &mut |_| {})
        .await
        .unwrap();
    assert!(
        !next.reasoning.contains(anvil_llm::ENOUGH_THINKING.trim()),
        "{next:?}"
    );
}

/// A picture of one colour, as a PNG file.
fn plain_picture(rgb: [u8; 3]) -> Picture {
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        out.extend(crc32(&out[start..]).to_be_bytes());
    }
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    fn adler32(bytes: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in bytes {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    let side = 64u32;
    // Each row: no filter, then its pixels.
    let row: Vec<u8> = std::iter::once(0)
        .chain(rgb.repeat(side as usize))
        .collect();
    let raw = row.repeat(side as usize);
    // Stored, not compressed: zlib's header, one block, its checksum.
    let mut zlib = vec![0x78, 0x01, 1];
    let length = raw.len() as u16;
    zlib.extend(length.to_le_bytes());
    zlib.extend((!length).to_le_bytes());
    zlib.extend(&raw);
    zlib.extend(adler32(&raw).to_be_bytes());
    let mut header = Vec::new();
    header.extend(side.to_be_bytes());
    header.extend(side.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    Picture::new(png)
}

fn seeing_engine(projector: bool) -> Option<LocalEngine> {
    let model = std::env::var_os("ANVIL_SEEING_MODEL")?;
    let settings = Settings {
        ctx: 4096,
        batch: 512,
        projector: projector
            .then(|| std::env::var_os("ANVIL_SEEING_PROJECTOR").map(PathBuf::from))
            .flatten(),
        ..Settings::default()
    };
    Some(LocalEngine::load(&PathBuf::from(model), &settings).expect("the model loads"))
}

#[tokio::test]
#[ignore = "needs ANVIL_SEEING_MODEL and ANVIL_SEEING_PROJECTOR"]
async fn it_sees_a_picture_and_the_next_one_in_the_same_conversation() {
    let engine = seeing_engine(true).expect("set ANVIL_SEEING_MODEL");
    assert!(engine.info().sees);
    let question = "What colour is this picture? Answer with one word.";
    let mut messages =
        vec![Message::user(question).with_pictures(vec![plain_picture([220, 20, 20])])];
    let cancel = CancellationToken::new();
    let first = engine
        .chat(
            &request(messages.clone(), Output::Text),
            &cancel,
            &mut |_| {},
        )
        .await
        .unwrap();
    println!("{:?} {:?}", first.content, first.stats);
    assert!(
        first.content.to_lowercase().contains("red"),
        "{}",
        first.content
    );
    messages.push(Message::assistant(first.content.clone()));
    messages.push(Message::user(question).with_pictures(vec![plain_picture([20, 40, 220])]));
    let second = engine
        .chat(&request(messages, Output::Text), &cancel, &mut |_| {})
        .await
        .unwrap();
    println!("{:?} {:?}", second.content, second.stats);
    assert!(
        second.content.to_lowercase().contains("blue"),
        "{}",
        second.content
    );
    // The first picture, and the words around it, were in its memory already.
    let prompt = second.stats.prompt_tokens.unwrap();
    let cached = second.stats.cached_tokens.unwrap();
    assert!(
        cached > first.stats.prompt_tokens.unwrap() / 2,
        "{cached} of {prompt}"
    );
}

#[tokio::test]
#[ignore = "needs ANVIL_SEEING_MODEL"]
async fn without_its_projector_it_says_it_cant_see() {
    let engine = seeing_engine(false).expect("set ANVIL_SEEING_MODEL");
    assert!(!engine.info().sees);
    let messages = vec![Message::user("What is this?").with_pictures(vec![plain_picture([0; 3])])];
    let error = engine
        .chat(
            &request(messages, Output::Text),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("can't see pictures"), "{error}");
    // It still reads text.
    let words = vec![Message::user("Say hello.")];
    let reply = engine
        .chat(
            &request(words, Output::Text),
            &CancellationToken::new(),
            &mut |_| {},
        )
        .await
        .unwrap();
    assert!(!reply.content.trim().is_empty());
}
