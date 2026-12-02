import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ptyClaim } from "./api";

/** `seq` counts the bytes the native side has emitted for this PTY, this event included. */
type PtyData = { id: number; data: string; seq: number };
type PtyExit = { id: number; code: number | null };
export interface PtyHandler {
  /** Call `done` once the terminal has taken `data` in (xterm's write callback): that is the acknowledgement. */
  data(data: string, done: () => void): void;
  exit(code: number | null): void;
}

type PtyEvent = { data: string; seq: number } | { exit: number | null };

/**
 * Flow control: the native pump stops reading a PTY while too much of its output is unacknowledged, so a flood
 * waits in the program writing it instead of piling up between the main thread and this page. Acknowledgements are
 * batched: the highest `seq` written per PTY goes back at most once per `ACK_MS`. It stays pending until the native
 * side confirms it; a failed call is retried with backoff while the PTY is still attached here, since one lost
 * acknowledgement would otherwise leave a full window, and the terminal, stalled for good.
 */
const ACK_MS = 5;
const ACK_RETRY_MAX_MS = 2000;
const acks = new Map<number, number>();
const sending = new Set<number>();
let ackTimer: ReturnType<typeof setTimeout> | null = null;
let ackFailures = 0;

function ack(id: number, seq: number): void {
  if ((acks.get(id) ?? -1) >= seq) return;
  acks.set(id, seq);
  scheduleAcks(ACK_MS);
}

function scheduleAcks(ms: number): void {
  ackTimer ??= setTimeout(flushAcks, ms);
}

/** Still worth retrying: a live panel shows it. A disposed panel's PTY is being killed, which releases its pump. */
function attachedHere(id: number): boolean {
  return !!handlers.get(id);
}

function flushAcks(): void {
  ackTimer = null;
  for (const [id, seq] of acks) {
    if (sending.has(id)) continue;
    sending.add(id);
    invoke("pty_ack", { id, seq }).then(
      () => {
        sending.delete(id);
        ackFailures = 0;
        if (acks.get(id) === seq) acks.delete(id);
        else scheduleAcks(ACK_MS);
      },
      () => {
        sending.delete(id);
        if (!attachedHere(id)) {
          if (acks.get(id) === seq) acks.delete(id);
          return;
        }
        ackFailures++;
        scheduleAcks(Math.min(ACK_RETRY_MAX_MS, ACK_MS * 2 ** ackFailures));
      },
    );
  }
}
// A detached client can still emit output before the native pump's final exit event.
const handlers = new Map<number, PtyHandler | null>();
const early = new Map<number, PtyEvent[]>();
let pendingAttaches = 0;

/**
 * Output held for an attach that has not answered yet, per PTY. It is not acknowledged until the terminal writes
 * it, so the native side stops after its in-flight window; past this many characters the oldest is dropped anyway.
 */
export const EARLY_LIMIT = 1 << 20;

/** Output no terminal will write is acknowledged at once, so it never holds the PTY back. */
function discard(id: number, items: PtyEvent[] | undefined): void {
  for (const item of items ?? []) if ("data" in item) ack(id, item.seq);
}

/** The native pump can emit before term_attach returns its id. Release unused events when all requests settle. */
export function beginPtyAttach(): () => void {
  pendingAttaches++;
  return () => {
    if (--pendingAttaches !== 0) return;
    for (const [id, items] of early) discard(id, items);
    early.clear();
  };
}

function hold(id: number, item: PtyEvent): void {
  const queued = early.get(id) ?? [];
  if (!early.has(id)) {
    early.set(id, queued);
    // Turn on flow control for this PTY now (nothing written yet): its pump then waits for the terminal instead of
    // filling this queue while the attach is slow.
    if ("data" in item) ack(id, 0);
  }
  queued.push(item);
  let size = queued.reduce((n, q) => n + ("data" in q ? q.data.length : 0), 0);
  while (size > EARLY_LIMIT) {
    const oldest = queued.findIndex((q) => "data" in q);
    const [gone] = queued.splice(oldest, 1);
    if ("data" in gone) {
      size -= gone.data.length;
      ack(id, gone.seq);
    }
  }
}

function deliver(id: number, item: PtyEvent): void {
  const h = handlers.get(id);
  if (h === undefined) {
    if (pendingAttaches) hold(id, item);
    else discard(id, [item]);
  } else if ("data" in item) {
    if (h) h.data(item.data, () => ack(id, item.seq));
    else discard(id, [item]);
  } else {
    handlers.delete(id);
    h?.exit(item.exit);
  }
}

/** Claim attempts per round, and the first pause between them (doubling). */
export const CLAIM_TRIES = 5;
const CLAIM_RETRY_MS = 100;
let claiming: Promise<void> | null = null;

/**
 * This document's claim on the window's terminals (a reload retires what an earlier document attached; attaches are
 * refused until it is made). Retried with backoff; when a round runs out the promise rejects and the next call
 * starts a new round, so every attach (a reopened tab, a reconnect) tries again instead of staying dead.
 */
export function ensurePtyClaim(): Promise<void> {
  claiming ??= (async () => {
    for (let attempt = 1; ; attempt++) {
      try {
        await ptyClaim();
        return;
      } catch (e) {
        if (attempt >= CLAIM_TRIES) throw e;
        await new Promise((r) => setTimeout(r, CLAIM_RETRY_MS * 2 ** (attempt - 1)));
      }
    }
  })().catch((e: unknown) => {
    claiming = null;
    throw e;
  });
  return claiming;
}

export async function startPtyBus(): Promise<void> {
  // A reload: whatever an earlier document of this window attached is retired before anything attaches again.
  // Not awaited: attaches wait for it themselves, and a failure shows on the terminal that needed it.
  ensurePtyClaim().catch((e: unknown) => console.error("bca: claiming the terminals failed", e));
  await listen<PtyData>("pty-data", ({ payload }) => deliver(payload.id, { data: payload.data, seq: payload.seq }));
  await listen<PtyExit>("pty-exit", ({ payload }) => deliver(payload.id, { exit: payload.code }));
}

export function register(id: number, h: PtyHandler): void {
  handlers.set(id, h);
  // This page owns the PTY now, output or not: flow control is on before its first write (the native side starts
  // that way too; this says so for a PTY that has been quiet).
  ack(id, 0);
  const queued = early.get(id);
  early.delete(id);
  if (queued) for (const item of queued) deliver(id, item);
}

/** Called when a panel disposes its client. An exit already buffered before the attach reply is final. */
export function unregister(id: number): void {
  const last = early.get(id)?.at(-1);
  if (last && "exit" in last) handlers.delete(id);
  else handlers.set(id, null);
  discard(id, early.get(id));
  early.delete(id);
}
