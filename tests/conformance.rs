//! Runs the conformance scenarios of the nice-protocol commit named in `SPEC_COMMIT`
//! against the reference intake, downloading them on first use.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nice_intake::{
    Capability, Config, Conversation, ConversationKind, Event, Judge, Message, Output, Time, Timers,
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
    events: Vec<ScenarioEvent>,
    #[serde(default)]
    judgements: VecDeque<Stub>,
    expect: Vec<Expected>,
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
    #[serde(default)]
    handled: Vec<String>,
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
    notification: Option<String>,
}

struct Stubs {
    remaining: VecDeque<Stub>,
    errors: Vec<String>,
}

impl Stubs {
    fn answer(&mut self, judgement: &str, yes: &str) -> Option<bool> {
        match self.remaining.pop_front() {
            Some(stub) if stub.judgement == judgement => {
                (stub.answer != "fail").then(|| stub.answer == yes)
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
    fn addressed(&mut self, _: &Message, _: &[Message]) -> Option<bool> {
        self.answer("addressed", "addressed")
    }
    fn complete(&mut self, _: &[Message]) -> Option<bool> {
        self.answer("complete", "complete")
    }
    fn is_loop(&mut self, _: &[Message]) -> Option<bool> {
        self.answer("loop", "loop")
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
        "reaction" => Event::Reaction,
        "agent_done" => Event::AgentDone { handled: e.handled },
        other => panic!("unknown event type {other}"),
    }
}

fn describe(at: Time, output: &Output) -> String {
    let ids = |turn: &[Message]| {
        turn.iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match output {
        Output::Wait => format!("{at} wait"),
        Output::Ignore => format!("{at} ignore"),
        Output::Dispatch(turn) => format!("{at} dispatch [{}]", ids(turn)),
        Output::Prompt(turn) => format!("{at} prompt [{}]", ids(turn)),
        Output::Notification(id) => format!("{at} notification {id}"),
    }
}

fn describe_expected(e: &Expected) -> String {
    match (&e.decision, &e.notification) {
        (Some(decision), _) => match &e.turn {
            Some(turn) => format!("{} {decision} [{}]", e.at, turn.join(", ")),
            None => format!("{} {decision}", e.at),
        },
        (None, Some(id)) => format!("{} notification {id}", e.at),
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
        timers: Timers {
            typing_expiry: scenario.timers.typing_expiry.unwrap_or(Time::MAX / 2),
            quiet_window: quiet_window
                .ok_or("the scenario lacks the quiet window its capabilities call for")?,
            incomplete_turn_timeout: scenario.timers.incomplete_turn_timeout,
            hard_cap: scenario.timers.hard_cap,
        },
        capabilities,
        backstop: scenario.backstop,
    });
    let mut stubs = Stubs {
        remaining: scenario.judgements,
        errors: Vec::new(),
    };
    let mut actual = Vec::new();

    // An event at exactly a lapse time is processed before the lapse.
    for e in scenario.events {
        let at = e.at;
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
    while let Some(deadline) = conversation.next_deadline() {
        actual.extend(
            conversation
                .tick(deadline, &mut stubs)
                .iter()
                .map(|o| describe(deadline, o)),
        );
    }

    let expected: Vec<_> = scenario.expect.iter().map(describe_expected).collect();
    let mut errors = stubs.errors;
    if actual != expected {
        errors.push(format!(
            "expected:\n    {}\n  actual:\n    {}",
            expected.join("\n    "),
            actual.join("\n    ")
        ));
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

fn scenario_dir() -> PathBuf {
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
        let scenario: Scenario = serde_yaml_ng::from_str(&fs::read_to_string(path).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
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
