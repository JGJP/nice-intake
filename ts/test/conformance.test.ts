// Runs the conformance scenarios of the nice-protocol commit named in `SPEC_COMMIT`,
// downloading them on first use. `NICE_SCENARIOS` points the run at a local checkout's
// `conformance/scenarios` instead.

import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { test } from 'node:test'
import { parse } from 'yaml'
import { Conversation } from '../src/index.ts'
import type { Capability, Effect, Event, Judge, Message, Output, Response } from '../src/index.ts'

interface Scenario {
  id: string
  conversation: 'direct' | 'group'
  self: string
  extensions?: string[]
  participants: { id: string; kind?: string }[]
  capabilities: Capability[]
  timers: {
    typing_expiry?: number
    quiet_window?: number
    extended_quiet_window?: number
    incomplete_turn_timeout: number
    hard_cap: number
    acknowledgement_timeout?: number
    rescan_interval?: number
  }
  backstop?: number
  history_limit?: number
  events: ScenarioEvent[]
  judgements?: Stub[]
  expect: Expected[]
}

interface ScenarioEvent {
  at: number
  type: Event['type']
  id?: string
  sender?: string
  text?: string
  mentions?: string[]
  reply_to?: string
  target?: string
  agent?: string
  messages?: { id: string; sender: string; sent: number; text?: string; mentions?: string[]; reply_to?: string }[]
}

interface Stub {
  judgement: string
  answer: string
}

interface Expected {
  at: number
  decision?: string
  turn?: string[]
  effect?: string
  response?: string
  history?: string[]
  reason?: string
  recipient?: string
  notification?: string
  target?: string
  by?: string
  request?: string
}

const root = join(import.meta.dirname, '../..')

function scenarioDir(): string {
  if (process.env.NICE_SCENARIOS) return process.env.NICE_SCENARIOS
  const commit = readFileSync(join(root, 'SPEC_COMMIT'), 'utf8').trim()
  const dir = join(root, 'target/spec', commit, 'conformance/scenarios')
  if (!existsSync(dir)) execFileSync(join(root, 'scripts/fetch_spec.sh'))
  return dir
}

function stubs(remaining: Stub[], errors: string[]): Judge {
  /** The stubbed answer to `judgement`, or `undefined` if it is stubbed to fail. */
  const next = (judgement: string) => {
    const stub = remaining.shift()
    if (stub?.judgement === judgement) return stub.answer === 'fail' ? undefined : stub.answer
    errors.push(stub ? `asked ${judgement}, but the next stub is ${stub.judgement}` : `asked ${judgement} with no stub left`)
    return undefined
  }
  const yes = (judgement: string, answer: string) => {
    const given = next(judgement)
    return given === undefined ? undefined : given === answer
  }
  return {
    addressed: () => {
      const given = next('addressed')
      return given === undefined || given === 'unclear' ? given : given === 'addressed'
    },
    complete: () => yes('complete', 'complete'),
    loop: () => yes('loop', 'loop'),
    effect: () => next('effect') as Effect | undefined,
    // Scenarios stub the response judgement only where it matters. Unstubbed, it answers full.
    response: () => (remaining[0]?.judgement === 'response' ? (next('response') as Response | undefined) : 'full'),
  }
}

function event(e: ScenarioEvent): Event {
  const sender = e.sender ?? ''
  switch (e.type) {
    case 'message':
      return { type: 'message', message: { id: e.id!, sender, text: e.text, mentions: e.mentions, reply_to: e.reply_to } }
    case 'edit':
      return { type: 'edit', sender, target: e.target!, text: e.text, mentions: e.mentions }
    case 'delete':
      return { type: 'delete', target: e.target! }
    case 'agent_done':
      return { type: 'agent_done' }
    case 'default_agent':
      return { type: 'default_agent', agent: e.agent }
    case 'backfill':
      return { type: 'backfill', messages: e.messages!.map(({ sent, ...message }) => ({ message, sent })) }
    default:
      return { type: e.type, sender }
  }
}

const ids = (list: Message[]) => list.map((m) => m.id)

/** The output as the scenario would list it. */
function describe(at: number, output: Output): string {
  if ('request' in output) return `${at} request ${output.request}`
  if ('notification' in output) {
    const by = 'by' in output ? ` by ${output.by}` : ''
    return `${at} notification ${output.notification}${'target' in output ? ` ${output.target}` : ''}${by}`
  }
  if (output.decision === 'wait') return `${at} wait`
  if (output.decision === 'ignore') return `${at} ignore${output.reason ? ` reason ${output.reason}` : ''}`
  const effect = output.effect ? ` ${output.effect}` : ''
  const minimal = output.decision === 'dispatch' && output.response === 'minimal' ? ' minimal' : ''
  const recipient = output.recipient ? ` recipient ${output.recipient}` : ''
  return `${at} ${output.decision} [${ids(output.turn).join(', ')}]${effect}${minimal}${recipient}`
}

function describeExpected(e: Expected): string {
  if (e.request) return `${e.at} request ${e.request}`
  if (!e.decision) return `${e.at} notification ${e.notification}${e.target ? ` ${e.target}` : ''}${e.by ? ` by ${e.by}` : ''}`
  if (!e.turn) return `${e.at} ${e.decision}${e.reason ? ` reason ${e.reason}` : ''}`
  const effect = e.effect ? ` ${e.effect}` : ''
  const minimal = e.response === 'minimal' ? ' minimal' : ''
  const recipient = e.recipient ? ` recipient ${e.recipient}` : ''
  return `${e.at} ${e.decision} [${e.turn.join(', ')}]${effect}${minimal}${recipient}`
}

async function run(scenario: Scenario): Promise<string[]> {
  const timers = scenario.timers
  const quietWindow = scenario.capabilities.includes('typing') ? timers.quiet_window : timers.extended_quiet_window
  if (quietWindow === undefined) return ['the scenario lacks the quiet window its capabilities call for']
  const conversation = new Conversation({
    kind: scenario.conversation,
    self: scenario.self,
    capabilities: scenario.capabilities,
    agents: scenario.participants.filter((p) => p.kind === 'agent').map((p) => p.id),
    timers: {
      typingExpiry: timers.typing_expiry ?? Number.MAX_SAFE_INTEGER / 2,
      quietWindow,
      incompleteTurnTimeout: timers.incomplete_turn_timeout,
      hardCap: timers.hard_cap,
      acknowledgementTimeout: timers.acknowledgement_timeout,
      rescanInterval: timers.rescan_interval,
    },
    backstop: scenario.backstop,
    historyLimit: scenario.history_limit ?? 50,
  })
  const errors: string[] = []
  const remaining = scenario.judgements ?? []
  const judge = stubs(remaining, errors)
  const actual: { at: number; output: Output }[] = []
  const record = (at: number, outputs: Output[]) => actual.push(...outputs.map((output) => ({ at, output })))
  // The intake starts at 0.
  record(0, conversation.start(0))

  // An event at exactly a lapse time is processed before the lapse.
  const lapseUntil = async (limit: number) => {
    for (let at = conversation.nextDeadline(); at !== undefined && at < limit; at = conversation.nextDeadline()) {
      record(at, await conversation.tick(at, judge))
    }
  }
  for (const e of scenario.events) {
    await lapseUntil(e.at)
    record(e.at, await conversation.handle(event(e), e.at, judge))
    // The state must survive being stored and loaded between any two calls.
    conversation.state = JSON.parse(JSON.stringify(conversation.state))
  }
  const last = scenario.events.at(-1)?.at ?? 0
  await lapseUntil(last + 1)
  // The rescan interval does not keep a scenario running.
  for (
    let at = conversation.nextDeadline();
    at !== undefined && !(conversation.idle && at === conversation.state.rescanAt);
    at = conversation.nextDeadline()
  ) {
    record(at, await conversation.tick(at, judge))
  }

  const expected = scenario.expect.map(describeExpected)
  const described = actual.map(({ at, output }) => describe(at, output))
  if (described.join('\n') !== expected.join('\n')) {
    errors.push(`expected:\n    ${expected.join('\n    ')}\n  actual:\n    ${described.join('\n    ')}`)
  } else {
    // A history is only checked where the scenario lists one.
    scenario.expect.forEach((e, i) => {
      const { output } = actual[i]!
      const history = 'history' in output ? ids(output.history) : []
      if (e.history && e.history.join() !== history.join()) {
        errors.push(`${described[i]}: expected history [${e.history.join(', ')}], actual [${history.join(', ')}]`)
      }
    })
  }
  if (remaining.length) errors.push(`${remaining.length} stubbed answers were never asked for`)
  if (conversation.hasOpenTurn) errors.push('a turn is still open at the end')
  return errors
}

const dir = scenarioDir()
for (const file of readdirSync(dir).sort()) {
  const scenario: Scenario = parse(readFileSync(join(dir, file), 'utf8'))
  // This intake implements no extensions, so their scenarios do not apply (NICE-EXT-001).
  if (scenario.extensions?.length) continue
  test(scenario.id, async () => {
    const errors = await run(scenario)
    assert.ok(!errors.length, errors.join('\n  '))
  })
}
