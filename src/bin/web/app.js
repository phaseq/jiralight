"use strict";

const byId = id => document.getElementById(id);
const issuePane = byId("issue");
let inboxItems = [], inboxUnread = 0, inboxView = false, inboxMessage = "";
const drafts = new Map();
let csrf, settings, scope;
const BACKLOG = "backlog";
let sprints = [], issues = [], people = [], detail, selected, editingPoints;
let sortColumn = "",
  sortDescending = false;
let allowPoints = false;
let boardVersion = 0, detailVersion = 0, connectionVersion = 0, rollover;
let composer, activeRowForm, stateRequest = 0, loadingStates = false;
// The text whose matches the table shows, or empty while it shows the sprint.
let query = "", searchRequest = 0;
// Issues that Rovo found, or null. Reloading them by key avoids paying for another search.
let rovoKeys = null, rovo = false;
// Issues edited since the search. Jira's search index lags behind edits.
const editedIds = new Set();
// Available states by issue key, valid while the issue keeps its status.
const states = new Map();
// Attachment IDs by media ID. Jira embeds files by media ID.
const mediaIds = new Map();

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(label, action, className) {
  const node = element("button", label, className);
  node.type = "button";
  node.addEventListener("click", action);
  return node;
}

function link(label, url, external = true) {
  const parsed = external ? safeUrl(url) : url;
  if (!parsed) return element("span", label);
  const node = element("a", label);
  node.href = parsed;
  node.target = "_blank";
  node.rel = "noopener noreferrer";
  return node;
}

function safeUrl(url) {
  try {
    const parsed = new URL(url);
    return ["https:", "http:"].includes(parsed.protocol) && !parsed.username && !parsed.password ? parsed.href : null;
  } catch {
    return null;
  }
}

function notice(message = "", error = false) {
  const node = byId("notice");
  node.textContent = message;
  node.classList.toggle("error", error);
}

async function api(action, data = {}) {
  const response = await fetch("/api/" + action, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-JiraLight-CSRF": csrf || "" },
    body: JSON.stringify(data)
  }).catch(() => { throw new Error("Could not reach JiraLight. Check that it is still running in the terminal."); });
  const result = await response.json();
  if (!response.ok) throw new Error(result.error);
  return result;
}

function act(fn) {
  return (...args) => Promise.resolve().then(() => fn(...args)).catch(error => notice(error.message, true));
}

function preferences() {
  try { return JSON.parse(localStorage.getItem("filters/" + scope + "/" + settings.board)) || {}; }
  catch { return {}; }
}

function savePreferences() {
  try {
    localStorage.setItem("filters/" + scope + "/" + settings.board,
      JSON.stringify({ sprint: byId("sprint").value, assignee: byId("assignee").value }));
  } catch { /* The board remains usable with browser storage disabled. */ }
}

function setOptions(select, entries, value) {
  select.replaceChildren(...entries.map(([key, text]) => new Option(text, key)));
  if (entries.some(([key]) => String(key) === String(value))) select.value = value;
}

function settingsDialog() {
  const form = byId("settings-form");
  for (const [field, value] of Object.entries(settings)) form.elements[field].value = value;
  form.elements.token.value = form.elements.rovo_token.value = "";
  form.elements.rovo_token.placeholder = rovo ? "Saved" : "";
  byId("settings-error").textContent = "";
  byId("settings").showModal();
}

async function boot() {
  const session = await api("session");
  ({ csrf, settings, scope, rovo } = session);
  byId("settings-button").disabled = false;
  if (session.connected) {
    await loadBoard();
    void loadInbox();
  } else settingsDialog();
}

async function loadBoard() {
  const generation = ++connectionVersion;
  byId("workspace").hidden = false;
  byId("search").hidden = false;
  byId("ask-rovo").hidden = !rovo;
  byId("refresh").disabled = false;
  byId("inbox-button").disabled = false;
  const saved = preferences();
  notice("Loading sprints…");
  const result = await api("sprints", { selected: Number(saved.sprint) || null });
  if (connectionVersion !== generation) return;
  sprints = result;
  setOptions(byId("sprint"), [...sprints.map(sprint => [sprint.id, sprint.name]), [BACKLOG, "Backlog"]], saved.sprint);
  void refreshToday();
  void api("users").then(result => {
    if (connectionVersion === generation) people = result;
  }).catch(() => {});
  await loadIssues(query ? undefined : saved.assignee);
}

async function refreshToday() {
  window.clearTimeout(rollover);
  const generation = connectionVersion;
  try {
    const [total, until] = await Promise.all([api("today_work"), api("today_rollover")]);
    if (generation !== connectionVersion) return;
    byId("today").textContent = "Today · " + total.display;
    rollover = window.setTimeout(refreshToday, Math.max(1000, until));
  } catch {
    if (generation === connectionVersion) byId("today").textContent = "Today · Unavailable";
  }
}

async function loadIssues(assignee = byId("assignee").value, background = true) {
  const version = ++boardVersion;
  const backlog = byId("sprint").value === BACKLOG;
  const sprint = backlog ? 0 : Number(byId("sprint").value);
  if (background) notice("Loading issues…");
  const result = rovoKeys ? await api("issues_by_key", { keys: rovoKeys }) :
    query ? await api("search", { text: query, edited: [...editedIds] }) : await api("issues", { sprint, backlog });
  if (boardVersion !== version) return;
  showIssues(result, assignee);
  if (background) notice();
  if (query) return;
  savePreferences();
  if (background) {
    void api("prefetch_details", { sprint, backlog, keys: issues.map(issue => issue.key) }).catch(() => {});
  }
  void prefetchStates();
}

function showIssues(result, assignee) {
  if (!query) byId("board-title").textContent = byId("sprint").value === BACKLOG ? "Backlog issues" : "Sprint issues";
  issues = result.issues;
  allowPoints = result.can_edit_points;
  const names = new Map(issues.map(issue => [issue.assignee_id || "-", issue.assignee || "Unassigned"]));
  setOptions(byId("assignee"), [["", "All assignees"], ...[...names].sort((a, b) => a[1].localeCompare(b[1]))], assignee);
  renderTable();
}

function setQuery(text, keys = null) {
  query = text;
  rovoKeys = keys;
  searchRequest++;
  editedIds.clear();
  byId("board-title").textContent = rovoKeys ? "Rovo results" : query ? "Search results" : byId("sprint").value === BACKLOG ? "Backlog issues" : "Sprint issues";
  byId("sprint-filter").hidden = !!query;
  byId("search-close").hidden = !query;
  if (!query) byId("search-text").value = "";
}

// Shows matches in place of the sprint. A failed search leaves the table as it was.
async function runSearch(askRovo = false) {
  const text = byId("search-text").value.trim();
  if (!text) {
    if (askRovo) notice("Describe what you are looking for, then select Ask Rovo.");
    else if (query) await closeSearch();
    return;
  }
  const request = ++searchRequest;
  notice(askRovo ? "Asking Rovo…" : "Searching…");
  if (askRovo) byId("ask-rovo").disabled = true;
  let result;
  try {
    result = await api(askRovo ? "rovo_search" : "search", { text });
  } catch (error) {
    if (request === searchRequest) throw error;
    return;
  } finally {
    if (askRovo) byId("ask-rovo").disabled = false;
  }
  if (request !== searchRequest) return;
  boardVersion++;
  setQuery(text, askRovo ? result.issues.map(issue => issue.key) : null);
  showIssues(result, "");
  const count = issues.length;
  if (askRovo) {
    notice(count ? "Rovo found " + count + (count === 1 ? " issue." : " issues.") : "Rovo returned no Jira issues.");
    return;
  }
  notice(result.exact ? "" : result.more ?
    "Showing the " + count + " most recently updated matches. Add words to narrow the search." :
    count === 1 ? "1 match." : count + " matches.");
  if (result.exact) await selectIssue(issues[0]);
}

async function closeSearch() {
  setQuery("");
  byId("issues").replaceChildren();
  await loadIssues(preferences().assignee);
}

function knownStates(issue) {
  const entry = states.get(issue.key);
  return entry?.status === issue.status_id ? entry.options : null;
}

async function loadStates(batch) {
  const generation = connectionVersion;
  const results = await api("transition_options", {
    issues: batch.map(issue => ({ key: issue.key, status_id: issue.status_id }))
  });
  if (generation === connectionVersion) {
    for (const issue of batch) {
      const options = results[issue.key].options;
      if (options) states.set(issue.key, { status: issue.status_id, options });
    }
  }
  return results;
}

// Loads the states of all listed issues ahead of use, four at a time. The selected issue
// and the visible rows go first. Search results load theirs on use.
async function prefetchStates() {
  if (loadingStates) return;
  loadingStates = true;
  const tried = new Set();
  const attempt = issue => connectionVersion + "/" + issue.key + "/" + issue.status_id;
  const rank = issue => issue.key === selected ? 0 : isVisible(issue) ? 1 : 2;
  try {
    while (!query) {
      const batch = issues.filter(issue => !knownStates(issue) && !tried.has(attempt(issue)))
        .sort((a, b) => rank(a) - rank(b)).slice(0, 4);
      if (!batch.length) break;
      for (const issue of batch) tried.add(attempt(issue));
      const results = await loadStates(batch);
      // Stop when Jira rejects a whole batch, such as for rate limiting.
      if (Object.values(results).every(result => result.error)) break;
    }
  } catch { /* Opening an issue's states loads them and reports the error. */ }
  finally { loadingStates = false; }
}

function isVisible(issue) {
  const assignee = byId("assignee").value;
  return !assignee || (issue.assignee_id || "-") === assignee;
}

function rowOf(key) {
  return [...byId("issues").children].find(row => row.dataset.key === key);
}

const sortValues = {
  key: (issue) => issue.key,
  summary: (issue) => issue.summary,
  status: (issue) => issue.status,
  assignee: (issue) => issue.assignee,
  points: (issue) => issue.points,
};

function sortIssues(list) {
  if (!sortColumn) return list;
  const value = sortValues[sortColumn],
    sign = sortDescending ? -1 : 1;
  const missing = (v) => v == null || v === "";
  return list.slice().sort((a, b) => {
    const x = value(a),
      y = value(b);
    if (missing(x) || missing(y)) return missing(x) - missing(y);
    if (typeof x === "number" && typeof y === "number") return sign * (x - y);
    return (
      sign *
      String(x).localeCompare(String(y), undefined, {
        numeric: true,
        sensitivity: "base",
      })
    );
  });
}

byId("issue-head").addEventListener("click", (event) => {
  const header = event.target.closest("th button[data-sort]");
  if (!header) return;
  sortDescending = sortColumn === header.dataset.sort && !sortDescending;
  sortColumn = header.dataset.sort;
  for (const other of byId("issue-head").querySelectorAll(
    "button[data-sort]",
  )) {
    const active = other.dataset.sort === sortColumn;
    other.parentElement.setAttribute(
      "aria-sort",
      active ? (sortDescending ? "descending" : "ascending") : "none",
    );
  }
  renderTable();
});

function renderTable() {
  // Background updates keep input that is still being edited.
  const form = activeRowForm, points = editingPoints;
  const focused = form?.node.contains(document.activeElement) ? document.activeElement : null;
  activeRowForm = editingPoints = null;
  const rows = sortIssues(issues.filter(isVisible)).map((issue) => {
    const row = element("tr", null, selected === issue.key ? "selected" : "");
    row.dataset.key = issue.key;
    const key = button(issue.key, act(() => selectIssue(issue)), "link issue-key");
    key.setAttribute("aria-label", "View " + issue.key + ": " + issue.summary);
    if (selected === issue.key) key.setAttribute("aria-current", "true");
    const state = button(issue.status || "Choose state", act(() => editState(issue)), "link edit-state");
    state.setAttribute("aria-label", "Change state for " + issue.key);
    const points = allowPoints ? button(issue.points ?? "Set", () => editPoints(issue, row), "link") : element("span", issue.points ?? "—");
    if (allowPoints) points.setAttribute("aria-label", "Edit points for " + issue.key);
    const assignee = button(issue.assignee || "Unassigned", act(() => editAssignee(issue)), "link edit-assignee");
    assignee.setAttribute("aria-label", "Change assignee for " + issue.key);
    const work = button("Log work", () => logWork(issue), "log-work");
    work.setAttribute("aria-label", "Log work for " + issue.key);
    for (const item of [key, element("span", issue.summary), state, assignee, points, work]) {
      const cell = element("td");
      cell.append(item);
      row.append(cell);
    }
    return row;
  });
  if (!rows.length) {
    const placeholder = element("td", query ? "No issues match this search." : "No issues match this sprint and assignee.", "muted");
    placeholder.colSpan = 6;
    const row = element("tr");
    row.append(placeholder);
    rows.push(row);
  }
  byId("issues").replaceChildren(...rows);
  const formRow = form && rowOf(form.key);
  if (formRow) {
    formRow.after(form.node);
    activeRowForm = form;
    focused?.focus();
  }
  const pointsRow = points && !points.input.readOnly && rowOf(points.key);
  if (pointsRow) editPoints(issues.find(issue => issue.key === points.key), pointsRow, points.input.value);
}

function editPoints(issue, row, value) {
  closeRowForm();
  editingPoints?.cancel();
  const cell = row.children[4];
  const trigger = cell.firstChild;
  const input = element("input", null, "points-input");
  input.inputMode = "decimal";
  input.value = value ?? issue.points ?? "";
  input.setAttribute("aria-label", "Points for " + issue.key);
  const cancel = (focus = false) => {
    if (editingPoints?.input !== input) return;
    editingPoints = null;
    cell.replaceChildren(trigger);
    if (focus) trigger.focus();
  };
  editingPoints = { key: issue.key, input, cancel };
  cell.replaceChildren(input);
  input.focus();
  if (value == null) input.select();
  input.addEventListener("keydown", event => {
    if (event.key === "Escape") { event.preventDefault(); cancel(true); }
    if (event.key === "Enter" && !input.readOnly) {
      event.preventDefault();
      input.readOnly = true;
      void api("points", { key: issue.key, value: input.value }).then(async () => {
        cancel(true);
        notice("Points saved.");
        editedIds.add(issue.id);
        await loadIssues(byId("assignee").value, false);
      }).catch(error => {
        input.readOnly = false;
        notice(error.message, true);
        if (input.isConnected) input.focus();
      });
    }
  });
  input.addEventListener("blur", () => { if (!input.readOnly) cancel(); });
}

async function editAssignee(issue) {
  // Load people here if the startup load has not finished or failed.
  if (!people.length) people = await api("users");
  const choices = [["", "Unassigned"], ...people.map(person => [person.id, person.name])];
  // Keep a current assignee who is not in the list, such as a deactivated account.
  if (issue.assignee_id && !people.some(person => person.id === issue.assignee_id)) {
    choices.splice(1, 0, [issue.assignee_id, issue.assignee]);
  }
  rowForm(issue, "Assign " + issue.key, "Assign", ".edit-assignee", form => {
    field(form, "Assignee", "accountId", { choices, value: issue.assignee_id || "" });
  }, async values => {
    const accountId = values.get("accountId");
    await api("assign", { key: issue.key, accountId: accountId || null });
    notice("Assignee saved.");
    editedIds.add(issue.id);
    await loadIssues(byId("assignee").value, false);
  });
}

function closeRowForm() {
  activeRowForm?.node.remove();
  activeRowForm = null;
}

function rowForm(issue, title, submitLabel, opener, makeFields, submit) {
  const row = rowOf(issue.key);
  if (!row) return;
  closeRowForm();
  editingPoints?.cancel();
  const inserted = element("tr", null, "row-form");
  const cell = element("td");
  cell.colSpan = 6;
  const form = element("form");
  const error = element("p", null, "error");
  error.setAttribute("role", "alert");
  const controls = element("div", null, "button-row");
  const save = element("button", submitLabel, "primary");
  save.type = "submit";
  const close = () => {
    if (activeRowForm?.node !== inserted) return;
    closeRowForm();
    rowOf(issue.key)?.querySelector(opener)?.focus();
  };
  controls.append(save, button("Cancel", close));
  form.append(element("h3", title));
  makeFields(form, save);
  form.append(controls, error);
  cell.append(form);
  inserted.append(cell);
  row.after(inserted);
  activeRowForm = { key: issue.key, node: inserted };
  form.querySelector("input, select, textarea")?.focus();
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (save.disabled) return;
    save.disabled = true;
    error.textContent = "";
    try {
      await submit(new FormData(form));
      close();
    } catch (failure) {
      error.textContent = failure.message;
    } finally { save.disabled = false; }
  });
}

function field(parent, label, name, { type = "text", value = "", choices, required = false } = {}) {
  const control = element(choices ? "select" : type === "textarea" ? "textarea" : "input");
  if (choices) setOptions(control, choices, value);
  else {
    if (type !== "textarea") control.type = type;
    control.value = value;
  }
  control.name = name;
  control.required = required;
  const wrapper = element("label", label);
  wrapper.append(control);
  parent.append(wrapper);
  return control;
}

function logWork(issue) {
  rowForm(issue, "Log work for " + issue.key, "Log work", ".log-work", form => {
    field(form, "Time spent (e.g. 1h 30m)", "time", { required: true });
    field(form, "Started (optional, defaults to now)", "local_started", { type: "datetime-local" });
    field(form, "Comment (optional)", "comment");
  }, async values => {
    await api("worklog", { key: issue.key, ...Object.fromEntries(values) });
    notice("Work logged.");
    void refreshToday();
  });
}

async function editState(issue) {
  const request = ++stateRequest;
  let choices = knownStates(issue);
  if (!choices) {
    notice("Loading states for " + issue.key + "…");
    const result = (await loadStates([issue]))[issue.key];
    if (result.error) throw new Error(result.error);
    choices = result.options;
    notice();
  }
  let changelog = "";
  if (choices.some(choice => choice.changelog)) {
    const current = detail?.key === issue.key ? detail :
      await api("cached_detail", issue) || await api("detail", { key: issue.key });
    changelog = current.changelog || "";
  }
  if (request !== stateRequest) return;
  let active;
  rowForm(issue, "Change state for " + issue.key, "Change state", ".edit-state", (form, save) => {
    if (!choices.length) {
      save.disabled = true;
      form.append(element("p", "Jira has no available transitions."));
      return;
    }
    const select = field(form, "State", "state", { choices: choices.map((choice, index) =>
      [index, choice.status === choice.name ? choice.status : choice.status + " · " + choice.name]) });
    const details = element("div", null, "fields");
    form.append(details);
    function showFields() {
      active = choices[Number(select.value)];
      details.replaceChildren();
      save.disabled = active.required.some(field => field.kind === "unsupported");
      if (save.disabled) details.append(element("p", "Use Open in Jira to enter the required fields."));
      for (const required of active.required) {
        if (required.kind === "unsupported") continue;
        field(details, required.label, required.key, { required: true,
          type: required.kind === "document" ? "textarea" : "text",
          choices: required.kind === "choice" ? required.options.map((option, index) => [index, option.label]) : undefined });
      }
      if (active.changelog) field(details, "Changelog", "changelog", { type: "textarea", value: changelog });
    }
    showFields();
    select.addEventListener("change", showFields);
  }, async values => {
    const fields = Object.fromEntries(active.required.map(field => [
      field.key, { kind: field.kind, value: field.kind === "choice" ?
        field.options[Number(values.get(field.key))].value : values.get(field.key) }
    ]));
    const edited = values.get("changelog");
    try {
      await api("transition", { key: issue.key, id: active.id, fields,
        changelog: edited !== changelog ? edited : null });
    } catch (error) {
      states.delete(issue.key);
      void prefetchStates();
      throw error;
    }
    states.delete(issue.key);
    notice("Issue moved.");
    editedIds.add(issue.id);
    // The board has the new status, and the details have the new fields.
    const [board] = await Promise.allSettled([loadIssues(byId("assignee").value, false),
      selected === issue.key ? selectIssue(issue, true, true) : Promise.resolve()]);
    if (board.status === "rejected") notice("Issue moved. Use Refresh to update the board.", true);
  });
}

async function selectIssue(issue, render = true, force = false) {
  if (selected === issue.key && detail && !force) return;
  const version = ++detailVersion;
  const same = selected === issue.key;
  const scroll = same ? issuePane.scrollTop : 0;
  if (!same) {
    composer = null;
    detail = null;
    issuePane.replaceChildren(element("p", "Loading " + issue.key + "…", "muted"));
  }
  selected = issue.key;
  if (render) {
    for (const row of document.querySelectorAll("#issues [data-key], #notifications [data-key]")) {
      const current = row.dataset.key === selected;
      row.classList.toggle("selected", current);
      const key = row.querySelector(".issue-key");
      if (current) key.setAttribute("aria-current", "true");
      else key.removeAttribute("aria-current");
    }
  }
  try {
    let result = force ? null : await api("cached_detail", issue);
    if (!result) result = await api("detail", { key: issue.key });
    if (version !== detailVersion) return;
    detail = result;
    renderIssue();
    issuePane.scrollTop = scroll;
  } catch (error) {
    if (version === detailVersion) issuePane.replaceChildren(element("p", error.message, "error"));
  }
}

function mediaUrl(kind, id, name) {
  const url = "/media/" + scope + "/" + kind + "/" + id;
  return name ? url + "/" + encodeURIComponent(name).replace(/[!'()*]/g, c =>
    "%" + c.charCodeAt(0).toString(16).toUpperCase()) : url;
}

function downloadLink(file) {
  const name = file.name || "attachment";
  const node = link(name, mediaUrl("file", file.id, name), false);
  node.removeAttribute("target");
  node.download = name;
  return node;
}

// An image opens in a new tab. Any other file downloads.
function attachmentLink(file) {
  return file.image ? link(file.name || "image", mediaUrl("view", file.id, file.name || "image"), false) : downloadLink(file);
}

function imagePreview(file) {
  const viewer = attachmentLink(file);
  const image = element("img");
  image.alt = file.name || "Issue image";
  image.loading = "lazy";
  image.src = mediaUrl("preview", file.id);
  viewer.replaceChildren(image);
  image.addEventListener("error", () => { viewer.replaceChildren(document.createTextNode(image.alt)); });
  return viewer;
}

// Fills a slot with a preview for a block-level image, or else with an attachment link.
function showAttachment(slot, current, id, label, preview) {
  const file = current?.attachments.find(item => item.id === id);
  if (!file) slot.replaceChildren(element("span", label + " (unavailable)", "muted"));
  else slot.replaceChildren(preview && file.image ? imagePreview(file) : attachmentLink(file));
}

function showMedia(slot, current, mediaId, label, preview) {
  if (mediaIds.has(mediaId) || !current?.inline_media) {
    showAttachment(slot, current, mediaIds.get(mediaId), label, preview);
    return;
  }
  slot.replaceChildren(element("span", label + "…", "muted"));
  current.resolving ||= api("resolve_media", current.inline_media).then(mapping => {
    for (const [media, id] of Object.entries(mapping)) mediaIds.set(media, id);
  });
  void current.resolving.catch(() => {}).then(() =>
    showAttachment(slot, current, mediaIds.get(mediaId), label, preview));
}

function richText(blocks) {
  const body = element("div", null, "rich-text");
  for (const block of blocks || []) {
    if (block.kind === "rule") { body.append(element("hr")); continue; }
    if (block.kind === "image" || block.kind === "pending_media") {
      const slot = element("div", null, "media");
      body.append(slot);
      (block.kind === "image" ? showAttachment : showMedia)(slot, detail, block.id, block.alt, true);
      continue;
    }
    if (block.kind !== "text") continue;
    const tag = ({ heading: "h3", quote: "blockquote", code: "pre" })[block.style] || "p";
    const line = element(tag);
    if (block.style === "table_row") line.className = "table-line";
    for (const run of block.runs || [{ text: block.text }]) {
      if (run.attachment || run.media != null) {
        const slot = element("span");
        if (run.attachment) showAttachment(slot, detail, run.attachment, run.text, false);
        else showMedia(slot, detail, run.media, run.text, false);
        line.append(slot);
        continue;
      }
      let node = document.createDocumentFragment();
      String(run.text ?? "").split("\n").forEach((text, index) => {
        if (index && tag !== "pre") node.append(element("br"));
        node.append(document.createTextNode(index && tag === "pre" ? "\n" + text : text));
      });
      for (const [mark, wrapper] of [["bold", "strong"], ["italic", "em"], ["strike", "s"], ["code", "code"]]) {
        if (run[mark]) { const container = element(wrapper); container.append(node); node = container; }
      }
      if (run.href && safeUrl(run.href)) {
        const anchor = link("", run.href);
        anchor.append(node);
        node = anchor;
      }
      line.append(node);
    }
    body.append(line);
  }
  return body;
}

function section(title, content) {
  const node = element("section");
  node.append(element("h2", title), content);
  return node;
}

function renderIssue() {
  if (!detail) return;
  const current = detail;
  const heading = element("header");
  const meta = element("p", [current.key, current.status, current.priority].filter(Boolean).join(" · "), "muted issue-meta");
  heading.append(meta, element("h1", current.summary), link("Open in Jira", current.url));
  const fields = element("dl");
  for (const [label, value] of current.fields || []) {
    const definition = element("dd", value || "—");
    if (label === "Changelog" && current.changelog != null) {
      definition.append(document.createTextNode(" "), button("Edit changelog", () => editChangelog(definition, current), "link"));
    }
    fields.append(element("dt", label), definition);
  }
  const attachments = element("ul");
  for (const file of current.attachments) {
    if (!/^\d+$/.test(file.id)) continue;
    const item = element("li");
    item.append(downloadLink(file));
    attachments.append(item);
  }
  const comments = element("div");
  const composerSlot = element("div");
  composerSlot.id = "composer-slot";
  comments.append(button("Add comment", () => openComposer(), "link"), composerSlot);
  if (!current.comments.length) comments.append(element("p", "No comments.", "muted"));
  for (const comment of current.comments) {
    const node = element("div", null, comment.reply ? "comment reply" : "comment");
    node.id = "comment-" + comment.id;
    node.dataset.commentId = String(comment.id);
    const head = element("header", null, "comment-head");
    head.append(element("strong", comment.author || "Unknown author"));
    if (comment.created) {
      const date = new Date(comment.created);
      const time = element("time", date.toLocaleString());
      time.dateTime = date.toISOString();
      head.append(time);
    }
    head.append(button("Reply", () => openComposer(comment), "link"));
    node.append(head, richText(comment.blocks));
    comments.append(node);
  }
  const description = current.description.length ? richText(current.description) : element("p", "No description.", "muted");
  const descriptionSection = section("Description", description);
  descriptionSection.id = "issue-description";
  issuePane.replaceChildren(heading, descriptionSection, section("Details", fields));
  if (attachments.children.length) {
    const group = element("div");
    if (attachments.children.length > 1) {
      group.append(button("Download all", () => {
        for (const download of attachments.querySelectorAll("a")) download.click();
      }, "link"));
    }
    group.append(attachments);
    issuePane.append(section("Attachments", group));
  }
  issuePane.append(section("Comments", comments));
  if (composer?.issue === current.key && composer.node) composerSlot.append(composer.node);
  paintPending();
}

function editChangelog(container, current) {
  const form = element("form");
  const input = field(form, "Changelog", "text", { type: "textarea", value: current.changelog });
  if (current.changelog_formatted) form.append(element("small", "Saving this field applies plain text."));
  const controls = element("div", null, "button-row");
  const save = element("button", "Save", "primary");
  save.type = "submit";
  controls.append(save, button("Cancel", renderIssue));
  const error = element("p", null, "error");
  error.setAttribute("role", "alert");
  form.append(controls, error);
  container.replaceChildren(form);
  input.focus();
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (save.disabled) return;
    save.disabled = true;
    try {
      await api("changelog", { key: current.key, text: input.value });
      notice("Changelog saved.");
      if (selected === current.key) await selectIssue(current, true, true);
    } catch (failure) { error.textContent = failure.message; }
    finally { save.disabled = false; }
  });
}

function openComposer(target) {
  if (!detail) return;
  if (composer?.sending) return;
  const issue = detail.key;
  const key = issue + "/" + (target?.id || "");
  const draft = drafts.get(key) || { text: target?.author ? "@" + target.author + " " : "", mentions: [] };
  drafts.set(key, draft);
  const form = element("form", null, "composer");
  const current = { issue, node: form, sending: false };
  composer = current;
  const title = target ? "Reply to " + (target.author || "comment") : "New comment";
  form.append(element("h3", title));
  const input = field(form, "Comment (Markdown)", "comment", { type: "textarea", value: draft.text });
  input.maxLength = 32767;
  const preview = element("div");
  preview.hidden = true;
  const buttons = element("div", null, "button-row");
  const status = element("p", null, "error");
  status.setAttribute("role", "alert");
  let prepared, version = 0;
  async function prepare() {
    const revision = version;
    const result = await api("prepare_comment", {
      key: issue, thread: target?.thread, text: draft.text,
      mentions: [...draft.mentions, ...(target?.author_id ? [{ id: target.author_id, name: target.author }] : [])]
    });
    if (revision !== version || composer !== current) throw new Error("The draft changed. Preview it again.");
    return result;
  }
  const switchMode = button("Preview", async () => {
    status.textContent = "";
    if (!preview.hidden) {
      preview.hidden = true;
      input.parentElement.hidden = false;
      switchMode.textContent = "Preview";
      prepared = null;
      input.focus();
      return;
    }
    switchMode.disabled = true;
    try {
      prepared = await prepare();
      preview.replaceChildren(richText(prepared.blocks));
      input.parentElement.hidden = true;
      preview.hidden = false;
      switchMode.textContent = "Write";
    } catch (error) { status.textContent = error.message; }
    finally { switchMode.disabled = false; }
  });
  const mentions = element("details");
  mentions.append(element("summary", "@ Mention"));
  const search = field(mentions, "Find a person", "person", { type: "search" });
  const results = element("div", null, "button-row");
  mentions.append(results);
  function showPeople() {
    const query = search.value.toLowerCase();
    const matches = people.filter(person => person.name.toLowerCase().includes(query)).slice(0, 8);
    results.replaceChildren(...matches.map(person => button(person.name, () => {
      if (!preview.hidden) {
        preview.hidden = true;
        input.parentElement.hidden = false;
        switchMode.textContent = "Preview";
      }
      input.setRangeText("@" + person.name + " ", input.selectionStart, input.selectionEnd, "end");
      draft.mentions = draft.mentions.filter(existing => existing.name !== person.name);
      draft.mentions.push(person);
      input.dispatchEvent(new Event("input"));
      mentions.open = false;
      input.focus();
    })));
  }
  mentions.addEventListener("toggle", () => { if (mentions.open) { showPeople(); search.focus(); } });
  search.addEventListener("input", showPeople);
  const post = element("button", "Post comment", "primary");
  post.type = "submit";
  const close = button("Close", () => {
    if (composer === current && !current.sending) {
      composer = null;
      form.remove();
    }
  });
  buttons.append(switchMode, post, close, mentions);
  form.append(preview, buttons, status);
  input.addEventListener("input", () => { draft.text = input.value; prepared = null; version++; });
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (current.sending) return;
    current.sending = true;
    input.readOnly = true;
    post.disabled = switchMode.disabled = close.disabled = true;
    mentions.hidden = true;
    status.textContent = "";
    try {
      prepared ||= await prepare();
      const outcome = await api("comment", { id: prepared.id });
      drafts.delete(key);
      if (composer === current) { composer = null; form.remove(); }
      notice(outcome.reply ? (outcome.threaded ? "Reply added." : "Jira added the reply as a new comment.") : "Comment added.");
      if (selected === issue) await selectIssue({ key: issue }, true, true);
    } catch (error) {
      prepared = null;
      status.textContent = error.message;
    } finally {
      current.sending = false;
      post.disabled = switchMode.disabled = close.disabled = false;
      input.readOnly = false;
      mentions.hidden = false;
    }
  });
  byId("composer-slot").replaceChildren(form);
  input.focus();
  input.setSelectionRange(input.value.length, input.value.length);
}

byId("settings-button").addEventListener("click", settingsDialog);
byId("settings-close").addEventListener("click", () => byId("settings").close());
byId("settings-form").addEventListener("submit", async event => {
  event.preventDefault();
  const form = event.target;
  const submit = form.querySelector("[type=submit]");
  submit.disabled = true;
  try {
    const config = await api("settings", Object.fromEntries(new FormData(form)));
    form.elements.token.value = form.elements.rovo_token.value = "";
    ({ settings, scope, rovo } = config);
    byId("settings").close();
    boardVersion++;
    detailVersion++;
    setQuery("");
    people = [];
    drafts.clear();
    states.clear();
    mediaIds.clear();
    closeRowForm();
    selected = detail = composer = null;
    issuePane.replaceChildren(element("p", "Select an issue to see its details.", "muted"));
    byId("issues").replaceChildren();
    await loadBoard();
  } catch (error) {
    if (byId("settings").open) byId("settings-error").textContent = error.message;
    else notice(error.message, true);
  } finally { submit.disabled = false; }
});
byId("sprint").addEventListener("change", act(async () => {
  savePreferences();
  detailVersion++;
  selected = detail = composer = null;
  issuePane.replaceChildren(element("p", "Select an issue to see its details.", "muted"));
  byId("issues").replaceChildren();
  await loadIssues();
}));
byId("assignee").addEventListener("change", () => {
  if (!query) savePreferences();
  renderTable();
});
byId("search").addEventListener("submit", event => {
  event.preventDefault();
  void act(runSearch)();
});
// A popover is drawn above the page, so it is placed under its button by hand.
byId("search-help").addEventListener("beforetoggle", event => {
  if (event.newState !== "open") return;
  const box = byId("search-help-button").getBoundingClientRect();
  const help = byId("search-help");
  help.style.top = box.bottom + 8 + "px";
  help.style.left = Math.max(8, Math.min(box.left, window.innerWidth - 336)) + "px";
});
byId("ask-rovo").addEventListener("click", act(() => runSearch(true)));
byId("search-close").addEventListener("click", act(closeSearch));
byId("refresh").addEventListener("click", act(async () => {
  await api("clear_cache");
  await loadBoard();
  if (selected) {
    // An issue opened from a search can be outside the sprint.
    const issue = issues.find(issue => issue.key === selected) || { key: selected };
    await selectIssue(issue, true, true);
  }
  void loadInbox();
}));

// Notifications: comments that mention you, or new comments on your issues. The list
// replaces the sprint table while it is open, and the issue details stay on the right.
function setInboxCount(count) {
  inboxUnread = Math.max(0, count);
  const badge = byId("inbox-count");
  badge.textContent = inboxUnread > 99 ? "99+" : String(inboxUnread);
  badge.hidden = inboxUnread === 0;
  byId("inbox-button").setAttribute("aria-label", inboxUnread ? `Notifications, ${inboxUnread} unread` : "Notifications");
}

function showInbox(show) {
  inboxView = show;
  byId("board").classList.toggle("inbox-mode", show);
  byId("board-table").hidden = show;
  byId("inbox-table").hidden = !show;
  byId("inbox-filter").hidden = !show;
  byId("inbox-read-all").hidden = !show;
  byId("inbox-back").hidden = !show;
  byId("inbox-button").setAttribute("aria-pressed", String(show));
  byId("board-title").textContent = show ? "Notifications" : byId("sprint").value === BACKLOG ? "Backlog issues" : "Sprint issues";
  if (!show) return;
  if (query) void closeSearch();
  inboxMessage = inboxItems.length ? "" : "Loading notifications…";
  renderInbox();
  void loadInbox();
}

async function loadInbox() {
  const generation = connectionVersion;
  try {
    const result = await api("inbox");
    if (generation !== connectionVersion) return;
    inboxItems = result.items;
    inboxMessage = "";
    setInboxCount(result.unread);
  } catch (error) {
    if (generation !== connectionVersion) return;
    inboxMessage = error.message;
  }
  if (inboxView) renderInbox();
  paintPending();
}

function renderInbox() {
  const onlyUnread = byId("inbox-unread-only").checked;
  const shown = inboxItems.filter(item => !onlyUnread || !item.read);
  const rows = shown.map(inboxRow);
  if (!rows.length) {
    const cell = element("td", inboxMessage || (onlyUnread ? "No unread notifications." : "No notifications in the last 14 days."), "muted");
    cell.colSpan = 3;
    const placeholder = element("tr");
    placeholder.append(cell);
    rows.push(placeholder);
  }
  byId("notifications").replaceChildren(...rows);
  byId("inbox-read-all").disabled = !inboxItems.some(item => !item.read);
}

function inboxRow(item) {
  const row = element("tr", null, (item.read ? "" : "unread ") + (selected === item.key ? "selected" : ""));
  row.dataset.key = item.key;
  const open = () => openNotification(item);
  const key = button(item.key, act(open), "link issue-key");
  key.setAttribute("aria-label", "View " + item.key + ": " + item.summary);
  if (selected === item.key) key.setAttribute("aria-current", "true");
  const preview = button(item.text, act(open), "inbox-snippet");
  preview.title = item.summary;
  // OK marks an unread notification as read. Undo brings a read one back.
  const read = !item.read;
  const action = button(read ? "OK" : "Undo", act(() => markNotifications([item], read)), "inbox-action");
  action.title = read ? "Mark as read" : "Mark as unread";
  action.setAttribute("aria-label", action.title + ": " + item.key);
  for (const content of [key, preview, action]) {
    const cell = element("td");
    cell.append(content);
    row.append(cell);
  }
  return row;
}

// Opens the issue and jumps to the mention: the description, or the comment.
async function openNotification(item) {
  await selectIssue({ key: item.key }, true);
  const target = item.description ? byId("issue-description") : document.getElementById("comment-" + item.comment);
  if (!target) return;
  target.scrollIntoView({ block: "center" });
  target.classList.add("focused");
  setTimeout(() => target.classList.remove("focused"), 1600);
}

// Marks the comments and description that still have an unread notification.
function paintPending() {
  const comments = new Set(inboxItems.filter(item => !item.read && item.comment).map(item => String(item.comment)));
  const description = inboxItems.some(item => !item.read && item.description && item.key === selected);
  for (const node of issuePane.querySelectorAll("[data-comment-id]")) {
    node.classList.toggle("pending", comments.has(node.dataset.commentId));
  }
  byId("issue-description")?.classList.toggle("pending", description);
}

async function markNotifications(items, read) {
  const changed = items.filter(item => item.read !== read);
  if (!changed.length) return;
  await api("inbox_read", { ids: changed.map(item => item.id), read });
  for (const item of changed) item.read = read;
  setInboxCount(inboxUnread + (read ? -changed.length : changed.length));
  renderInbox();
  paintPending();
}

byId("inbox-button").addEventListener("click", act(() => showInbox(!inboxView)));
byId("inbox-back").addEventListener("click", () => showInbox(false));
byId("inbox-unread-only").addEventListener("change", renderInbox);
byId("inbox-read-all").addEventListener("click", act(() => markNotifications(inboxItems, true)));
// Keeps the count current while the board is open.
window.setInterval(() => { if (!byId("refresh").disabled) void loadInbox(); }, 5 * 60 * 1000);

void act(boot)();
