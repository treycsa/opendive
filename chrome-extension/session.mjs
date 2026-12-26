import { handleRequestFrame, MAX_FRAME_BYTES } from "./protocol.mjs";

const MAX_PAIR_CODE_LENGTH = 256;
const MAX_TOKEN_LENGTH = 256;
const DEFAULT_PAIR_TIMEOUT_MS = 10_000;

class SessionProtocolError extends Error {}

const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const byteLength = (value) => new TextEncoder().encode(value).byteLength;

function isToken(value) {
  return typeof value === "string" && value.length >= 32 && value.length <= MAX_TOKEN_LENGTH;
}

function parseControlFrame(frame) {
  if (typeof frame !== "string" || byteLength(frame) > MAX_FRAME_BYTES) {
    throw new SessionProtocolError("Invalid or oversized session frame.");
  }
  let value;
  try {
    value = JSON.parse(frame);
  } catch {
    throw new SessionProtocolError("Session frame is not valid JSON.");
  }
  if (!isRecord(value) || value.version !== 1 || typeof value.type !== "string") {
    throw new SessionProtocolError("Session frame has an invalid shape.");
  }
  return value;
}

function exactKeys(value, expected) {
  const keys = Object.keys(value).sort();
  const required = [...expected].sort();
  if (keys.length !== required.length || keys.some((key, index) => key !== required[index])) {
    throw new SessionProtocolError("Session frame contains unexpected fields.");
  }
}

export class AuthenticatedSession {
  constructor({ chromeApi, socket, pairTimeoutMs = DEFAULT_PAIR_TIMEOUT_MS }) {
    this.chromeApi = chromeApi;
    this.socket = socket;
    this.pairTimeoutMs = pairTimeoutMs;
    this.status = "connecting";
    this.token = null;
    this.pendingPair = false;
    this.pendingToken = null;
    this.pairTimer = null;
  }

  async open() {
    const saved = await this.chromeApi.storage.local.get(["sessionToken", "pendingSessionToken"]);
    if (saved?.pendingSessionToken) await this.chromeApi.storage.local.remove("pendingSessionToken");
    this.token = isToken(saved?.sessionToken) ? saved.sessionToken : null;
    this.status = "authenticating";
    this.socket.send(JSON.stringify({ version: 1, type: "hello", token: this.token }));
    return this.status;
  }

  pair(code) {
    if (this.status !== "pair_required" || this.pendingPair || typeof code !== "string"
      || code.trim().length === 0 || code.length > MAX_PAIR_CODE_LENGTH) {
      return false;
    }
    this.pendingPair = true;
    this.status = "pairing";
    try {
      this.socket.send(JSON.stringify({ version: 1, type: "pair", code }));
      return true;
    } catch {
      this.pendingPair = false;
      this.status = "rejected";
      try { this.socket.close(); } catch {}
      return false;
    }
  }

  clearPairTimer() {
    if (this.pairTimer !== null) {
      clearTimeout(this.pairTimer);
      this.pairTimer = null;
    }
  }

  async discardPendingToken() {
    this.pendingToken = null;
    try {
      await this.chromeApi.storage.local.remove("pendingSessionToken");
    } catch {}
  }

  async rejectSession() {
    this.clearPairTimer();
    this.pendingPair = false;
    this.status = "rejected";
    await this.discardPendingToken();
    try { this.socket.close(); } catch {}
  }

  async rejectPairing() {
    this.clearPairTimer();
    this.pendingPair = false;
    await this.discardPendingToken();
    this.status = "pair_required";
  }

  async onDisconnect() {
    this.clearPairTimer();
    if (this.pendingToken !== null) await this.discardPendingToken();
    this.status = "disconnected";
  }

  async receive(frame) {
    if (this.status === "authenticated") return handleRequestFrame(frame, this.chromeApi);

    try {
      const message = parseControlFrame(frame);
      if (this.status === "authenticating") {
        if (message.type === "pair_required") {
          exactKeys(message, ["version", "type"]);
          this.status = "pair_required";
          return null;
        }
        if (message.type === "welcome") {
          exactKeys(message, ["version", "type", "authenticated"]);
          if (message.authenticated !== true || this.token === null) {
            throw new SessionProtocolError("App did not authenticate the stored session token.");
          }
          this.status = "authenticated";
          return null;
        }
        throw new SessionProtocolError("Expected welcome or pair_required before browser commands.");
      }

      if (this.status === "pairing") {
        if (message.type === "pair_rejected") {
          exactKeys(message, ["version", "type"]);
          await this.rejectPairing();
          return null;
        }
        if (message.type !== "paired_pending") throw new SessionProtocolError("Expected paired_pending or pair_rejected after pairing.");
        exactKeys(message, ["version", "type", "token"]);
        if (!this.pendingPair || !isToken(message.token)) throw new SessionProtocolError("App returned an invalid pending pairing token.");
        this.pendingToken = message.token;
        await this.chromeApi.storage.local.set({ pendingSessionToken: this.pendingToken });
        this.status = "pair_confirming";
        this.pairTimer = setTimeout(() => { void this.rejectSession(); }, this.pairTimeoutMs);
        this.socket.send(JSON.stringify({ version: 1, type: "pair_confirm", token: this.pendingToken }));
        return null;
      }

      if (this.status === "pair_confirming") {
        if (message.type === "pair_rejected") {
          exactKeys(message, ["version", "type"]);
          await this.rejectPairing();
          return null;
        }
        if (message.type !== "pair_ready") throw new SessionProtocolError("Expected pair_ready or pair_rejected after confirmation.");
        exactKeys(message, ["version", "type"]);
        if (!this.pendingPair || this.pendingToken === null) throw new SessionProtocolError("No pending token is available to complete pairing.");
        this.clearPairTimer();
        const finalToken = this.pendingToken;
        await this.chromeApi.storage.local.set({ sessionToken: finalToken });
        await this.discardPendingToken();
        this.token = finalToken;
        this.pendingPair = false;
        this.status = "paired_reconnecting";
        this.socket.close();
        return null;
      }

      throw new SessionProtocolError("Browser commands are unavailable until OpenDive authenticates this extension.");
    } catch {
      await this.rejectSession();
      return null;
    }
  }
}
