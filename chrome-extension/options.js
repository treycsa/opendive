const statusElement = document.querySelector("#status");
const codeInput = document.querySelector("#pair-code");
const pairButton = document.querySelector("#pair-button");
const form = document.querySelector("#pair-form");

const statusText = {
  connecting: "Connecting to OpenDive…",
  disconnected: "OpenDive is not running. This extension will reconnect when it starts.",
  authenticating: "Checking the saved OpenDive session…",
  pair_required: "OpenDive needs this extension to be paired. Enter the one-time code shown by the app.",
  pairing: "Pairing with OpenDive…",
  pair_confirming: "Confirming the one-time pairing with OpenDive…",
  paired_reconnecting: "Pairing saved. Reconnecting to verify the session…",
  authenticated: "Connected and paired with OpenDive.",
  rejected: "The session was rejected. Restart OpenDive or pair again.",
};

async function refreshStatus() {
  try {
    const result = await chrome.runtime.sendMessage({ type: "pair_status" });
    const status = result?.status ?? "disconnected";
    statusElement.textContent = statusText[status] ?? "OpenDive connection status is unavailable.";
    pairButton.disabled = status !== "pair_required";
    codeInput.disabled = status !== "pair_required";
  } catch {
    statusElement.textContent = "OpenDive connection status is unavailable.";
    pairButton.disabled = true;
    codeInput.disabled = true;
  }
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const code = codeInput.value;
  codeInput.value = "";
  pairButton.disabled = true;
  try {
    const result = await chrome.runtime.sendMessage({ type: "pair", code });
    statusElement.textContent = result?.ok
      ? "Pairing request sent to OpenDive."
      : (result?.error ?? "Pairing request was not sent.");
  } catch {
    statusElement.textContent = "Pairing request could not be sent.";
  }
  await refreshStatus();
});

void refreshStatus();
setInterval(refreshStatus, 1000);
