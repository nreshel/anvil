//! Setup's check of a model: a simple question for chat, and for coding a
//! read and an edit with Anvil's own tools, in a folder of its own. The same on
//! a computer, where llama-server runs the model (`probe`), and on a phone,
//! where the app runs it itself: only how it's asked differs (`Asking`).

use std::fs;
use std::path::Path;

use anvil_agent::Action;
use anvil_llm::{
    Backend, CancellationToken, ChatRequest, Message, Sampling, Stats, Strategy, chat_json,
};
use anvil_tools::{ToolCall, Toolbox};
use anyhow::{Result, bail, ensure};

use super::Purpose;

/// The chat check: anyone, and any model worth using, knows this.
pub const QUESTION: &str = "What color is the clear daytime sky on Earth? Answer in one word.";
/// What a wrong answer says.
pub const WRONG: &str = "The model did not answer a simple question correctly";
/// The coding check's file, before and after the fix.
const FILE: &str = "sum.py";
const BROKEN: &str = "def add(a, b):\n    return a - b\n";
const FIXED: &str = "def add(a, b):\n    return a + b";

/// How the model is asked, where it runs.
pub struct Asking {
    /// A chat request as this app sends one: its system prompt, sampling and
    /// limit. The question goes at its end.
    pub chat: ChatRequest,
    /// For a tool call.
    pub sampling: Sampling,
    pub max_tokens: u32,
    pub strategy: Strategy,
    pub tools: anvil_tools::Settings,
}

/// Checks the model behind `backend` for `purpose`. `folder`: an empty folder
/// for the coding check's file. Gives back how fast the last reply was.
pub async fn check<B: Backend + Sync>(
    backend: &B,
    purpose: Purpose,
    asking: Asking,
    folder: &Path,
    cancel: &CancellationToken,
) -> Result<Stats> {
    if purpose == Purpose::Chat {
        let mut request = asking.chat;
        request.messages.push(Message::user(QUESTION));
        let reply = backend.chat(&request, cancel, &mut |_| {}).await?;
        ensure!(reply.content.to_lowercase().contains("blue"), WRONG);
        return Ok(reply.stats);
    }
    let toolbox = Toolbox::new(folder, asking.tools)?;
    let path = folder.join(FILE);
    fs::write(&path, BROKEN)?;
    let mut request = ChatRequest {
        messages: vec![
            Message::system("Use exactly one Anvil tool per reply."),
            Message::user(format!(
                "Read {FILE} using read_file so you can fix the addition bug."
            )),
        ],
        sampling: asking.sampling,
        // Reasoning counts too, so a short limit would fail a good model.
        max_tokens: Some(asking.max_tokens),
        ..Default::default()
    };
    let strategy = asking.strategy;
    let read = chat_json::<Action, _>(backend, &request, strategy, cancel, &mut |_| {}).await?;
    let Action::Tool(call @ ToolCall::ReadFile { .. }) = read.value else {
        bail!("Coding check: model did not choose read_file");
    };
    // A wrong path ends here: the toolbox stays inside the folder.
    let output = toolbox.run(&call, cancel).await?;
    request.messages.push(Message::assistant(read.json));
    request.messages.push(Message::user(format!(
        "Tool result:\n{}\nUse edit on {FILE} to replace a - b with a + b. Preserve the rest of \
         the file.",
        output.text
    )));
    let edit = chat_json::<Action, _>(backend, &request, strategy, cancel, &mut |_| {}).await?;
    let Action::Tool(call @ ToolCall::Edit { .. }) = edit.value else {
        bail!("Coding check: model did not choose edit");
    };
    toolbox.run(&call, cancel).await?;
    ensure!(
        fs::read_to_string(path)?.trim_end() == FIXED,
        "Coding check: edit did not pass the fixture check"
    );
    Ok(edit.response.stats)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::Future;
    use std::sync::Mutex;
    use std::time::Duration;

    use anvil_llm::{ChatResponse, FinishReason, LlmError, StreamEvent};

    use super::*;

    /// A model that gives these answers, in turn.
    struct Says(Mutex<VecDeque<&'static str>>);

    impl Backend for Says {
        fn chat(
            &self,
            _request: &ChatRequest,
            _cancel: &CancellationToken,
            _on_event: &mut (dyn FnMut(StreamEvent) + Send),
        ) -> impl Future<Output = Result<ChatResponse, LlmError>> + Send {
            let next = self.0.lock().unwrap().pop_front();
            async move {
                Ok(ChatResponse {
                    content: next.unwrap_or_default().to_owned(),
                    reasoning: String::new(),
                    tool_calls: Vec::new(),
                    finish: FinishReason::Stop,
                    stats: Stats::default(),
                })
            }
        }
    }

    fn asking() -> Asking {
        Asking {
            chat: ChatRequest::default(),
            sampling: Sampling::default(),
            max_tokens: 1024,
            strategy: Strategy::Schema,
            tools: anvil_tools::Settings {
                read_max_lines: 100,
                max_line_chars: 400,
                list_max_entries: 100,
                search_max_matches: 10,
                fuzzy_min_similarity: 0.9,
                shell: Vec::new(),
                command_timeout: Duration::from_secs(1),
                command_max_output_bytes: 0,
                keep_alive: Vec::new(),
            },
        }
    }

    async fn run(purpose: Purpose, answers: &[&'static str]) -> Result<Stats> {
        let folder = tempfile::tempdir().unwrap();
        let model = Says(Mutex::new(answers.iter().copied().collect()));
        let cancel = CancellationToken::new();
        check(&model, purpose, asking(), folder.path(), &cancel).await
    }

    #[tokio::test]
    async fn a_model_passes_by_answering_and_by_fixing_the_file() {
        assert!(run(Purpose::Chat, &["Blue."]).await.is_ok());
        let wrong = run(Purpose::Chat, &["[switch to Agent]"])
            .await
            .unwrap_err();
        assert_eq!(wrong.to_string(), WRONG);

        let read = r#"{"tool": "read_file", "path": "sum.py"}"#;
        let edit = r#"{"tool": "edit", "path": "sum.py", "search": "a - b", "replace": "a + b"}"#;
        assert!(run(Purpose::Coding, &[read, edit]).await.is_ok());
        let off =
            r#"{"tool": "edit", "path": "sum.py", "search": "a - b", "replace": "b + a + 1"}"#;
        let failed = run(Purpose::Coding, &[read, off]).await.unwrap_err();
        assert!(failed.to_string().contains("fixture check"), "{failed}");
        let done = r#"{"tool": "done", "summary": "fixed"}"#;
        let failed = run(Purpose::Coding, &[done]).await.unwrap_err();
        assert!(failed.to_string().contains("read_file"), "{failed}");
    }
}
