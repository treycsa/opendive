import { AuthenticatedSession } from "./session.mjs";

const ENDPOINT = "ws://127.0.0.1:47621/";
const KEEPALIVE_MS = 20_000;
const MAX_RECONNECT_MS = 20_000;

let socket = null;
let reconnectTimer = null;
let keepaliveTimer = null;
let reconnectAttempt = 0;
let activeSession = null;
let inboundQueue = Promise.resolve();

function clearKeepalive() {
  if (keepaliveTimer !== null) {
    clearInterval(keepaliveTimer);
    keepaliveTimer = null;
  }
}

function scheduleReconnect() {
  clearKeepalive();
  void activeSession?.onDisconnect();
  socket = null;
  activeSession = null;
  if (reconnectTimer !== null) return;
  const delay = Math.min(500 * (2 ** Math.min(reconnectAttempt, 5)), MAX_RECONNECT_MS);
  reconnectAttempt += 1;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    connect();
  }, delay);
}

function connect() {
  if (socket && (socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN)) return;
  if (reconnectTimer !== null) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }

  let current;
  try {
    current = new WebSocket(ENDPOINT);
  } catch {
    scheduleReconnect();
    return;
  }
  socket = current;

  current.addEventListener("open", () => {
    if (socket !== current) return;
    reconnectAttempt = 0;
    inboundQueue = Promise.resolve();
    activeSession = new AuthenticatedSession({ chromeApi: chrome, socket: current });
    void activeSession.open().catch(() => current.close());
    clearKeepalive();
    keepaliveTimer = setInterval(() => {
      if (socket !== current || current.readyState !== WebSocket.OPEN) {
        clearKeepalive();
        return;
      }
      // This carries no browser state. The app server should ignore this keepalive frame.
      current.send("keepalive");
    }, KEEPALIVE_MS);
  });

  current.addEventListener("message", (event) => {
    if (socket !== current || !activeSession) return;
    const frame = event.data;
    inboundQueue = inboundQueue.then(async () => {
      if (socket !== current || !activeSession) return;
      const response = await activeSession.receive(frame);
      if (response && socket === current && current.readyState === WebSocket.OPEN) {
        current.send(JSON.stringify(response));
      }
    }).catch(() => {
      if (socket === current) current.close();
    });
  });

  current.addEventListener("close", () => {
    if (socket === current) scheduleReconnect();
  });
  current.addEventListener("error", () => {
    if (socket === current) current.close();
  });
}

chrome.runtime.onInstalled.addListener(connect);
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
  if (sender.id !== chrome.runtime.id || !message || typeof message !== "object") return false;
  if (message.type === "pair_status") {
    if (Object.keys(message).length !== 1) return false;
    sendResponse({ status: activeSession?.status ?? (socket ? "connecting" : "disconnected") });
    return false;
  }
  if (message.type === "pair") {
    if (Object.keys(message).length !== 2 || !Object.hasOwn(message, "code")) return false;
    if (typeof message.code !== "string" || message.code.length > 256) {
      sendResponse({ ok: false, error: "Enter the one-time code shown by OpenDive." });
      return false;
    }
    if (!activeSession?.pair(message.code)) {
      sendResponse({ ok: false, error: "Wait until OpenDive reports that pairing is required, then try again." });
      return false;
    }
    sendResponse({ ok: true });
    return false;
  }
  return false;
});
connect();
