//! Runs the conformance scenarios of the nice-protocol commit named in `SPEC_COMMIT`
//! against the reference intake, downloading them on first use.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nice_intake::{
    Addressed, Backfilled, Capability, Config, Conversation, ConversationKind, Effect, Event,
    Judge, Message, Notification, Output, Reason, Recipient, Response, Time, Timers,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Scenario {
    id: String,
    conversation: String,
    #[serde(rename = "self")]
    self_id: String,
    participants: Vec<Participant>,
    capabilities: Vec<String>,
    timers: ScenarioTimers,
    backstop: Option<u32>,
    history_limit: Option<usize>,
    events: Vec<ScenarioEvent>,
    #[serde(default)]
    judgements: VecDeque<Stub>,
    expect: Vec<Expected>,
}

#[derive(Deserialize)]
struct Extensions {
    #[serde(default)]
    extensions: Vec<String>,
}

#[derive(Deserialize)]
struct Participant {
    id: String,
    kind: Option<String>,
}

#[derive(Deserialize)]
struct ScenarioTimers {
    typing_expiry: Option<Time>,
    quiet_window: Option<Time>,
    extended_quiet_window: Option<Time>,
    incomplete_turn_timeout: Time,
    hard_cap: Time,
    acknowledgement_timeout: Option<Time>,
    rescan_interval: Option<Time>,
}

#[derive(Deserialize)]
struct ScenarioEvent {
    at: Time,
    r#type: String,
    id: Option<String>,
    sender: Option<String>,
    text: Option<String>,
    mentions: Option<Vec<String>>,
    reply_to: Option<String>,
    target: Option<String>,
    agent: Option<String>,
    messages: Option<Vec<BackfillMessage>>,
}

#[derive(Deserialize)]
struct BackfillMessage {
    id: String,
    sender: String,
    sent: i64,
    text: Option<String>,
    mentions: Option<Vec<String>>,
    reply_to: Option<String>,
}

#[derive(Deserialize)]
struct Stub {
    judgement: String,
    answer: String,
}

#[derive(Deserialize)]
struct Expected {
    at: Time,
    decision: Option<String>,
    turn: Option<Vec<String>>,
    effect: Option<String>,
    response: Option<String>,
    history: Option<Vec<String>>,
    reason: Option<String>,
    recipient: Option<String>,
    notification: Option<String>,
    target: Option<String>,
    by: Option<String>,
    request: Option<String>,
}

struct Stubs {
    remaining: VecDeque<Stub>,
    errors: Vec<String>,
}

impl Stubs {
    fn answer(&mut self, judgement: &str, yes: &str) -> Option<bool> {
        self.next(judgement).map(|answer| answer == yes)
    }

    /// The stubbed answer to `judgement`, or `None` if it is stubbed to fail.
    fn next(&mut self, judgement: &str) -> Option<String> {
        match self.remaining.pop_front() {
            Some(stub) if stub.judgement == judgement => {
                (stub.answer != "fail").then_some(stub.answer)
            }
            Some(stub) => {
                self.errors.push(format!(
                    "asked {judgement}, but the next stub is {}",
                    stub.judgement
                ));
                None
            }
            None => {
                self.errors
                    .push(format!("asked {judgement} with no stub left"));
                None
            }
        }
    }
}

impl Judge for Stubs {
    fn addressed(&mut self, _: &Message, _: &[Message]) -> Option<Addressed> {
        self.next("addressed").map(|answer| match answer.as_str() {
            "addressed" => Addressed::Yes,
            "not_addressed" => Addressed::No,
            "unclear" => Addressed::Unclear,
            other => panic!("unknown addressed answer {other}"),
        })
    }
    fn complete(&mut self, _: &[Message]) -> Option<bool> {
        self.answer("complete", "complete")
    }
    fn is_loop(&mut self, _: &[Message]) -> Option<bool> {
        self.answer("loop", "loop")
    }
    // Scenarios stub the response judgement only where it matters. Unstubbed, it answers full.
    fn response(&mut self, _: &[Message]) -> Option<Response> {
        let stubbed = |stub: &Stub| stub.judgement == "response";
        if !self.remaining.front().is_some_and(stubbed) {
            return Some(Response::Full);
        }
        self.next("response").map(|answer| match answer.as_str() {
            "full" => Response::Full,
            "minimal" => Response::Minimal,
            other => panic!("unknown response {other}"),
        })
    }
    fn effect(&mut self, _: &[Message], _: &[Message]) -> Option<Effect> {
        self.next("effect").map(|answer| match answer.as_str() {
            "separate" => Effect::Separate,
            "change" => Effect::Change,
            "cancel" => Effect::Cancel,
            other => panic!("unknown effect {other}"),
        })
    }
}

fn capability(name: &str) -> Capability {
    match name {
        "typing" => Capability::Typing,
        "mentions" => Capability::Mentions,
        "replies" => Capability::Replies,
        "threads" => Capability::Threads,
        "edits" => Capability::Edits,
        "reactions" => Capability::Reactions,
        "participant_kind" => Capability::ParticipantKind,
        "backfill" => Capability::Backfill,
        other => panic!("unknown capability {other}"),
    }
}

fn event(e: ScenarioEvent) -> Event {
    let sender = e.sender.unwrap_or_default();
    match e.r#type.as_str() {
        "message" => Event::Message(Message {
            id: e.id.expect("a message has an id"),
            sender,
            text: e.text,
            mentions: e.mentions.unwrap_or_default(),
            reply_to: e.reply_to,
        }),
        "typing_start" => Event::TypingStart { sender },
        "typing_stop" => Event::TypingStop { sender },
        "edit" => Event::Edit {
            sender,
            target: e.target.expect("an edit has a target"),
            text: e.text,
            mentions: e.mentions,
        },
        "delete" => Event::Delete {
            target: e.target.expect("a delete has a target"),
        },
        "reaction" => Event::Reaction { sender },
        "agent_done" => Event::AgentDone,
        "default_agent" => Event::DefaultAgent { agent: e.agent },
        "backfill" => Event::Backfill {
            messages: e
                .messages
                .expect("a backfill has messages")
                .into_iter()
                .map(|m| Backfilled {
                    message: Message {
                        id: m.id,
                        sender: m.sender,
                        text: m.text,
                        mentions: m.mentions.unwrap_or_default(),
                        reply_to: m.reply_to,
                    },
                    sent: m.sent,
                })
                .collect(),
        },
        other => panic!("unknown event type {other}"),
    }
}

/// The output as the scenario would list it, and the ids of the history it carries.
fn describe(at: Time, output: &Output) -> (String, Vec<String>) {
    let ids = |turn: &[Message]| {
        turn.iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mid_work = |effect: &Option<Effect>| match effect {
        None => "",
        Some(Effect::Separate) => " separate",
        Some(Effect::Change) => " change",
        Some(Effect::Cancel) => " cancel",
    };
    let doubt = |recipient: &Option<Recipient>| match recipient {
        None => "",
        Some(Recipient::Presumed) => " recipient presumed",
        Some(Recipient::Unknown) => " recipient unknown",
    };
    let text = match output {
        Output::Wait => format!("{at} wait"),
        Output::Ignore { reason: None } => format!("{at} ignore"),
        Output::Ignore {
            reason: Some(Reason::Loop),
        } => format!("{at} ignore reason loop"),
        Output::Dispatch {
            turn,
            effect,
            response,
            recipient,
            ..
        } => {
            let minimal = match response {
                Response::Minimal => " minimal",
                Response::Full => "",
            };
            format!(
                "{at} dispatch [{}]{}{minimal}{}",
                ids(turn),
                mid_work(effect),
                doubt(recipient)
            )
        }
        Output::Prompt {
            turn,
            effect,
            recipient,
            ..
        } => {
            format!(
                "{at} prompt [{}]{}{}",
                ids(turn),
                mid_work(effect),
                doubt(recipient)
            )
        }
        Output::Notification(Notification::Edit(id)) => format!("{at} notification edit {id}"),
        Output::Notification(Notification::Delete(id)) => format!("{at} notification delete {id}"),
        Output::Notification(Notification::Claimed { target, by }) => {
            format!("{at} notification claimed {target} by {by}")
        }
        Output::Notification(Notification::Acknowledge) => format!("{at} notification acknowledge"),
        Output::Rescan => format!("{at} request rescan"),
    };
    let history = match output {
        Output::Dispatch { history, .. } | Output::Prompt { history, .. } => {
            history.iter().map(|m| m.id.clone()).collect()
        }
        _ => Vec::new(),
    };
    (text, history)
}

fn describe_expected(e: &Expected) -> String {
    if let Some(request) = &e.request {
        return format!("{} request {request}", e.at);
    }
    match (&e.decision, &e.notification) {
        (Some(decision), _) => match &e.turn {
            Some(turn) => {
                let effect = e.effect.iter().map(|effect| format!(" {effect}"));
                let minimal = e.response.iter().filter(|r| *r == "minimal");
                let recipient = e.recipient.iter().map(|r| format!(" recipient {r}"));
                format!(
                    "{} {decision} [{}]{}{}{}",
                    e.at,
                    turn.join(", "),
                    effect.collect::<String>(),
                    minimal.map(|_| " minimal").collect::<String>(),
                    recipient.collect::<String>()
                )
            }
            None => {
                let reason = e.reason.iter().map(|r| format!(" reason {r}"));
                format!("{} {decision}{}", e.at, reason.collect::<String>())
            }
        },
        (None, Some(kind)) => {
            let target = e.target.iter().map(|target| format!(" {target}"));
            let by = e.by.iter().map(|by| format!(" by {by}"));
            format!(
                "{} notification {kind}{}{}",
                e.at,
                target.collect::<String>(),
                by.collect::<String>()
            )
        }
        (None, None) => panic!("expected output with neither decision nor notification"),
    }
}

fn run(scenario: Scenario) -> Result<(), String> {
    let capabilities: std::collections::HashSet<_> = scenario
        .capabilities
        .iter()
        .map(|c| capability(c))
        .collect();
    let quiet_window = if capabilities.contains(&Capability::Typing) {
        scenario.timers.quiet_window
    } else {
        scenario.timers.extended_quiet_window
    };
    let mut conversation = Conversation::new(Config {
        kind: if scenario.conversation == "direct" {
            ConversationKind::Direct
        } else {
            ConversationKind::Group
        },
        self_id: scenario.self_id,
        agents: scenario
            .participants
            .into_iter()
            .filter(|p| p.kind.as_deref() == Some("agent"))
            .map(|p| p.id)
            .collect(),
        known_as: None,
        timers: Timers {
            typing_expiry: scenario.timers.typing_expiry.unwrap_or(Time::MAX / 2),
            quiet_window: quiet_window
                .ok_or("the scenario lacks the quiet window its capabilities call for")?,
            incomplete_turn_timeout: scenario.timers.incomplete_turn_timeout,
            hard_cap: scenario.timers.hard_cap,
            acknowledgement_timeout: scenario.timers.acknowledgement_timeout,
            rescan_interval: scenario.timers.rescan_interval,
        },
        capabilities,
        backstop: scenario.backstop,
        history_limit: scenario.history_limit.unwrap_or(50),
    });
    let mut stubs = Stubs {
        remaining: scenario.judgements,
        errors: Vec::new(),
    };
    // The intake starts at 0.
    let mut actual: Vec<_> = conversation
        .start(0, None)
        .iter()
        .map(|o| describe(0, o))
        .collect();
    let mut last = 0;

    // An event at exactly a lapse time is processed before the lapse.
    for e in scenario.events {
        let at = e.at;
        last = at;
        while let Some(deadline) = conversation.next_deadline().filter(|&d| d < at) {
            actual.extend(
                conversation
                    .tick(deadline, &mut stubs)
                    .iter()
                    .map(|o| describe(deadline, o)),
            );
        }
        actual.extend(
            conversation
                .handle(event(e), at, &mut stubs)
                .iter()
                .map(|o| describe(at, o)),
        );
    }
    // The rescan interval does not keep a scenario running.
    while let Some(deadline) = conversation.next_deadline().filter(|&d| {
        d <= last || !(conversation.idle() && Some(d) == conversation.rescan_deadline())
    }) {
        actual.extend(
            conversation
                .tick(deadline, &mut stubs)
                .iter()
                .map(|o| describe(deadline, o)),
        );
    }

    let expected: Vec<_> = scenario.expect.iter().map(describe_expected).collect();
    let described: Vec<_> = actual.iter().map(|(text, _)| text.clone()).collect();
    let mut errors = stubs.errors;
    if described != expected {
        errors.push(format!(
            "expected:\n    {}\n  actual:\n    {}",
            expected.join("\n    "),
            described.join("\n    ")
        ));
    } else {
        // A history is only checked where the scenario lists one.
        for ((text, history), e) in actual.iter().zip(&scenario.expect) {
            if let Some(wanted) = &e.history
                && wanted != history
            {
                errors.push(format!(
                    "{text}: expected history [{}], actual [{}]",
                    wanted.join(", "),
                    history.join(", ")
                ));
            }
        }
    }
    if !stubs.remaining.is_empty() {
        errors.push(format!(
            "{} stubbed answers were never asked for",
            stubs.remaining.len()
        ));
    }
    if conversation.has_open_turn() {
        errors.push("a turn is still open at the end".to_owned());
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n  "))
    }
}

/// `NICE_SCENARIOS` points the run at a local checkout's `conformance/scenarios` instead.
fn scenario_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("NICE_SCENARIOS") {
        return dir.into();
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let commit = fs::read_to_string(root.join("SPEC_COMMIT")).unwrap();
    let dir = root
        .join("target/spec")
        .join(commit.trim())
        .join("conformance/scenarios");
    if !dir.exists() {
        let fetched = Command::new(root.join("scripts/fetch_spec.sh")).status();
        assert!(
            fetched.is_ok_and(|status| status.success()),
            "could not download the scenarios"
        );
    }
    dir
}

#[test]
fn scenarios() {
    let dir = scenario_dir();
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    let mut failures = Vec::new();
    for path in &paths {
        let text = fs::read_to_string(path).unwrap();
        // This intake implements no extensions, so their scenarios do not apply (NICE-EXT-001).
        let header: Extensions =
            serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        if !header.extensions.is_empty() {
            continue;
        }
        let scenario: Scenario =
            serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let id = scenario.id.clone();
        if let Err(error) = run(scenario) {
            failures.push(format!("{id}\n  {error}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} scenarios failed:\n\n{}",
        failures.len(),
        paths.len(),
        failures.join("\n\n")
    );
}
