import assert from "node:assert/strict";
import test from "node:test";
import { AuthenticatedSession } from "./session.mjs";

const validToken = "session-token-abcdefghijklmnopqrstuvwxyz-0123456789";

function makeSocket() {
  return {
    sent: [],
    closed: false,
    send(frame) { this.sent.push(frame); },
    close() { this.closed = true; },
  };
}

function makeChrome(token = null) {
  const calls = { queries: 0, writes: 0 };
  const stored = { sessionToken: token, pendingSessionToken: null };
  return {
    calls,
    storage: stored,
    chromeApi: {
      storage: {
        local: {
          async get(keys) {
            const wanted = Array.isArray(keys) ? keys : [keys];
            return Object.fromEntries(wanted.map((key) => [key, stored[key]]));
          },
          async set(value) { Object.assign(stored, value); calls.writes += 1; },
          async remove(key) { for (const item of Array.isArray(key) ? key : [key]) delete stored[item]; },
        },
      },
      tabs: {
        async query() { calls.queries += 1; return []; },
      },
      bookmarks: { async getTree() { return [{ id: "0", title: "", children: [] }]; } },
      tabGroups: { async query() { return []; } },
    },
  };
}

function frame(value) {
  return JSON.stringify(value);
}

test("absent token sends hello with null and rejects browser commands before pairing", async () => {
  const fake = makeChrome();
  const socket = makeSocket();
  const session = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket });
  await session.open();

  assert.deepEqual(JSON.parse(socket.sent[0]), { version: 1, type: "hello", token: null });
  await session.receive(frame({
    version: 1,
    request_id: "blocked",
    command: { op: "inspect", query: { tabs: "docs" } },
  }));
  assert.equal(session.status, "rejected");
  assert.equal(socket.closed, true);
  assert.equal(fake.calls.queries, 0);
});

test("incorrect stored token receives pair_required and cannot issue browser commands", async () => {
  const fake = makeChrome("wrong-token-value-that-is-long-enough-0123456789");
  const socket = makeSocket();
  const session = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket });
  await session.open();

  await session.receive(frame({ version: 1, type: "pair_required" }));
  assert.equal(session.status, "pair_required");
  await session.receive(frame({ version: 1, request_id: "blocked", command: { op: "inspect", query: { tabs: "docs" } } }));
  assert.equal(session.status, "rejected");
  assert.equal(socket.closed, true);
  assert.equal(fake.calls.queries, 0);
});

test("pair request is sent only after pair_required and a welcomed token enables inspect", async () => {
  const fake = makeChrome();
  const firstSocket = makeSocket();
  const firstSession = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket: firstSocket });
  await firstSession.open();

  assert.equal(firstSession.pair("one-time-code"), false);
  await firstSession.receive(frame({ version: 1, type: "pair_required" }));
  assert.equal(firstSession.pair("one-time-code"), true);
  assert.deepEqual(JSON.parse(firstSocket.sent[1]), { version: 1, type: "pair", code: "one-time-code" });
  await firstSession.receive(frame({ version: 1, type: "paired_pending", token: validToken }));
  assert.deepEqual(JSON.parse(firstSocket.sent[2]), { version: 1, type: "pair_confirm", token: validToken });
  assert.equal(fake.storage.pendingSessionToken, validToken);
  assert.equal(fake.storage.sessionToken, null);
  await firstSession.receive(frame({ version: 1, type: "pair_ready" }));
  assert.equal(fake.calls.writes, 2);
  assert.equal(fake.storage.sessionToken, validToken);
  assert.equal(fake.storage.pendingSessionToken, undefined);
  assert.equal(firstSession.status, "paired_reconnecting");
  assert.equal(firstSocket.closed, true);

  const nextSocket = makeSocket();
  const nextSession = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket: nextSocket });
  await nextSession.open();
  assert.deepEqual(JSON.parse(nextSocket.sent[0]), { version: 1, type: "hello", token: validToken });
  await nextSession.receive(frame({ version: 1, type: "welcome", authenticated: true }));
  assert.equal(nextSession.status, "authenticated");

  const response = await nextSession.receive(frame({
    version: 1,
    request_id: "accepted",
    command: { op: "inspect", query: { tabs: "docs" } },
  }));
  assert.equal(response.ok, true);
  assert.equal(response.request_id, "accepted");
  assert.equal(response.data.kind, "inspection");
  assert.equal(fake.calls.queries, 1);
});

test("pair rejection discards a pending token and returns to read-only pairing state", async () => {
  const fake = makeChrome();
  const socket = makeSocket();
  const session = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket });
  await session.open();
  await session.receive(frame({ version: 1, type: "pair_required" }));
  assert.equal(session.pair("one-time-code"), true);
  await session.receive(frame({ version: 1, type: "paired_pending", token: validToken }));
  assert.equal(fake.storage.pendingSessionToken, validToken);
  await session.receive(frame({ version: 1, type: "pair_rejected" }));
  assert.equal(fake.storage.pendingSessionToken, undefined);
  assert.equal(fake.storage.sessionToken, null);
  assert.equal(session.status, "pair_required");
  assert.equal(socket.closed, false);
});

test("pair confirmation timeout discards the pending token and closes the session", async () => {
  const fake = makeChrome();
  const socket = makeSocket();
  const session = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket, pairTimeoutMs: 5 });
  await session.open();
  await session.receive(frame({ version: 1, type: "pair_required" }));
  assert.equal(session.pair("one-time-code"), true);
  await session.receive(frame({ version: 1, type: "paired_pending", token: validToken }));
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(fake.storage.pendingSessionToken, undefined);
  assert.equal(fake.storage.sessionToken, null);
  assert.equal(session.status, "rejected");
  assert.equal(socket.closed, true);
});

test("stored token is accepted only after exact welcome confirmation", async () => {
  const fake = makeChrome(validToken);
  const socket = makeSocket();
  const session = new AuthenticatedSession({ chromeApi: fake.chromeApi, socket });
  await session.open();
  await session.receive(frame({ version: 1, type: "welcome", authenticated: false }));
  assert.equal(session.status, "rejected");
  assert.equal(socket.closed, true);
});
