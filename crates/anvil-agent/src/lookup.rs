//! Web search in a conversation.
//!
//! Chat answers in plain words, shown as they arrive. A call to a tool is
//! JSON. So the two take turns: first the model says, as JSON, what it wants
//! to look up, and Anvil does, until it has enough. Then it's asked for the
//! answer itself, with what it found in front of it.

use anvil_llm::structured::schema_of;
use anvil_llm::{
    Backend, CancellationToken, ChatRequest, FinishReason, Form, Message, StreamEvent,
    StructuredError, chat_form,
};
use anvil_mcp::{McpError, Web};
use anvil_tools::{ToolCall, ToolError, ToolOutput, WebCall};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::agent::{AgentError, Events, Settings};
use crate::event::AgentEvent;
use crate::{Action, prompt};

/// Searches and pages for one answer.
const MOST: u32 = 6;
/// Room a page needs, in tokens.
const PAGE: usize = 3000;

/// Lets the model look things up before it answers `request`. Gives back the
/// request with what it found, ready for the answer; None if you stopped it.
pub async fn look_up<B: Backend>(
    backend: &B,
    web: Web,
    settings: &Settings,
    request: ChatRequest,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<Option<ChatRequest>, AgentError> {
    let found = looking(backend, &web, settings, request, events, cancel).await;
    web.close().await;
    found
}

async fn looking<B: Backend>(
    backend: &B,
    web: &Web,
    settings: &Settings,
    mut request: ChatRequest,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<Option<ChatRequest>, AgentError> {
    for message in &request.messages {
        web.meet(&message.content);
    }
    if let Some(system) = request.messages.first_mut() {
        system.content.push_str(&prompt::web(&prompt::today()));
    }
    let form = form()?;
    let mut done: Vec<WebCall> = Vec::new();
    for step in 1..=MOST {
        let chars: usize = request.messages.iter().map(|m| m.content.len()).sum();
        let room = settings.budget_tokens;
        // The budget is the prompt's alone: the reply has room next to it.
        if chars / 4 + PAGE > room {
            break;
        }
        let mut ask = request.clone();
        let question = if step == 1 {
            prompt::LOOK_UP
        } else {
            prompt::LOOK_UP_MORE
        };
        add(&mut ask, question);
        let missing = "The model didn't say what to look up, so it answers without.";
        let chosen = next(backend, settings, &ask, &form, missing, events, cancel).await?;
        let Some((call, json)) = chosen else {
            break;
        };
        // It asks for the same again: it has what there is.
        if done.contains(&call) {
            break;
        }
        done.push(call.clone());
        let tool = ToolCall::Web(call.clone());
        let send = |event| {
            let _ = events.send(event);
        };
        send(AgentEvent::Step {
            number: step,
            action: Action::Tool(tool.clone()),
        });
        let result = run(web, &call, &tool, events, cancel).await;
        if matches!(result, Err(ToolError::Cancelled)) {
            return Ok(None);
        }
        let (told, _) = prompt::result(step, MOST - step, &tool, &result);
        send(AgentEvent::ToolResult { call: tool, result });
        // The conversation only grows at its end, so the server can reuse
        // what it has already read.
        request = ask;
        request.messages.push(Message::assistant(json));
        request.messages.push(Message::user(told));
    }
    if cancel.is_cancelled() {
        return Ok(None);
    }
    if !done.is_empty() {
        add(&mut request, prompt::LOOKED_UP);
    }
    Ok(Some(request))
}

/// Adds a line to the last message. Not a message of its own: some models
/// only take one from each side in turn.
pub(crate) fn add(request: &mut ChatRequest, text: &str) {
    if let Some(last) = request.messages.last_mut() {
        last.content.push_str("\n\n");
        last.content.push_str(text);
    }
}

/// Search, read, or None: answer now.
fn form() -> Result<Form<'static, Option<WebCall>>, AgentError> {
    let mut schema =
        schema_of::<WebCall>().map_err(|error| AgentError::Schema(error.to_string()))?;
    if let Some(list) = schema["oneOf"].as_array_mut() {
        list.push(json!({
            "description": "You know enough to answer.",
            "type": "object",
            "properties": {"tool": {"type": "string", "const": "answer"}},
            "additionalProperties": false,
            "required": ["tool"],
        }));
    }
    Ok(Form::new("next", schema, |json| {
        let words = |error: serde_json::Error| error.to_string();
        let value: Value = serde_json::from_str(json).map_err(words)?;
        if value["tool"] == "answer" {
            return Ok(None);
        }
        WebCall::deserialize(&value).map(Some).map_err(words)
    }))
}

/// What the model wants to use first, and its JSON. None: it answers now.
/// `missing`: what you're told when its choice can't be read.
pub(crate) async fn next<B: Backend, T>(
    backend: &B,
    settings: &Settings,
    ask: &ChatRequest,
    form: &Form<'_, Option<T>>,
    missing: &str,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<Option<(T, String)>, AgentError> {
    // Only its reasoning is for you; the JSON shows as a step.
    let mut show = |event| {
        if let StreamEvent::Reasoning(text) = event {
            let _ = events.send(AgentEvent::Reasoning(text));
        }
    };
    let reply = chat_form(backend, ask, form, settings.strategy, cancel, &mut show).await;
    let stats = match &reply {
        Ok(reply) => Some(reply.response.stats.clone()),
        Err(error) => error.response().map(|response| response.stats.clone()),
    };
    if let Some(stats) = stats {
        let _ = events.send(AgentEvent::Usage(stats));
    }
    match reply {
        Ok(reply) => Ok(reply.value.map(|call| (call, reply.json))),
        Err(StructuredError::Llm(error)) => Err(error.into()),
        Err(StructuredError::Schema(error)) => Err(AgentError::Schema(error)),
        Err(error) => {
            // It still answers, from what it has.
            let stopped = error
                .response()
                .is_some_and(|response| response.finish == FinishReason::Cancelled);
            if !stopped && !cancel.is_cancelled() {
                tracing::debug!(%error, "no usable choice of a tool");
                let _ = events.send(AgentEvent::Problem(missing.into()));
            }
            Ok(None)
        }
    }
}

async fn run(
    web: &Web,
    call: &WebCall,
    tool: &ToolCall,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    let answer = match call {
        WebCall::WebSearch { query } => web.search(query, cancel).await,
        WebCall::WebRead { url, start } => {
            if !web.knows(url) && !allowed(tool, events, cancel).await {
                let text = "The user said no to this address";
                return Err(ToolError::Rejected(text.into()));
            }
            web.read(url, start.unwrap_or(0) as usize, cancel).await
        }
    };
    match answer {
        Ok(answer) => Ok(ToolOutput {
            summary: answer.summary,
            text: answer.text,
            exit_code: None,
        }),
        Err(McpError::Cancelled) => Err(ToolError::Cancelled),
        Err(error) => Err(ToolError::Rejected(error.to_string())),
    }
}

async fn allowed(call: &ToolCall, events: &Events, cancel: &CancellationToken) -> bool {
    let (answer, reply) = oneshot::channel();
    let call = call.clone();
    let _ = events.send(AgentEvent::ApprovalNeeded { call, answer });
    tokio::select! {
        yes = reply => yes.unwrap_or(false),
        () = cancel.cancelled() => false,
    }
}
