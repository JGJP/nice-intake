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
    Backfill,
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
    /// `None` when the intake is configured without one.
    pub acknowledgement_timeout: Option<Time>,
    /// Needed with `Backfill`.
    pub rescan_interval: Option<Time>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub kind: ConversationKind,
    /// This agent's participant id.
    pub self_id: String,
    pub capabilities: HashSet<Capability>,
    /// The other participants known to be agents. Only read with `ParticipantKind`.
    pub agents: HashSet<String>,
    /// This agent's id as the other agents' intakes know it, where `self_id` is a
    /// local name. Only used to order the agents.
    pub known_as: Option<String>,
    pub timers: Timers,
    pub backstop: Option<u32>,
    /// How many earlier messages are handed over alongside a turn.
    pub history_limit: usize,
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
    Reaction {
        sender: String,
    },
    AgentDone,
    /// Sets the conversation's default agent, or clears it when `agent` is `None`.
    DefaultAgent {
        agent: Option<String>,
    },
    /// The conversation's recent messages, answering a rescan request.
    Backfill {
        messages: Vec<Backfilled>,
    },
}

/// A message returned by a backfill, with when it was sent. `sent` may be negative:
/// before the caller's clock began.
#[derive(Clone, Debug)]
pub struct Backfilled {
    pub message: Message,
    pub sent: i64,
}

/// What a conversation must keep across restarts with `Backfill` (NICE-SCAN-007).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// When the intake began keeping state for the conversation.
    pub began: Time,
    /// The ids of every message seen.
    pub seen: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Wait,
    /// `reason` is set when section 8 ignored the turn in place of handing it
    /// over (NICE-LOOP-009).
    Ignore {
        reason: Option<Reason>,
    },
    /// `effect` is set when the turn is handed over while the agent is busy.
    Dispatch {
        turn: Vec<Message>,
        effect: Option<Effect>,
        response: Response,
        recipient: Option<Recipient>,
        history: Vec<Message>,
    },
    Prompt {
        turn: Vec<Message>,
        effect: Option<Effect>,
        recipient: Option<Recipient>,
        history: Vec<Message>,
    },
    Notification(Notification),
    /// Asks the harness for the conversation's recent messages, to answer with
    /// [`Event::Backfill`].
    Rescan,
}

/// Why a turn was ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Loop,
}

/// What a dispatched turn calls for from the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Response {
    Full,
    Minimal,
}

/// How a mid-work turn bears on the work in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Separate,
    Change,
    Cancel,
}

/// Set on a turn that asks something of an agent without saying which, in a
/// conversation with other agents: `Presumed` when the rules picked this agent,
/// `Unknown` when they picked none and this agent is the one to ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recipient {
    Presumed,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notification {
    /// Id of a message the agent was handed that has since been edited.
    Edit(String),
    /// Id of a message the agent was handed that has since been deleted.
    Delete(String),
    /// Another agent, `by`, has taken message `target`, which this agent was handed.
    Claimed {
        target: String,
        by: String,
    },
    Acknowledge,
}

impl PartialEq for Message {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for Message {}

/// The addressed judgement's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Addressed {
    Yes,
    No,
    /// The message asks something of an agent and not which one. Only counts
    /// where there are other agents.
    Unclear,
}

/// The five judgements. `None` means the judgement failed.
pub trait Judge {
    /// `turn` is the open turn before `message` joined it.
    fn addressed(&mut self, message: &Message, turn: &[Message]) -> Option<Addressed>;
    fn complete(&mut self, turn: &[Message]) -> Option<bool>;
    fn is_loop(&mut self, turn: &[Message]) -> Option<bool>;
    /// `work` is every message handed over since the agent became busy.
    fn effect(&mut self, turn: &[Message], work: &[Message]) -> Option<Effect>;
    fn response(&mut self, turn: &[Message]) -> Option<Response>;
}

/// What an open turn is waiting on. For display; not part of the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    QuietWindow(Time),
    TypingToEnd,
    IncompleteTurnTimeout(Time),
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Quiet(Time),
    /// The quiet window lapsed while an addressed sender was typing.
    AskWhenTypingEnds,
    Incomplete(Time),
    /// Typing cancelled the incomplete-turn timeout; it restarts when the typing ends.
    IncompleteTyping,
}

/// How a message came to be addressed through the addressed judgement.
#[derive(Clone, Copy, PartialEq)]
enum Via {
    Judged,
    Recipient(Recipient),
}

#[derive(Clone)]
struct Entry {
    message: Message,
    addressed: bool,
    /// Set on a message addressed through the addressed judgement.
    via: Option<Via>,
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
    /// Every message handed over since the agent became busy.
    work: Vec<Message>,
    /// The messages in `work` that were addressed through the addressed judgement.
    judged: Vec<String>,
}

#[derive(Clone)]
pub struct Conversation {
    config: Config,
    turn: Option<Turn>,
    busy: Option<Busy>,
    default_agent: Option<String>,
    acknowledge_at: Option<Time>,
    typing: HashMap<String, Time>,
    own_messages: HashSet<String>,
    /// Every message of the conversation, as last edited. A real intake would bound this.
    log: Vec<Message>,
    agent_caused_handovers: u32,
    loop_suppressed: bool,
    /// When the last agent-caused turn was handed over, while this agent has
    /// sent no message since (NICE-LOOP-007).
    agent_handed_at: Option<Time>,
    /// When each message in `log` was sent, as far as the intake knows.
    sent: HashMap<String, i64>,
    /// With `Backfill`. A real intake would bound this.
    seen: HashSet<String>,
    began: Time,
    rescan_at: Option<Time>,
}

impl Conversation {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            turn: None,
            busy: None,
            default_agent: None,
            acknowledge_at: None,
            typing: HashMap::new(),
            own_messages: HashSet::new(),
            log: Vec::new(),
            agent_caused_handovers: 0,
            loop_suppressed: false,
            agent_handed_at: None,
            sent: HashMap::new(),
            seen: HashSet::new(),
            began: 0,
            rescan_at: None,
        }
    }

    /// Starts the intake, or restarts it with the memory it kept. With `Backfill`
    /// this asks for a rescan (NICE-SCAN-001).
    pub fn start(&mut self, now: Time, memory: Option<Memory>) -> Vec<Output> {
        let memory = memory.unwrap_or(Memory {
            began: now,
            seen: Vec::new(),
        });
        self.began = memory.began;
        self.seen = memory.seen.into_iter().collect();
        if !self.has(Capability::Backfill) {
            return Vec::new();
        }
        self.rescan_at = Some(now + self.rescan_interval());
        vec![Output::Rescan]
    }

    /// What to keep across restarts and pass back to [`start`](Self::start).
    pub fn memory(&self) -> Memory {
        let mut seen: Vec<String> = self.seen.iter().cloned().collect();
        seen.sort();
        Memory {
            began: self.began,
            seen,
        }
    }

    /// When the next rescan is due.
    pub fn rescan_deadline(&self) -> Option<Time> {
        self.rescan_at
    }

    /// Whether nothing but the next rescan is pending.
    pub fn idle(&self) -> bool {
        self.turn.is_none() && self.acknowledge_at.is_none() && self.typing.is_empty()
    }

    fn rescan_interval(&self) -> Time {
        self.config
            .timers
            .rescan_interval
            .expect("an intake with backfill has a rescan interval (NICE-SCAN-002)")
    }

    pub fn has_open_turn(&self) -> bool {
        self.turn.is_some()
    }

    pub fn waiting(&self) -> Option<Waiting> {
        self.turn.as_ref().map(|turn| match turn.phase {
            Phase::Quiet(at) => Waiting::QuietWindow(at),
            Phase::AskWhenTypingEnds | Phase::IncompleteTyping => Waiting::TypingToEnd,
            Phase::Incomplete(at) => Waiting::IncompleteTurnTimeout(at),
        })
    }

    /// When a silent busy agent will be told to acknowledge.
    pub fn acknowledgement_deadline(&self) -> Option<Time> {
        self.acknowledge_at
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
        [
            self.acknowledge_at,
            self.rescan_at,
            turn.and_then(|t| t.hard_cap),
            phase,
            typing,
        ]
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

    // When several timers lapse at once the acknowledgement comes first, then the
    // hard cap wins, and a typing expiry is seen before the quiet window so the
    // judgement is asked without delay.
    fn lapse(&mut self, at: Time, judge: &mut dyn Judge, out: &mut Vec<Output>) {
        if self.rescan_at == Some(at) {
            self.rescan_at = Some(at + self.rescan_interval());
            out.push(Output::Rescan);
            return;
        }
        if self.acknowledge_at == Some(at) {
            self.acknowledge_at = None;
            out.push(Output::Notification(Notification::Acknowledge));
            return;
        }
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
            self.hand_over(complete, at, judge, out);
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
            Phase::Incomplete(_) => self.hand_over(false, at, judge, out),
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
            Event::Reaction { sender }
                if self.has(Capability::Reactions) && sender == self.config.self_id =>
            {
                self.acknowledge_at = None;
            }
            Event::AgentDone => {
                self.busy = None;
                self.acknowledge_at = None;
            }
            Event::DefaultAgent { agent } if self.has(Capability::ParticipantKind) => {
                self.default_agent = agent;
            }
            Event::Backfill { messages } if self.has(Capability::Backfill) => {
                self.on_backfill(messages, now, judge, &mut out)
            }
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
        // A seen message has no effect (NICE-SCAN-006).
        if self.has(Capability::Backfill) && !self.seen.insert(message.id.clone()) {
            return;
        }
        self.sent.insert(message.id.clone(), now as i64);
        self.log.push(message.clone());
        if message.sender == self.config.self_id {
            self.own_messages.insert(message.id);
            self.agent_handed_at = None;
            self.acknowledge_at = None;
            return;
        }
        self.typing.remove(&message.sender);
        if self.has(Capability::ParticipantKind) && !self.is_agent(&message.sender) {
            self.agent_caused_handovers = 0;
            self.loop_suppressed = false;
        }
        self.claim(&message, out);
        let had_addressed = self.turn.as_ref().is_some_and(Turn::has_addressed);
        let resolved = self.resolve(
            &message.sender,
            &message.mentions,
            message.reply_to.as_deref(),
        );
        let via = match resolved {
            None if !had_addressed => self.judge_addressed(&message, judge),
            _ => None,
        };
        let addressed = resolved.unwrap_or(via.is_some());

        let quiet = Phase::Quiet(now + self.config.timers.quiet_window);
        let turn = self.turn.get_or_insert_with(|| Turn {
            entries: Vec::new(),
            phase: quiet,
            hard_cap: None,
        });
        let sender = message.sender.clone();
        turn.entries.push(Entry {
            message,
            addressed,
            via,
        });
        if !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore { reason: None });
            return;
        }
        if addressed && !had_addressed {
            out.push(Output::Wait);
            turn.hard_cap = Some(now + self.config.timers.hard_cap);
        }
        if turn.is_addressed_sender(&sender) {
            turn.phase = quiet;
        }
    }

    /// Asks the addressed judgement about an ambiguous message and applies section 5.1
    /// to its answer. `None` means not addressed.
    fn judge_addressed(&self, message: &Message, judge: &mut dyn Judge) -> Option<Via> {
        let others = self.has(Capability::ParticipantKind) && !self.config.agents.is_empty();
        let standing = self.default_agent.as_deref().filter(|_| others);
        // With another agent as the default, an ambiguous message is not for this one (NICE-ADDR-009).
        if standing.is_some_and(|agent| agent != self.config.self_id) {
            return None;
        }
        let turn = self.turn.as_ref().map(Turn::messages).unwrap_or_default();
        match judge.addressed(message, &turn)? {
            Addressed::Yes => Some(Via::Judged),
            Addressed::Unclear if standing.is_some() => Some(Via::Judged),
            Addressed::Unclear if others => match self.last_turned_to(message) {
                Some(presumed) => (presumed == self.config.self_id).then_some(Recipient::Presumed),
                None => self.sorts_first().then_some(Recipient::Unknown),
            }
            .map(Via::Recipient),
            _ => None,
        }
    }

    /// The agent the sender's most recent earlier message turned to: the one agent it
    /// mentions, or with no agent mentioned, the agent whose message it replies to (NICE-ADDR-010).
    fn last_turned_to(&self, message: &Message) -> Option<&str> {
        let agent = |id: &str| id == self.config.self_id || self.is_agent(id);
        let earlier = self.log.iter().rev();
        for earlier in earlier.filter(|m| m.sender == message.sender && m.id != message.id) {
            let mut mentioned: Vec<&String> = earlier
                .mentions
                .iter()
                .filter(|id| self.has(Capability::Mentions) && agent(id))
                .collect();
            mentioned.dedup();
            match mentioned[..] {
                [one] => return Some(one),
                [] if self.has(Capability::Replies) => {}
                _ => continue,
            }
            let target = self
                .log
                .iter()
                .find(|m| Some(&m.id) == earlier.reply_to.as_ref());
            if let Some(target) = target.filter(|m| agent(&m.sender)) {
                return Some(&target.sender);
            }
        }
        None
    }

    /// Whether this agent's id comes first among the conversation's agents. That one
    /// asks when no recipient is presumed.
    fn sorts_first(&self) -> bool {
        let own = self
            .config
            .known_as
            .as_ref()
            .unwrap_or(&self.config.self_id);
        self.config.agents.iter().all(|other| own < other)
    }

    /// Another agent's reply to a message this intake took on a judgement claims that
    /// message (NICE-ADDR-013).
    fn claim(&mut self, message: &Message, out: &mut Vec<Output>) {
        let Some(target) = message.reply_to.as_deref() else {
            return;
        };
        if !self.has(Capability::Replies) || !self.is_agent(&message.sender) {
            return;
        }
        let replied =
            |m: &Message| m.sender == self.config.self_id && m.reply_to.as_deref() == Some(target);
        if self.log.iter().any(replied) {
            return;
        }
        if let Some(entry) = self.turn.as_mut().and_then(|turn| {
            let mut entries = turn.entries.iter_mut();
            entries.find(|e| e.message.id == target && e.via.is_some())
        }) {
            entry.addressed = false;
            entry.via = None;
        }
        if let Some(busy) = self.busy.as_mut()
            && busy.judged.iter().any(|id| id == target)
        {
            busy.judged.retain(|id| id != target);
            out.push(Output::Notification(Notification::Claimed {
                target: target.to_owned(),
                by: message.sender.clone(),
            }));
        }
    }

    /// Rules 1 to 4 of NICE-ADDR-001. `None` means ambiguous.
    fn resolve(&self, sender: &str, mentions: &[String], reply_to: Option<&str>) -> Option<bool> {
        if self.config.kind == ConversationKind::Direct {
            return Some(true);
        }
        let mentions = if self.has(Capability::Mentions) {
            mentions
        } else {
            &[]
        };
        // A reply to the sender's own message counts as no reply target (NICE-ADDR-007).
        let reply_to = reply_to
            .filter(|_| self.has(Capability::Replies))
            .filter(|id| !self.log.iter().any(|m| m.id == *id && m.sender == sender));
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
            self.hand_over(true, now, judge, out);
        } else {
            turn.phase = Phase::Incomplete(now + self.config.timers.incomplete_turn_timeout);
            out.push(Output::Wait);
        }
    }

    /// Closes the turn with dispatch or prompt, unless section 8 turns it into ignore.
    fn hand_over(
        &mut self,
        complete: bool,
        now: Time,
        judge: &mut dyn Judge,
        out: &mut Vec<Output>,
    ) {
        let turn = self.turn.take().expect("a turn is open");
        let agent_caused = self.has(Capability::ParticipantKind)
            && turn
                .entries
                .iter()
                .filter(|e| e.addressed)
                .all(|e| self.is_agent(&e.message.sender));
        if agent_caused {
            // A one-way turn is not counted, judged or stopped by the backstop
            // (NICE-LOOP-007, NICE-LOOP-008).
            let one_way = self.agent_handed_at.is_some();
            if !self.loop_suppressed && !one_way {
                self.loop_suppressed = if self.config.backstop == Some(self.agent_caused_handovers)
                {
                    true
                } else {
                    self.agent_caused_handovers >= 1
                        && judge.is_loop(&turn.messages()) != Some(false)
                };
            }
            if self.loop_suppressed {
                out.push(Output::Ignore {
                    reason: Some(Reason::Loop),
                });
                return;
            }
            if !one_way {
                self.agent_caused_handovers += 1;
            }
            self.agent_handed_at = Some(now);
        }
        let messages = turn.messages();
        let addressed = || turn.entries.iter().filter(|e| e.addressed);
        let judged = addressed()
            .filter(|e| e.via.is_some())
            .map(|e| e.message.id.clone());
        let effect = match self.busy.as_mut() {
            Some(busy) => {
                let effect = judge.effect(&messages, &busy.work);
                busy.work.extend(messages.iter().cloned());
                busy.judged.extend(judged);
                Some(effect.unwrap_or(Effect::Separate))
            }
            None => {
                self.busy = Some(Busy {
                    work: messages.clone(),
                    judged: judged.collect(),
                });
                None
            }
        };
        // Only a turn with nothing clearly for this agent carries a recipient (NICE-ADDR-012).
        let doubtful = addressed().all(|e| matches!(e.via, Some(Via::Recipient(_))));
        let unknown = addressed().any(|e| e.via == Some(Via::Recipient(Recipient::Unknown)));
        let recipient = doubtful.then_some(if unknown {
            Recipient::Unknown
        } else {
            Recipient::Presumed
        });
        self.acknowledge_at = self
            .config
            .timers
            .acknowledgement_timeout
            .map(|timeout| now + timeout);
        let history = self.history(&messages);
        out.push(if complete {
            Output::Dispatch {
                response: judge.response(&messages).unwrap_or(Response::Full),
                turn: messages,
                effect,
                recipient,
                history,
            }
        } else {
            Output::Prompt {
                turn: messages,
                effect,
                recipient,
                history,
            }
        });
    }

    /// The most recent messages outside the turn, plus any older one the turn replies to.
    fn history(&self, turn: &[Message]) -> Vec<Message> {
        let earlier: Vec<&Message> = self.log.iter().filter(|m| !turn.contains(m)).collect();
        let recent = earlier.len().saturating_sub(self.config.history_limit);
        let replied_to: Vec<&str> = turn
            .iter()
            .filter(|_| self.has(Capability::Replies))
            .filter_map(|m| m.reply_to.as_deref())
            .collect();
        earlier
            .iter()
            .enumerate()
            .filter(|(i, m)| *i >= recent || replied_to.contains(&m.id.as_str()))
            .map(|(_, m)| (*m).clone())
            .collect()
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
        if let Some(logged) = self.log.iter_mut().find(|m| m.id == target) {
            logged.text = text.clone();
            if let Some(new) = &mentions {
                logged.mentions = new.clone();
            }
        }
        if let Some(handed) = self
            .busy
            .as_mut()
            .and_then(|busy| busy.work.iter_mut().find(|m| m.id == target))
        {
            handed.text = text.clone();
            if let Some(new) = &mentions {
                handed.mentions = new.clone();
            }
            out.push(Output::Notification(Notification::Edit(target.to_owned())));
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
        let resolved = changed_mentions.as_ref().and_then(|new| {
            self.resolve(
                &entry.message.sender,
                new,
                entry.message.reply_to.as_deref(),
            )
        });

        let turn = self.turn.as_mut().unwrap();
        let entry = &mut turn.entries[index];
        entry.message.text = text;
        if let Some(new) = changed_mentions {
            entry.message.mentions = new;
        }
        if let Some(addressed) = resolved {
            entry.addressed = addressed;
            entry.via = None;
        }
        if !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore { reason: None });
            return;
        }
        if !had_addressed {
            out.push(Output::Wait);
            turn.hard_cap = Some(now + self.config.timers.hard_cap);
        }
        if turn.is_addressed_sender(sender) {
            turn.phase = Phase::Quiet(now + self.config.timers.quiet_window);
        }
    }

    fn on_backfill(
        &mut self,
        mut messages: Vec<Backfilled>,
        now: Time,
        judge: &mut dyn Judge,
        out: &mut Vec<Output>,
    ) {
        messages.sort_by_key(|b| b.sent);
        for Backfilled { message, sent } in messages {
            if self.seen.contains(&message.id) {
                // A seen message is never processed again, but may show a missed edit (NICE-SCAN-005).
                let held = self.log.iter().find(|m| m.id == message.id);
                let changed =
                    held.is_some_and(|m| m.text != message.text || m.mentions != message.mentions);
                if changed && self.has(Capability::Edits) {
                    self.on_edit(
                        &message.sender,
                        &message.id,
                        message.text,
                        Some(message.mentions),
                        now,
                        out,
                    );
                }
            } else if message.sender != self.config.self_id && sent >= self.began as i64 {
                // Missed, so handled as if it had just arrived (NICE-SCAN-003).
                self.on_message(message, now, judge, out);
            } else {
                // Only joins the history, in its place (NICE-SCAN-004).
                self.seen.insert(message.id.clone());
                if message.sender == self.config.self_id {
                    self.own_messages.insert(message.id.clone());
                    if self.agent_handed_at.is_some_and(|at| sent >= at as i64) {
                        self.agent_handed_at = None;
                    }
                }
                let at = self
                    .log
                    .iter()
                    .position(|m| self.sent.get(&m.id).is_some_and(|&s| s > sent))
                    .unwrap_or(self.log.len());
                self.sent.insert(message.id.clone(), sent);
                self.log.insert(at, message);
            }
        }
    }

    fn on_delete(&mut self, target: &str, out: &mut Vec<Output>) {
        self.log.retain(|m| m.id != target);
        if let Some(busy) = self.busy.as_mut()
            && busy.work.iter().any(|m| m.id == target)
        {
            busy.work.retain(|m| m.id != target);
            busy.judged.retain(|id| id != target);
            out.push(Output::Notification(Notification::Delete(
                target.to_owned(),
            )));
        }
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        let before = turn.entries.len();
        turn.entries.retain(|e| e.message.id != target);
        if turn.entries.len() != before && !turn.has_addressed() {
            self.turn = None;
            out.push(Output::Ignore { reason: None });
        }
    }
}
