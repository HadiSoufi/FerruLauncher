//! Answers from Claude Haiku 5.5: short ones to questions typed into the search box, and
//! replies in a chat that continues from one. A worker thread with its own async runtime
//! streams each reply from the Anthropic API; asking again stops the reply still arriving.

use crate::api_key;
use anthropic::{
    ApiErrorKind, CallError, Client, ClientBuilder, StreamError,
    error::RequestError,
    types::messages::{
        EffortLevel, MessageCreateParams, MessageParam, Model, OutputConfig, StopReason, ThinkingConfigDisabled,
    },
};
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// The model that answers, as the launcher names it to the user.
pub const MODEL_NAME: &str = "Claude Haiku 5.5";

/// Room for a few paragraphs; the card scrolls past its height.
const MAX_ANSWER_TOKENS: i64 = 2048;
/// Room for a longer reply in a chat.
const MAX_CHAT_REPLY_TOKENS: i64 = 4096;

/// Time allowed for each attempt to get the reply's headers.
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);

/// Words that start a question. A query starting with one of them, followed by at least
/// one more word, is asked automatically.
const QUESTION_WORDS: &[&str] = &[
    "what", "what's", "whats", "how", "how's", "why", "who", "who's", "whom", "whose", "when", "where", "which", "is",
    "are", "was", "were", "can", "could", "should", "would", "will", "do", "does", "did", "define", "explain",
    "convert", "translate", "calculate",
];

/// Whether the query reads as a question to Claude rather than a search for an app or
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
    /// Claude declined to answer (stop reason `refusal`).
    Declined,
    /// No credential: no saved key, no ANTHROPIC_API_KEY, no `ant auth login` sign-in.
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
    Claude,
}

/// One message of a conversation.
#[derive(Clone, Debug)]
pub struct Turn {
    pub speaker: Speaker,
    pub text: String,
}

/// What the reply is for, which sets how Claude is asked to write it.
#[derive(Clone, Copy)]
enum Purpose {
    /// The card by the search box: the answer first, in a few sentences.
    Card,
    /// A chat: as long as the question needs.
    Chat,
}

enum Job {
    /// Replies to the last of `conversation`, which ends with a message from you.
    Ask { id: u64, conversation: Vec<Turn>, purpose: Purpose },
    /// Stops the answer in progress, if any.
    Stop,
    /// The saved key was changed or removed: the next question builds a new client.
    KeyChanged,
}

pub struct Answers {
    jobs: tokio::sync::mpsc::UnboundedSender<Job>,
    pub updates: mpsc::Receiver<Update>,
    last_id: u64,
}

impl Answers {
    /// Starts the worker. `wake` is called whenever an update is waiting. In test mode
    /// answers come only from a local stand-in for the API (see `make_client`).
    pub fn spawn(test_mode: bool, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (job_tx, job_rx) = tokio::sync::mpsc::unbounded_channel();
        let (update_tx, update_rx) = mpsc::channel();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let _ = std::thread::Builder::new().name("answers".into()).spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            runtime.block_on(run_worker(job_rx, update_tx, wake, test_mode));
        });
        Self { jobs: job_tx, updates: update_rx, last_id: 0 }
    }

    /// Asks `question` for the card, stopping any reply still arriving; returns the id
    /// its updates carry.
    pub fn ask(&mut self, question: &str) -> u64 {
        let conversation = vec![Turn { speaker: Speaker::You, text: question.to_string() }];
        self.send(conversation, Purpose::Card)
    }

    /// Asks for Claude's reply to a chat that ends with a message from you.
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

    pub fn key_changed(&self) {
        let _ = self.jobs.send(Job::KeyChanged);
    }
}

async fn run_worker(
    mut jobs: tokio::sync::mpsc::UnboundedReceiver<Job>,
    updates: mpsc::Sender<Update>,
    wake: Arc<dyn Fn() + Send + Sync>,
    test_mode: bool,
) {
    // Kept between questions so the connection to the API is reused.
    let mut client: Option<Client> = None;
    let mut in_progress: Option<tokio::task::JoinHandle<()>> = None;
    while let Some(job) = jobs.recv().await {
        if let Some(task) = in_progress.take() {
            task.abort();
        }
        match job {
            Job::Stop => {}
            Job::KeyChanged => client = None,
            Job::Ask { id, conversation, purpose } => {
                let ready = match &client {
                    Some(c) => Ok(c.clone()),
                    None => make_client(test_mode),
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

/// The client for the saved key; without one, the SDK's own lookup (ANTHROPIC_API_KEY,
/// then an `ant auth login` sign-in). Test mode talks only to a stand-in at a local
/// ANTHROPIC_BASE_URL, never to Anthropic, and never reads the saved key.
fn make_client(test_mode: bool) -> Result<Client, AnswerEnd> {
    let builder = if test_mode {
        // Test mode's key store is in memory, starting from LAUNCHER_TEST_API_KEY; it never
        // falls back to the user's own credentials, and only talks to a local stand-in.
        let Some(key) = api_key::read() else { return Err(AnswerEnd::NoKey) };
        match std::env::var("ANTHROPIC_BASE_URL") {
            Ok(url) if url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") => {
                Client::builder().base_url(url).api_key(key)
            }
            _ => {
                return Err(AnswerEnd::Failed(
                    "Test mode answers only from a local stand-in for the API, at ANTHROPIC_BASE_URL.".into(),
                ));
            }
        }
    } else {
        match api_key::read() {
            Some(key) => Client::builder().api_key(key),
            None => ClientBuilder::from_env(),
        }
    };
    builder
        .timeout(REPLY_TIMEOUT)
        .max_retries(1)
        .build()
        .map_err(|error| AnswerEnd::Failed(format!("Couldn't set up the connection to Anthropic: {error}")))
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
    let end = stream_answer(&client, &conversation, purpose, send_text).await.unwrap_or_else(|end| end);
    let _ = updates.send(Update::Finished { id, end });
    wake();
}

async fn stream_answer(
    client: &Client,
    conversation: &[Turn],
    purpose: Purpose,
    mut on_text: impl FnMut(&str),
) -> Result<AnswerEnd, AnswerEnd> {
    let messages: Vec<MessageParam> = conversation
        .iter()
        .map(|turn| match turn.speaker {
            Speaker::You => MessageParam::user(turn.text.clone()),
            Speaker::Claude => MessageParam::assistant(turn.text.clone()),
        })
        .collect();
    let max_tokens = match purpose {
        Purpose::Card => MAX_ANSWER_TOKENS,
        Purpose::Chat => MAX_CHAT_REPLY_TOKENS,
    };
    let params = MessageCreateParams::new(Model::ClaudeHaiku5_5, messages, max_tokens)
        .system(system_prompt(purpose))
        .thinking(ThinkingConfigDisabled::new())
        .output_config(OutputConfig::new().effort(EffortLevel::Low));
    let mut stream = client.messages().create_stream(params).accumulate().await.map_err(describe_call_error)?;
    while let Some(event) = stream.try_next().await.map_err(describe_stream_error)? {
        if let Some(text) = event.text_delta() {
            on_text(text);
        }
    }
    let message = stream.final_message().await.map_err(describe_stream_error)?;
    Ok(match message.stop_reason {
        Some(StopReason::Refusal) => AnswerEnd::Declined,
        Some(StopReason::MaxTokens) => AnswerEnd::CutOff,
        _ => AnswerEnd::Complete,
    })
}

fn system_prompt(purpose: Purpose) -> String {
    let task = match purpose {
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

fn describe_call_error(error: CallError) -> AnswerEnd {
    match error {
        CallError::Request(RequestError::MissingCredentials { .. }) => AnswerEnd::NoKey,
        CallError::Api(error) => describe_api_error(error.kind(), error.status().as_u16(), error.message()),
        CallError::Timeout(_) => AnswerEnd::Failed("Anthropic didn't reply in time.".into()),
        CallError::Connection(_) => AnswerEnd::Failed("Couldn't reach Anthropic. Check the internet connection.".into()),
        other => AnswerEnd::Failed(format!("The request failed: {other}")),
    }
}

fn describe_stream_error(error: StreamError) -> AnswerEnd {
    match error {
        StreamError::Event(error) => describe_api_error(error.kind(), 0, error.message()),
        StreamError::Timeout(_) => AnswerEnd::Failed("The answer stopped arriving.".into()),
        StreamError::Connection(_) => AnswerEnd::Failed("The connection to Anthropic dropped.".into()),
        other => AnswerEnd::Failed(format!("The answer couldn't be read: {other}")),
    }
}

/// `status` is the HTTP status, or 0 for an error that arrived inside the stream.
fn describe_api_error(kind: ApiErrorKind, status: u16, message: Option<&str>) -> AnswerEnd {
    let anthropic_said = message.map(|m| format!(" Anthropic said: {m}")).unwrap_or_default();
    AnswerEnd::Failed(match kind {
        ApiErrorKind::Authentication => format!("The Anthropic API key was refused.{anthropic_said}"),
        ApiErrorKind::PermissionDenied => format!("This API key may not use {MODEL_NAME}.{anthropic_said}"),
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
