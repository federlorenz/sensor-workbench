//! Asking a language model for steps: a server on this computer that
//! answers as OpenAI's API does (llama.cpp's server, Ollama, LM Studio and
//! others), or Anthropic's API. A reply whose steps cannot be read or do not
//! fit is sent back with the problems, for the model to correct.
use super::{
    check, links::AssistantLinks, parse_reply_with, prompt_parts, reply_format_with, steps_for,
    Checked, PromptStyle, Reply,
};
use crate::{model::Revision, table_view::TableHistory};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// The kind of API a model is reached through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    /// OpenAI's chat completions API, as llama.cpp's server, Ollama, LM
    /// Studio and many others offer it.
    #[default]
    OpenAiCompatible,
    Anthropic,
}

impl Provider {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "Local server (OpenAI-compatible)",
            Self::Anthropic => "Anthropic API",
        }
    }
}

/// Anthropic's API, used when the address is left empty.
pub const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1";

/// Where to ask, and how.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    pub provider: Provider,
    /// The API's address, up to and including its version, such as
    /// `http://localhost:8080/v1` for llama.cpp's server,
    /// `http://localhost:11434/v1` for Ollama or `http://localhost:1234/v1`
    /// for LM Studio. Empty for Anthropic's own.
    pub url: String,
    /// The model's name, as the server knows it.
    pub model: String,
    /// The environment variable holding the API key, if one is needed. The
    /// app never stores keys.
    pub key_variable: String,
    /// Ask an OpenAI-compatible server to keep its reply to the format
    /// (structured output). Some servers cannot, or are slow to start.
    pub constrain: bool,
    /// How many times a reply that cannot be read or does not fit is sent
    /// back to be corrected.
    pub corrections: u32,
    /// The longest a reply may take, in seconds.
    pub timeout_seconds: u64,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            provider: Provider::default(),
            url: String::new(),
            model: String::new(),
            key_variable: String::new(),
            constrain: true,
            corrections: 2,
            timeout_seconds: 300,
        }
    }
}

/// Who says a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub text: String,
}

/// A model's answer, and what it took.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub text: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub seconds: f64,
}

impl Connection {
    /// Whether a model is chosen to ask.
    pub fn is_set(&self) -> bool {
        !self.model.trim().is_empty()
    }

    /// The API key from the environment variable named, if any.
    pub fn key_from_environment(&self) -> Option<String> {
        let name = self.key_variable.trim();
        (!name.is_empty())
            .then(|| std::env::var(name).ok())
            .flatten()
            .filter(|key| !key.trim().is_empty())
    }

    fn url(&self) -> String {
        let url = self.url.trim().trim_end_matches('/');
        match (self.provider, url.is_empty()) {
            (Provider::Anthropic, true) => ANTHROPIC_URL.to_owned(),
            _ => url.to_owned(),
        }
    }

    /// Ask the model, with `key` if the API needs one. `format`, the reply's
    /// JSON Schema, keeps an OpenAI-compatible server's reply to it when
    /// `constrain` is set.
    pub fn ask(
        &self,
        key: Option<&str>,
        messages: &[Message],
        format: Option<&serde_json::Value>,
    ) -> Result<Answer> {
        ensure!(self.is_set(), "Choose a model to ask");
        let url = self.url();
        ensure!(
            url.starts_with("http://") || url.starts_with("https://"),
            "The model's address should start with http:// or https://"
        );
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(self.timeout_seconds.max(1))))
            .http_status_as_error(false)
            .build()
            .new_agent();
        let started = Instant::now();
        let (endpoint, body, request) = match self.provider {
            Provider::OpenAiCompatible => {
                let mut body = serde_json::json!({
                    "model": self.model.trim(),
                    "messages": messages.iter().map(|message| serde_json::json!({
                        "role": match message.role {
                            Role::System => "system",
                            Role::User => "user",
                            Role::Assistant => "assistant",
                        },
                        "content": message.text,
                    })).collect::<Vec<_>>(),
                    "temperature": 0,
                    "max_tokens": 4096,
                    "stream": false,
                });
                if let (true, Some(format)) = (self.constrain, format) {
                    body["response_format"] = serde_json::json!({
                        "type": "json_schema",
                        "json_schema": { "name": "reply", "schema": format },
                    });
                }
                let endpoint = format!("{url}/chat/completions");
                let mut request = agent
                    .post(&endpoint)
                    .header("content-type", "application/json");
                if let Some(key) = key {
                    request = request.header("authorization", &format!("Bearer {key}"));
                }
                (endpoint, body, request)
            }
            Provider::Anthropic => {
                let key = key.context(
                    "Anthropic's API needs a key: set the environment variable named in \
                     Settings → Assistant, or enter a key for this session",
                )?;
                // The system message, the same for every request, is kept
                // by the API for a few minutes, so later requests cost less.
                let system: Vec<_> = messages
                    .iter()
                    .filter(|message| message.role == Role::System)
                    .map(|message| {
                        serde_json::json!({
                            "type": "text",
                            "text": message.text,
                            "cache_control": { "type": "ephemeral" },
                        })
                    })
                    .collect();
                let body = serde_json::json!({
                    "model": self.model.trim(),
                    "max_tokens": 4096,
                    "temperature": 0,
                    "system": system,
                    "messages": messages.iter().filter(|message| message.role != Role::System).map(|message| serde_json::json!({
                        "role": if message.role == Role::Assistant { "assistant" } else { "user" },
                        "content": message.text,
                    })).collect::<Vec<_>>(),
                });
                let endpoint = format!("{url}/messages");
                let request = agent
                    .post(&endpoint)
                    .header("content-type", "application/json")
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01");
                (endpoint, body, request)
            }
        };
        let mut response =
            request
                .send(serde_json::to_string(&body)?)
                .map_err(|error| match error {
                    ureq::Error::Timeout(_) => anyhow::anyhow!(
                        "The model took longer than {} seconds to reply",
                        self.timeout_seconds
                    ),
                    error => anyhow::anyhow!("Could not reach {endpoint}: {error}"),
                })?;
        let status = response.status();
        let text = response
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_string()
            .with_context(|| format!("Could not read the reply from {endpoint}"))?;
        if !status.is_success() {
            // APIs explain errors in their reply, such as an unknown model.
            let detail = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|reply| {
                    let error = reply.get("error")?;
                    error
                        .get("message")
                        .and_then(|message| message.as_str())
                        .or_else(|| error.as_str())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| text.chars().take(300).collect());
            bail!("{endpoint} answered {}: {detail}", status.as_u16());
        }
        let reply: serde_json::Value = serde_json::from_str(&text)
            .with_context(|| format!("{endpoint} sent a reply that is not JSON"))?;
        let seconds = started.elapsed().as_secs_f64();
        let number = |pointer: &str| reply.pointer(pointer).and_then(serde_json::Value::as_u64);
        Ok(match self.provider {
            Provider::OpenAiCompatible => Answer {
                text: reply
                    .pointer("/choices/0/message/content")
                    .and_then(serde_json::Value::as_str)
                    .with_context(|| format!("{endpoint} sent no message"))?
                    .to_owned(),
                input_tokens: number("/usage/prompt_tokens"),
                output_tokens: number("/usage/completion_tokens"),
                seconds,
            },
            Provider::Anthropic => Answer {
                text: reply
                    .get("content")
                    .and_then(serde_json::Value::as_array)
                    .with_context(|| format!("{endpoint} sent no message"))?
                    .iter()
                    .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                    .collect(),
                // Tokens read from or written to the API's cache count too.
                input_tokens: number("/usage/input_tokens").map(|tokens| {
                    tokens
                        + number("/usage/cache_read_input_tokens").unwrap_or(0)
                        + number("/usage/cache_creation_input_tokens").unwrap_or(0)
                }),
                output_tokens: number("/usage/output_tokens"),
                seconds,
            },
        })
    }
}

/// The message asking an assistant to correct its steps, as the app sends
/// it and as **Copy problems** copies it.
pub fn correction(problems: &str) -> String {
    format!(
        "SWBench could not apply your steps:\n{problems}\n\
         Reply again with the corrected JSON object, and nothing else."
    )
}

/// One question to the model and its answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Round {
    pub answer: Answer,
    /// Why the answer's steps could not be used, if they could not.
    pub problems: Option<String>,
}

/// What asking came to: each round, and what was read from the last reply:
/// by default the reply with its steps checked.
#[derive(Clone, Debug)]
pub struct Attempt<T = (Reply, Checked)> {
    pub rounds: Vec<Round>,
    /// What the last reply held, if it could be read.
    pub reply: Option<T>,
}

impl<T> Attempt<T> {
    /// The last answer's text.
    pub fn text(&self) -> &str {
        self.rounds.last().map_or("", |round| &round.answer.text)
    }

    pub fn seconds(&self) -> f64 {
        self.rounds.iter().map(|round| round.answer.seconds).sum()
    }

    pub fn tokens(&self) -> (Option<u64>, Option<u64>) {
        let total = |tokens: fn(&Answer) -> Option<u64>| {
            self.rounds
                .iter()
                .map(|round| tokens(&round.answer))
                .sum::<Option<u64>>()
        };
        (
            total(|answer| answer.input_tokens),
            total(|answer| answer.output_tokens),
        )
    }

    /// A warning when the server read far fewer tokens than the prompt
    /// holds, as a local server with a short context does, cutting it.
    pub fn cut_prompt(&self, prompt_characters: usize) -> Option<String> {
        let read = self.rounds.first()?.answer.input_tokens?;
        // English and JSON run at about four characters a token.
        let expected = prompt_characters as u64 / 4;
        (read < expected / 2).then(|| {
            format!(
                "The model read {read} tokens of a prompt of about {expected}: its server may \
                 have cut the prompt to fit a short context. Give the model a longer context, \
                 such as 32,768 tokens."
            )
        })
    }
}

/// Ask the model for steps for `request` in the view, sending back replies
/// that cannot be read or do not fit, up to the connection's number of
/// corrections. The steps may use the project's `links`. `cancelled` is
/// checked between rounds.
#[allow(clippy::too_many_arguments)]
pub fn ask_for_steps(
    connection: &Connection,
    key: Option<&str>,
    revision: &Revision,
    history: &TableHistory,
    request: &str,
    style: PromptStyle,
    links: &AssistantLinks,
    cancelled: &dyn Fn() -> bool,
) -> Result<Attempt> {
    let parts = prompt_parts(revision, history, request, style, links)?;
    let format = reply_format_with(style, links);
    let messages = vec![
        Message {
            role: Role::System,
            text: parts.fixed,
        },
        Message {
            role: Role::User,
            text: parts.view,
        },
    ];
    converse(
        connection,
        key,
        messages,
        &format,
        |text| match parse_reply_with(text, links) {
            Err(error) => (Some(format!("{error:#}")), None),
            Ok(reply) => {
                let checked = check(history, revision, &steps_for(history, &reply));
                (checked.problems(), Some((reply, checked)))
            }
        },
        correction,
        cancelled,
    )
}

/// Ask the model, and send back each answer that `read` finds problems
/// with, in the message `correct` makes of them, up to the connection's
/// number of corrections. `read` gives an answer's problems, if any, and
/// what was read from it, if anything; the last answer's is returned with
/// every round. `cancelled` is checked between rounds.
pub fn converse<T>(
    connection: &Connection,
    key: Option<&str>,
    mut messages: Vec<Message>,
    format: &serde_json::Value,
    read: impl Fn(&str) -> (Option<String>, Option<T>),
    correct: impl Fn(&str) -> String,
    cancelled: &dyn Fn() -> bool,
) -> Result<Attempt<T>> {
    let mut rounds = Vec::new();
    loop {
        ensure!(!cancelled(), "Asking the model was cancelled");
        let answer = connection.ask(key, &messages, Some(format))?;
        let (problems, result) = read(&answer.text);
        messages.push(Message {
            role: Role::Assistant,
            text: answer.text.clone(),
        });
        rounds.push(Round {
            answer,
            problems: problems.clone(),
        });
        match problems {
            Some(problems) if rounds.len() <= connection.corrections as usize => {
                messages.push(Message {
                    role: Role::User,
                    text: correct(&problems),
                });
            }
            _ => {
                return Ok(Attempt {
                    rounds,
                    reply: result,
                })
            }
        }
    }
}
