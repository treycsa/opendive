import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import test from "node:test";

test("manifest keeps the authenticated extension identity and minimum permissions stable", async () => {
  const manifest = JSON.parse(await readFile(new URL("./manifest.json", import.meta.url), "utf8"));
  const derKey = Buffer.from(manifest.key, "base64");
  const digest = createHash("sha256").update(derKey).digest();
  const id = [...digest.subarray(0, 16)]
    .map((byte) => String.fromCharCode(97 + (byte >> 4)) + String.fromCharCode(97 + (byte & 15)))
    .join("");

  assert.equal(manifest.manifest_version, 3);
  assert.equal(id, "fkglnkdakcapojlmlmckppkbgilbgjma");
  assert.deepEqual([...manifest.permissions].sort(), ["bookmarks", "storage", "tabGroups", "tabs"]);
  assert.deepEqual(manifest.host_permissions, ["http://127.0.0.1/*"]);
  assert.equal(manifest.content_security_policy.extension_pages.includes("ws://127.0.0.1:47621"), true);
});
