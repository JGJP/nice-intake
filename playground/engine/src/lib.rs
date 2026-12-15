//! The reference intake behind a plain WebAssembly interface, for one conversation.
//!
//! Text crosses the boundary through one shared buffer: the page writes into
//! `buffer(len)` before a call, and reads `len` bytes at `buffer_ptr()` after a
//! call that returns a length. Fields are separated by U+001F and lists by commas.

use nice_intake::{
    Addressed, Capability, Config, Conversation, ConversationKind, Effect, Event, Judge, Message,
    Notification, Output, Recipient, Response, Time, Timers, Waiting,
};
use std::cell::RefCell;

const SEP: char = '\u{1f}';

#[link(wasm_import_module = "env")]
unsafe extern "C" {
    /// Asks the page for judgement 0 (addressed), 1 (complete), 2 (loop), 3 (effect)
    /// or 4 (response). The first three return 1 for yes and 0 for no, and addressed
    /// may also return 2 for unclear. Effect returns 0 separate, 1 change, 2 cancel.
    /// Response returns 0 full, 1 minimal. Anything else is a failure.
    fn judge(kind: u32, ptr: *const u8, len: usize) -> i32;
}

thread_local! {
    static CONVERSATION: RefCell<Option<Conversation>> = const { RefCell::new(None) };
    static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static SNAPSHOT: RefCell<Option<Conversation>> = const { RefCell::new(None) };
}

struct Page;

fn ask(kind: u32, payload: String) -> Option<bool> {
    match unsafe { judge(kind, payload.as_ptr(), payload.len()) } {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

fn ids(messages: &[Message]) -> String {
    let ids: Vec<&str> = messages.iter().map(|m| m.id.as_str()).collect();
    ids.join(",")
}

impl Judge for Page {
    fn addressed(&mut self, message: &Message, turn: &[Message]) -> Option<Addressed> {
        let payload = format!("{}{SEP}{}", message.id, ids(turn));
        match unsafe { judge(0, payload.as_ptr(), payload.len()) } {
            1 => Some(Addressed::Yes),
            0 => Some(Addressed::No),
            2 => Some(Addressed::Unclear),
            _ => None,
        }
    }
    fn complete(&mut self, turn: &[Message]) -> Option<bool> {
        ask(1, ids(turn))
    }
    fn is_loop(&mut self, turn: &[Message]) -> Option<bool> {
        ask(2, ids(turn))
    }
    fn effect(&mut self, turn: &[Message], work: &[Message]) -> Option<Effect> {
        let payload = format!("{}{SEP}{}", ids(turn), ids(work));
        match unsafe { judge(3, payload.as_ptr(), payload.len()) } {
            0 => Some(Effect::Separate),
            1 => Some(Effect::Change),
            2 => Some(Effect::Cancel),
            _ => None,
        }
    }
    fn response(&mut self, turn: &[Message]) -> Option<Response> {
        let payload = ids(turn);
        match unsafe { judge(4, payload.as_ptr(), payload.len()) } {
            0 => Some(Response::Full),
            1 => Some(Response::Minimal),
            _ => None,
        }
    }
}

fn list(text: &str) -> Vec<String> {
    text.split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn input(len: usize) -> String {
    BUFFER.with_borrow(|b| String::from_utf8_lossy(&b[..len]).into_owned())
}

fn output(text: String) -> usize {
    BUFFER.with_borrow_mut(|b| {
        *b = text.into_bytes();
        b.len()
    })
}

fn name(effect: &Option<Effect>) -> &'static str {
    match effect {
        None => "",
        Some(Effect::Separate) => "separate",
        Some(Effect::Change) => "change",
        Some(Effect::Cancel) => "cancel",
    }
}

fn doubt(recipient: &Option<Recipient>) -> &'static str {
    match recipient {
        None => "",
        Some(Recipient::Presumed) => "presumed",
        Some(Recipient::Unknown) => "unknown",
    }
}

/// Runs a call and encodes its outputs one per line: `wait`, `ignore`,
/// `dispatch` or `prompt` with turn ids, effect, response, history ids and
/// recipient, and `notification` with its kind, the message id it is about and,
/// for `claimed`, the agent that took it.
fn run(f: impl FnOnce(&mut Conversation) -> Vec<Output>) -> usize {
    let outputs = CONVERSATION.with_borrow_mut(|c| c.as_mut().map(f).unwrap_or_default());
    let lines: Vec<String> = outputs
        .iter()
        .map(|o| match o {
            Output::Wait => "wait".to_owned(),
            Output::Ignore { .. } => "ignore".to_owned(),
            Output::Dispatch {
                turn,
                effect,
                response,
                recipient,
                history,
            } => {
                let response = match response {
                    Response::Full => "full",
                    Response::Minimal => "minimal",
                };
                format!(
                    "dispatch{SEP}{}{SEP}{}{SEP}{response}{SEP}{}{SEP}{}",
                    ids(turn),
                    name(effect),
                    ids(history),
                    doubt(recipient)
                )
            }
            Output::Prompt {
                turn,
                effect,
                recipient,
                history,
            } => format!(
                "prompt{SEP}{}{SEP}{}{SEP}{SEP}{}{SEP}{}",
                ids(turn),
                name(effect),
                ids(history),
                doubt(recipient)
            ),
            Output::Notification(Notification::Edit(id)) => {
                format!("notification{SEP}edit{SEP}{id}")
            }
            Output::Notification(Notification::Delete(id)) => {
                format!("notification{SEP}delete{SEP}{id}")
            }
            Output::Notification(Notification::Claimed { target, by }) => {
                format!("notification{SEP}claimed{SEP}{target}{SEP}{by}")
            }
            Output::Notification(Notification::Acknowledge) => {
                format!("notification{SEP}acknowledge")
            }
            Output::Rescan => "rescan".to_owned(),
        })
        .collect();
    output(lines.join("\n"))
}

fn parse_event(text: &str) -> Event {
    let fields: Vec<&str> = text.split(SEP).collect();
    let field = |i: usize| fields.get(i).copied().unwrap_or("").to_owned();
    match field(0).as_str() {
        "message" => Event::Message(Message {
            id: field(1),
            sender: field(2),
            text: None,
            mentions: list(&field(3)),
            reply_to: Some(field(4)).filter(|id| !id.is_empty()),
        }),
        "typing_start" => Event::TypingStart { sender: field(1) },
        "typing_stop" => Event::TypingStop { sender: field(1) },
        "edit" => Event::Edit {
            sender: field(1),
            target: field(2),
            text: None,
            mentions: Some(list(&field(3))),
        },
        "delete" => Event::Delete { target: field(1) },
        "agent_done" => Event::AgentDone,
        "default_agent" => Event::DefaultAgent {
            agent: Some(field(1)).filter(|id| !id.is_empty()),
        },
        _ => Event::Reaction { sender: field(1) },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn buffer(len: usize) -> *mut u8 {
    BUFFER.with_borrow_mut(|b| {
        b.resize(len, 0);
        b.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn buffer_ptr() -> *const u8 {
    BUFFER.with_borrow(|b| b.as_ptr())
}

/// Starts a new conversation from `key=value` lines, with times in milliseconds.
#[unsafe(no_mangle)]
pub extern "C" fn reset(len: usize) {
    let text = input(len);
    let get = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or("")
    };
    let ms = |key: &str| get(key).parse::<Time>().unwrap_or(0);
    let capabilities = list(get("capabilities"))
        .iter()
        .filter_map(|name| match name.as_str() {
            "typing" => Some(Capability::Typing),
            "mentions" => Some(Capability::Mentions),
            "replies" => Some(Capability::Replies),
            "threads" => Some(Capability::Threads),
            "edits" => Some(Capability::Edits),
            "reactions" => Some(Capability::Reactions),
            "participant_kind" => Some(Capability::ParticipantKind),
            _ => None,
        })
        .collect();
    let config = Config {
        kind: if get("kind") == "direct" {
            ConversationKind::Direct
        } else {
            ConversationKind::Group
        },
        self_id: get("self").to_owned(),
        capabilities,
        agents: list(get("agents")).into_iter().collect(),
        known_as: None,
        timers: Timers {
            typing_expiry: ms("typing_expiry"),
            quiet_window: ms("quiet_window"),
            incomplete_turn_timeout: ms("incomplete_turn_timeout"),
            hard_cap: ms("hard_cap"),
            acknowledgement_timeout: Some(ms("acknowledgement_timeout")).filter(|&t| t > 0),
            // The page offers no backfill.
            rescan_interval: None,
        },
        backstop: get("backstop").parse().ok(),
        history_limit: get("history_limit").parse().unwrap_or(50),
    };
    CONVERSATION.set(Some(Conversation::new(config)));
}

/// Remembers the conversation as it is now, so the page can rehearse a call
/// to learn which judgements it asks and then `restore`.
#[unsafe(no_mangle)]
pub extern "C" fn snapshot() {
    SNAPSHOT.set(CONVERSATION.with_borrow(Clone::clone));
}

#[unsafe(no_mangle)]
pub extern "C" fn restore() {
    CONVERSATION.set(SNAPSHOT.take());
}

#[unsafe(no_mangle)]
pub extern "C" fn handle(len: usize, now: f64) -> usize {
    let event = parse_event(&input(len));
    run(|c| c.handle(event, now as Time, &mut Page))
}

#[unsafe(no_mangle)]
pub extern "C" fn tick(now: f64) -> usize {
    run(|c| c.tick(now as Time, &mut Page))
}

fn read(f: impl FnOnce(&Conversation) -> Option<Time>) -> f64 {
    CONVERSATION
        .with_borrow(|c| c.as_ref().and_then(f))
        .map_or(-1.0, |at| at as f64)
}

/// The next time `tick` has something to do, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn next_deadline() -> f64 {
    read(Conversation::next_deadline)
}

/// When a silent busy agent will be told to acknowledge, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn acknowledge_at() -> f64 {
    read(Conversation::acknowledgement_deadline)
}

/// When the open turn's hard cap lapses, or -1.
#[unsafe(no_mangle)]
pub extern "C" fn hard_cap() -> f64 {
    read(Conversation::hard_cap)
}

/// What the open turn waits on: 0 nothing, 2 the quiet window, 3 typing to end,
/// 4 the incomplete-turn timeout.
#[unsafe(no_mangle)]
pub extern "C" fn waiting() -> u32 {
    CONVERSATION.with_borrow(|c| match c.as_ref().and_then(Conversation::waiting) {
        None => 0,
        Some(Waiting::QuietWindow(_)) => 2,
        Some(Waiting::TypingToEnd) => 3,
        Some(Waiting::IncompleteTurnTimeout(_)) => 4,
    })
}

/// When the timer named by `waiting` lapses, or -1 if it names no timer.
#[unsafe(no_mangle)]
pub extern "C" fn waiting_until() -> f64 {
    read(|c| match c.waiting()? {
        Waiting::QuietWindow(at) | Waiting::IncompleteTurnTimeout(at) => Some(at),
        _ => None,
    })
}
