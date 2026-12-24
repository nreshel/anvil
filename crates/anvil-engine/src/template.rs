//! The prompt, written by the model's own chat template.
//!
//! llama-server runs a model's template (Jinja) with switches such as
//! `enable_thinking` and `reasoning_effort`. llama.cpp's built-in templates
//! can't take those, so the template runs here in MiniJinja, set up the way
//! Hugging Face runs chat templates. One MiniJinja can't run falls back to
//! llama.cpp's own, without the switches.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use minijinja::syntax::SyntaxConfig;
use minijinja::value::Kwargs;
use minijinja::{Environment, Error, ErrorKind, Value, context};

/// One message: who said it, and what.
pub(crate) type Said = (&'static str, String);

const NAME: &str = "chat";

/// A model's chat template, ready to write prompts.
pub(crate) struct Template {
    /// `None` when MiniJinja can't read it.
    jinja: Option<Environment<'static>>,
    bos: String,
    eos: String,
    /// The tokenizer puts BOS first itself: the template's mustn't double it.
    adds_bos: bool,
    /// It reads a message's content only as parts (`[{"type": "text", ...}]`),
    /// as templates of models that see often do. llama-server finds this the
    /// same way.
    typed: bool,
}

impl Template {
    pub(crate) fn new(source: &str, bos: String, eos: String, adds_bos: bool) -> Self {
        let jinja = environment(source)
            .inspect_err(|error| {
                tracing::warn!(%error, "the chat template can't be run here: llama.cpp's own is used");
            })
            .ok();
        let mut template = Self {
            jinja,
            bos,
            eos,
            adds_bos,
            typed: false,
        };
        let probe = "anvil-probe-8b1e";
        let says = |template: &Self| {
            let said = [("user", probe.to_owned())];
            template
                .render(&said, None)
                .is_some_and(|prompt| prompt.contains(probe))
        };
        if !says(&template) {
            template.typed = true;
            template.typed = says(&template);
        }
        template
    }

    /// The prompt for `messages`, ending where the model's answer starts.
    /// `effort` is one of the levels the template offers. `None` if the
    /// template can't be run here.
    pub(crate) fn render(&self, messages: &[Said], effort: Option<&str>) -> Option<String> {
        let jinja = self.jinja.as_ref()?;
        let messages: Vec<Value> = messages
            .iter()
            .map(|(role, content)| {
                if self.typed {
                    let parts = [context! { type => "text", text => content.as_str() }];
                    context! { role => *role, content => parts }
                } else {
                    context! { role => *role, content => content.as_str() }
                }
            })
            .collect();
        let values = context! {
            messages => messages,
            add_generation_prompt => true,
            bos_token => self.bos.as_str(),
            eos_token => self.eos.as_str(),
            ..switches(effort)
        };
        let prompt = jinja
            .get_template(NAME)
            .and_then(|template| template.render(values))
            .inspect_err(|error| {
                tracing::warn!(%error, "the chat template failed: llama.cpp's own is used");
            })
            .ok()?;
        Some(match prompt.strip_prefix(self.bos.as_str()) {
            Some(rest) if self.adds_bos && !self.bos.is_empty() => rest.to_owned(),
            _ => prompt,
        })
    }
}

/// What the template is told for a level. Never both: some templates refuse
/// a level next to "off". Left out, the template does what it does by
/// default. The same as llama-server is sent.
fn switches(effort: Option<&str>) -> Value {
    match effort {
        None => context! {},
        Some("off") => context! { enable_thinking => false },
        Some("on") => context! { enable_thinking => true },
        Some(level) => context! { reasoning_effort => level },
    }
}

/// Jinja as Hugging Face's transformers sets it up for chat templates: blocks
/// trimmed, Python's string methods, `raise_exception` and `strftime_now`.
fn environment(source: &str) -> Result<Environment<'static>, Error> {
    let mut jinja = Environment::new();
    jinja.set_syntax(
        SyntaxConfig::builder()
            .trim_blocks(true)
            .lstrip_blocks(true)
            .build()?,
    );
    jinja.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
    jinja.add_function("raise_exception", raise_exception);
    jinja.add_function("strftime_now", strftime_now);
    jinja.add_filter("tojson", tojson);
    jinja.add_template_owned(NAME, source.to_owned())?;
    Ok(jinja)
}

fn raise_exception(message: String) -> Result<Value, Error> {
    Err(Error::new(ErrorKind::InvalidOperation, message))
}

/// Python's `json.dumps`, which templates expect: `{"a": 1, "b": [2, 3]}`,
/// with spaces after the commas and colons, and nothing escaped.
fn tojson(value: &Value, options: Kwargs) -> Result<Value, Error> {
    let indent: Option<usize> = options.get("indent")?;
    let mut written = Vec::new();
    let result = match indent {
        Some(width) => {
            let spaces = vec![b' '; width];
            let formatter = serde_json::ser::PrettyFormatter::with_indent(&spaces);
            let mut serializer = serde_json::Serializer::with_formatter(&mut written, formatter);
            serde::Serialize::serialize(value, &mut serializer)
        }
        None => {
            let mut serializer = serde_json::Serializer::with_formatter(&mut written, Spaced);
            serde::Serialize::serialize(value, &mut serializer)
        }
    };
    result.map_err(|error| Error::new(ErrorKind::InvalidOperation, error.to_string()))?;
    Ok(Value::from(String::from_utf8_lossy(&written).into_owned()))
}

/// Python's separators: ", " and ": ".
struct Spaced;

impl serde_json::ser::Formatter for Spaced {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

/// Today's date (UTC) as Python's `strftime` writes it: templates put it in
/// the system message, as in "Today Date: 15 Dec 2026".
fn strftime_now(format: &str) -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    strftime(seconds, format)
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

fn strftime(seconds: u64, format: &str) -> String {
    let days = seconds / 86_400;
    let (year, month, day) = civil(days);
    let in_day = seconds % 86_400;
    // 1 January 1970 was a Thursday.
    let weekday = DAYS[((days + 3) % 7) as usize];
    let month_name = MONTHS[(month - 1) as usize];
    let mut written = String::new();
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            written.push(c);
            continue;
        }
        match chars.next() {
            Some('d') => written.push_str(&format!("{day:02}")),
            Some('m') => written.push_str(&format!("{month:02}")),
            Some('Y') => written.push_str(&year.to_string()),
            Some('y') => written.push_str(&format!("{:02}", year % 100)),
            Some('B') => written.push_str(month_name),
            Some('b') => written.push_str(&month_name[..3]),
            Some('A') => written.push_str(weekday),
            Some('a') => written.push_str(&weekday[..3]),
            Some('H') => written.push_str(&format!("{:02}", in_day / 3600)),
            Some('M') => written.push_str(&format!("{:02}", in_day / 60 % 60)),
            Some('S') => written.push_str(&format!("{:02}", in_day % 60)),
            Some('%') => written.push('%'),
            Some(other) => {
                written.push('%');
                written.push(other);
            }
            None => written.push('%'),
        }
    }
    written
}

/// The date `days` after 1 January 1970 (Howard Hinnant's `civil_from_days`).
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Qwen3's template, cut down to what thinking needs.
    const QWEN3: &str = r#"{%- for message in messages %}
    {%- if message.role == "user" or message.role == "system" %}
        {{- '<|im_start|>' + message.role + '\n' + message.content + '<|im_end|>' + '\n' }}
    {%- elif message.role == "assistant" %}
        {%- set content = message.content %}
        {%- if '</think>' in content %}
            {%- set content = content.split('</think>')[-1].lstrip('\n') %}
        {%- endif %}
        {{- '<|im_start|>' + message.role + '\n' + content + '<|im_end|>\n' }}
    {%- endif %}
{%- endfor %}
{%- if add_generation_prompt %}
    {{- '<|im_start|>assistant\n' }}
    {%- if enable_thinking is defined and enable_thinking is false %}
        {{- '<think>\n\n</think>\n\n' }}
    {%- endif %}
{%- endif %}"#;

    fn qwen3() -> Template {
        Template::new(QWEN3, String::new(), "<|im_end|>".into(), false)
    }

    fn said(messages: &[(&'static str, &str)]) -> Vec<Said> {
        messages
            .iter()
            .map(|(role, text)| (*role, (*text).to_owned()))
            .collect()
    }

    #[test]
    fn thinking_is_switched_off_through_the_template() {
        let messages = said(&[("user", "Hi")]);
        let usual = qwen3().render(&messages, None).unwrap();
        assert_eq!(
            usual,
            "<|im_start|>user\nHi<|im_end|>\n<|im_start|>assistant\n"
        );
        assert_eq!(qwen3().render(&messages, Some("on")).unwrap(), usual);
        let off = qwen3().render(&messages, Some("off")).unwrap();
        assert!(off.ends_with("<|im_start|>assistant\n<think>\n\n</think>\n\n"));
    }

    #[test]
    fn earlier_thinking_is_left_out_with_python_string_methods() {
        let messages = said(&[
            ("user", "Hi"),
            ("assistant", "<think>Greet back.</think>\n\nHello!"),
            ("user", "Bye"),
        ]);
        let prompt = qwen3().render(&messages, None).unwrap();
        assert!(prompt.contains("<|im_start|>assistant\nHello!<|im_end|>"));
        assert!(!prompt.contains("Greet back"));
    }

    #[test]
    fn a_template_that_reads_only_parts_gets_parts() {
        // SmolVLM's.
        let source = "<|im_start|>{% for message in messages %}{{message['role'] | capitalize}}\
            {% if message['content'][0]['type'] == 'image' %}{{':'}}{% else %}{{': '}}{% endif %}\
            {% for line in message['content'] %}{% if line['type'] == 'text' %}{{line['text']}}\
            {% elif line['type'] == 'image' %}{{ '<image>' }}{% endif %}{% endfor %}\
            <end_of_utterance>\n{% endfor %}{% if add_generation_prompt %}{{ 'Assistant:' }}{% endif %}";
        let template = Template::new(source, String::new(), String::new(), false);
        let messages = said(&[("user", "<__media__>\nWhat is it?")]);
        assert_eq!(
            template.render(&messages, None).unwrap(),
            "<|im_start|>User: <__media__>\nWhat is it?<end_of_utterance>\nAssistant:"
        );
        // One that reads text is given text.
        assert!(
            qwen3()
                .render(&messages, None)
                .unwrap()
                .contains("user\n<__media__>")
        );
    }

    #[test]
    fn a_level_is_passed_by_name() {
        let template = "{{ bos_token }}Reasoning: {{ reasoning_effort | default('medium') }}\
            {% if enable_thinking is defined %} switch{% endif %}";
        let template = Template::new(template, "<s>".into(), "</s>".into(), false);
        assert_eq!(
            template.render(&[], Some("high")).unwrap(),
            "<s>Reasoning: high"
        );
        assert_eq!(template.render(&[], None).unwrap(), "<s>Reasoning: medium");
        assert_eq!(
            template.render(&[], Some("off")).unwrap(),
            "<s>Reasoning: medium switch"
        );
    }

    #[test]
    fn the_tokenizer_s_bos_isnt_doubled() {
        let template = Template::new("{{ bos_token }}Hi", "<s>".into(), String::new(), true);
        assert_eq!(template.render(&[], None).unwrap(), "Hi");
    }

    #[test]
    fn a_template_that_cant_run_says_so() {
        let broken = Template::new("{% if %}", String::new(), String::new(), false);
        assert_eq!(broken.render(&[], None), None);
        let refusing = Template::new(
            "{{ raise_exception('Only user and assistant roles') }}",
            String::new(),
            String::new(),
            false,
        );
        assert_eq!(refusing.render(&[], None), None);
    }

    #[test]
    fn json_is_written_as_python_writes_it() {
        let template = Template::new(
            "{{ {'a': 1, 'b': [2, 'x<y']} | tojson }}|{{ [1] | tojson(indent=2) }}",
            String::new(),
            String::new(),
            false,
        );
        assert_eq!(
            template.render(&[], None).unwrap(),
            "{\"a\": 1, \"b\": [2, \"x<y\"]}|[\n  1\n]"
        );
    }

    #[test]
    fn dates_are_written_as_python_writes_them() {
        // 15 December 2026, 09:05:03 UTC: a Tuesday.
        let seconds = 1_797_325_503;
        assert_eq!(strftime(seconds, "%d %b %Y"), "15 Dec 2026");
        assert_eq!(
            strftime(seconds, "%A, %B %d, %Y %H:%M:%S %%"),
            "Tuesday, December 15, 2026 09:05:03 %"
        );
        assert_eq!(strftime(0, "%Y-%m-%d %a"), "1970-01-01 Thu");
        assert_eq!(strftime(951_782_400, "%Y-%m-%d"), "2000-02-29");
    }
}
