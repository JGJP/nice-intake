//! Reference intake for the NICE protocol, as one state machine per conversation.
//!
//! The machine owns no clock and no model. The caller passes the time with every
//! call, asks [`Conversation::next_deadline`] when to call [`Conversation::tick`],
//! and supplies the judgements through [`Judge`].

use std::collections::{HashMap, HashSet};

/// Milliseconds on whatever clock the caller uses.
pub type Time = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Capability {
    Typing,
    Mentions,
    Replies,
    Threads,
    Edits,
    Reactions,
    ParticipantKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversationKind {
    Direct,
    Group,
}

#[derive(Clone, Debug)]
pub struct Timers {
    pub typing_expiry: Time,
    /// The quiet window that applies to this conversation: the extended one
    /// when the platform has no typing signal.
    pub quiet_window: Time,
    pub incomplete_turn_timeout: Time,
    pub hard_cap: Time,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub kind: ConversationKind,
    /// This agent's participant id.
    pub self_id: String,
    pub capabilities: HashSet<Capability>,
    /// Participants known to be agents. Only read with `ParticipantKind`.
    pub agents: HashSet<String>,
    pub timers: Timers,
    pub backstop: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: String,
    pub sender: String,
    pub text: Option<String>,
    pub mentions: Vec<String>,
    pub reply_to: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Event {
    Message(Message),
    TypingStart {
        sender: String,
    },
    TypingStop {
        sender: String,
    },
    Edit {
        sender: String,
        target: String,
        text: Option<String>,
        mentions: Option<Vec<String>>,
    },
    Delete {
        target: String,
    },
    Reaction,
    AgentDone {
        handled: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Wait,
    Ignore,
    Dispatch(Vec<Message>),
    Prompt(Vec<Message>),
    /// Id of the message that arrived, or was edited or deleted, while the agent is busy.
    Notification(String),
}

impl PartialEq for Message {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for Message {}

/// The three judgements. `None` means the judgement failed.
pub trait Judge {
    fn addressed(&mut self, message: &Message, turn: &[Message]) -> Option<bool>;
    fn complete(&mut self, turn: &[Message]) -> Option<bool>;
    fn is_loop(&mut self, turn: &[Message]) -> Option<bool>;
}

/// What an open turn is waiting on. For display; not part of the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    AgentDone,
    QuietWindow(Time),
    TypingToEnd,
    IncompleteTurnTimeout(Time),
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// The agent is busy with the previous turn; no timer runs.
    Held,
    Quiet(Time),
    /// The quiet window lapsed while an addressed sender was typing.
    AskWhenTypingEnds,
    Incomplete(Time),
    /// Typing cancelled the incomplete-turn timeout; it restarts when the typing ends.
    IncompleteTyping,
}

#[derive(Clone)]
struct Entry {
    message: Message,
    addressed: bool,
}

#[derive(Clone)]
struct Turn {
    entries: Vec<Entry>,
    phase: Phase,
    hard_cap: Option<Time>,
}

impl Turn {
    fn has_addressed(&self) -> bool {
        self.entries.iter().any(|e| e.addressed)
    }

    fn is_addressed_sender(&self, sender: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.addressed && e.message.sender == sender)
    }

    fn messages(&self) -> Vec<Message> {
        self.entries.iter().map(|e| e.message.clone()).collect()
    }
}

#[derive(Clone)]
struct Busy {
    /// Messages of the turn the agent is busy with, plus those it was notified of.
    known: HashSet<String>,
}

#[derive(Clone)]
pub struct Conversation {
    config: Config,
    turn: Option<Turn>,
    busy: Option<Busy>,
    typing: HashMap<String, Time>,
    own_messages: HashSet<String>,
    agent_caused_handovers: u32,
    loop_suppressed: bool,
}

impl Conversation {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            turn: None,
            busy: None,
            typing: HashMap::new(),
            own_messages: HashSet::new(),
            agent_caused_handovers: 0,
            loop_suppressed: false,
        }
    }

    pub fn has_open_turn(&self) -> bool {
        self.turn.is_some()
    }

    pub fn waiting(&self) -> Option<Waiting> {
        self.turn.as_ref().map(|turn| match turn.phase {
            Phase::Held => Waiting::AgentDone,
            Phase::Quiet(at) => Waiting::QuietWindow(at),
            Phase::AskWhenTypingEnds | Phase::IncompleteTyping => Waiting::TypingToEnd,
            Phase::Incomplete(at) => Waiting::IncompleteTurnTimeout(at),
        })
    }

    /// When the open turn's hard cap lapses.
    pub fn hard_cap(&self) -> Option<Time> {
        self.turn.as_ref().and_then(|turn| turn.hard_cap)
    }

    fn has(&self, capability: Capability) -> bool {
        self.config.capabilities.contains(&capability)
    }

    fn is_agent(&self, participant: &str) -> bool {
        self.has(Capability::ParticipantKind) && self.config.agents.contains(participant)
    }

    /// The earliest time at which [`tick`](Self::tick) has something to do.
    pub fn next_deadline(&self) -> Option<Time> {
        let turn = self.turn.as_ref();
        let phase = turn.and_then(|t| match t.phase {
            Phase::Quiet(at) | Phase::Incomplete(at) => Some(at),
            _ => None,
        });
        let typing = self.typing.values().copied().min();
        [turn.and_then(|t| t.hard_cap), phase, typing]
            .into_iter()
            .flatten()
            .min()
    }

    /// Handles every timer that has lapsed by `now`. Call it at each deadline.
    pub fn tick(&mut self, now: Time, judge: &mut dyn Judge) -> Vec<Output> {
        let mut out = Vec::new();
        while let Some(at) = self.next_deadline().filter(|&at| at <= now) {
            self.lapse(at, judge, &mut out);
        }
        out
    }

    // When several timers lapse at once the hard cap wins, and a typing expiry
    // is seen before the quiet window so the judgement is asked without delay.
    fn lapse(&mut self, at: Time, judge: &mut dyn Judge, out: &mut Vec<Output>) {
        let Some((hard_cap, phase, messages)) = self
            .turn
            .as_ref()
            .map(|t| (t.hard_cap, t.phase, t.messages()))
        else {
            self.typing.retain(|_, expiry| *expiry > at);
            return;
        };
        if hard_cap == Some(at) {
            let complete = judge.complete(&messages) == Some(true);
            self.hand_over(complete, judge, out);
            return;
        }
        if self.typing.values().any(|&expiry| expiry == at) {
            self.typing.retain(|_, expiry| *expiry > at);
            self.typing_ended(at, judge, out);
            return;
        }
        match phase {
            Phase::Quiet(_) if self.addressed_sender_typing() => {
                self.turn.as_mut().unwrap().phase = Phase::AskWhenTypingEnds;
            }
            Phase::Quiet(_) => self.ask_complete(at, judge, out),
            Phase::Incomplete(_) => self.hand_over(false, judge, out),
            _ => unreachable!("only running timers have deadlines"),
        }
    }

    pub fn handle(&mut self, event: Event, now: Time, judge: &mut dyn Judge) -> Vec<Output> {
        let mut out = Vec::new();
        match event {
            Event::Message(message) => self.on_message(message, now, judge, &mut out),
            Event::TypingStart { sender } if self.has(Capability::Typing) => {
                self.typing
                    .insert(sender.clone(), now + self.config.timers.typing_expiry);
                if let Some(turn) = self.turn.as_mut()
                    && matches!(turn.phase, Phase::Incomplete(_))
                    && turn.is_addressed_sender(&sender)
                {
                    turn.phase = Phase::IncompleteTyping;
                }
            }
            Event::TypingStop { sender } if self.has(Capability::Typing) => {
                if self.typing.remove(&sender).is_some() {
                    self.typing_ended(now, judge, &mut out);
                }
            }
            Event::Edit {
                sender,
                target,
                text,
                mentions,
            } if self.has(Capability::Edits) => {
                self.on_edit(&sender, &target, text, mentions, now, &mut out)
            }
            Event::Delete { target } if self.has(Capability::Edits) => {
                self.on_delete(&target, &mut out)
            }
            Event::AgentDone { handled } => self.on_agent_done(&handled, now, &mut out),
            _ => {}
        }
        out
    }

    fn on_message(
        &mut self,
        message: Message,
        now: Time,
        judge: &mut dyn Judge,
        out: &mut Vec<Output>,
    ) {
        if message.sender == self.config.self_id {
            self.own_messages.insert(message.id);
            return;
        }
        self.typing.remove(&message.sender);
        if self.has(Capability::ParticipantKind) && !self.is_agent(&message.sender) {
            self.agent_caused_handovers = 0;
            self.loop_suppressed = false;
        }
        if let Some(busy) = self.busy.as_mut() {
            busy.known.insert(message.id.clone());
            out.push(Output::Notification(message.id.clone()));
        }

        let had_addressed = self.turn.as_ref().is_some_and(Turn::has_addressed);
        let addressed = match self.resolve(&message.mentions, message.reply_to.as_deref()) {
            Some(addressed) => addressed,
            None if had_addressed => false,
            None => {
                let turn = self.turn.as_ref().map(Turn::messages).unwrap_or_default();
                judge.addressed(&message, &turn) == Some(true)
            }
        };

        let held = self.busy.is_some();
        let turn = self.turn.get_or_insert_with(|| Turn {
            entries: Vec::new(),
            phase: Phase::Held,
            hard_cap: None,
        });
        let sender = message.sender.clone();
        turn.entries.push(Entry { message, addressed });
        if !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore);
            return;
        }
        if addressed && !had_addressed {
            out.push(Output::Wait);
            if !held {
                turn.hard_cap = Some(now + self.config.timers.hard_cap);
            }
        }
        if !held && turn.is_addressed_sender(&sender) {
            turn.phase = Phase::Quiet(now + self.config.timers.quiet_window);
        }
    }

    /// Rules 1 to 4 of NICE-ADDR-001. `None` means ambiguous.
    fn resolve(&self, mentions: &[String], reply_to: Option<&str>) -> Option<bool> {
        if self.config.kind == ConversationKind::Direct {
            return Some(true);
        }
        let mentions = if self.has(Capability::Mentions) {
            mentions
        } else {
            &[]
        };
        let reply_to = reply_to.filter(|_| self.has(Capability::Replies));
        if mentions.contains(&self.config.self_id) {
            return Some(true);
        }
        if reply_to.is_some_and(|id| self.own_messages.contains(id)) {
            return Some(true);
        }
        if !mentions.is_empty() || reply_to.is_some() {
            return Some(false);
        }
        None
    }

    fn addressed_sender_typing(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| {
            self.typing
                .keys()
                .any(|sender| turn.is_addressed_sender(sender))
        })
    }

    fn typing_ended(&mut self, now: Time, judge: &mut dyn Judge, out: &mut Vec<Output>) {
        if self.addressed_sender_typing() {
            return;
        }
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        match turn.phase {
            Phase::AskWhenTypingEnds => self.ask_complete(now, judge, out),
            Phase::IncompleteTyping => {
                turn.phase = Phase::Incomplete(now + self.config.timers.incomplete_turn_timeout)
            }
            _ => {}
        }
    }

    fn ask_complete(&mut self, now: Time, judge: &mut dyn Judge, out: &mut Vec<Output>) {
        let turn = self.turn.as_mut().expect("a turn is open");
        if judge.complete(&turn.messages()) == Some(true) {
            self.hand_over(true, judge, out);
        } else {
            turn.phase = Phase::Incomplete(now + self.config.timers.incomplete_turn_timeout);
            out.push(Output::Wait);
        }
    }

    /// Closes the turn with dispatch or prompt, unless section 8 turns it into ignore.
    fn hand_over(&mut self, complete: bool, judge: &mut dyn Judge, out: &mut Vec<Output>) {
        let turn = self.turn.take().expect("a turn is open");
        let agent_caused = self.has(Capability::ParticipantKind)
            && turn
                .entries
                .iter()
                .filter(|e| e.addressed)
                .all(|e| self.is_agent(&e.message.sender));
        if agent_caused {
            if !self.loop_suppressed {
                self.loop_suppressed = if self.config.backstop == Some(self.agent_caused_handovers)
                {
                    true
                } else {
                    self.agent_caused_handovers >= 1
                        && judge.is_loop(&turn.messages()) != Some(false)
                };
            }
            if self.loop_suppressed {
                out.push(Output::Ignore);
                return;
            }
            self.agent_caused_handovers += 1;
        }
        let messages = turn.messages();
        self.busy = Some(Busy {
            known: messages.iter().map(|m| m.id.clone()).collect(),
        });
        out.push(if complete {
            Output::Dispatch(messages)
        } else {
            Output::Prompt(messages)
        });
    }

    fn on_edit(
        &mut self,
        sender: &str,
        target: &str,
        text: Option<String>,
        mentions: Option<Vec<String>>,
        now: Time,
        out: &mut Vec<Output>,
    ) {
        if self
            .busy
            .as_ref()
            .is_some_and(|busy| busy.known.contains(target))
        {
            out.push(Output::Notification(target.to_owned()));
        }
        let Some(index) = self
            .turn
            .as_ref()
            .and_then(|t| t.entries.iter().position(|e| e.message.id == target))
        else {
            return;
        };
        let had_addressed = self.turn.as_ref().unwrap().has_addressed();
        let entry = &self.turn.as_ref().unwrap().entries[index];
        let changed_mentions = mentions.filter(|new| *new != entry.message.mentions);
        let resolved = changed_mentions
            .as_ref()
            .and_then(|new| self.resolve(new, entry.message.reply_to.as_deref()));

        let held = self.busy.is_some();
        let turn = self.turn.as_mut().unwrap();
        let entry = &mut turn.entries[index];
        entry.message.text = text;
        if let Some(new) = changed_mentions {
            entry.message.mentions = new;
        }
        if let Some(addressed) = resolved {
            entry.addressed = addressed;
        }
        if !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore);
            return;
        }
        if !had_addressed {
            out.push(Output::Wait);
            if !held {
                turn.hard_cap = Some(now + self.config.timers.hard_cap);
            }
        }
        if !held && turn.is_addressed_sender(sender) {
            turn.phase = Phase::Quiet(now + self.config.timers.quiet_window);
        }
    }

    fn on_delete(&mut self, target: &str, out: &mut Vec<Output>) {
        if self
            .busy
            .as_ref()
            .is_some_and(|busy| busy.known.contains(target))
        {
            out.push(Output::Notification(target.to_owned()));
        }
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        let before = turn.entries.len();
        turn.entries.retain(|e| e.message.id != target);
        if turn.entries.len() != before && !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore);
        }
    }

    fn on_agent_done(&mut self, handled: &[String], now: Time, out: &mut Vec<Output>) {
        if self.busy.take().is_none() {
            return;
        }
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        turn.entries.retain(|e| !handled.contains(&e.message.id));
        if !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore);
            return;
        }
        turn.hard_cap = Some(now + self.config.timers.hard_cap);
        turn.phase = Phase::Quiet(now + self.config.timers.quiet_window);
    }
}
