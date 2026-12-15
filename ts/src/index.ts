/**
 * An intake for the NICE protocol, as one state machine per conversation.
 *
 * The machine owns no clock and no model. The caller passes the time with every
 * call, asks `nextDeadline` when to call `tick`, and supplies the judgements
 * through a `Judge`. Its whole state is the plain `state` object, which survives
 * a round trip through JSON.
 */

/** Milliseconds on whatever clock the caller uses. */
export type Time = number

export type Capability =
  | 'typing'
  | 'mentions'
  | 'replies'
  | 'threads'
  | 'edits'
  | 'reactions'
  | 'participant_kind'
  | 'backfill'

/** How a mid-work turn bears on the work in progress. */
export type Effect = 'separate' | 'change' | 'cancel'

/** What a dispatched turn calls for from the agent. */
export type Response = 'full' | 'minimal'

/**
 * Set on a turn that asks something of an agent without saying which, in a conversation
 * with other agents: `presumed` when the rules picked this agent, `unknown` when they
 * picked none and this agent is the one to ask.
 */
export type Recipient = 'presumed' | 'unknown'

export interface Timers {
  typingExpiry: Time
  /** The quiet window that applies to this conversation: the extended one when the platform has no typing signal. */
  quietWindow: Time
  incompleteTurnTimeout: Time
  hardCap: Time
  /** Absent when the intake is configured without one. */
  acknowledgementTimeout?: Time
  /** Needed with `backfill`. */
  rescanInterval?: Time
}

export interface Config {
  kind: 'direct' | 'group'
  /** This agent's participant id. */
  self: string
  capabilities: Capability[]
  /** The other participants known to be agents. Only read with `participant_kind`. */
  agents?: string[]
  /** This agent's id as the other agents' intakes know it, where `self` is a local name. Only used to order the agents. */
  knownAs?: string
  timers: Timers
  backstop?: number
  /** How many earlier messages are handed over alongside a turn. */
  historyLimit: number
  /** How many messages the intake remembers. Unbounded when absent. */
  retention?: number
}

/** A message may carry any further fields. The intake keeps them and never reads them. */
export interface Message {
  id: string
  sender: string
  text?: string
  mentions?: string[]
  reply_to?: string
}

export type Event<M extends Message = Message> =
  | { type: 'message'; message: M }
  | { type: 'typing_start' | 'typing_stop'; sender: string }
  | { type: 'edit'; sender: string; target: string; text?: string; mentions?: string[] }
  | { type: 'delete'; target: string }
  | { type: 'reaction'; sender: string }
  | { type: 'agent_done' }
  /** Sets the conversation's default agent, or clears it when `agent` is absent. */
  | { type: 'default_agent'; agent?: string }
  /** The conversation's recent messages, answering a rescan request. `sent` may be before the caller's clock began. */
  | { type: 'backfill'; messages: { message: M; sent: Time }[] }

export type Output<M extends Message = Message> =
  | { decision: 'wait' }
  /** `reason` is `'loop'` when section 8 ignored the turn in place of handing it over (NICE-LOOP-009). */
  | { decision: 'ignore'; reason?: 'loop' }
  /** `effect` is set when the turn is handed over while the agent is busy. */
  | { decision: 'dispatch'; turn: M[]; response: Response; effect?: Effect; recipient?: Recipient; history: M[] }
  | { decision: 'prompt'; turn: M[]; effect?: Effect; recipient?: Recipient; history: M[] }
  | { notification: 'edit' | 'delete'; target: string }
  /** Another agent, `by`, has taken a message this agent was handed. */
  | { notification: 'claimed'; target: string; by: string }
  | { notification: 'acknowledge' }
  /** Asks the harness for the conversation's recent messages, to answer with a `backfill` event. */
  | { request: 'rescan' }

type Answer<T> = T | undefined | Promise<T | undefined>

/** The five judgements. Returning `undefined`, throwing or rejecting means the judgement failed. */
export interface Judge<M extends Message = Message> {
  /**
   * `turn` is the open turn before `message` joined it. `'unclear'` says the message asks
   * something of an agent and not which one; it only counts where there are other agents.
   */
  addressed(message: M, turn: M[], history: M[]): Answer<boolean | 'unclear'>
  complete(turn: M[], history: M[]): Answer<boolean>
  loop(turn: M[], history: M[]): Answer<boolean>
  /** `work` is every message handed over since the agent became busy. */
  effect(turn: M[], work: M[], history: M[]): Answer<Effect>
  response(turn: M[], history: M[]): Answer<Response>
}

type Phase =
  | { kind: 'quiet'; at: Time }
  /** The quiet window lapsed while an addressed sender was typing. */
  | { kind: 'ask_when_typing_ends' }
  | { kind: 'incomplete'; at: Time }
  /** Typing cancelled the incomplete-turn timeout; it restarts when the typing ends. */
  | { kind: 'incomplete_typing' }

interface Turn<M> {
  /** `via` is set on a message addressed through the addressed judgement, and says how. */
  entries: { message: M; addressed: boolean; via?: 'judged' | Recipient }[]
  phase: Phase
  hardCap?: Time
}

export interface State<M extends Message = Message> {
  turn?: Turn<M>
  /** Every message handed over since the agent became busy. */
  work?: M[]
  /** The messages in `work` that were addressed through the addressed judgement. */
  judged?: string[]
  defaultAgent?: string
  acknowledgeAt?: Time
  /** When each typing participant's typing expires. */
  typing: Record<string, Time>
  ownMessages: string[]
  /** The conversation's messages, as last edited. */
  log: M[]
  agentCausedHandovers: number
  loopSuppressed: boolean
  /** When the last agent-caused turn was handed over, while this agent has sent no message since (NICE-LOOP-007). */
  agentHandedAt?: Time
  /** With `backfill`: when the intake began keeping state, the ids of the messages it has seen, and when the next rescan is due. */
  began?: Time
  seen?: string[]
  rescanAt?: Time
  /** When each message in `log` was sent, as far as the intake knows. */
  sent?: Record<string, Time>
}

const hasAddressed = (turn: Turn<Message>) => turn.entries.some((e) => e.addressed)
const isAddressedSender = (turn: Turn<Message>, sender: string) =>
  turn.entries.some((e) => e.addressed && e.message.sender === sender)
const messages = <M>(turn: Turn<M>) => turn.entries.map((e) => e.message)
const sameMentions = (a: string[], b: string[]) => a.length === b.length && a.every((m, i) => m === b[i])

async function ask<T>(question: () => Answer<T>): Promise<T | undefined> {
  try {
    return await question()
  } catch {
    return undefined
  }
}

export class Conversation<M extends Message = Message> {
  readonly config: Config
  state: State<M>
  #last: Promise<unknown> = Promise.resolve()

  constructor(config: Config, state?: State<M>) {
    this.config = config
    this.state = state ?? { typing: {}, ownMessages: [], log: [], agentCausedHandovers: 0, loopSuppressed: false }
  }

  get hasOpenTurn(): boolean {
    return this.state.turn !== undefined
  }

  /** Whether the agent has work in progress in this conversation. */
  get busy(): boolean {
    return this.state.work !== undefined
  }

  /** Whether nothing but the next rescan is pending. */
  get idle(): boolean {
    const { turn, acknowledgeAt, typing } = this.state
    return turn === undefined && acknowledgeAt === undefined && Object.keys(typing).length === 0
  }

  /**
   * Starts the intake, or restarts it on a state that was kept, which with `backfill` must
   * survive a restart (NICE-SCAN-007). With `backfill` this asks for a rescan (NICE-SCAN-001).
   */
  start(now: Time): Output<M>[] {
    if (!this.#has('backfill')) return []
    const state = this.state
    state.began ??= now
    state.seen ??= state.log.map((m) => m.id)
    state.rescanAt = now + this.#rescanInterval()
    return [{ request: 'rescan' }]
  }

  #rescanInterval(): Time {
    const interval = this.config.timers.rescanInterval
    if (interval === undefined) throw new Error('an intake with backfill needs a rescan interval (NICE-SCAN-002)')
    return interval
  }

  /** The earliest time at which `tick` has something to do. */
  nextDeadline(): Time | undefined {
    const { turn, acknowledgeAt, typing, rescanAt } = this.state
    const phase = turn && 'at' in turn.phase ? turn.phase.at : undefined
    const deadlines = [acknowledgeAt, rescanAt, turn?.hardCap, phase, ...Object.values(typing)].filter(
      (at) => at !== undefined,
    )
    return deadlines.length ? Math.min(...deadlines) : undefined
  }

  /** Handles every timer that has lapsed by `now`. Call it at each deadline. */
  tick(now: Time, judge: Judge<M>): Promise<Output<M>[]> {
    return this.#run(async (out) => {
      for (let at = this.nextDeadline(); at !== undefined && at <= now; at = this.nextDeadline()) {
        await this.#lapse(at, judge, out)
      }
    })
  }

  handle(event: Event<M>, now: Time, judge: Judge<M>): Promise<Output<M>[]> {
    return this.#run((out) => this.#handle(event, now, judge, out))
  }

  // Judgements are awaited, so calls are queued: each sees the state the last one left.
  #run(step: (out: Output<M>[]) => Promise<void>): Promise<Output<M>[]> {
    const result = this.#last.then(async () => {
      const out: Output<M>[] = []
      await step(out)
      return out
    })
    this.#last = result.catch(() => {})
    return result
  }

  #has(capability: Capability): boolean {
    return this.config.capabilities.includes(capability)
  }

  #isAgent(participant: string): boolean {
    return this.#has('participant_kind') && (this.config.agents ?? []).includes(participant)
  }

  // When several timers lapse at once the acknowledgement comes first, then the
  // hard cap wins, and a typing expiry is seen before the quiet window so the
  // judgement is asked without delay.
  async #lapse(at: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const state = this.state
    if (state.rescanAt === at) {
      state.rescanAt = at + this.#rescanInterval()
      out.push({ request: 'rescan' })
      return
    }
    if (state.acknowledgeAt === at) {
      state.acknowledgeAt = undefined
      out.push({ notification: 'acknowledge' })
      return
    }
    const turn = state.turn
    if (!turn) {
      this.#expireTyping(at)
      return
    }
    if (turn.hardCap === at) {
      const turnMessages = messages(turn)
      const complete = await ask(() => judge.complete(turnMessages, this.#history(turnMessages)))
      await this.#handOver(complete === true, at, judge, out)
      return
    }
    if (Object.values(state.typing).includes(at)) {
      this.#expireTyping(at)
      await this.#typingEnded(at, judge, out)
      return
    }
    if (turn.phase.kind === 'incomplete') await this.#handOver(false, at, judge, out)
    else if (this.#addressedSenderTyping()) turn.phase = { kind: 'ask_when_typing_ends' }
    else await this.#askComplete(at, judge, out)
  }

  #expireTyping(at: Time): void {
    const typing = this.state.typing
    for (const sender of Object.keys(typing)) if (typing[sender]! <= at) delete typing[sender]
  }

  async #handle(event: Event<M>, now: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const state = this.state
    switch (event.type) {
      case 'message':
        return this.#onMessage(event.message, now, judge, out)
      case 'typing_start': {
        if (!this.#has('typing')) return
        state.typing[event.sender] = now + this.config.timers.typingExpiry
        const turn = state.turn
        if (turn?.phase.kind === 'incomplete' && isAddressedSender(turn, event.sender)) {
          turn.phase = { kind: 'incomplete_typing' }
        }
        return
      }
      case 'typing_stop':
        if (!this.#has('typing') || !(event.sender in state.typing)) return
        delete state.typing[event.sender]
        return this.#typingEnded(now, judge, out)
      case 'edit':
        if (this.#has('edits')) this.#onEdit(event, now, out)
        return
      case 'delete':
        if (this.#has('edits')) this.#onDelete(event.target, out)
        return
      case 'reaction':
        if (this.#has('reactions') && event.sender === this.config.self) state.acknowledgeAt = undefined
        return
      case 'agent_done':
        state.work = undefined
        state.judged = undefined
        state.acknowledgeAt = undefined
        return
      case 'default_agent':
        if (this.#has('participant_kind')) state.defaultAgent = event.agent
        return
      case 'backfill':
        if (this.#has('backfill')) return this.#onBackfill(event.messages, now, judge, out)
    }
  }

  async #onMessage(message: M, now: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const state = this.state
    // A seen message has no effect (NICE-SCAN-006).
    if (this.#has('backfill') && !this.#see(message.id)) return
    this.#record(message, now, state.log.length)
    if (message.sender === this.config.self) {
      const keep = this.config.retention ?? Infinity
      state.ownMessages.push(message.id)
      state.agentHandedAt = undefined
      if (state.ownMessages.length > keep) state.ownMessages.splice(0, state.ownMessages.length - keep)
      state.acknowledgeAt = undefined
      return
    }
    delete state.typing[message.sender]
    if (this.#has('participant_kind') && !this.#isAgent(message.sender)) {
      state.agentCausedHandovers = 0
      state.loopSuppressed = false
    }
    this.#claim(message, out)
    const hadAddressed = state.turn !== undefined && hasAddressed(state.turn)
    let addressed = this.#resolve(message.sender, message.mentions ?? [], message.reply_to)
    let via: 'judged' | Recipient | undefined
    if (addressed === undefined) {
      addressed = false
      const others = this.#has('participant_kind') && (this.config.agents ?? []).length > 0
      const standing = others ? state.defaultAgent : undefined
      // With another agent as the default, an ambiguous message is not for this one (NICE-ADDR-009).
      if (!hadAddressed && (standing === undefined || standing === this.config.self)) {
        const before = state.turn ? messages(state.turn) : []
        const answer = await ask(() => judge.addressed(message, before, this.#history([...before, message])))
        if (answer === true || (answer === 'unclear' && standing !== undefined)) via = 'judged'
        else if (answer === 'unclear' && others) {
          const presumed = this.#lastTurnedTo(message)
          if (presumed === this.config.self) via = 'presumed'
          else if (presumed === undefined && this.#sortsFirst()) via = 'unknown'
        }
        addressed = via !== undefined
      }
    }

    const quiet: Phase = { kind: 'quiet', at: now + this.config.timers.quietWindow }
    const turn = (state.turn ??= { entries: [], phase: quiet })
    turn.entries.push({ message, addressed, ...(via && { via }) })
    if (!hasAddressed(turn)) {
      state.turn = undefined
      out.push({ decision: 'ignore' })
      return
    }
    if (addressed && !hadAddressed) {
      out.push({ decision: 'wait' })
      turn.hardCap = now + this.config.timers.hardCap
    }
    if (isAddressedSender(turn, message.sender)) turn.phase = quiet
  }

  /** Rules 1 to 4 of NICE-ADDR-001. `undefined` means ambiguous. */
  #resolve(sender: string, mentions: string[], replyTo: string | undefined): boolean | undefined {
    if (this.config.kind === 'direct') return true
    if (!this.#has('mentions')) mentions = []
    // A reply to the sender's own message counts as no reply target (NICE-ADDR-007).
    if (!this.#has('replies') || this.state.log.some((m) => m.id === replyTo && m.sender === sender)) replyTo = undefined
    if (mentions.includes(this.config.self)) return true
    if (replyTo !== undefined && this.state.ownMessages.includes(replyTo)) return true
    if (mentions.length || replyTo !== undefined) return false
    return undefined
  }

  /**
   * The agent the sender's most recent earlier message turned to: the one agent it
   * mentions, or with no agent mentioned, the agent whose message it replies to (NICE-ADDR-010).
   */
  #lastTurnedTo(message: M): string | undefined {
    const agent = (id: string) => id === this.config.self || this.#isAgent(id)
    const log = this.state.log
    for (let i = log.length - 1; i >= 0; i--) {
      const earlier = log[i]!
      if (earlier.sender !== message.sender || earlier.id === message.id) continue
      const mentioned = this.#has('mentions') ? [...new Set(earlier.mentions ?? [])].filter(agent) : []
      if (mentioned.length === 1) return mentioned[0]
      if (mentioned.length || !this.#has('replies')) continue
      const target = log.find((m) => m.id === earlier.reply_to)
      if (target && agent(target.sender)) return target.sender
    }
    return undefined
  }

  /** Whether this agent's id comes first among the conversation's agents. That one asks when no recipient is presumed. */
  #sortsFirst(): boolean {
    const own = this.config.knownAs ?? this.config.self
    return (this.config.agents ?? []).every((other) => own < other)
  }

  /** Another agent's reply to a message this intake took on a judgement claims that message (NICE-ADDR-013). */
  #claim(message: M, out: Output<M>[]): void {
    const state = this.state
    const target = message.reply_to
    if (target === undefined || !this.#has('replies') || !this.#isAgent(message.sender)) return
    if (state.log.some((m) => m.sender === this.config.self && m.reply_to === target)) return
    const entry = state.turn?.entries.find((e) => e.message.id === target && e.via)
    if (entry) {
      entry.addressed = false
      entry.via = undefined
    }
    if (state.judged?.includes(target)) {
      state.judged = state.judged.filter((id) => id !== target)
      out.push({ notification: 'claimed', target, by: message.sender })
    }
  }

  #addressedSenderTyping(): boolean {
    const turn = this.state.turn
    return turn !== undefined && Object.keys(this.state.typing).some((sender) => isAddressedSender(turn, sender))
  }

  async #typingEnded(now: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const turn = this.state.turn
    if (!turn || this.#addressedSenderTyping()) return
    if (turn.phase.kind === 'ask_when_typing_ends') await this.#askComplete(now, judge, out)
    else if (turn.phase.kind === 'incomplete_typing') {
      turn.phase = { kind: 'incomplete', at: now + this.config.timers.incompleteTurnTimeout }
    }
  }

  async #askComplete(now: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const turn = this.state.turn!
    const turnMessages = messages(turn)
    if ((await ask(() => judge.complete(turnMessages, this.#history(turnMessages)))) === true) {
      await this.#handOver(true, now, judge, out)
    } else {
      turn.phase = { kind: 'incomplete', at: now + this.config.timers.incompleteTurnTimeout }
      out.push({ decision: 'wait' })
    }
  }

  /** Closes the turn with dispatch or prompt, unless section 8 turns it into ignore. */
  async #handOver(complete: boolean, now: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const state = this.state
    const closing = state.turn!
    state.turn = undefined
    const turn = messages(closing)
    const history = this.#history(turn)
    const agentCaused =
      this.#has('participant_kind') &&
      closing.entries.filter((e) => e.addressed).every((e) => this.#isAgent(e.message.sender))
    if (agentCaused) {
      // A one-way turn is not counted, judged or stopped by the backstop (NICE-LOOP-007, NICE-LOOP-008).
      const oneWay = state.agentHandedAt !== undefined
      state.loopSuppressed ||=
        !oneWay &&
        (this.config.backstop === state.agentCausedHandovers ||
          (state.agentCausedHandovers >= 1 && (await ask(() => judge.loop(turn, history))) !== false))
      if (state.loopSuppressed) {
        out.push({ decision: 'ignore', reason: 'loop' })
        return
      }
      if (!oneWay) state.agentCausedHandovers += 1
      state.agentHandedAt = now
    }
    let effect: Effect | undefined
    if (state.work) {
      const work = state.work
      effect = (await ask(() => judge.effect(turn, work, history))) ?? 'separate'
      state.work = [...work, ...turn]
    } else {
      state.work = turn
    }
    const timeout = this.config.timers.acknowledgementTimeout
    state.acknowledgeAt = timeout === undefined ? undefined : now + timeout
    const addressed = closing.entries.filter((e) => e.addressed)
    state.judged = [...(state.judged ?? []), ...addressed.filter((e) => e.via).map((e) => e.message.id)]
    // Only a turn with nothing clearly for this agent carries a recipient (NICE-ADDR-012).
    const doubtful = addressed.every((e) => e.via === 'presumed' || e.via === 'unknown')
    const recipient: Recipient = addressed.some((e) => e.via === 'unknown') ? 'unknown' : 'presumed'
    const extras = { ...(effect && { effect }), ...(doubtful && { recipient }) }
    if (complete) {
      const response = (await ask(() => judge.response(turn, history))) ?? 'full'
      out.push({ decision: 'dispatch', turn, response, ...extras, history })
    } else {
      out.push({ decision: 'prompt', turn, ...extras, history })
    }
  }

  /** The most recent messages outside the turn, plus any older one the turn replies to. */
  #history(turn: M[]): M[] {
    const inTurn = new Set(turn.map((m) => m.id))
    const earlier = this.state.log.filter((m) => !inTurn.has(m.id))
    const recent = earlier.length - this.config.historyLimit
    const repliedTo = new Set(this.#has('replies') ? turn.map((m) => m.reply_to) : [])
    return earlier.filter((m, i) => i >= recent || repliedTo.has(m.id))
  }

  #onEdit(edit: Event<M> & { type: 'edit' }, now: Time, out: Output<M>[]): void {
    const state = this.state
    const { target, mentions } = edit
    const edited = (m: M): M => (m.id === target ? { ...m, text: edit.text, ...(mentions && { mentions }) } : m)
    state.log = state.log.map(edited)
    if (state.work?.some((m) => m.id === target)) {
      state.work = state.work.map(edited)
      out.push({ notification: 'edit', target })
    }
    const turn = state.turn
    const entry = turn?.entries.find((e) => e.message.id === target)
    if (!turn || !entry) return
    const hadAddressed = hasAddressed(turn)
    const changed = mentions && !sameMentions(mentions, entry.message.mentions ?? [])
    const resolved = changed ? this.#resolve(entry.message.sender, mentions, entry.message.reply_to) : undefined
    entry.message = { ...entry.message, text: edit.text, ...(changed && { mentions }) }
    if (resolved !== undefined) {
      entry.addressed = resolved
      entry.via = undefined
    }
    if (!hasAddressed(turn)) {
      state.turn = undefined
      out.push({ decision: 'ignore' })
      return
    }
    if (!hadAddressed) {
      out.push({ decision: 'wait' })
      turn.hardCap = now + this.config.timers.hardCap
    }
    if (isAddressedSender(turn, edit.sender)) turn.phase = { kind: 'quiet', at: now + this.config.timers.quietWindow }
  }

  /** Marks a message seen. False if it already was. */
  #see(id: string): boolean {
    const seen = (this.state.seen ??= [])
    if (seen.includes(id)) return false
    seen.push(id)
    const keep = this.config.retention ?? Infinity
    if (seen.length > keep) seen.splice(0, seen.length - keep)
    return true
  }

  /** Adds a message to the log at `index`, sent at `sent`. */
  #record(message: M, sent: Time, index: number): void {
    const state = this.state
    const keep = this.config.retention ?? Infinity
    state.log.splice(index, 0, message)
    if (this.#has('backfill')) (state.sent ??= {})[message.id] = sent
    if (state.log.length > keep) {
      for (const dropped of state.log.splice(0, state.log.length - keep)) delete state.sent?.[dropped.id]
    }
  }

  async #onBackfill(backfilled: { message: M; sent: Time }[], now: Time, judge: Judge<M>, out: Output<M>[]): Promise<void> {
    const state = this.state
    for (const { message, sent } of [...backfilled].sort((a, b) => a.sent - b.sent)) {
      if (state.seen?.includes(message.id)) {
        // A seen message is never processed again, but may show a missed edit (NICE-SCAN-005).
        const held = state.log.find((m) => m.id === message.id)
        const changed =
          held && (held.text !== message.text || !sameMentions(held.mentions ?? [], message.mentions ?? []))
        if (changed && this.#has('edits')) {
          const { sender, id: target, text, mentions = [] } = message
          this.#onEdit({ type: 'edit', sender, target, text, mentions }, now, out)
        }
      } else if (message.sender !== this.config.self && sent >= (state.began ?? 0)) {
        // Missed, so handled as if it had just arrived (NICE-SCAN-003).
        await this.#onMessage(message, now, judge, out)
      } else {
        // Only joins the history, in its place (NICE-SCAN-004).
        this.#see(message.id)
        if (message.sender === this.config.self) {
          state.ownMessages.push(message.id)
          if (sent >= (state.agentHandedAt ?? Infinity)) state.agentHandedAt = undefined
        }
        const index = state.log.findIndex((m) => (state.sent?.[m.id] ?? -Infinity) > sent)
        this.#record(message, sent, index === -1 ? state.log.length : index)
      }
    }
  }

  #onDelete(target: string, out: Output<M>[]): void {
    const state = this.state
    state.log = state.log.filter((m) => m.id !== target)
    if (state.work?.some((m) => m.id === target)) {
      state.work = state.work.filter((m) => m.id !== target)
      state.judged = state.judged?.filter((id) => id !== target)
      out.push({ notification: 'delete', target })
    }
    const turn = state.turn
    if (!turn?.entries.some((e) => e.message.id === target)) return
    turn.entries = turn.entries.filter((e) => e.message.id !== target)
    if (!hasAddressed(turn)) {
      state.turn = undefined
      out.push({ decision: 'ignore' })
    }
  }
}
