//! What a model's chat template offers: how hard the model can think.
//!
//! Models differ: gpt-oss has three levels and no "off", Gemma has only on and
//! off, Qwen4 has more of them. So nothing here is a list by model name.

use anvil_config::REASONING_EFFORTS;
use anvil_llm::Thinking;

/// Keeps the levels that can be asked for, in order.
pub(crate) fn tidy(thinking: Thinking) -> Thinking {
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
    use super::*;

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
}
