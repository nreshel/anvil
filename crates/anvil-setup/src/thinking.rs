//! How hard each model can think, and what your choice changes for a task.
//!
//! Models differ: gpt-oss has three levels and no "off", Gemma has only on and
//! off, Qwen4 has more of them. So nothing here is a list by model name. Ollama
//! says what a model takes; for a model file, its chat template does.

use std::fs;

use anvil_agent::{Router, Settings};
use anvil_config::{BackendKind, Profile, REASONING_EFFORTS};
use anvil_llm::{Thinking, admin};

use crate::SetupError;
use crate::first_run::template_thinking;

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

/// Keeps the levels that can be asked for, in order.
fn tidy(thinking: Thinking) -> Thinking {
    let has = |word: &str| thinking.levels.iter().any(|level| level == word);
    let switch = |word: &str| matches!(word, "off" | "none" | "on");
    let named = thinking.levels.iter().any(|level| !switch(level));
    let levels: Vec<String> = REASONING_EFFORTS
        .into_iter()
        // Next to real levels, "on" would be one of them by another name.
        .filter(|word| has(word) && !(named && *word == "on"))
        .map(str::to_string)
        .collect();
    if levels.len() < 2 {
        return Thinking::default();
    }
    Thinking {
        default: thinking.default.filter(|word| levels.contains(word)),
        levels,
    }
}

/// What a chat template takes, read from its code (Jinja). Templates have two
/// usual variables: `enable_thinking`, a switch, and `reasoning_effort`, a word.
pub(crate) fn in_template(template: &str) -> Thinking {
    let (mut switch, mut takes_words) = (false, false);
    let (mut words, mut default) = (Vec::new(), None);
    let mut before = "";
    for code in code_in(template) {
        switch |= code.contains("enable_thinking");
        takes_words |= code.contains("reasoning_effort");
        if code.contains("effort") {
            // "if reasoning_effort is not defined", then "set ... = 'medium'".
            let missing = [
                "not defined",
                "undefined",
                "is none",
                "not reasoning_effort",
            ];
            let missing = missing.iter().any(|test| before.contains(test));
            for (ahead, word) in texts_in(code) {
                // The switch says these two.
                if !REASONING_EFFORTS.contains(&word) || matches!(word, "on" | "off") {
                    continue;
                }
                words.push(word.to_string());
                let ahead = ahead.trim_end();
                let set = missing && ahead.starts_with("set ") && ahead.ends_with("effort =");
                if default.is_none()
                    && (set || ahead.ends_with("else") || ahead.ends_with("default("))
                {
                    default = Some(word.to_string());
                }
            }
        }
        before = code;
    }
    if !takes_words {
        words.clear();
        default = None;
    } else if words.iter().filter(|word| *word != "none").count() < 2
        && !words.iter().any(|word| word == "none")
    {
        // It writes whatever word it gets into the prompt, as gpt-oss's does.
        // Those are the three such models are trained with.
        words.extend(["low", "medium", "high"].map(str::to_string));
    }
    if switch {
        words.retain(|word| word != "none");
        if words.is_empty() {
            // llama-server switches thinking on for a template that can.
            words.push("on".into());
            default = Some("on".into());
        }
        words.push("off".into());
    }
    tidy(Thinking {
        levels: words,
        default,
    })
}

/// The pieces of code in a template: between `{%` and `%}`, or `{{` and `}}`.
fn code_in(template: &str) -> impl Iterator<Item = &str> {
    let mut rest = template;
    std::iter::from_fn(move || {
        loop {
            let start = rest.find('{')?;
            rest = &rest[start + 1..];
            let end = match rest.chars().next()? {
                '%' => "%}",
                '{' => "}}",
                // A comment can have code in it: skip all of it.
                '#' => {
                    rest = &rest[rest.find("#}")?..];
                    continue;
                }
                _ => continue,
            };
            let inside = &rest[1..];
            let length = inside.find(end)?;
            rest = &inside[length + 2..];
            return Some(inside[..length].trim_matches('-').trim());
        }
    })
}

/// The texts in quotes in a piece of code, each with the code ahead of it.
fn texts_in(code: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + code[at..].find(['\'', '"'])?;
        let quote = code[start..].chars().next()?;
        let inside = start + 1;
        let end = inside + code[inside..].find(quote)?;
        at = end + 1;
        Some((&code[..start], &code[inside..end]))
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use anvil_config::Config;

    use super::*;
    use crate::agent_settings;

    fn said(template: &str) -> (String, Option<String>) {
        let found = in_template(template);
        (found.levels.join(" "), found.default)
    }

    fn is(levels: &str, default: &str) -> (String, Option<String>) {
        let default = Some(default.to_string()).filter(|word| !word.is_empty());
        (levels.to_string(), default)
    }

    /// Lines from real templates: gpt-oss, Qwen4 35B, Gemma 4.
    #[test]
    fn a_template_says_what_it_takes() {
        let gpt_oss = r#"{#- "reasoning_effort": defaults to "max". {% if reasoning_effort == 'max' %} #}
            {%- if reasoning_effort is not defined %}
                {%- set reasoning_effort = "medium" %}
            {%- endif %}
            {{- "Reasoning: " + reasoning_effort + "\n\n" }}"#;
        assert_eq!(said(gpt_oss), is("low medium high", "medium"));
        let qwen4 = r"{%- set enable_thinking = enable_thinking | default(none) -%}
            {%- if reasoning_effort is not none and reasoning_effort not in ('xhigh', 'high', 'low', 'off') -%}
            {{- raise_exception('Unexpected reasoning effort ' ~ reasoning_effort ~ '. Supported efforts are xhigh, high, low and off.') -}}
            {%- endif -%}
            {%- set effort = reasoning_effort if reasoning_effort is not none else 'high' -%}";
        assert_eq!(said(qwen4), is("off low high xhigh", "high"));
        let gemma = r"{%- set enable_thinking = enable_thinking | default(false) -%}
            {%- if enable_thinking -%}<|think|>{%- endif -%}";
        assert_eq!(said(gemma), is("off on", "on"));
        // One that has "none" as a word, and no switch.
        let word = "{% if reasoning_effort not in ['none', 'high'] %}{% endif %}";
        assert_eq!(said(word), is("none high", ""));
        // A level that stands for another isn't the default.
        let same =
            "{% if reasoning_effort == 'max' %}{% set reasoning_effort = 'high' %}{% endif %}";
        assert_eq!(said(same), is("high max", ""));
    }

    #[test]
    fn a_template_without_a_choice_offers_none() {
        for template in [
            "{{ messages }}",
            "Think with enable_thinking and reasoning_effort = 'low'.",
            "{% if effort == 'low' or effort == 'high' %}{% endif %}",
            // Broken ones must not go wrong.
            "{% if enable_thinking",
            "{",
            "{# reasoning_effort",
            "{% '%}",
        ] {
            assert_eq!(said(template), is("", ""), "{template}");
        }
    }

    #[test]
    fn levels_are_in_order_and_only_those_that_can_be_asked_for() {
        let tidied = |levels: &[&str], default: &str| {
            let levels = levels.iter().map(|word| word.to_string()).collect();
            let default = Some(default.to_string());
            let found = tidy(Thinking { levels, default });
            (found.levels.join(" "), found.default)
        };
        let all = ["max", "on", "low", "off", "deeply"];
        assert_eq!(tidied(&all, "max"), is("off low max", "max"));
        assert_eq!(tidied(&["on", "off"], "on"), is("off on", "on"));
        // One level is no choice.
        assert_eq!(tidied(&["off"], "off"), is("", ""));
        assert_eq!(tidied(&["low", "max"], "on"), is("low max", ""));
    }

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
}
