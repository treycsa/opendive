import assert from "node:assert/strict";
import test from "node:test";
import { handleRequestFrame, MAX_FRAME_BYTES } from "./protocol.mjs";

function request(command, requestId = "test-request") {
  return JSON.stringify({ version: 1, request_id: requestId, command });
}

function makeChrome({ bookmarks = [], tabs = [], groups = [], behavior = {} } = {}) {
  const state = {
    bookmarks: structuredClone(bookmarks),
    tabs: structuredClone(tabs),
    groups: structuredClone(groups),
  };
  const chrome = {
    bookmarks: {
      async getTree() {
        return structuredClone(state.bookmarks);
      },
      async get(ids) {
        const wanted = new Set(Array.isArray(ids) ? ids : [ids]);
        const found = state.bookmarks.flatMap((root) => flatten(root)).filter((node) => wanted.has(node.id)).map((node) => structuredClone(node));
        return behavior.duplicateBookmarkGet && found.length === 1 ? [...found, structuredClone(found[0])] : found;
      },
      async move(id, changes) {
        if (behavior.bookmarkMoveNoop) return;
        const node = state.bookmarks.flatMap((root) => flatten(root)).find((item) => item.id === id);
        if (node) node.parentId = changes.parentId;
      },
    },
    tabs: {
      async query(queryInfo = {}) {
        return structuredClone(state.tabs.filter((tab) => queryInfo.windowId === undefined || tab.windowId === queryInfo.windowId));
      },
      async get(id) {
        const tab = state.tabs.find((item) => item.id === id);
        if (!tab) throw new Error("missing tab");
        return structuredClone(tab);
      },
      async update(id, changes) {
        const tab = state.tabs.find((item) => item.id === id);
        if (!tab) throw new Error("missing tab");
        if (!behavior.pinNoop) Object.assign(tab, changes);
        return structuredClone(tab);
      },
      async group({ tabIds, groupId }) {
        let targetId = groupId;
        if (targetId === undefined) {
          targetId = Math.max(-1, ...state.groups.map((group) => group.id)) + 1;
          const firstTab = state.tabs.find((tab) => tab.id === tabIds[0]);
          state.groups.push({ id: targetId, title: "", color: "grey", collapsed: false, windowId: firstTab.windowId });
        }
        if (!behavior.groupNoop) {
          for (const tab of state.tabs) if (tabIds.includes(tab.id)) tab.groupId = targetId;
        }
        return targetId;
      },
      async ungroup(tabIds) {
        for (const tab of state.tabs) if (tabIds.includes(tab.id)) tab.groupId = -1;
      },
    },
    tabGroups: {
      async query(queryInfo = {}) {
        return structuredClone(state.groups.filter((group) => queryInfo.windowId === undefined || group.windowId === queryInfo.windowId));
      },
      async get(id) {
        const group = state.groups.find((item) => item.id === id);
        if (!group) throw new Error("missing group");
        return structuredClone(group);
      },
      async update(id, changes) {
        const group = state.groups.find((item) => item.id === id);
        if (!group) throw new Error("missing group");
        Object.assign(group, changes);
        return structuredClone(group);
      },
    },
  };
  return { chrome, state };
}

function flatten(node) {
  return [node, ...(node.children ?? []).flatMap(flatten)];
}

const tabExpectation = {
  id: 8,
  title: "Docs",
  url: "https://docs.example.test/",
  window_id: 1,
  pinned: false,
  group_id: -1,
};

function tab(overrides = {}) {
  const expectation = { ...tabExpectation, ...overrides };
  return {
    id: expectation.id,
    title: expectation.title,
    url: expectation.url,
    windowId: expectation.window_id,
    pinned: expectation.pinned,
    groupId: expectation.group_id,
  };
}

test("rejects an oversized request frame before calling Chrome APIs", async () => {
  const { chrome } = makeChrome();
  const response = await handleRequestFrame(" ".repeat(MAX_FRAME_BYTES + 1), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "frame_too_large");
});

test("move_bookmark rejects a stale bookmark precondition", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "11", title: "Changed title", url: "https://example.test/", parentId: "1" },
      ] },
    ] },
  ] });
  const response = await handleRequestFrame(request({
    op: "move_bookmark",
    bookmark: { id: "11", title: "Original title", url: "https://example.test/", parent_id: "1" },
    destination: { id: "1", title: "Bookmarks bar" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
});

test("move_bookmark rejects a duplicate ID match instead of choosing a node", async () => {
  const { chrome } = makeChrome({
    bookmarks: [{ id: "0", title: "", children: [{
      id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "11", title: "Guide", url: "https://example.test/", parentId: "1" },
      ],
    }] }],
    behavior: { duplicateBookmarkGet: true },
  });
  const response = await handleRequestFrame(request({
    op: "move_bookmark",
    bookmark: { id: "11", title: "Guide", url: "https://example.test/", parent_id: "1" },
    destination: { id: "1", title: "Bookmarks bar" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "ambiguous");
});

test("set_group rejects duplicate tab IDs instead of applying an ambiguous batch", async () => {
  const { chrome } = makeChrome({ tabs: [tab()] });
  const expectation = { ...tabExpectation };
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [expectation, expectation],
    target: { kind: "ungroup" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "duplicate_item");
});

test("move_bookmark rejects a destination whose current folder title differs", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "11", title: "Guide", url: "https://example.test/", parentId: "1" },
      ] },
      { id: "2", title: "Other", parentId: "0", children: [] },
    ] },
  ] });
  const response = await handleRequestFrame(request({
    op: "move_bookmark",
    bookmark: { id: "11", title: "Guide", url: "https://example.test/", parent_id: "1" },
    destination: { id: "2", title: "Expected destination" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
});

test("set_pinned verifies Chrome readback and reports an unsuccessful toggle", async () => {
  const { chrome } = makeChrome({ tabs: [tab()], behavior: { pinNoop: true } });
  const response = await handleRequestFrame(request({ op: "set_pinned", tab: tabExpectation, pinned: true }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "verification_failed");
});

test("set_group verifies tab and group readback before reporting success", async () => {
  const { chrome } = makeChrome({ tabs: [tab()], behavior: { groupNoop: true } });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [tabExpectation],
    target: { kind: "create", title: "Research", color: "blue" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "verification_failed");
});

test("inspect returns a matching bookmark with its folder path and respects the result cap", async () => {
  const bookmarkNodes = Array.from({ length: 3 }, (_, index) => ({
    id: `b${index}`,
    title: `Guide ${index}`,
    url: `https://example.test/${index}`,
    parentId: "1",
  }));
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: bookmarkNodes },
    ] },
  ] });
  const response = await handleRequestFrame(request({ op: "inspect", query: { bookmarks: "guide", limit: 2 } }), chrome);
  assert.equal(response.ok, true);
  assert.equal(response.data.kind, "inspection");
  assert.equal(response.data.snapshot.bookmarks.length, 2);
  assert.deepEqual(response.data.snapshot.bookmarks[0].path, [{ id: "1", title: "Bookmarks bar" }]);
  assert.equal(response.data.snapshot.truncated, true);
});

test("set_group verifies creation and returns confirmed group metadata", async () => {
  const { chrome } = makeChrome({ tabs: [tab()] });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [tabExpectation],
    target: { kind: "create", title: "Research", color: "blue" },
  }), chrome);
  assert.equal(response.ok, true);
  assert.equal(response.data.entity.group.title, "Research");
  assert.equal(response.data.entity.group.window_id, 1);
  assert.equal(Object.hasOwn(response.data.entity.group, "members"), false);
});

test("inspect caps group members inside the 50-item result budget", async () => {
  const groupTabs = Array.from({ length: 50 }, (_, index) => tab({
    id: index + 1,
    title: `Tab ${index + 1}`,
    group_id: 9,
  }));
  const { chrome } = makeChrome({
    tabs: groupTabs,
    groups: [{ id: 9, title: "Research", color: "blue", collapsed: false, windowId: 1 }],
  });
  const response = await handleRequestFrame(request({ op: "inspect", query: { groups: "research", limit: 50 } }), chrome);
  assert.equal(response.ok, true);
  const group = response.data.snapshot.groups[0];
  assert.equal(group.members.length, 49);
  assert.equal(1 + group.members.length, 50);
  assert.equal(response.data.snapshot.truncated, true);
});
