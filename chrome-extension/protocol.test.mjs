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
  const calls = { bookmarkMoves: [], tabUpdates: [] };
  let nextBookmarkId = state.bookmarks.flatMap((root) => flatten(root))
    .map((node) => Number(node.id))
    .filter(Number.isSafeInteger)
    .reduce((next, id) => Math.max(next, id + 1), 1);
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
        calls.bookmarkMoves.push({ id, ...changes });
        if (behavior.bookmarkMoveFailId === id) throw new Error("injected bookmark move failure");
        if (behavior.bookmarkMoveNoop) return;
        const node = state.bookmarks.flatMap((root) => flatten(root)).find((item) => item.id === id);
        if (node) node.parentId = changes.parentId;
      },
      async create(changes) {
        const parent = state.bookmarks.flatMap((root) => flatten(root)).find((item) => item.id === changes.parentId);
        if (!parent || !Array.isArray(parent.children)) throw new Error("missing parent folder");
        const node = { id: String(nextBookmarkId++), title: changes.title, parentId: parent.id, children: [] };
        if (!behavior.folderCreateNoop) parent.children.push(node);
        return structuredClone(node);
      },
      async update(id, changes) {
        const node = state.bookmarks.flatMap((root) => flatten(root)).find((item) => item.id === id);
        if (!node) throw new Error("missing bookmark node");
        if (!behavior.folderUpdateNoop) Object.assign(node, changes);
        return structuredClone(node);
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
        calls.tabUpdates.push({ id, ...changes });
        if (behavior.pinFailId === id) throw new Error("injected pin update failure");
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
          for (const tab of state.tabs) {
            if (!tabIds.includes(tab.id)) continue;
            tab.groupId = targetId;
            if (behavior.navigateDuringGroup) tab.url = "https://changed.example.test/";
          }
        }
        return targetId;
      },
      async ungroup(tabIds) {
        for (const tab of state.tabs) {
          if (!tabIds.includes(tab.id)) continue;
          tab.groupId = -1;
          if (behavior.navigateDuringUngroup) tab.url = "https://changed.example.test/";
        }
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
  return { chrome, state, calls };
}

function flatten(node) {
  return [node, ...(node.children ?? []).flatMap(flatten)];
}

const tabExpectation = {
  id: "8",
  title: "Docs",
  url: "https://docs.example.test/",
  window_id: 1,
  pinned: false,
  group_id: -1,
};

function tab(overrides = {}) {
  const expectation = { ...tabExpectation, ...overrides };
  return {
    id: Number(expectation.id),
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
    destination: { id: "1", title: "Bookmarks bar", parent_id: null, path: "Bookmarks bar" },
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
    destination: { id: "1", title: "Bookmarks bar", parent_id: null, path: "Bookmarks bar" },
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

test("set_group rejects cross-window tab expectations during request validation", async () => {
  const { chrome } = makeChrome({ tabs: [tab(), tab({ id: 9, window_id: 2 })] });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [tabExpectation, { ...tabExpectation, id: "9", window_id: 2 }],
    target: { kind: "create", title: "Research", color: "blue" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "invalid_request");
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
    destination: { id: "2", title: "Expected destination", parent_id: null, path: "Expected destination" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
});

test("move_bookmark matches and verifies all destination folder fields", async () => {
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
    destination: { id: "2", title: "Other", parent_id: null, path: "Other" },
  }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.entity.bookmark, {
    id: "11",
    title: "Guide",
    url: "https://example.test/",
    parent_id: "2",
  });
});

test("move_bookmark allows an empty current title while matching stable bookmark identity", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "11", title: "", url: "https://example.test/", parentId: "1" },
      ] },
      { id: "2", title: "Other", parentId: "0", children: [] },
    ] },
  ] });
  const response = await handleRequestFrame(request({
    op: "move_bookmark",
    bookmark: { id: "11", title: "", url: "https://example.test/", parent_id: "1" },
    destination: { id: "2", title: "Other", parent_id: null, path: "Other" },
  }), chrome);
  assert.equal(response.ok, true);
  assert.equal(response.data.entity.bookmark.title, "");
});

function bookmarkTree() {
  return [{ id: "0", title: "", children: [
    { id: "1", title: "Bookmarks bar", parentId: "0", children: [
      { id: "11", title: "Guide A", url: "https://example.test/a", parentId: "1" },
      { id: "12", title: "Guide B", url: "https://example.test/b", parentId: "1" },
    ] },
    { id: "2", title: "Research", parentId: "0", children: [] },
  ] }];
}

const bulkBookmarks = [
  { id: "11", title: "Guide A", url: "https://example.test/a", parent_id: "1" },
  { id: "12", title: "Guide B", url: "https://example.test/b", parent_id: "1" },
];
const researchFolder = { id: "2", title: "Research", parent_id: null, path: "Research" };

test("move_bookmarks preflights every exact record before the first write", async () => {
  const { chrome, calls } = makeChrome({ bookmarks: bookmarkTree() });
  const response = await handleRequestFrame(request({
    op: "move_bookmarks",
    bookmarks: [bulkBookmarks[0], { ...bulkBookmarks[1], title: "Stale title" }],
    destination: researchFolder,
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
  assert.deepEqual(calls.bookmarkMoves, []);
});

test("move_bookmarks verifies all moves and returns the destination parent IDs", async () => {
  const { chrome, calls } = makeChrome({ bookmarks: bookmarkTree() });
  const response = await handleRequestFrame(request({
    op: "move_bookmarks",
    bookmarks: bulkBookmarks,
    destination: researchFolder,
  }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.entity, {
    kind: "bookmarks",
    bookmarks: [
      { id: "11", title: "Guide A", url: "https://example.test/a", parent_id: "2" },
      { id: "12", title: "Guide B", url: "https://example.test/b", parent_id: "2" },
    ],
  });
  assert.equal(calls.bookmarkMoves.length, 2);
});

test("move_bookmarks reports partial writes and requires reinspection", async () => {
  const { chrome, calls } = makeChrome({
    bookmarks: bookmarkTree(),
    behavior: { bookmarkMoveFailId: "12" },
  });
  const response = await handleRequestFrame(request({
    op: "move_bookmarks",
    bookmarks: bulkBookmarks,
    destination: researchFolder,
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "partial_move");
  assert.match(response.error.message, /verified_moved_ids=\["11"\]/);
  assert.match(response.error.message, /failed_id='12'/);
  assert.match(response.error.message, /may have changed/);
  assert.match(response.error.message, /Re-inspect every requested bookmark/);
  assert.equal(calls.bookmarkMoves.length, 2);
});

test("move_bookmarks rejects duplicate IDs before calling Chrome", async () => {
  const { chrome, calls } = makeChrome({ bookmarks: bookmarkTree() });
  const response = await handleRequestFrame(request({
    op: "move_bookmarks",
    bookmarks: [bulkBookmarks[0], bulkBookmarks[0]],
    destination: researchFolder,
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "duplicate_item");
  assert.deepEqual(calls.bookmarkMoves, []);
});

test("move_bookmark rejects a folder with a changed parent or full path", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "2", title: "Other", parentId: "1", children: [] },
        { id: "11", title: "Guide", url: "https://example.test/", parentId: "1" },
      ] },
    ] },
  ] });
  const response = await handleRequestFrame(request({
    op: "move_bookmark",
    bookmark: { id: "11", title: "Guide", url: "https://example.test/", parent_id: "1" },
    destination: { id: "2", title: "Other", parent_id: "1", path: "Other" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
});

test("create_folder verifies the exact parent and returns the new full path", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [] },
    ] },
  ] });
  const response = await handleRequestFrame(request({
    op: "create_folder",
    parent: { id: "1", title: "Bookmarks bar", parent_id: null, path: "Bookmarks bar" },
    title: "Research",
  }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.entity, {
    kind: "folder",
    folder: { id: "2", title: "Research", parent_id: "1", path: "Bookmarks bar/Research" },
  });
});

test("create_folder rejects a stale parent and avoids duplicate sibling folders", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "2", title: "Research", parentId: "1", children: [] },
      ] },
    ] },
  ] });
  const stale = await handleRequestFrame(request({
    op: "create_folder",
    parent: { id: "1", title: "Bookmarks bar", parent_id: null, path: "Other bookmarks" },
    title: "Research",
  }), chrome);
  assert.equal(stale.ok, false);
  assert.equal(stale.error.code, "conflict");

  const duplicate = await handleRequestFrame(request({
    op: "create_folder",
    parent: { id: "1", title: "Bookmarks bar", parent_id: null, path: "Bookmarks bar" },
    title: "Research",
  }), chrome);
  assert.equal(duplicate.ok, false);
  assert.equal(duplicate.error.code, "conflict");
});

test("rename_folder verifies the same folder ID, parent, and updated full path", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "2", title: "Work", parentId: "1", children: [] },
      ] },
    ] },
  ] });
  const response = await handleRequestFrame(request({
    op: "rename_folder",
    folder: { id: "2", title: "Work", parent_id: "1", path: "Bookmarks bar/Work" },
    title: "Research",
  }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.entity, {
    kind: "folder",
    folder: { id: "2", title: "Research", parent_id: "1", path: "Bookmarks bar/Research" },
  });
});

test("rename_folder rejects stale folder state or failed Chrome readback", async () => {
  const { chrome } = makeChrome({
    bookmarks: [
      { id: "0", title: "", children: [
        { id: "1", title: "Bookmarks bar", parentId: "0", children: [
          { id: "2", title: "Work", parentId: "1", children: [] },
        ] },
      ] },
    ],
    behavior: { folderUpdateNoop: true },
  });
  const stale = await handleRequestFrame(request({
    op: "rename_folder",
    folder: { id: "2", title: "Work", parent_id: "1", path: "Other bookmarks/Work" },
    title: "Research",
  }), chrome);
  assert.equal(stale.ok, false);
  assert.equal(stale.error.code, "conflict");

  const readback = await handleRequestFrame(request({
    op: "rename_folder",
    folder: { id: "2", title: "Work", parent_id: "1", path: "Bookmarks bar/Work" },
    title: "Research",
  }), chrome);
  assert.equal(readback.ok, false);
  assert.equal(readback.error.code, "verification_failed");
});

test("set_pinned verifies Chrome readback and reports an unsuccessful toggle", async () => {
  const { chrome } = makeChrome({ tabs: [tab()], behavior: { pinNoop: true } });
  const response = await handleRequestFrame(request({ op: "set_pinned", tab: tabExpectation, pinned: true }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "verification_failed");
});

test("set_pinned_batch preflights every tab before updating any tab", async () => {
  const second = { ...tabExpectation, id: "9", title: "Mail", url: "https://mail.example.test/" };
  const { chrome, calls } = makeChrome({ tabs: [tab(), tab({ ...second, url: "https://changed.example.test/" })] });
  const response = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [tabExpectation, second],
    pinned: true,
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
  assert.deepEqual(calls.tabUpdates, []);
});

test("set_pinned_batch verifies readback and returns every requested tab", async () => {
  const secondExpectation = { ...tabExpectation, id: "9", title: "Mail", url: "https://mail.example.test/", pinned: true };
  const { chrome, calls } = makeChrome({ tabs: [tab(), tab(secondExpectation)] });
  const response = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [tabExpectation, secondExpectation],
    pinned: true,
  }), chrome);
  assert.equal(response.ok, true);
  assert.equal(response.data.entity.kind, "tabs");
  assert.deepEqual(response.data.entity.tabs.map((item) => item.pinned), [true, true]);
  assert.equal(calls.tabUpdates.length, 1);
});

test("set_pinned_batch refuses grouped tabs before any pin update", async () => {
  const grouped = { ...tabExpectation, group_id: 9 };
  const { chrome, calls } = makeChrome({ tabs: [tab(grouped)] });
  const response = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [grouped],
    pinned: true,
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
  assert.deepEqual(calls.tabUpdates, []);
});

test("set_pinned refuses a grouped live tab before any pin update", async () => {
  const grouped = { ...tabExpectation, group_id: 9 };
  const { chrome, calls } = makeChrome({ tabs: [tab(grouped)] });
  const response = await handleRequestFrame(request({ op: "set_pinned", tab: grouped, pinned: true }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
  assert.deepEqual(calls.tabUpdates, []);
});

test("set_pinned rejects unpinning an already unpinned or grouped tab", async () => {
  const { chrome, calls } = makeChrome({ tabs: [tab()] });
  const alreadyUnpinned = await handleRequestFrame(request({ op: "set_pinned", tab: tabExpectation, pinned: false }), chrome);
  assert.equal(alreadyUnpinned.ok, false);
  assert.equal(alreadyUnpinned.error.code, "unpin_target_conflict");

  const grouped = { ...tabExpectation, group_id: 9 };
  const groupedResult = await handleRequestFrame(request({ op: "set_pinned", tab: grouped, pinned: false }), chrome);
  assert.equal(groupedResult.ok, false);
  assert.equal(groupedResult.error.code, "unpin_target_conflict");
  assert.deepEqual(calls.tabUpdates, []);
});

test("set_pinned unpins an exact currently pinned ungrouped tab", async () => {
  const pinned = { ...tabExpectation, pinned: true };
  const { chrome, calls } = makeChrome({ tabs: [tab(pinned)] });
  const response = await handleRequestFrame(request({ op: "set_pinned", tab: pinned, pinned: false }), chrome);
  assert.equal(response.ok, true);
  assert.equal(response.data.entity.tab.pinned, false);
  assert.equal(calls.tabUpdates.length, 1);
});

test("set_pinned_batch rejects an already unpinned or grouped member before any update", async () => {
  const first = { ...tabExpectation, pinned: true };
  const alreadyUnpinned = { ...tabExpectation, id: "9", title: "Mail", url: "https://mail.example.test/" };
  const { chrome, calls } = makeChrome({ tabs: [tab(first), tab(alreadyUnpinned)] });
  const stale = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [first, alreadyUnpinned],
    pinned: false,
  }), chrome);
  assert.equal(stale.ok, false);
  assert.equal(stale.error.code, "unpin_target_conflict");
  assert.deepEqual(calls.tabUpdates, []);

  const grouped = { ...alreadyUnpinned, pinned: false, group_id: 9 };
  const groupedResult = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [first, grouped],
    pinned: false,
  }), chrome);
  assert.equal(groupedResult.ok, false);
  assert.equal(groupedResult.error.code, "unpin_target_conflict");
  assert.deepEqual(calls.tabUpdates, []);
});

test("set_pinned_batch unpins only exact pinned ungrouped tabs", async () => {
  const first = { ...tabExpectation, pinned: true };
  const second = { ...first, id: "9", title: "Mail", url: "https://mail.example.test/" };
  const { chrome, calls } = makeChrome({ tabs: [tab(first), tab(second)] });
  const response = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [first, second],
    pinned: false,
  }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.entity.tabs.map((item) => item.pinned), [false, false]);
  assert.equal(calls.tabUpdates.length, 2);
});

test("set_pinned_batch reports a partial unpin with verified and failed IDs", async () => {
  const first = { ...tabExpectation, pinned: true };
  const second = { ...tabExpectation, id: "9", title: "Mail", url: "https://mail.example.test/", pinned: true };
  const { chrome } = makeChrome({
    tabs: [tab(first), tab(second)],
    behavior: { pinFailId: 9 },
  });
  const response = await handleRequestFrame(request({
    op: "set_pinned_batch",
    tabs: [first, second],
    pinned: false,
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "partial_unpin");
  assert.match(response.error.message, /verified_changed_ids=\["8"\]/);
  assert.match(response.error.message, /failed_tab_id='9'/);
  assert.match(response.error.message, /requested_pinned=false/);
  assert.match(response.error.message, /may have changed/);
  assert.match(response.error.message, /Re-inspect every requested tab/);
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
  assert.equal(response.data.snapshot.bookmarks[0].path, "Bookmarks bar");
  assert.equal(response.data.snapshot.window_id, null);
  assert.equal(response.data.snapshot.truncated, true);
});

test("inspect can page through all bookmarks and all folders with empty selectors", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "2", title: "Work", parentId: "1", children: [
          { id: "3", title: "Guide", url: "https://example.test/guide", parentId: "2" },
        ] },
        { id: "4", title: "Loose bookmark", url: "https://example.test/loose", parentId: "1" },
      ] },
    ] },
  ] });
  const bookmarks = await handleRequestFrame(request({ op: "inspect", query: { bookmarks: "", limit: 1, offset: 0 } }), chrome);
  assert.equal(bookmarks.ok, true);
  assert.equal(bookmarks.data.snapshot.bookmarks.length, 1);
  assert.equal(bookmarks.data.snapshot.truncated, true);
  const nextPage = await handleRequestFrame(request({ op: "inspect", query: { bookmarks: "", limit: 1, offset: 1 } }), chrome);
  assert.equal(nextPage.ok, true);
  assert.equal(nextPage.data.snapshot.bookmarks.length, 1);
  assert.equal(nextPage.data.snapshot.truncated, false);

  const folders = await handleRequestFrame(request({ op: "inspect", query: { folders: "", limit: 50 } }), chrome);
  assert.equal(folders.ok, true);
  assert.deepEqual(folders.data.snapshot.folders.map((folder) => folder.title), ["Bookmarks bar", "Work"]);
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

test("set_group checks existing group color before mutation", async () => {
  const { chrome, state } = makeChrome({
    tabs: [tab()],
    groups: [{ id: 9, title: "Research", color: "blue", collapsed: false, windowId: 1 }],
  });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [tabExpectation],
    target: { kind: "existing", id: 9, title: "Research", window_id: 1, color: "red" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "conflict");
  assert.equal(state.tabs[0].groupId, -1);
});

test("set_group applies to an existing group only when its full expected identity matches", async () => {
  const { chrome } = makeChrome({
    tabs: [tab()],
    groups: [{ id: 9, title: "Research", color: "blue", collapsed: false, windowId: 1 }],
  });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [tabExpectation],
    target: { kind: "existing", id: 9, title: "Research", window_id: 1, color: "blue" },
  }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.entity.group, {
    id: 9,
    title: "Research",
    color: "blue",
    window_id: 1,
  });
});

test("set_group rejects a concurrent navigation after grouping", async () => {
  const { chrome } = makeChrome({ tabs: [tab()], behavior: { navigateDuringGroup: true } });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [tabExpectation],
    target: { kind: "create", title: "Research", color: "blue" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "verification_failed");
});

test("set_group rejects a concurrent navigation after ungrouping", async () => {
  const groupedExpectation = { ...tabExpectation, group_id: 9 };
  const { chrome } = makeChrome({
    tabs: [tab(groupedExpectation)],
    behavior: { navigateDuringUngroup: true },
  });
  const response = await handleRequestFrame(request({
    op: "set_group",
    tabs: [groupedExpectation],
    target: { kind: "ungroup" },
  }), chrome);
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "verification_failed");
});

test("inspect and pin preserve an empty current tab title", async () => {
  const blankTitleExpectation = { ...tabExpectation, title: "" };
  const { chrome } = makeChrome({ tabs: [tab(blankTitleExpectation)] });
  const inspection = await handleRequestFrame(request({ op: "inspect", query: { tabs: "example" } }), chrome);
  assert.equal(inspection.ok, true);
  assert.equal(inspection.data.snapshot.tabs[0].title, "");

  const pinned = await handleRequestFrame(request({ op: "set_pinned", tab: blankTitleExpectation, pinned: true }), chrome);
  assert.equal(pinned.ok, true);
  assert.equal(pinned.data.entity.tab.title, "");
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
  assert.equal(group.collapsed, false);
  assert.equal(group.members.length, 49);
  assert.equal(typeof group.members[0].id, "string");
  assert.equal(1 + group.members.length, 50);
  assert.equal(response.data.snapshot.truncated, true);
});

test("inspect returns full folder paths and nullable unfiltered window IDs", async () => {
  const { chrome } = makeChrome({ bookmarks: [
    { id: "0", title: "", children: [
      { id: "1", title: "Bookmarks bar", parentId: "0", children: [
        { id: "2", title: "Work", parentId: "1", children: [
          { id: "3", title: "Guides", parentId: "2", children: [] },
        ] },
      ] },
    ] },
  ] });
  const response = await handleRequestFrame(request({ op: "inspect", query: { folders: "guides" } }), chrome);
  assert.equal(response.ok, true);
  assert.deepEqual(response.data.snapshot.folders, [{
    id: "3",
    title: "Guides",
    parent_id: "2",
    path: "Bookmarks bar/Work/Guides",
  }]);
  assert.equal(response.data.snapshot.window_id, null);
});

test("inspect enforces the core query text, item, and offset caps", async () => {
  const { chrome } = makeChrome();
  for (const query of [
    { tabs: "x".repeat(257) },
    { tabs: "x", limit: 51 },
    { tabs: "x", offset: 10_001 },
  ]) {
    const response = await handleRequestFrame(request({ op: "inspect", query }), chrome);
    assert.equal(response.ok, false);
    assert.equal(response.error.code, "invalid_request");
  }
});
