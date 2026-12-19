//! Answers from a language model: short ones to questions typed into the search box, and
//! replies in a chat that continues from one. A worker thread with its own async runtime
//! streams each reply, from Anthropic through its SDK or from any provider with an
//! OpenAI-compatible chat completions API; asking again stops the reply still arriving.

use crate::api_key;
use anthropic::{
    ApiErrorKind, CallError, ClientBuilder, StreamError,
    error::RequestError,
    types::messages::{EffortLevel, MessageCreateParams, MessageParam, OutputConfig, StopReason, ThinkingConfigDisabled},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// Where answers come from.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    Anthropic,
    OpenAi,
    Gemini,
    OpenRouter,
    /// Any server with an OpenAI-compatible API, such as Ollama or LM Studio.
    Custom,
}

impl Provider {
    pub const ALL: [Provider; 5] = [Provider::Anthropic, Provider::OpenAi, Provider::Gemini, Provider::OpenRouter, Provider::Custom];

    pub fn name(self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI",
            Provider::Gemini => "Gemini",
            Provider::OpenRouter => "OpenRouter",
            Provider::Custom => "Custom",
        }
    }

    /// Used when no model is chosen; empty for a custom server.
    pub fn default_model(self) -> &'static str {
        match self {
            Provider::Anthropic => "claude-haiku-5-5",
            Provider::OpenAi => "gpt-6-luna",
            Provider::Gemini => "gemini-3.5-flash-lite",
            Provider::OpenRouter => "anthropic/claude-haiku-5.5",
            Provider::Custom => "",
        }
    }

    pub fn key_hint(self) -> &'static str {
        match self {
            Provider::Anthropic => "sk-ant-\u{2026}",
            Provider::OpenAi => "sk-\u{2026}",
            Provider::Gemini => "AIza\u{2026}",
            Provider::OpenRouter => "sk-or-\u{2026}",
            Provider::Custom => "Optional",
        }
    }

    /// A custom server answers without a key if it was set up that way.
    fn needs_key(self) -> bool {
        self != Provider::Custom
    }

    /// The OpenAI-compatible API's address, up to `/chat/completions`.
    fn base_url(self) -> Option<&'static str> {
        match self {
            Provider::OpenAi => Some("https://api.openai.com/v1"),
            Provider::Gemini => Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            Provider::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Provider::Anthropic | Provider::Custom => None,
        }
    }

    /// Whether the provider's environment variable holds a key.
    pub fn key_in_environment(self) -> bool {
        self.key_variable().is_some_and(|variable| std::env::var(variable).is_ok_and(|key| !key.trim().is_empty()))
    }

    /// The environment variable read when no key is saved.
    fn key_variable(self) -> Option<&'static str> {
        match self {
            Provider::OpenAi => Some("OPENAI_API_KEY"),
            Provider::Gemini => Some("GEMINI_API_KEY"),
            Provider::OpenRouter => Some("OPENROUTER_API_KEY"),
            Provider::Anthropic | Provider::Custom => None,
        }
    }
}

/// The provider, model and server answers come from.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Source {
    pub provider: Provider,
    /// Empty for the provider's default.
    pub model: String,
    /// The custom server's address, up to `/chat/completions`.
    pub server_url: String,
}

impl Source {
    pub fn model(&self) -> &str {
        match self.model.trim() {
            "" => self.provider.default_model(),
            model => model,
        }
    }

    /// The model as answers are labelled with it: its ID without the vendor before a slash.
    pub fn model_label(&self) -> &str {
        let model = self.model();
        model.rsplit('/').next().unwrap_or(model)
    }
}

/// Time allowed for each attempt to get the reply's headers.
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);

/// Words that start a question. A query starting with one of them, followed by at least
/// one more word, is asked automatically.
const QUESTION_WORDS: &[&str] = &[
    "what", "what's", "whats", "how", "how's", "why", "who", "who's", "whom", "whose", "when", "where", "which", "is",
    "are", "was", "were", "can", "could", "should", "would", "will", "do", "does", "did", "define", "explain",
    "convert", "translate", "calculate",
];

/// Whether the query reads as a question rather than a search for an app or
/// a file: it ends with a question mark, or starts with a question word and goes on.
pub fn looks_like_question(query: &str) -> bool {
    let query = query.trim();
    if query.len() > 1 && query.ends_with('?') {
        return true;
    }
    let mut words = query.split_whitespace();
    let Some(first) = words.next() else { return false };
    words.next().is_some() && QUESTION_WORDS.contains(&first.to_lowercase().as_str())
}

/// How an answer ended.
#[derive(Clone, Debug, PartialEq)]
pub enum AnswerEnd {
    Complete,
    /// Stopped at the most tokens allowed.
    CutOff,
    /// The model declined to answer (a refusal, or a content filter).
    Declined,
    /// No key saved for the provider, and none in its environment variable (for
    /// Anthropic: no ANTHROPIC_API_KEY or `ant auth login` sign-in either).
    NoKey,
    /// Anything else that went wrong, said in plain words.
    Failed(String),
}

pub enum Update {
    /// More of the answer to question `id`.
    Text { id: u64, text: String },
    Finished { id: u64, end: AnswerEnd },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    You,
    Assistant,
}

impl Speaker {
    fn role(self) -> &'static str {
        match self {
            Speaker::You => "user",
            Speaker::Assistant => "assistant",
        }
    }
}

/// One message of a conversation.
#[derive(Clone, Debug)]
pub struct Turn {
    pub speaker: Speaker,
    pub text: String,
}

/// What the reply is for, which sets how the model is asked to write it.
#[derive(Clone, Copy)]
enum Purpose {
    /// The card by the search box.
    Card,
    Chat,
}

impl Purpose {
    fn max_tokens(self) -> i64 {
        match self {
            Purpose::Card => 2048,
            Purpose::Chat => 4096,
        }
    }

    fn system_prompt(self) -> String {
        let task = match self {
            Purpose::Card => {
                "You answer quick questions typed into the search box of a Windows app launcher. \
                 The answer appears in a small card, so give it first, in plain text without Markdown, \
                 in one to three sentences, or a short list when the question asks for steps or several things."
            }
            Purpose::Chat => {
                "You are chatting with the user in a small panel of a Windows app launcher. The chat \
                 began with a question typed into its search box. The panel shows plain text only, so \
                 write without Markdown: no headings, bold or tables, and lists as lines starting with \
                 a hyphen. Be direct, and as brief as the question allows."
            }
        };
        format!("{task} Today is {}.", today())
    }
}

enum Job {
    /// Replies to the last of `conversation`, which ends with a message from you.
    Ask { id: u64, conversation: Vec<Turn>, purpose: Purpose },
    /// Stops the answer in progress, if any.
    Stop,
    /// The source or its key changed: the next question builds a new client.
    Reconfigure(Source),
}

pub struct Answers {
    jobs: tokio::sync::mpsc::UnboundedSender<Job>,
    pub updates: mpsc::Receiver<Update>,
    last_id: u64,
}

impl Answers {
    /// Starts the worker. `wake` is called whenever an update is waiting. In test mode
    /// answers come only from a local stand-in for the API (see `make_client`).
    pub fn spawn(test_mode: bool, source: Source, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (job_tx, job_rx) = tokio::sync::mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let _ = std::thread::Builder::new().name("answers".into()).spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(run_worker(job_rx, update_tx, wake, test_mode, source));
        });
        Self { jobs: job_tx, updates: update_rx, last_id: 0 }
    }

    /// Asks `question` for the card, stopping any reply still arriving; returns the id
    /// its updates carry.
    pub fn ask(&mut self, question: &str) -> u64 {
        let conversation = vec![Turn { speaker: Speaker::You, text: question.to_string() }];
        self.send(conversation, Purpose::Card)
    }

    /// Asks for the reply to a chat that ends with a message from you.
    pub fn reply_in_chat(&mut self, conversation: Vec<Turn>) -> u64 {
        self.send(conversation, Purpose::Chat)
    }

    fn send(&mut self, conversation: Vec<Turn>, purpose: Purpose) -> u64 {
        self.last_id += 1;
        let _ = self.jobs.send(Job::Ask { id: self.last_id, conversation, purpose });
        self.last_id
    }

    pub fn stop(&self) {
        let _ = self.jobs.send(Job::Stop);
    }

    /// Uses `source` from the next question on; also call after its key changes.
    pub fn reconfigure(&self, source: Source) {
        let _ = self.jobs.send(Job::Reconfigure(source));
    }
}

async fn run_worker(
    mut jobs: tokio::sync::mpsc::UnboundedReceiver<Job>,
    updates: mpsc::Sender<Update>,
    wake: Arc<dyn Fn() + Send + Sync>,
    test_mode: bool,
    mut source: Source,
) {
    // Kept between questions so the connection is reused.
    let mut client: Option<Client> = None;
    let mut in_progress: Option<tokio::task::JoinHandle<()>> = None;
    while let Some(job) = jobs.recv().await {
        if let Some(task) = in_progress.take() {
            task.abort();
        }
        match job {
            Job::Stop => {}
            Job::Reconfigure(new_source) => {
                source = new_source;
                client = None;
            }
            Job::Ask { id, conversation, purpose } => {
                let ready = match &client {
                    Some(c) => Ok(c.clone()),
                    None => Client::new(&source, test_mode),
                };
                match ready {
                    Ok(c) => {
                        client = Some(c.clone());
                        in_progress = Some(tokio::spawn(answer(c, id, conversation, purpose, updates.clone(), wake.clone())));
                    }
                    Err(end) => {
                        let _ = updates.send(Update::Finished { id, end });
                        wake();
                    }
                }
            }
        }
    }
}

#[derive(Clone)]
enum Client {
    Anthropic { client: anthropic::Client, model: String },
    Compatible(Compatible),
}

/// A provider with an OpenAI-compatible chat completions API.
#[derive(Clone)]
struct Compatible {
    http: reqwest::Client,
    provider: Provider,
    /// The chat completions address.
    url: String,
    key: Option<String>,
    model: String,
}

impl Client {
    /// The client for `source` and its saved key, or the key in the provider's environment
    /// variable. Test mode talks only to a local stand-in (ANTHROPIC_BASE_URL for Anthropic,
    /// OPENAI_BASE_URL for the rest) and never reads saved keys or environment keys.
    fn new(source: &Source, test_mode: bool) -> Result<Client, AnswerEnd> {
        let provider = source.provider;
        let model = source.model().to_string();
        if model.is_empty() {
            return Err(AnswerEnd::Failed("Choose a model in Settings (Ctrl+,).".into()));
        }
        let saved_key = api_key::read(provider);
        let stand_in = |variable: &str| match std::env::var(variable) {
            Ok(url) if url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") => Ok(url),
            _ => Err(AnswerEnd::Failed(format!("Test mode answers only from a local stand-in for the API, at {variable}."))),
        };
        if provider == Provider::Anthropic {
            let builder = match (test_mode, saved_key) {
                (true, None) => return Err(AnswerEnd::NoKey),
                (true, Some(key)) => anthropic::Client::builder().base_url(stand_in("ANTHROPIC_BASE_URL")?).api_key(key),
                (false, Some(key)) => anthropic::Client::builder().api_key(key),
                (false, None) => ClientBuilder::from_env(),
            };
            let client = builder
                .timeout(REPLY_TIMEOUT)
                .max_retries(1)
                .build()
                .map_err(|error| AnswerEnd::Failed(format!("Couldn't set up the connection to Anthropic: {error}")))?;
            return Ok(Client::Anthropic { client, model });
        }
        let base = if test_mode {
            stand_in("OPENAI_BASE_URL")?
        } else {
            match provider.base_url() {
                Some(url) => url.to_string(),
                None => source.server_url.trim().to_string(),
            }
        };
        if base.is_empty() {
            return Err(AnswerEnd::Failed("Enter the server's address in Settings (Ctrl+,).".into()));
        }
        let key = match test_mode {
            true => saved_key,
            false => saved_key.or_else(|| provider.key_variable().and_then(|v| std::env::var(v).ok())),
        };
        if key.is_none() && provider.needs_key() {
            return Err(AnswerEnd::NoKey);
        }
        let http = reqwest::Client::builder()
            .connect_timeout(REPLY_TIMEOUT)
            .read_timeout(REPLY_TIMEOUT)
            .build()
            .map_err(|error| AnswerEnd::Failed(format!("Couldn't set up the connection to {}: {error}", provider.name())))?;
        let url = format!("{}/chat/completions", base.trim_end_matches('/'));
        Ok(Client::Compatible(Compatible { http, provider, url, key, model }))
    }
}

async fn answer(
    client: Client,
    id: u64,
    conversation: Vec<Turn>,
    purpose: Purpose,
    updates: mpsc::Sender<Update>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let send_text = |text: &str| {
        let _ = updates.send(Update::Text { id, text: text.to_string() });
        wake();
    };
    let ended = match &client {
        Client::Anthropic { client, model } => stream_from_anthropic(client, model, &conversation, purpose, send_text).await,
        Client::Compatible(compatible) => compatible.stream(&conversation, purpose, send_text).await,
    };
    let _ = updates.send(Update::Finished { id, end: ended.unwrap_or_else(|end| end) });
    wake();
}

async fn stream_from_anthropic(
    client: &anthropic::Client,
    model: &str,
    conversation: &[Turn],
    purpose: Purpose,
    mut on_text: impl FnMut(&str),
) -> Result<AnswerEnd, AnswerEnd> {
    let messages: Vec<MessageParam> = conversation
        .iter()
        .map(|turn| match turn.speaker {
            Speaker::You => MessageParam::user(turn.text.clone()),
            Speaker::Assistant => MessageParam::assistant(turn.text.clone()),
        })
        .collect();
    let params = MessageCreateParams::new(model, messages, purpose.max_tokens())
        .system(purpose.system_prompt())
        .thinking(ThinkingConfigDisabled::new())
        .output_config(OutputConfig::new().effort(EffortLevel::Low));
    let mut stream = client.messages().create_stream(params).accumulate().await.map_err(|e| describe_call_error(e, model))?;
    while let Some(event) = stream.try_next().await.map_err(|e| describe_stream_error(e, model))? {
        if let Some(text) = event.text_delta() {
            on_text(text);
        }
    }
    let message = stream.final_message().await.map_err(|e| describe_stream_error(e, model))?;
    Ok(match message.stop_reason {
        Some(StopReason::Refusal) => AnswerEnd::Declined,
        Some(StopReason::MaxTokens) => AnswerEnd::CutOff,
        _ => AnswerEnd::Complete,
    })
}

impl Compatible {
    /// Streams the reply as server-sent events, each `data:` line a JSON chunk whose
    /// `choices[0].delta.content` holds more text, until `data: [DONE]`.
    async fn stream(&self, conversation: &[Turn], purpose: Purpose, mut on_text: impl FnMut(&str)) -> Result<AnswerEnd, AnswerEnd> {
        let name = self.provider.name();
        let system = json!({ "role": "system", "content": purpose.system_prompt() });
        let messages: Vec<Value> = std::iter::once(system)
            .chain(conversation.iter().map(|turn| json!({ "role": turn.speaker.role(), "content": turn.text })))
            .collect();
        let body = json!({ "model": self.model, "messages": messages, "stream": true });
        let mut request = self.http.post(&self.url).header("content-type", "application/json").body(body.to_string());
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut response = request.send().await.map_err(|error| match error.is_timeout() {
            true => AnswerEnd::Failed(format!("{name} didn't reply in time.")),
            false => AnswerEnd::Failed(format!("Couldn't reach {name}. Check the address and the internet connection.")),
        })?;
        let status = response.status().as_u16();
        if status != 200 {
            let body = response.text().await.unwrap_or_default();
            return Err(describe_http_error(self.provider, &self.model, status, &body));
        }
        let mut end = AnswerEnd::Complete;
        let mut unread: Vec<u8> = Vec::new();
        loop {
            let chunk = response.chunk().await.map_err(|error| match error.is_timeout() {
                true => AnswerEnd::Failed("The answer stopped arriving.".into()),
                false => AnswerEnd::Failed(format!("The connection to {name} dropped.")),
            })?;
            let Some(chunk) = chunk else { return Ok(end) };
            unread.extend_from_slice(&chunk);
            while let Some(newline) = unread.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = unread.drain(..=newline).collect();
                let line = String::from_utf8_lossy(&line);
                let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    return Ok(end);
                }
                let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
                if let Some(message) = event.pointer("/error/message").and_then(Value::as_str) {
                    return Err(AnswerEnd::Failed(format!("{name} said: {message}")));
                }
                let choice = &event["choices"][0];
                if let Some(text) = choice.pointer("/delta/content").and_then(Value::as_str) {
                    on_text(text);
                }
                match choice["finish_reason"].as_str() {
                    Some("length") => end = AnswerEnd::CutOff,
                    Some("content_filter") => end = AnswerEnd::Declined,
                    _ => {}
                }
            }
        }
    }
}

/// A refused request from an OpenAI-compatible API: its status, and its body, which
/// usually holds `{"error": {"message": ...}}`.
fn describe_http_error(provider: Provider, model: &str, status: u16, body: &str) -> AnswerEnd {
    let name = provider.name();
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
        .or_else(|| (!body.trim().is_empty() && body.len() < 300).then(|| body.trim().to_string()));
    let said = message.as_deref().map(|m| format!(" {name} said: {m}")).unwrap_or_default();
    AnswerEnd::Failed(match status {
        401 | 403 => format!("The {name} API key was refused.{said}"),
        429 => format!("Too many requests for now; try again shortly.{said}"),
        500.. => format!("{name}'s servers are busy; try again.{said}"),
        404 => message.unwrap_or_else(|| format!("{name} has no model called {model}.")),
        _ => message.unwrap_or_else(|| format!("{name} refused the request ({status}).")),
    })
}

/// Today's date as "Friday 18 December 2026".
fn today() -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ];
    let now = unsafe { GetLocalTime() };
    let day = DAYS.get(usize::from(now.wDayOfWeek)).copied().unwrap_or("");
    let month = MONTHS.get(usize::from(now.wMonth).wrapping_sub(1)).copied().unwrap_or("");
    format!("{day} {} {month} {}", now.wDay, now.wYear)
}

fn describe_call_error(error: CallError, model: &str) -> AnswerEnd {
    match error {
        CallError::Request(RequestError::MissingCredentials { .. }) => AnswerEnd::NoKey,
        CallError::Api(error) => describe_api_error(error.kind(), error.status().as_u16(), error.message(), model),
        CallError::Timeout(_) => AnswerEnd::Failed("Anthropic didn't reply in time.".into()),
        CallError::Connection(_) => AnswerEnd::Failed("Couldn't reach Anthropic. Check the internet connection.".into()),
        other => AnswerEnd::Failed(format!("The request failed: {other}")),
    }
}

fn describe_stream_error(error: StreamError, model: &str) -> AnswerEnd {
    match error {
        StreamError::Event(error) => describe_api_error(error.kind(), 0, error.message(), model),
        StreamError::Timeout(_) => AnswerEnd::Failed("The answer stopped arriving.".into()),
        StreamError::Connection(_) => AnswerEnd::Failed("The connection to Anthropic dropped.".into()),
        other => AnswerEnd::Failed(format!("The answer couldn't be read: {other}")),
    }
}

/// `status` is the HTTP status, or 0 for an error that arrived inside the stream.
fn describe_api_error(kind: ApiErrorKind, status: u16, message: Option<&str>, model: &str) -> AnswerEnd {
    let anthropic_said = message.map(|m| format!(" Anthropic said: {m}")).unwrap_or_default();
    AnswerEnd::Failed(match kind {
        ApiErrorKind::Authentication => format!("The Anthropic API key was refused.{anthropic_said}"),
        ApiErrorKind::PermissionDenied => format!("This API key may not use {model}.{anthropic_said}"),
        ApiErrorKind::RateLimit => format!("Too many requests for now; try again shortly.{anthropic_said}"),
        ApiErrorKind::InternalServerError => format!("Anthropic's servers had a problem; try again.{anthropic_said}"),
        _ if status >= 500 => format!("Anthropic's servers are busy; try again.{anthropic_said}"),
        // Billing and other refused requests: Anthropic's own message says what to do.
        _ => message.map(str::to_string).unwrap_or_else(|| format!("Anthropic refused the request ({kind:?}).")),
    })
}

#[cfg(test)]
mod tests {
    use super::looks_like_question;

    #[test]
    fn questions_are_recognised() {
        assert!(looks_like_question("how tall is everest"));
        assert!(looks_like_question("What's 15% of 80"));
        assert!(looks_like_question("convert 5 miles to km"));
        assert!(looks_like_question("capital of peru?"));
        assert!(looks_like_question("  why is the sky blue  "));
    }

    #[test]
    fn searches_are_not_questions() {
        assert!(!looks_like_question("calc"));
        assert!(!looks_like_question("sample"));
        assert!(!looks_like_question("how"));
        assert!(!looks_like_question("what"));
        assert!(!looks_like_question("?"));
        assert!(!looks_like_question("visual studio code"));
        assert!(!looks_like_question(""));
    }
}
