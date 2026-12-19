//! A job handed to a helper (`delegate`): another agent of the same kind, on
//! the same model and folder, with an empty context. See [`crate::helpers`].

use std::future::Future;
use std::pin::Pin;

use anvil_llm::{Backend, CancellationToken};
use anvil_tools::{DelegateCall, ToolError, ToolOutput};

use super::{Agent, AgentError, Approval, Events, send};
use crate::action::{Action, describe_call};
use crate::event::{AgentEvent, Outcome};
use crate::helpers;

/// "helper", or your agent's name: how the cards and the report call it.
const GENERAL: &str = "helper";

/// A helper's run, boxed: an agent's run holds its helper's, which is the
/// same kind of future, and a future can't hold itself, only a pointer to
/// one. `Send` says so where the compiler can't work it out.
type Reporting<'a> = Pin<Box<dyn Future<Output = Result<ToolOutput, ToolError>> + Send + 'a>>;

impl<B: Backend + Clone + Send + Sync> Agent<B> {
    /// Runs a helper on `call`'s job, and returns its report. Its steps come
    /// through as [`AgentEvent::Helper`]; what needs you (a change, a
    /// question) comes as it is, as this agent's own would.
    pub(super) fn delegate<'a>(
        &'a self,
        call: &'a DelegateCall,
        events: &'a Events,
        cancel: &'a CancellationToken,
    ) -> Reporting<'a> {
        Box::pin(self.run_helper(call, events, cancel))
    }

    async fn run_helper(
        &self,
        call: &DelegateCall,
        events: &Events,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let DelegateCall::Delegate { task, agent } = call;
        let helper = agent
            .as_deref()
            .and_then(|name| self.extras.helper(name))
            .cloned();
        let name = helper
            .as_ref()
            .map_or(GENERAL, |helper| &helper.name)
            .to_string();
        let mut settings = self.settings.clone();
        settings.max_steps = helper
            .as_ref()
            .map_or(helpers::STEPS, |helper| helper.steps);
        // Changes only if your agent may make them, and the task may.
        if !helper.as_ref().is_some_and(|helper| helper.edits) {
            settings.approval = Approval::ReadOnly;
        }
        // Its done's summary is the report: no answer in plain words after it.
        settings.write_answer = false;
        let mut sub = Agent::new(self.backend.clone(), self.toolbox.clone(), settings)
            .with_project(self.toolbox.project())
            .with_rule_grants(self.allow_rules);
        // A helper hands nothing on: one level, never more.
        sub.delegation = false;
        sub.role = helpers::role(helper.as_ref());

        let (sent, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let working = sub.run(task.clone(), sent, cancel.clone());
        let passing_on = async {
            while let Some(event) = heard.recv().await {
                pass_on(event, &name, events);
            }
        };
        let (outcome, ()) = tokio::join!(working, passing_on);
        report(&name, outcome)
    }
}

/// What a helper's event becomes for the one who's listening.
fn pass_on(event: AgentEvent, name: &str, events: &Events) {
    match event {
        // These need an answer from you: as they are.
        event @ (AgentEvent::ApprovalNeeded { .. }
        | AgentEvent::Confirm { .. }
        | AgentEvent::HookApproval { .. }
        | AgentEvent::Question { .. }
        | AgentEvent::FixLimit { .. }
        | AgentEvent::CloseModels { .. }) => send(events, event),
        // A helper that's out of steps stops: the agent that asked decides.
        AgentEvent::StepLimit { answer, .. } => {
            let _ = answer.send(false);
        }
        // Its replies count, for the totals at the end.
        event @ AgentEvent::Usage(_) => send(events, event),
        AgentEvent::Step {
            action: Action::Tool(call),
            ..
        } => send(
            events,
            AgentEvent::Helper {
                agent: name.to_string(),
                step: describe_call(&call),
            },
        ),
        // The rest is its own business: its plan, its tokens, its results.
        _ => {}
    }
}

/// The helper's outcome, as a tool's result for the agent that asked.
fn report(name: &str, outcome: Result<Outcome, AgentError>) -> Result<ToolOutput, ToolError> {
    let done = |summary: String, text: String| {
        Ok(ToolOutput {
            summary,
            text,
            exit_code: None,
        })
    };
    match outcome {
        Ok(Outcome::Finished { summary }) if summary.trim().is_empty() => done(
            format!("The {name} reported nothing"),
            format!("The {name} finished without a report."),
        ),
        Ok(Outcome::Finished { summary }) => done(
            format!("The {name} reported back"),
            format!("Report from the {name}:\n{}", summary.trim()),
        ),
        Ok(Outcome::StepLimit { steps }) => done(
            format!("The {name} ran out of steps"),
            format!(
                "The {name} used all {steps} of its steps without finishing. Do the job \
                 yourself, or delegate a smaller part of it."
            ),
        ),
        Ok(Outcome::Unanswered { question }) => done(
            format!("The {name} stopped with a question"),
            format!("The {name} stopped to ask: {question}"),
        ),
        Ok(Outcome::Stuck { reason }) => Err(ToolError::Rejected(format!(
            "the {name} got stuck: {reason}"
        ))),
        Ok(Outcome::Cancelled) => Err(ToolError::Cancelled),
        Err(error) => Err(ToolError::Rejected(format!("the {name} failed: {error}"))),
    }
}
