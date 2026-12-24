//! How hard each model can think, and what your choice changes for a task.
//!
//! Models differ: gpt-oss has three levels and no "off", Gemma has only on and
//! off, Qwen4 has more of them. So nothing here is a list by model name. Ollama
//! says what a model takes; for a model file, its chat template does.

use std::fs;

use anvil_agent::{Router, Settings};
use anvil_config::{BackendKind, Profile};
use anvil_llm::{Thinking, admin};

use crate::SetupError;
use crate::first_run::template_thinking;
use crate::template::{in_template, tidy};

/// What one profile's model offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Offer {
    /// Only levels Anvil knows how to ask for, from least to most.
    pub thinking: Thinking,
    /// The most tokens the model holds at once.
    pub context: Option<u32>,
}

/// Asks what `profile`'s model offers, without loading it. `None` if that can't
/// be told now: Ollama isn't running, or the file can't be read.
pub async fn offer(profile: &Profile) -> Option<Offer> {
    let (thinking, context) = match profile.backend {
        BackendKind::Ollama => {
            let about = admin::ollama_about(&profile.base_url, &profile.model).await;
            let about = about.ok()?;
            (about.thinking, about.context)
        }
        BackendKind::LlamaServer => {
            let (model, template) = (
                profile.model_path.clone()?,
                profile.chat_template_file.clone(),
            );
            // The template is behind the vocabulary: several MB into the file.
            let read = move || match template {
                Some(file) => fs::read_to_string(file).ok().map(|text| in_template(&text)),
                None => template_thinking(&model),
            };
            let thinking = tokio::task::spawn_blocking(read).await.ok()??;
            (thinking, profile.ctx_size)
        }
    };
    Some(Offer {
        thinking: tidy(thinking),
        context,
    })
}

/// A level as people read it.
pub fn title(level: &str) -> &str {
    match level {
        "off" | "none" => "Off",
        "on" => "On",
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "ultra" => "Ultra",
        "max" => "Max",
        other => other,
    }
}

/// Makes a task think at `level`: in every step, so also for the plan and for
/// fixes, whatever anvil.toml has for those. A level the model doesn't have
/// changes nothing (it can have been replaced since you chose).
pub fn apply(settings: &mut Settings, profile: &Profile, offer: Option<&Offer>, level: &str) {
    if offer.is_some_and(|offer| !offer.thinking.levels.iter().any(|one| one == level)) {
        return;
    }
    let usual = profile.reasoning_effort.as_deref();
    let usual = usual.or_else(|| offer?.thinking.default.as_deref());
    let room = offer.and_then(|offer| offer.context).map(|context| {
        // What's left next to the longest prompt.
        context.saturating_sub(settings.budget_tokens.try_into().unwrap_or(u32::MAX))
    });
    if let (Some(usual), Some(room)) = (usual, room) {
        let longer = (needs(level) / needs(usual)).max(1);
        let limit = settings.reply_max_tokens;
        settings.reply_max_tokens = limit.saturating_mul(longer).min(room).max(limit);
    }
    settings.sampling.reasoning_effort = Some(level.to_string());
    settings.router = Router::default();
}

/// The least thinking a model allows, of its `levels`: a little rather than
/// none where it can, since some models answer worse without any. None if it
/// has no such level.
pub fn least(levels: &[String]) -> Option<&str> {
    const LEAST: [&str; 5] = ["low", "minimal", "none", "off", "disabled"];
    LEAST
        .into_iter()
        .find(|least| levels.iter().any(|level| level == least))
}

/// Asks for as little thinking as the model allows, to save a laptop's
/// battery: unless the task already thinks that little. True if it changed.
pub fn think_least(settings: &mut Settings, profile: &Profile, offer: Option<&Offer>) -> bool {
    let Some(offer) = offer else {
        return false;
    };
    let Some(least) = least(&offer.thinking.levels) else {
        return false;
    };
    let now = settings.sampling.reasoning_effort.as_deref();
    let now = now.or(profile.reasoning_effort.as_deref());
    let now = now.or(offer.thinking.default.as_deref());
    if now.is_some_and(|now| least_or_less(now, &offer.thinking.levels, least)) {
        return false;
    }
    apply(settings, profile, Some(offer), least);
    true
}

/// `level` comes no later than `least` in `levels` (least first).
fn least_or_less(level: &str, levels: &[String], least: &str) -> bool {
    let at = |wanted: &str| levels.iter().position(|level| level == wanted);
    match (at(level), at(least)) {
        (Some(level), Some(least)) => level <= least,
        _ => false,
    }
}

/// Thinking comes out of a reply's tokens, and anvil.toml's limit suits the
/// profile's own level. With more thinking the answer would be cut off, so the
/// limit grows: twice for each of these steps.
fn needs(level: &str) -> u32 {
    match level {
        "medium" => 2,
        "high" => 4,
        "xhigh" | "ultra" | "max" => 8,
        _ => 1,
    }
}

/// Says so if the profile's model doesn't have one of these levels (from the
/// command line). Nothing is said if its levels can't be told.
pub async fn check(profile: &Profile, levels: &[Option<&str>]) -> Result<(), SetupError> {
    let mut levels = levels.iter().flatten().peekable();
    if levels.peek().is_none() {
        return Ok(());
    }
    let Some(offer) = offer(profile).await else {
        return Ok(());
    };
    let has = offer.thinking.levels;
    match levels.find(|level| !has.iter().any(|one| one == *level)) {
        None => Ok(()),
        Some(_) if has.is_empty() => Err(SetupError::Invalid(format!(
            "{} has no thinking levels to choose from",
            profile.model
        ))),
        Some(level) => Err(SetupError::Invalid(format!(
            "{} has no thinking level \"{level}\" (it has: {})",
            profile.model,
            has.join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use anvil_config::Config;

    use super::*;
    use crate::agent_settings;

    #[test]
    fn more_thinking_gets_more_room_and_holds_for_the_whole_task() {
        let text = include_str!("../../../anvil.toml");
        let config = Config::from_toml(text, Path::new(".")).unwrap();
        let mut profile = config.profiles["gpt-oss-20b"].clone();
        profile.plan_reasoning_effort = Some("medium".into());
        let offer = |context| Offer {
            thinking: Thinking {
                levels: ["low", "medium", "high", "max"].map(str::to_string).into(),
                default: Some("medium".into()),
            },
            context,
        };
        let after = |offer: Option<&Offer>, level: &str| {
            let mut settings = agent_settings(&config, &profile, None).unwrap();
            apply(&mut settings, &profile, offer, level);
            let effort = settings.sampling.reasoning_effort.unwrap();
            (effort, settings.reply_max_tokens, settings.router.plan)
        };
        let is = |effort: &str, tokens| (effort.to_string(), tokens, None);
        let big = offer(Some(131_072));
        // anvil.toml: low, with 4096 tokens per reply.
        assert_eq!(after(Some(&big), "low"), is("low", 4096));
        assert_eq!(after(Some(&big), "medium"), is("medium", 8192));
        assert_eq!(after(Some(&big), "max"), is("max", 32_768));
        // Never more than fits next to a full prompt (16384), never less than
        // the file says.
        let small = offer(Some(24_576));
        assert_eq!(after(Some(&small), "max"), is("max", 8192));
        assert_eq!(after(Some(&offer(Some(8192))), "max"), is("max", 4096));
        assert_eq!(after(Some(&offer(None)), "max"), is("max", 4096));
        // Nothing known: your choice was one it had.
        assert_eq!(after(None, "high"), is("high", 4096));
        // Not one of its levels (any more): anvil.toml's, plan and all.
        let kept = ("low".to_string(), 4096, Some("medium".to_string()));
        assert_eq!(after(Some(&big), "off"), kept);
    }

    #[test]
    fn on_battery_a_task_thinks_as_little_as_its_model_allows() {
        let text = include_str!("../../../anvil.toml");
        let config = Config::from_toml(text, Path::new(".")).unwrap();
        let profile = config.profiles["gpt-oss-20b"].clone();
        let offer = |levels: &[&str]| Offer {
            thinking: Thinking {
                levels: levels.iter().map(|level| level.to_string()).collect(),
                default: None,
            },
            context: Some(131_072),
        };
        let eased = |offer: Option<&Offer>, chosen: &str| {
            let mut settings = agent_settings(&config, &profile, None).unwrap();
            apply(&mut settings, &profile, offer, chosen);
            let changed = think_least(&mut settings, &profile, offer);
            (changed, settings.sampling.reasoning_effort.unwrap())
        };
        let gpt_oss = offer(&["low", "medium", "high"]);
        assert_eq!(eased(Some(&gpt_oss), "high"), (true, "low".into()));
        assert_eq!(eased(Some(&gpt_oss), "low"), (false, "low".into()));
        // On and off only: off.
        let gemma = offer(&["off", "on"]);
        assert_eq!(eased(Some(&gemma), "on"), (true, "off".into()));
        // Less than "low" already: it stays.
        let qwen = offer(&["off", "low", "high"]);
        assert_eq!(eased(Some(&qwen), "off"), (false, "off".into()));
        // Nothing known, or nothing to choose: as it was.
        assert_eq!(eased(None, "high"), (false, "high".into()));
        // (No levels: "high" wasn't applied either, so anvil.toml's stays.)
        assert_eq!(eased(Some(&offer(&[])), "high"), (false, "low".into()));
        assert_eq!(least(&["on".into()]), None);
    }
}
