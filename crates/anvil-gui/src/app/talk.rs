//! Answering in words, shown as they arrive: Chat mode, and the messages in
//! Auto that need no tools (a translation, a question, what a plugin's skill
//! is for). The agent, with its plan and steps, is for the rest.

use std::path::Path;

use anvil_agent::{
    Action, AgentError, AgentEvent, Events, Finish, Needs, Outcome, Plugin, Settings, Store, Web,
};
use anvil_config::Profile;
use anvil_llm::{Backend, CancellationToken, FinishReason, OpenAiClient, StreamEvent};

use crate::thread::switch_wanted;

/// A message and what goes with it.
pub(super) struct Message<'a> {
    pub task: &'a str,
    /// The chat so far, or nothing.
    pub earlier: &'a str,
    /// Attached files, as text.
    pub attached: &'a str,
    /// The project folder.
    pub project: &'a Path,
    /// You said it in a conversation, and hear the answer.
    pub heard: bool,
}

/// Whether Auto can answer `message` in words. One short question to the
/// model, without thinking if the model can do without. Anything going wrong
/// means no: the agent can do everything Chat can.
pub(super) async fn words_will_do(
    client: &OpenAiClient,
    message: &Message<'_>,
    plugins: &[Plugin],
    store: Option<&Store>,
    settings: &Settings,
    stops_thinking: bool,
    cancel: &CancellationToken,
) -> bool {
    if anvil_agent::needs_tools_anyway(message.task, message.project)
        || store.is_some_and(|store| {
            anvil_agent::is_about_making_a_plugin(message.task, message.earlier, store)
        })
    {
        return false;
    }
    let mut sampling = settings.sampling.clone();
    if stops_thinking {
        sampling.reasoning_effort = Some("off".into());
    }
    let request = anvil_agent::needs_request(message.task, message.earlier, plugins, sampling);
    match anvil_agent::needs(client, &request, settings.strategy, cancel).await {
        Ok(weighed) => {
            tracing::debug!(reason = %weighed.reason, needs = ?weighed.needs, "sorted a message");
            weighed.needs == Needs::Words
        }
        Err(error) => {
            tracing::debug!(%error, "couldn't tell what a message needs");
            false
        }
    }
}

/// Answers `message` in words, with the plugins' skills. `web`: it may look
/// things up first.
///
/// `hand_over`: in Auto, an answer that says the message needs Agent isn't
/// one. Then nothing is finished (None), and the agent takes the message.
#[allow(clippy::too_many_arguments)]
pub(super) async fn converse(
    client: &OpenAiClient,
    profile: &Profile,
    settings: &Settings,
    web: Option<Web>,
    message: &Message<'_>,
    plugins: &[Plugin],
    hand_over: bool,
    events: &Events,
    cancel: &CancellationToken,
) -> Result<Option<Outcome>, AgentError> {
    let mut prompt = String::new();
    if !message.earlier.is_empty() {
        prompt.push_str(&format!("Previous conversation:\n{}\n\n", message.earlier));
    }
    if !message.attached.is_empty() {
        prompt.push_str(&format!(
            "Attached files (reference material):\n{}\n\n",
            message.attached
        ));
    }
    prompt.push_str(message.task);
    if message.heard {
        prompt.push_str(anvil_agent::HEARD);
    }
    let mut request = anvil_setup::conversation_request(
        profile,
        settings.reply_max_tokens,
        vec![anvil_llm::Message::user(prompt)],
    )
    .map_err(|error| AgentError::Model(error.to_string()))?;
    if let Some(system) = request.messages.first_mut() {
        system
            .content
            .push_str(&anvil_agent::for_conversation(plugins));
    }
    request.sampling = settings.sampling.clone();
    let ready = match web {
        Some(web) => anvil_agent::look_up(client, web, settings, request, events, cancel).await?,
        None => Some(request),
    };
    let Some(request) = ready else {
        return Ok(Some(Outcome::Cancelled));
    };
    let mut show = |event| {
        let _ = events.send(match event {
            StreamEvent::Content(text) => AgentEvent::Answer(text),
            StreamEvent::Reasoning(text) => AgentEvent::Reasoning(text),
        });
    };
    let response = client.chat(&request, cancel, &mut show).await?;
    if cancel.is_cancelled() {
        return Ok(Some(Outcome::Cancelled));
    }
    let summary = response.content;
    if summary.trim().is_empty() {
        return Err(AgentError::Model(
            "The model returned an empty reply.".into(),
        ));
    }
    let _ = events.send(AgentEvent::Usage(response.stats));
    if hand_over && switch_wanted(&summary).is_some() {
        tracing::debug!("words weren't enough: on to the agent");
        return Ok(None);
    }
    let action = Action::Finish(Finish::Done {
        summary: summary.clone(),
    });
    let _ = events.send(AgentEvent::Step { number: 1, action });
    if response.finish == FinishReason::Length {
        let _ = events.send(AgentEvent::Problem(
            "The answer reached its length limit. Ask for the rest to go on.".into(),
        ));
    }
    Ok(Some(Outcome::Finished { summary }))
}
