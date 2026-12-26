export const MAX_FRAME_BYTES = 64 * 1024;
export const MAX_QUERY_ITEMS = 50;
const MAX_OFFSET = 10_000;
const MAX_REQUEST_ID_LENGTH = 128;
const MAX_QUERY_LENGTH = 256;
const MAX_BOOKMARK_DEPTH = 256;
const MAX_FIELD_LENGTH = 8_192;
const MAX_GROUP_TITLE_LENGTH = 80;
const GROUP_COLORS = new Set([
  "grey",
  "blue",
  "red",
  "yellow",
  "green",
  "pink",
  "purple",
  "cyan",
  "orange",
]);

class ProtocolError extends Error {
  constructor(code, message, requestId = "") {
    super(message);
    this.name = "ProtocolError";
    this.code = code;
    this.requestId = requestId;
  }
}

const own = (value, key) => Object.prototype.hasOwnProperty.call(value, key);
const isRecord = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const byteLength = (value) => new TextEncoder().encode(value).byteLength;

function fail(code, message) {
  throw new ProtocolError(code, message);
}

function exactKeys(value, allowed, label) {
  if (!isRecord(value)) fail("invalid_request", `${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (!allowed.includes(key)) fail("invalid_request", `${label} contains unsupported field '${key}'.`);
  }
}

function requireString(value, label, { allowEmpty = false, max = MAX_FIELD_LENGTH } = {}) {
  if (typeof value !== "string" || (!allowEmpty && value.trim().length === 0) || Array.from(value).length > max) {
    fail("invalid_request", `${label} must be a ${allowEmpty ? "string" : "nonempty string"} of at most ${max} characters.`);
  }
  return value;
}

function requireInteger(value, label, { min = 0, max = Number.MAX_SAFE_INTEGER } = {}) {
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    fail("invalid_request", `${label} must be an integer from ${min} through ${max}.`);
  }
  return value;
}

function chromeTabId(value, label) {
  if (!/^(0|[1-9][0-9]*)$/.test(value) || !Number.isSafeInteger(Number(value))) {
    fail("invalid_request", `${label} must be a decimal Chrome tab id.`);
  }
  return Number(value);
}

function validateTabExpectation(tab, label = "tab") {
  exactKeys(tab, ["id", "title", "url", "window_id", "pinned", "group_id"], label);
  requireString(tab.id, `${label}.id`);
  chromeTabId(tab.id, `${label}.id`);
  requireString(tab.title, `${label}.title`, { allowEmpty: true });
  requireString(tab.url, `${label}.url`);
  requireInteger(tab.window_id, `${label}.window_id`, { min: 0 });
  if (typeof tab.pinned !== "boolean") fail("invalid_request", `${label}.pinned must be a boolean.`);
  requireInteger(tab.group_id, `${label}.group_id`, { min: -1 });
}

function validatePinTarget(tab, pinned) {
  if (pinned && tab.group_id !== -1) {
    fail("conflict", "A grouped tab must be ungrouped before it can be pinned.");
  }
  if (!pinned && (!tab.pinned || tab.group_id !== -1)) {
    fail("unpin_target_conflict", "Unpinning requires an exact currently pinned, ungrouped live tab. Saved tab-group chips use a separate visual flow.");
  }
}

function validateFolderExpectation(folder, label = "folder") {
  exactKeys(folder, ["id", "title", "parent_id", "path"], label);
  requireString(folder.id, `${label}.id`);
  requireString(folder.title, `${label}.title`, { allowEmpty: true });
  if (folder.parent_id !== null) requireString(folder.parent_id, `${label}.parent_id`);
  requireString(folder.path, `${label}.path`);
}

function validateBookmarkExpectation(bookmark, label = "bookmark") {
  exactKeys(bookmark, ["id", "title", "url", "parent_id"], label);
  requireString(bookmark.id, `${label}.id`);
  requireString(bookmark.title, `${label}.title`, { allowEmpty: true });
  requireString(bookmark.url, `${label}.url`);
  requireString(bookmark.parent_id, `${label}.parent_id`);
}

function validateCommand(command) {
  if (!isRecord(command) || typeof command.op !== "string") {
    fail("invalid_request", "command must be an object with a string op.");
  }

  if (command.op === "inspect") {
    exactKeys(command, ["op", "query"], "command");
    exactKeys(command.query, ["bookmarks", "folders", "tabs", "groups", "window_id", "limit", "offset"], "query");
    const query = command.query;
    const searchFields = ["bookmarks", "folders", "tabs", "groups"];
    const supplied = searchFields.filter((key) => own(query, key));
    if (supplied.length === 0) fail("invalid_request", "inspect needs at least one search field.");
    for (const field of supplied) {
      const allowsEmpty = field === "bookmarks" || field === "folders";
      const value = requireString(query[field], `query.${field}`, { allowEmpty: allowsEmpty, max: MAX_QUERY_LENGTH });
      if (!allowsEmpty && value.trim().length === 0) {
        fail("invalid_request", `query.${field} must not be blank.`);
      }
      if (allowsEmpty && value.length > 0 && value.trim().length === 0) {
        fail("invalid_request", `query.${field} must be empty or contain non-whitespace text.`);
      }
    }
    if (own(query, "window_id")) requireInteger(query.window_id, "query.window_id", { min: 0 });
    if (own(query, "limit")) requireInteger(query.limit, "query.limit", { min: 1, max: MAX_QUERY_ITEMS });
    if (own(query, "offset")) requireInteger(query.offset, "query.offset", { min: 0, max: MAX_OFFSET });
    return;
  }

  if (command.op === "move_bookmark") {
    exactKeys(command, ["op", "bookmark", "destination"], "command");
    validateBookmarkExpectation(command.bookmark);
    validateFolderExpectation(command.destination, "destination");
    return;
  }

  if (command.op === "move_bookmarks") {
    exactKeys(command, ["op", "bookmarks", "destination"], "command");
    if (!Array.isArray(command.bookmarks) || command.bookmarks.length === 0 || command.bookmarks.length > MAX_QUERY_ITEMS) {
      fail("invalid_request", `bookmarks must contain 1 through ${MAX_QUERY_ITEMS} expectations.`);
    }
    const seen = new Set();
    for (let index = 0; index < command.bookmarks.length; index += 1) {
      const bookmark = command.bookmarks[index];
      validateBookmarkExpectation(bookmark, `bookmarks[${index}]`);
      if (seen.has(bookmark.id)) fail("duplicate_item", `bookmark id '${bookmark.id}' appears more than once.`);
      seen.add(bookmark.id);
    }
    validateFolderExpectation(command.destination, "destination");
    return;
  }

  if (command.op === "create_folder") {
    exactKeys(command, ["op", "parent", "title"], "command");
    validateFolderExpectation(command.parent, "parent");
    requireString(command.title, "title");
    return;
  }

  if (command.op === "rename_folder") {
    exactKeys(command, ["op", "folder", "title"], "command");
    validateFolderExpectation(command.folder, "folder");
    requireString(command.title, "title");
    return;
  }

  if (command.op === "set_pinned") {
    exactKeys(command, ["op", "tab", "pinned"], "command");
    validateTabExpectation(command.tab);
    if (typeof command.pinned !== "boolean") fail("invalid_request", "pinned must be a boolean.");
    validatePinTarget(command.tab, command.pinned);
    return;
  }

  if (command.op === "set_pinned_batch") {
    exactKeys(command, ["op", "tabs", "pinned"], "command");
    if (!Array.isArray(command.tabs) || command.tabs.length === 0 || command.tabs.length > MAX_QUERY_ITEMS) {
      fail("invalid_request", `tabs must contain 1 through ${MAX_QUERY_ITEMS} expectations.`);
    }
    const seen = new Set();
    for (let index = 0; index < command.tabs.length; index += 1) {
      const tab = command.tabs[index];
      validateTabExpectation(tab, `tabs[${index}]`);
      if (seen.has(tab.id)) fail("duplicate_item", `tab id '${tab.id}' appears more than once.`);
      seen.add(tab.id);
    }
    if (typeof command.pinned !== "boolean") fail("invalid_request", "pinned must be a boolean.");
    for (const tab of command.tabs) validatePinTarget(tab, command.pinned);
    return;
  }

  if (command.op === "set_group") {
    exactKeys(command, ["op", "tabs", "target"], "command");
    if (!Array.isArray(command.tabs) || command.tabs.length === 0 || command.tabs.length > MAX_QUERY_ITEMS) {
      fail("invalid_request", `tabs must contain 1 through ${MAX_QUERY_ITEMS} expectations.`);
    }
    const seen = new Set();
    for (let index = 0; index < command.tabs.length; index += 1) {
      const tab = command.tabs[index];
      validateTabExpectation(tab, `tabs[${index}]`);
      if (seen.has(tab.id)) fail("duplicate_item", `tab id ${tab.id} appears more than once.`);
      seen.add(tab.id);
    }
    const expectedWindows = new Set(command.tabs.map((tab) => tab.window_id));
    if (expectedWindows.size !== 1) fail("invalid_request", "All tabs in a group operation must belong to one window.");
    exactKeys(command.target, ["kind", "id", "title", "window_id", "color"], "target");
    if (command.target.kind === "existing") {
      requireInteger(command.target.id, "target.id", { min: 0 });
      requireString(command.target.title, "target.title", { allowEmpty: true, max: MAX_GROUP_TITLE_LENGTH });
      requireInteger(command.target.window_id, "target.window_id", { min: 0 });
      if (command.target.window_id !== command.tabs[0].window_id) {
        fail("invalid_request", "Target group and tabs must belong to the same window.");
      }
      if (!GROUP_COLORS.has(command.target.color)) fail("invalid_request", "target.color is not a supported Chrome tab group color.");
    } else if (command.target.kind === "create") {
      if (own(command.target, "id") || own(command.target, "window_id")) {
        fail("invalid_request", "create target must not include id or window_id.");
      }
      requireString(command.target.title, "target.title", { max: MAX_GROUP_TITLE_LENGTH });
      if (!GROUP_COLORS.has(command.target.color)) fail("invalid_request", "target.color is not a supported Chrome tab group color.");
    } else if (command.target.kind === "ungroup") {
      if (["id", "title", "window_id", "color"].some((key) => own(command.target, key))) {
        fail("invalid_request", "ungroup target must only contain kind.");
      }
    } else {
      fail("invalid_request", "target.kind must be existing, create, or ungroup.");
    }
    return;
  }

  fail("invalid_request", `Unsupported command op '${command.op}'.`);
}

export function parseRequestFrame(frame) {
  if (typeof frame !== "string") fail("invalid_request", "Only text request frames are supported.");
  if (byteLength(frame) > MAX_FRAME_BYTES) fail("frame_too_large", `Request exceeds ${MAX_FRAME_BYTES} bytes.`);

  let value;
  try {
    value = JSON.parse(frame);
  } catch {
    fail("invalid_request", "Request frame is not valid JSON.");
  }

  const requestId = isRecord(value)
    && typeof value.request_id === "string"
    && value.request_id.length > 0
    && value.request_id.length <= MAX_REQUEST_ID_LENGTH
    ? value.request_id
    : "";
  try {
    exactKeys(value, ["version", "request_id", "command"], "request");
    if (value.version !== 1) fail("unsupported_version", "Only protocol version 1 is supported.");
    if (typeof value.request_id !== "string" || value.request_id.length === 0 || value.request_id.length > MAX_REQUEST_ID_LENGTH) {
      fail("invalid_request", `request_id must contain 1 through ${MAX_REQUEST_ID_LENGTH} characters.`);
    }
    validateCommand(value.command);
    return value;
  } catch (error) {
    if (error instanceof ProtocolError) error.requestId = requestId;
    throw error;
  }
}

function errorResponse(requestId, error) {
  const code = error instanceof ProtocolError ? error.code : "internal_error";
  const message = error instanceof Error ? error.message : "Browser operation failed.";
  return {
    version: 1,
    request_id: requestId,
    ok: false,
    error: { code, message: message.slice(0, 8_192) },
  };
}

function tabState(tab) {
  const state = {
    id: String(tab.id),
    title: typeof tab.title === "string" ? tab.title : "",
    url: typeof tab.url === "string" ? tab.url : "",
    window_id: tab.windowId,
    pinned: Boolean(tab.pinned),
    group_id: Number.isSafeInteger(tab.groupId) ? tab.groupId : -1,
  };
  requireString(state.id, "tab.id");
  requireString(state.title, "tab.title", { allowEmpty: true });
  requireString(state.url, "tab.url");
  requireInteger(state.window_id, "tab.window_id");
  requireInteger(state.group_id, "tab.group_id", { min: -1 });
  return state;
}

function groupState(group, members = []) {
  requireInteger(group.id, "group.id");
  requireString(group.title, "group.title", { allowEmpty: true, max: MAX_GROUP_TITLE_LENGTH });
  if (!GROUP_COLORS.has(group.color)) fail("invalid_state", "Chrome returned an unsupported tab group color.");
  requireInteger(group.windowId, "group.window_id");
  return {
    id: group.id,
    title: group.title,
    color: group.color,
    collapsed: Boolean(group.collapsed),
    window_id: group.windowId,
    members,
  };
}

function flattenBookmarks(nodes, parent = null, ancestors = [], result = []) {
  for (const node of nodes) {
    const folderPath = parent && parent.id !== "0" ? [...ancestors, { id: parent.id, title: parent.title }] : ancestors;
    if (node.url === undefined) {
      if (node.id !== "0") result.push({ node, path: folderPath });
      if (Array.isArray(node.children)) {
        if (folderPath.length > MAX_BOOKMARK_DEPTH) fail("invalid_state", "Bookmark folder nesting is unexpectedly deep.");
        flattenBookmarks(node.children, node, folderPath, result);
      }
    } else {
      result.push({ node, path: folderPath });
    }
  }
  return result;
}

function bookmarkState(node, path) {
  const state = {
    id: node.id,
    title: node.title,
    url: node.url,
    parent_id: node.parentId,
    path: path.map((folder) => folder.title).join("/"),
  };
  requireString(state.id, "bookmark.id");
  requireString(state.title, "bookmark.title", { allowEmpty: true });
  requireString(state.url, "bookmark.url");
  requireString(state.parent_id, "bookmark.parent_id");
  requireString(state.path, "bookmark.path");
  return state;
}

function folderState(node, path) {
  const state = {
    id: node.id,
    title: node.title,
    parent_id: node.parentId === undefined || node.parentId === "0" ? null : node.parentId,
    path: [...path.map((folder) => folder.title), node.title].join("/"),
  };
  requireString(state.id, "folder.id");
  requireString(state.title, "folder.title", { allowEmpty: true });
  if (state.parent_id !== null) requireString(state.parent_id, "folder.parent_id");
  requireString(state.path, "folder.path");
  return state;
}

function sameFolderState(actual, expected) {
  return actual.id === expected.id
    && actual.title === expected.title
    && actual.parent_id === expected.parent_id
    && actual.path === expected.path;
}

async function getFolderState(chromeApi, id) {
  const tree = await chromeApi.bookmarks.getTree();
  const matches = flattenBookmarks(tree).filter(({ node }) => node.id === id && node.url === undefined);
  if (matches.length !== 1) {
    fail(matches.length > 1 ? "ambiguous" : "not_found", `Folder id '${id}' did not resolve to exactly one folder.`);
  }
  return folderState(matches[0].node, matches[0].path);
}

async function requireCurrentFolder(chromeApi, expected, label = "Folder") {
  const node = await getSingleBookmark(chromeApi, expected.id, label);
  if (node.url !== undefined) fail("conflict", `${label} id '${expected.id}' is not a folder.`);
  const current = await getFolderState(chromeApi, node.id);
  if (!sameFolderState(current, expected)) fail("conflict", `${label} id '${expected.id}' changed since it was inspected.`);
  return { node, state: current };
}

async function getFolderParentState(chromeApi, parentId) {
  if (parentId === null || parentId === "0") return null;
  return getFolderState(chromeApi, parentId);
}

async function hasFolderSiblingWithTitle(chromeApi, parentId, title, exceptId = null) {
  const tree = await chromeApi.bookmarks.getTree();
  const chromeParentId = parentId === null ? "0" : parentId;
  return flattenBookmarks(tree).some(({ node }) => node.url === undefined
    && node.parentId === chromeParentId
    && node.id !== exceptId
    && node.title === title);
}

function includesText(value, query) {
  return value.toLocaleLowerCase().includes(query.toLocaleLowerCase());
}

function compareTabExpectation(actual, expected) {
  const current = tabState(actual);
  return current.id === expected.id
    && current.title === expected.title
    && current.url === expected.url
    && current.window_id === expected.window_id
    && current.pinned === expected.pinned
    && current.group_id === expected.group_id;
}

async function getSingleBookmark(chromeApi, id, label) {
  const found = await chromeApi.bookmarks.get([id]);
  if (!Array.isArray(found) || found.length !== 1) {
    fail(found?.length > 1 ? "ambiguous" : "not_found", `${label} id '${id}' did not resolve to exactly one bookmark node.`);
  }
  return found[0];
}

async function getSingleTab(chromeApi, id) {
  try {
    return await chromeApi.tabs.get(id);
  } catch {
    fail("not_found", `Tab id ${id} no longer exists.`);
  }
}

async function getSingleGroup(chromeApi, id) {
  try {
    return await chromeApi.tabGroups.get(id);
  } catch {
    fail("not_found", `Tab group id ${id} no longer exists.`);
  }
}

function requireCurrent(actual, expected, label) {
  if (!compareTabExpectation(actual, expected)) fail("conflict", `${label} changed since it was inspected.`);
}

async function inspect(chromeApi, query) {
  const limit = query.limit ?? MAX_QUERY_ITEMS;
  const offset = query.offset ?? 0;
  const candidates = [];
  let truncated = false;

  if (own(query, "bookmarks") || own(query, "folders")) {
    const tree = await chromeApi.bookmarks.getTree();
    const flat = flattenBookmarks(tree);
    if (own(query, "bookmarks")) {
      for (const { node, path } of flat) {
        if (node.url !== undefined && (query.bookmarks === "" || includesText(`${node.title}\n${node.url}`, query.bookmarks))) {
          candidates.push({ kind: "bookmark", id: node.id, value: bookmarkState(node, path) });
        }
      }
    }
    if (own(query, "folders")) {
      for (const { node, path } of flat) {
        if (node.url === undefined && (query.folders === "" || includesText(`${node.title}\n${path.map((folder) => folder.title).join("/")}`, query.folders))) {
          candidates.push({ kind: "folder", id: node.id, value: folderState(node, path) });
        }
      }
    }
  }

  const needsTabs = own(query, "tabs") || own(query, "groups");
  const allTabs = needsTabs
    ? await chromeApi.tabs.query(own(query, "window_id") ? { windowId: query.window_id } : {})
    : [];

  if (own(query, "tabs")) {
    for (const tab of allTabs) {
      const state = tabState(tab);
      if (includesText(`${state.title}\n${state.url}`, query.tabs)) candidates.push({ kind: "tab", id: state.id, value: state });
    }
  }

  const matchedGroups = [];
  if (own(query, "groups")) {
    const groups = await chromeApi.tabGroups.query(own(query, "window_id") ? { windowId: query.window_id } : {});
    const tabsByGroup = new Map();
    for (const tab of allTabs) {
      const state = tabState(tab);
      if (state.group_id < 0) continue;
      const members = tabsByGroup.get(state.group_id) ?? [];
      members.push(state);
      tabsByGroup.set(state.group_id, members);
    }
    for (const group of groups) {
      if (!includesText(group.title, query.groups)) continue;
      const members = tabsByGroup.get(group.id) ?? [];
      if (members.length > MAX_QUERY_ITEMS) truncated = true;
      const value = groupState(group, members.slice(0, MAX_QUERY_ITEMS));
      matchedGroups.push({ kind: "group", id: group.id, value, membersTruncated: members.length > MAX_QUERY_ITEMS });
    }
    candidates.push(...matchedGroups);
  }

  const kindOrder = { bookmark: 0, folder: 1, tab: 2, group: 3 };
  candidates.sort((left, right) => kindOrder[left.kind] - kindOrder[right.kind] || String(left.id).localeCompare(String(right.id), "en", { numeric: true }));
  const page = [];
  let remaining = limit;
  const remainingCandidates = candidates.slice(offset);
  for (const candidate of remainingCandidates) {
    if (remaining === 0) {
      truncated = true;
      break;
    }
    if (candidate.kind === "group") {
      const memberCount = Math.min(candidate.value.members.length, remaining - 1);
      if (candidate.membersTruncated || memberCount < candidate.value.members.length) truncated = true;
      page.push({ ...candidate, value: { ...candidate.value, members: candidate.value.members.slice(0, memberCount) } });
      remaining -= 1 + memberCount;
    } else {
      page.push(candidate);
      remaining -= 1;
    }
  }
  const snapshot = {
    window_id: own(query, "window_id") ? query.window_id : null,
    tabs: page.filter((item) => item.kind === "tab").map((item) => item.value),
    groups: page.filter((item) => item.kind === "group").map((item) => item.value),
    bookmarks: page.filter((item) => item.kind === "bookmark").map((item) => item.value),
    folders: page.filter((item) => item.kind === "folder").map((item) => item.value),
    truncated,
  };
  return { kind: "inspection", snapshot };
}

async function moveBookmark(chromeApi, command) {
  const { bookmark: expected, destination } = command;
  const current = await getSingleBookmark(chromeApi, expected.id, "Bookmark");
  if (current.url === undefined || current.title !== expected.title || current.url !== expected.url || current.parentId !== expected.parent_id) {
    fail("conflict", `Bookmark id '${expected.id}' changed since it was inspected.`);
  }
  const { node: folder } = await requireCurrentFolder(chromeApi, destination, "Destination folder");

  if (current.parentId !== folder.id) await chromeApi.bookmarks.move(current.id, { parentId: folder.id });
  const after = await getSingleBookmark(chromeApi, expected.id, "Moved bookmark");
  const afterFolder = await getFolderState(chromeApi, folder.id);
  if (after.url !== expected.url || after.title !== expected.title || after.parentId !== folder.id
    || afterFolder.title !== destination.title
    || afterFolder.parent_id !== destination.parent_id
    || afterFolder.path !== destination.path) {
    fail("verification_failed", `Bookmark id '${expected.id}' did not read back in the requested folder.`);
  }
  return { kind: "bookmark", bookmark: { id: after.id, title: after.title, url: after.url, parent_id: after.parentId } };
}

function bookmarkExpectationMatches(actual, expected) {
  return actual.url !== undefined
    && actual.id === expected.id
    && actual.title === expected.title
    && actual.url === expected.url
    && actual.parentId === expected.parent_id;
}

function bookmarkMutationState(node) {
  return { id: node.id, title: node.title, url: node.url, parent_id: node.parentId };
}

async function moveBookmarks(chromeApi, command) {
  const { bookmarks, destination } = command;
  const { node: destinationNode } = await requireCurrentFolder(chromeApi, destination, "Destination folder");

  // Preflight the entire requested set before the first write.
  for (const expected of bookmarks) {
    const current = await getSingleBookmark(chromeApi, expected.id, "Bookmark");
    if (!bookmarkExpectationMatches(current, expected)) {
      fail("conflict", `Bookmark id '${expected.id}' changed since it was inspected.`);
    }
  }

  let writeAttempted = false;
  let failedId = "";
  const verified = [];
  const verifiedMovedIds = [];
  try {
    for (const expected of bookmarks) {
      failedId = expected.id;
      const currentDestination = await getFolderState(chromeApi, destinationNode.id);
      if (!sameFolderState(currentDestination, destination)) {
        fail("conflict", `Destination folder id '${destination.id}' changed during the batch.`);
      }
      const current = await getSingleBookmark(chromeApi, expected.id, "Bookmark");
      if (!bookmarkExpectationMatches(current, expected)) {
        fail("conflict", `Bookmark id '${expected.id}' changed during the batch.`);
      }
      const didMove = current.parentId !== destinationNode.id;
      if (didMove) {
        writeAttempted = true;
        await chromeApi.bookmarks.move(current.id, { parentId: destinationNode.id });
      }
      const after = await getSingleBookmark(chromeApi, expected.id, "Moved bookmark");
      const afterDestination = await getFolderState(chromeApi, destinationNode.id);
      if (!bookmarkExpectationMatches(after, { ...expected, parent_id: destinationNode.id })
        || !sameFolderState(afterDestination, destination)) {
        fail("verification_failed", `Bookmark id '${expected.id}' did not read back in the requested folder.`);
      }
      verified.push(bookmarkMutationState(after));
      if (didMove) verifiedMovedIds.push(expected.id);
    }
  } catch (error) {
    if (!writeAttempted) throw error;
    const message = `verified_moved_ids=${JSON.stringify(verifiedMovedIds)}; failed_id='${failedId}'. The failed ID may have changed. Re-inspect every requested bookmark before retrying.`;
    throw new ProtocolError("partial_move", message);
  }

  return { kind: "bookmarks", bookmarks: verified };
}

async function createFolder(chromeApi, command) {
  const { node: parent, state: parentState } = await requireCurrentFolder(chromeApi, command.parent, "Parent folder");
  if (await hasFolderSiblingWithTitle(chromeApi, parent.id, command.title)) {
    fail("conflict", `A folder named '${command.title}' already exists in the destination.`);
  }
  const created = await chromeApi.bookmarks.create({ parentId: parent.id, title: command.title });
  if (!created || typeof created.id !== "string") fail("verification_failed", "Chrome did not return a new folder id.");
  const after = await getFolderState(chromeApi, created.id);
  const afterParent = await getFolderState(chromeApi, parent.id);
  const expectedPath = `${parentState.path}/${command.title}`;
  if (!sameFolderState(afterParent, parentState)
    || after.title !== command.title
    || after.parent_id !== parent.id
    || after.path !== expectedPath) {
    fail("verification_failed", `New folder id '${created.id}' did not read back in the requested parent.`);
  }
  return { kind: "folder", folder: after };
}

async function renameFolder(chromeApi, command) {
  const { node: folder, state: current } = await requireCurrentFolder(chromeApi, command.folder);
  const parentBefore = await getFolderParentState(chromeApi, current.parent_id);
  const parentPath = parentBefore?.path ?? "";
  const expectedCurrentPath = parentPath ? `${parentPath}/${current.title}` : current.title;
  if (current.path !== expectedCurrentPath) fail("conflict", `Folder id '${current.id}' has a changed parent path.`);
  if (command.title !== current.title && await hasFolderSiblingWithTitle(chromeApi, current.parent_id, command.title, folder.id)) {
    fail("conflict", `A folder named '${command.title}' already exists in the same parent.`);
  }
  if (folder.title !== command.title) await chromeApi.bookmarks.update(folder.id, { title: command.title });
  const after = await getFolderState(chromeApi, folder.id);
  const afterParentState = await getFolderParentState(chromeApi, current.parent_id);
  const afterParentPath = afterParentState?.path ?? "";
  const parentStable = parentBefore === null
    ? afterParentState === null
    : afterParentState !== null && sameFolderState(afterParentState, parentBefore);
  const expectedPath = afterParentPath ? `${afterParentPath}/${command.title}` : command.title;
  if (!parentStable
    || after.id !== current.id
    || after.title !== command.title
    || after.parent_id !== current.parent_id
    || after.path !== expectedPath) {
    fail("verification_failed", `Folder id '${current.id}' did not read back with the requested title and path.`);
  }
  return { kind: "folder", folder: after };
}

async function setPinned(chromeApi, command) {
  const tabId = chromeTabId(command.tab.id, "tab.id");
  const current = await getSingleTab(chromeApi, tabId);
  requireCurrent(current, command.tab, "Tab");
  validatePinTarget(command.tab, command.pinned);

  if (current.pinned !== command.pinned) await chromeApi.tabs.update(current.id, { pinned: command.pinned });
  const after = await getSingleTab(chromeApi, tabId);
  const afterState = tabState(after);
  if (afterState.id !== command.tab.id
    || afterState.window_id !== command.tab.window_id
    || afterState.title !== command.tab.title
    || afterState.url !== command.tab.url
    || afterState.group_id !== command.tab.group_id
    || afterState.pinned !== command.pinned) {
    fail("verification_failed", `Tab id ${command.tab.id} did not read back in the requested pinned state.`);
  }
  return { kind: "tab", tab: afterState };
}

async function setPinnedBatch(chromeApi, command) {
  const { tabs: expectations, pinned } = command;
  // A stale later tab must prevent every update in this batch.
  for (const expected of expectations) {
    const current = await getSingleTab(chromeApi, chromeTabId(expected.id, "tab.id"));
    requireCurrent(current, expected, `Tab id ${expected.id}`);
    validatePinTarget(expected, pinned);
  }

  let writeAttempted = false;
  let failedId = "";
  const verifiedChangedIds = [];
  const verifiedStates = [];
  try {
    for (let index = 0; index < expectations.length; index += 1) {
      const expected = expectations[index];
      failedId = expected.id;
      const current = await getSingleTab(chromeApi, chromeTabId(expected.id, "tab.id"));
      requireCurrent(current, expected, `Tab id ${expected.id}`);
      if (current.pinned !== pinned) {
        writeAttempted = true;
        await chromeApi.tabs.update(current.id, { pinned });
      }
      const after = await getSingleTab(chromeApi, chromeTabId(expected.id, "tab.id"));
      const afterState = tabState(after);
      if (afterState.id !== expected.id
        || afterState.title !== expected.title
        || afterState.url !== expected.url
        || afterState.window_id !== expected.window_id
        || afterState.group_id !== expected.group_id
        || afterState.pinned !== pinned) {
        fail("verification_failed", `Tab id ${expected.id} did not read back in the requested pinned state.`);
      }
      if (expected.pinned !== pinned) verifiedChangedIds.push(expected.id);
      verifiedStates.push(afterState);
    }
  } catch (error) {
    if (!writeAttempted) throw error;
    const code = pinned ? "partial_pin" : "partial_unpin";
    const message = `verified_changed_ids=${JSON.stringify(verifiedChangedIds)}; failed_tab_id='${failedId}'; requested_pinned=${pinned}. The failed tab may have changed. Re-inspect every requested tab before retrying.`;
    throw new ProtocolError(code, message);
  }

  return { kind: "tabs", tabs: verifiedStates };
}

async function setGroup(chromeApi, command) {
  const expectations = command.tabs;
  const tabs = [];
  for (const expected of expectations) {
    const current = await getSingleTab(chromeApi, chromeTabId(expected.id, "tab.id"));
    requireCurrent(current, expected, `Tab id ${expected.id}`);
    tabs.push(current);
  }
  const windowIds = new Set(tabs.map((tab) => tab.windowId));
  if (windowIds.size !== 1) fail("invalid_request", "All tabs in a group operation must belong to one window.");
  const windowId = tabs[0].windowId;
  const tabIds = tabs.map((tab) => tab.id);

  if (command.target.kind === "ungroup") {
    if (tabs.some((tab) => tab.groupId !== -1)) await chromeApi.tabs.ungroup(tabIds);
    const after = await Promise.all(tabIds.map((id) => getSingleTab(chromeApi, id)));
    if (after.some((tab, index) => {
      const beforeState = tabState(tabs[index]);
      const afterState = tabState(tab);
      return afterState.id !== beforeState.id
        || afterState.title !== beforeState.title
        || afterState.url !== beforeState.url
        || afterState.group_id !== -1
        || afterState.window_id !== windowId
        || afterState.pinned !== beforeState.pinned;
    })) {
      fail("verification_failed", "Tabs did not read back as ungrouped in the original window.");
    }
    return { kind: "tabs", tabs: after.map(tabState) };
  }

  if (tabs.some((tab) => tab.pinned)) {
    fail("conflict", "Pinned tabs must be unpinned before they can be grouped.");
  }

  let targetGroup;
  let oldTargetMembers = [];
  if (command.target.kind === "existing") {
    targetGroup = await getSingleGroup(chromeApi, command.target.id);
    if (targetGroup.id !== command.target.id
      || targetGroup.title !== command.target.title
      || targetGroup.windowId !== command.target.window_id
      || targetGroup.color !== command.target.color) {
      fail("conflict", `Target group id ${command.target.id} changed since it was inspected.`);
    }
    if (targetGroup.windowId !== windowId) fail("invalid_request", "Target group and tabs must belong to the same window.");
    const windowTabs = await chromeApi.tabs.query({ windowId });
    oldTargetMembers = windowTabs.filter((tab) => tab.groupId === targetGroup.id).map((tab) => tab.id);
    if (!tabs.every((tab) => tab.groupId === targetGroup.id)) {
      await chromeApi.tabs.group({ tabIds, groupId: targetGroup.id });
    }
  } else {
    const groupId = await chromeApi.tabs.group({ tabIds });
    targetGroup = await chromeApi.tabGroups.update(groupId, { title: command.target.title, color: command.target.color });
    if (!targetGroup) targetGroup = await getSingleGroup(chromeApi, groupId);
  }

  const afterGroup = await getSingleGroup(chromeApi, targetGroup.id);
  const afterTabs = await Promise.all(tabIds.map((id) => getSingleTab(chromeApi, id)));
  const targetTitle = command.target.title;
  const expectedColor = command.target.color;
  if (afterGroup.windowId !== windowId || afterGroup.title !== targetTitle || afterGroup.color !== expectedColor) {
    fail("verification_failed", "Target group did not read back with the requested title, color, and window.");
  }
  if (afterTabs.some((tab, index) => {
    const beforeState = tabState(tabs[index]);
    const afterState = tabState(tab);
    return afterState.id !== beforeState.id
      || afterState.title !== beforeState.title
      || afterState.url !== beforeState.url
      || afterState.group_id !== afterGroup.id
      || afterState.window_id !== windowId
      || afterState.pinned;
  })) {
    fail("verification_failed", "One or more tabs did not read back in the requested group.");
  }

  if (command.target.kind === "create") {
    const members = await chromeApi.tabs.query({ windowId });
    const actualMemberIds = members.filter((tab) => tab.groupId === afterGroup.id).map((tab) => tab.id).sort((a, b) => a - b);
    const expectedMemberIds = [...tabIds].sort((a, b) => a - b);
    if (actualMemberIds.length !== expectedMemberIds.length || actualMemberIds.some((id, index) => id !== expectedMemberIds[index])) {
      fail("verification_failed", "New group members did not exactly match the requested tabs.");
    }
  } else {
    const members = await chromeApi.tabs.query({ windowId });
    const actual = members.filter((tab) => tab.groupId === afterGroup.id).map((tab) => tab.id);
    const expected = new Set([...oldTargetMembers, ...tabIds]);
    if (actual.length !== expected.size || actual.some((id) => !expected.has(id))) {
      fail("verification_failed", "Existing group membership changed beyond the requested tabs.");
    }
  }
  return {
    kind: "group",
    group: {
      id: afterGroup.id,
      title: afterGroup.title,
      color: afterGroup.color,
      window_id: afterGroup.windowId,
    },
  };
}

export async function handleRequestFrame(frame, chromeApi) {
  let request;
  try {
    request = parseRequestFrame(frame);
  } catch (error) {
    return errorResponse(error instanceof ProtocolError ? error.requestId : "", error);
  }

  try {
    let data;
    switch (request.command.op) {
      case "inspect":
        data = await inspect(chromeApi, request.command.query);
        break;
      case "move_bookmark":
        data = { kind: "mutation", entity: await moveBookmark(chromeApi, request.command) };
        break;
      case "move_bookmarks":
        data = { kind: "mutation", entity: await moveBookmarks(chromeApi, request.command) };
        break;
      case "create_folder":
        data = { kind: "mutation", entity: await createFolder(chromeApi, request.command) };
        break;
      case "rename_folder":
        data = { kind: "mutation", entity: await renameFolder(chromeApi, request.command) };
        break;
      case "set_pinned":
        data = { kind: "mutation", entity: await setPinned(chromeApi, request.command) };
        break;
      case "set_pinned_batch":
        data = { kind: "mutation", entity: await setPinnedBatch(chromeApi, request.command) };
        break;
      case "set_group":
        data = { kind: "mutation", entity: await setGroup(chromeApi, request.command) };
        break;
      default:
        fail("invalid_request", "Unsupported command.");
    }
    const response = { version: 1, request_id: request.request_id, ok: true, data };
    if (byteLength(JSON.stringify(response)) > MAX_FRAME_BYTES) {
      return errorResponse(request.request_id, new ProtocolError("result_too_large", `Response exceeds ${MAX_FRAME_BYTES} bytes.`));
    }
    return response;
  } catch (error) {
    return errorResponse(request.request_id, error);
  }
}
