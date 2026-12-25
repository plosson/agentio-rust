const ENTITIES = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" };
function escapeHtml(value) {
  if (value === null || value === undefined)
    return "";
  return String(value).replace(/[&<>"']/g, (c) => ENTITIES[c]);
}
const RAW = new WeakSet;
function raw(markup) {
  const value = { __html: markup };
  RAW.add(value);
  return value;
}
function piece(value) {
  if (Array.isArray(value))
    return value.map(piece).join("");
  if (typeof value === "object" && value !== null && RAW.has(value))
    return value.__html;
  if (value === null || value === undefined || value === false)
    return "";
  return escapeHtml(value);
}
function html(strings, ...values) {
  let out = strings[0];
  values.forEach((value, i) => {
    out += piece(value) + strings[i + 1];
  });
  return raw(out);
}
const TAB_VIEWS = ["overview", "machines", "profiles", "access", "settings", "usage", "add", "connect", "key"];
function parseRoute(hash) {
  let text = hash.startsWith("#") ? hash.slice(1) : hash;
  try {
    text = decodeURIComponent(text);
  } catch {
    return { view: "overview" };
  }
  const eq = text.indexOf("=");
  if (eq === -1)
    return TAB_VIEWS.includes(text) ? { view: text } : { view: "overview" };
  const name = text.slice(0, eq);
  const value = text.slice(eq + 1);
  if (name === "machine" && value)
    return { view: "machine", id: value };
  if (name === "profile" && /^[^/]+\/.+$/.test(value))
    return { view: "profile", ref: value };
  if (name === "authorize" && value)
    return { view: "authorize", code: value };
  return { view: "overview" };
}
function routeHash(route) {
  switch (route.view) {
    case "machine":
      return `#machine=${encodeURIComponent(route.id)}`;
    case "profile":
      return `#profile=${encodeURIComponent(route.ref)}`;
    case "authorize":
      return `#authorize=${encodeURIComponent(route.code)}`;
    default:
      return `#${route.view}`;
  }
}
function tabOf(route) {
  switch (route.view) {
    case "machine":
    case "access":
    case "connect":
    case "key":
      return "machines";
    case "profile":
    case "add":
      return "profiles";
    case "authorize":
      return null;
    default:
      return route.view;
  }
}
function paneOf(route) {
  switch (route.view) {
    case "profiles":
      return { list: "profiles", selected: false };
    case "profile":
      return { list: "profiles", selected: true };
    case "machines":
      return { list: "machines", selected: false };
    case "machine":
      return { list: "machines", selected: true };
    default:
      return { list: null, selected: false };
  }
}
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAY_MS = 86400000;
const pad = (n) => String(n).padStart(2, "0");
function shortDate(t, now) {
  const d = new Date(t);
  const md = `${MONTHS[d.getMonth()]} ${d.getDate()}`;
  return d.getFullYear() === new Date(now).getFullYear() ? md : `${md}, ${d.getFullYear()}`;
}
function clockTime(t) {
  const d = new Date(t);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
function relativeTime(when, now) {
  if (when === undefined || when === "")
    return "never";
  const t = typeof when === "number" ? when : Date.parse(when);
  if (Number.isNaN(t))
    return "never";
  const s = Math.round((now - t) / 1000);
  if (s < 45)
    return "just now";
  if (s < 3600)
    return `${Math.round(s / 60)} min ago`;
  if (s < 86400)
    return `${Math.round(s / 3600)} h ago`;
  const days = Math.floor((now - t) / DAY_MS);
  if (days < 7)
    return days === 1 ? "yesterday" : `${days} days ago`;
  return shortDate(t, now);
}
function countdown(expiresAt, now) {
  const s = Math.ceil((Date.parse(expiresAt) - now) / 1000);
  if (!(s > 0))
    return "ended";
  const h = Math.floor(s / 3600);
  const m = Math.floor(s % 3600 / 60);
  const sec = s % 60;
  return h ? `${h}:${pad(m)}:${pad(sec)} left` : `${m}:${pad(sec)} left`;
}
function plural(n, word) {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}
function listSummary(names, max = 3) {
  if (names.length <= max + 1)
    return names.join(" · ");
  return `${names.slice(0, max).join(" · ")} · ${names.length - max} more`;
}
function accountShown(profile, account) {
  const a = (account ?? "").trim();
  return a.toLowerCase() === profile.trim().toLowerCase() ? "" : a;
}
function serviceNames(rows, displayName) {
  return [...new Set(rows.map((r) => displayName(r.service) || r.service))].sort((a, b) => a.localeCompare(b));
}
function welcomeServices(addable, featured, all, displayName) {
  const byName = [...addable].sort((a, b) => displayName(a).localeCompare(displayName(b), undefined, { sensitivity: "base" }));
  const picked = all ? [] : [...new Set(featured)].filter((s) => addable.includes(s));
  if (picked.length === 0)
    return { shown: byName, more: 0 };
  return { shown: picked, more: addable.length - picked.length };
}
function shellQuote(word) {
  return /^[A-Za-z0-9@%+=:,./_-]+$/.test(word) ? word : `'${word.replace(/'/g, `'\\''`)}'`;
}
function reauthCommand(service, profile) {
  return `agentio profile reauth ${shellQuote(service)} ${shellQuote(profile)}`;
}
function addCommand(service) {
  return `agentio ${shellQuote(service)} profile add`;
}
function fixCommand(service, profile, canReauth) {
  return canReauth ? reauthCommand(service, profile) : `agentio ${shellQuote(service)} profile add --profile ${shellQuote(profile)}`;
}
function allowWritesCommand(service, profile) {
  return `agentio ${shellQuote(service)} profile update --profile ${shellQuote(profile)} --no-read-only`;
}
function mcpRefreshCommand(service, profile, accept = false) {
  return `agentio ${shellQuote(service)} refresh --profile ${shellQuote(profile)}${accept ? " --accept-changes" : ""}`;
}
function mcpServerAddCommand(name, url) {
  const [n, u] = [name.trim(), url.trim()];
  return `agentio mcp add ${n ? shellQuote(n) : "<name>"} ${u ? shellQuote(u) : "<url>"}`;
}
function loginCommand(origin) {
  return `agentio login ${shellQuote(origin)}`;
}
function mcpUrl(origin) {
  return `${origin}/mcp`;
}
function mcpAddCommand(origin) {
  return `claude mcp add --transport http agentio ${shellQuote(mcpUrl(origin))}`;
}
function connectPrompt(origin) {
  return `Set up agentio so you can use my profiles: follow ${origin}/install.md`;
}
const SILENT_DAYS = 30;
const refOf = (p) => `${p.service}/${p.profile}`;
function scopeIncludes(key, ref) {
  return key.allowedProfiles === "*" || key.allowedProfiles.includes(ref);
}
function canWrite(key, profile) {
  return !key.readOnly && !profile.readOnly;
}
function accessCell(key, profile) {
  if (!scopeIncludes(key, refOf(profile)))
    return "None";
  return canWrite(key, profile) ? "Write" : "Read";
}
function toggleScope(key, ref, allRefs) {
  const current = (key.allowedProfiles === "*" ? allRefs : key.allowedProfiles).filter((r) => allRefs.includes(r));
  const next = current.includes(ref) ? current.filter((r) => r !== ref) : [...current, ref];
  const unique = [...new Set(next)].filter((r) => allRefs.includes(r)).sort();
  if (unique.length === 0)
    return { error: "A machine needs at least one profile. To cut it off, revoke it from its page." };
  return { allowedProfiles: unique };
}
function machinesUsing(keys, profile) {
  return keys.filter((k) => scopeIncludes(k, refOf(profile))).sort((a, b) => a.name.localeCompare(b.name)).map((k) => ({ key: k, canWrite: canWrite(k, profile) }));
}
function accessLevel(key, profile) {
  if (key.readOnly && profile.readOnly)
    return { level: "Read only", reason: "because both the machine and the profile are read-only" };
  if (profile.readOnly)
    return { level: "Read only", reason: "because the profile is read-only" };
  if (key.readOnly)
    return { level: "Read only", reason: "because the machine is read-only" };
  return { level: "Write", reason: "" };
}
function reachableRefs(key, allRefs) {
  const refs = key.allowedProfiles === "*" ? allRefs : key.allowedProfiles.filter((r) => allRefs.includes(r));
  return [...refs].sort();
}
const lastActivity = (key) => Date.parse(key.lastUsedAt ?? key.createdAt);
function isSilent(key, now) {
  const t = lastActivity(key);
  return !Number.isNaN(t) && now - t > SILENT_DAYS * DAY_MS;
}
function seenToday(key, now) {
  if (!key.lastUsedAt)
    return false;
  const t = Date.parse(key.lastUsedAt);
  return !Number.isNaN(t) && now - t < DAY_MS;
}
function machineSeen(key, now) {
  const seen = key.lastUsedAt ? Date.parse(key.lastUsedAt) : NaN;
  if (isSilent(key, now)) {
    const days = Math.floor((now - lastActivity(key)) / DAY_MS);
    return { symbol: "!", word: Number.isNaN(seen) ? `Never used, created ${days} days ago` : `Silent for ${days} days`, tone: "warn" };
  }
  if (Number.isNaN(seen))
    return { symbol: "○", word: "Never used", tone: "neutral" };
  return { symbol: "✓", word: `Seen ${relativeTime(seen, now)}`, tone: "ok" };
}
function machineCanUse(key, allRefs) {
  if (key.allowedProfiles === "*")
    return `all ${plural(allRefs.length, "profile")}`;
  const refs = reachableRefs(key, allRefs);
  if (refs.length === 0)
    return "no profiles";
  if (refs.length === 1)
    return refs[0].replace("/", " / ");
  return plural(refs.length, "profile");
}
const DEFAULT_RATE = 120;
const MAX_RATE = 1e5;
function rateLabel(limit) {
  if (limit === undefined)
    return `${DEFAULT_RATE}/min`;
  return limit === null ? "Unlimited" : `${limit}/min`;
}
function readRate(text, unlimited) {
  if (unlimited)
    return { value: null };
  const t = text.trim();
  if (!/^\d+$/.test(t))
    return { error: "Type a whole number, or tick No limit." };
  const n = Number(t);
  if (n === 0)
    return { value: null };
  if (n > MAX_RATE)
    return { error: `At most ${MAX_RATE.toLocaleString("en")} a minute; tick No limit for more.` };
  return { value: n };
}
function presetInput(preset, name) {
  switch (preset.kind) {
    case "read-all":
      return { name, allowedProfiles: "*", readOnly: true, canManageProfiles: false };
    case "same-as":
      return {
        name,
        allowedProfiles: preset.key.allowedProfiles === "*" ? "*" : [...preset.key.allowedProfiles],
        readOnly: preset.key.readOnly,
        canManageProfiles: preset.key.canManageProfiles,
        ...preset.key.requestsPerMinute !== undefined ? { requestsPerMinute: preset.key.requestsPerMinute } : {}
      };
    case "choose":
      if (preset.refs.length === 0)
        throw new Error("Choose at least one profile");
      return { name, allowedProfiles: [...new Set(preset.refs)].sort(), readOnly: preset.readOnly, canManageProfiles: false };
  }
}
function scopeLines(scopes) {
  const lines = [
    scopes.includes("profiles:write") ? "Use all your profiles, now and future, to read and write" : "Use all your profiles, now and future, read-only"
  ];
  if (scopes.includes("profiles:manage"))
    lines.push("Add, reauth and delete profiles");
  return lines;
}
function replacementLine(replaces, now) {
  return `This replaces “${replaces.name}” (created ${shortDate(Date.parse(replaces.createdAt), now)})`;
}
function effectiveStatus(row, results) {
  const result = results.get(refOf(row));
  if (result)
    return { status: result.status, detail: result.detail, at: result.at };
  return { status: row.status, detail: row.error ?? row.info ?? "" };
}
function statusWord(status, session) {
  switch (status) {
    case "ok":
      return { symbol: "✓", word: session ? "Connected" : "Working", tone: "ok" };
    case "invalid":
      return { symbol: "✗", word: "Failed", tone: "bad" };
    case "no-creds":
      return { symbol: "!", word: "No credentials", tone: "warn" };
    case "testing":
      return { symbol: "⟳", word: "Testing…", tone: "neutral" };
    default:
      return { symbol: "○", word: "Not tested", tone: "neutral" };
  }
}
function groupProfiles(rows, displayName) {
  const groups = new Map;
  for (const r of rows)
    groups.set(r.service, [...groups.get(r.service) ?? [], r]);
  return [...groups.entries()].map(([service, list]) => ({ service, name: displayName(service), rows: [...list].sort((a, b) => a.profile.localeCompare(b.profile)) })).sort((a, b) => a.name.localeCompare(b.name));
}
const PROBLEM_RANK = { invalid: 0, "no-creds": 1 };
function problemsFirst(rows, results) {
  const rank = (r) => PROBLEM_RANK[effectiveStatus(r, results).status] ?? 2;
  return [...rows].sort((a, b) => rank(a) - rank(b));
}
function linkLabel(url) {
  const bare = url.replace(/^https:\/\//i, "");
  return bare === url ? url : bare.replace(/^([^/?#]+)\/$/, "$1");
}
function matchesFilter(row, query, displayName) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0)
    return true;
  const haystack = `${row.service} ${displayName(row.service)} ${row.profile} ${row.info ?? ""} ${row.account ?? ""} ${row.url ?? ""}`.toLowerCase();
  return words.every((word) => haystack.includes(word));
}
function matchesService(service, query, displayName) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = `${service} ${displayName(service)}`.toLowerCase();
  return words.every((word) => haystack.includes(word));
}
function hubSummary(rows, keys, results, now) {
  const statuses = rows.map((r) => effectiveStatus(r, results));
  const times = rows.map((r) => results.get(refOf(r))?.at).filter((t) => typeof t === "number");
  const summary = {
    profiles: rows.length,
    working: statuses.filter((s) => s.status === "ok").length,
    failing: statuses.filter((s) => s.status === "invalid").length,
    notTested: statuses.filter((s) => s.status === "skipped" || s.status === "testing").length,
    machines: keys.length,
    seenToday: keys.filter((k) => seenToday(k, now)).length,
    silent: keys.filter((k) => isSilent(k, now)).length
  };
  if (times.length)
    summary.testedAt = Math.max(...times);
  return summary;
}
const seenTime = (key) => {
  const t = key.lastUsedAt ? Date.parse(key.lastUsedAt) : NaN;
  return Number.isNaN(t) ? -1 / 0 : t;
};
const createdTime = (key) => {
  const t = Date.parse(key.createdAt);
  return Number.isNaN(t) ? -1 / 0 : t;
};
function recentlySeen(keys, limit = 5) {
  return [...keys].sort((a, b) => seenTime(b) - seenTime(a) || createdTime(b) - createdTime(a) || a.name.localeCompare(b.name)).slice(0, Math.max(0, limit));
}
function attention(rows, keys, results, now) {
  return {
    failing: rows.filter((r) => effectiveStatus(r, results).status === "invalid"),
    noCreds: rows.filter((r) => effectiveStatus(r, results).status === "no-creds"),
    silent: keys.filter((k) => isSilent(k, now))
  };
}
function attentionParts(a) {
  const parts = [];
  const one = (n) => n === 1;
  if (a.failing.length)
    parts.push({ text: `${plural(a.failing.length, "profile")} failed ${one(a.failing.length) ? "its" : "their"} test`, href: "#profiles" });
  if (a.noCreds.length)
    parts.push({ text: `${plural(a.noCreds.length, "profile")} ${one(a.noCreds.length) ? "has" : "have"} no credentials`, href: "#profiles" });
  if (a.silent.length)
    parts.push({ text: `${plural(a.silent.length, "machine")} silent for ${SILENT_DAYS}+ days`, href: "#machines" });
  return parts;
}
function overviewStatus(s, now) {
  if (s.profiles === 0)
    return { symbol: "○", word: "No profiles yet", tone: "neutral" };
  if (s.failing)
    return { symbol: "✗", word: `${s.failing} of ${s.profiles} failed`, tone: "bad" };
  if (s.testedAt === undefined)
    return { symbol: "○", word: "Not tested in this session", tone: "neutral" };
  const when = `tested ${relativeTime(s.testedAt, now)}`;
  if (s.working === s.profiles)
    return { symbol: "✓", word: `All ${s.profiles} working · ${when}`, tone: "ok" };
  return { symbol: "✓", word: `${s.working} of ${s.profiles} working · ${when}`, tone: "ok" };
}
const OTHER_SERVICES = "";
function usageDays(now, n) {
  return Array.from({ length: n }, (_, i) => new Date(now - (n - 1 - i) * DAY_MS).toISOString().slice(0, 10));
}
function usageStacks(rows, days, top) {
  const inWindow = rows.filter((r) => days.includes(r.day) && r.count > 0);
  const totals = new Map;
  for (const r of inWindow)
    totals.set(r.service, (totals.get(r.service) ?? 0) + r.count);
  const services = [...totals.keys()].sort((a, b) => (totals.get(b) ?? 0) - (totals.get(a) ?? 0) || a.localeCompare(b)).slice(0, Math.max(0, top));
  const order = [...services, OTHER_SERVICES];
  const stacks = days.map((day) => {
    const byPart = new Map;
    for (const r of inWindow) {
      if (r.day !== day)
        continue;
      const part = services.includes(r.service) ? r.service : OTHER_SERVICES;
      byPart.set(part, (byPart.get(part) ?? 0) + r.count);
    }
    const parts = order.filter((s) => byPart.has(s)).map((service) => ({ service, count: byPart.get(service) ?? 0 }));
    return { day, total: parts.reduce((n, p) => n + p.count, 0), parts };
  });
  return {
    stacks,
    services,
    other: totals.size > services.length,
    max: Math.max(0, ...stacks.map((s) => s.total))
  };
}
function splitRef(ref) {
  const i = ref.indexOf("/");
  return i > 0 ? { service: ref.slice(0, i), profile: ref.slice(i + 1) } : { service: "", profile: ref };
}
function commandService(command, services) {
  const first = command.split(" ", 1)[0] ?? "";
  return services.includes(first) ? first : null;
}
function usageShare(count, total) {
  if (!(count > 0) || !(total > 0))
    return 0;
  return Math.min(100, Math.max(2, Math.round(count / total * 100)));
}
function failureChip(failures, count) {
  if (!(failures > 0) || !(count > 0))
    return { tone: "quiet", word: "No failures", percent: "0%" };
  const rounded = Math.round(failures / count * 100);
  const percent = `${rounded === 0 ? "<1" : rounded}%`;
  return { tone: "bad", word: `${failures} failed · ${percent}`, percent };
}
function chartColours(services, brand, paletteSize) {
  const taken = new Set;
  let next = 0;
  return services.map((service) => {
    const colour = brand(service).toLowerCase();
    if (colour && !taken.has(colour)) {
      taken.add(colour);
      return { colour };
    }
    const slot = paletteSize > 0 ? next++ % paletteSize : 0;
    return { slot };
  });
}
function toBase64url(bytes) {
  const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  let binary = "";
  for (const byte of view)
    binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}
function fromBase64url(text) {
  if (typeof text !== "string" || !/^[A-Za-z0-9_-]*$/.test(text) || text.length % 4 === 1) {
    throw new Error("Not base64url");
  }
  const binary = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(binary, (c) => c.charCodeAt(0));
}
const decodeSalts = (input) => Object.fromEntries(Object.entries(input).map(([key, value]) => [key, fromBase64url(value)]));
function decodeExtensions(input) {
  const { prf, ...other } = input;
  if (!prf)
    return other;
  const decoded = {};
  if (prf.eval)
    decoded.eval = decodeSalts(prf.eval);
  if (prf.evalByCredential) {
    decoded.evalByCredential = Object.fromEntries(Object.entries(prf.evalByCredential).map(([id, salts]) => [id, decodeSalts(salts)]));
  }
  return { ...input, prf: { ...prf, ...decoded } };
}
function decodeOptions(json) {
  const { challenge, extensions, allowCredentials, excludeCredentials, ...rest } = json;
  const decodeId = (c) => ({ ...c, id: fromBase64url(c.id) });
  return {
    ...rest,
    challenge: fromBase64url(challenge),
    ...extensions && { extensions: decodeExtensions(extensions) },
    ...allowCredentials && { allowCredentials: allowCredentials.map(decodeId) },
    ...excludeCredentials && { excludeCredentials: excludeCredentials.map(decodeId) }
  };
}
function creationOptionsFromJSON(json) {
  return { ...decodeOptions(json), user: { ...json.user, id: fromBase64url(json.user.id) } };
}
function requestOptionsFromJSON(json) {
  return decodeOptions(json);
}
function credentialToJSON(credential) {
  const raw = credential.response;
  const response = { clientDataJSON: toBase64url(raw.clientDataJSON) };
  if (raw.attestationObject) {
    response.attestationObject = toBase64url(raw.attestationObject);
    if (typeof raw.getTransports === "function")
      response.transports = raw.getTransports();
  }
  if (raw.authenticatorData)
    response.authenticatorData = toBase64url(raw.authenticatorData);
  if (raw.signature)
    response.signature = toBase64url(raw.signature);
  if (raw.userHandle)
    response.userHandle = toBase64url(raw.userHandle);
  const clientExtensionResults = {};
  const out = {
    id: credential.id,
    rawId: toBase64url(credential.rawId),
    type: credential.type,
    response,
    clientExtensionResults,
    ...credential.authenticatorAttachment && { authenticatorAttachment: credential.authenticatorAttachment }
  };
  const prf = credential.getClientExtensionResults().prf;
  if (prf) {
    out.clientExtensionResults.prf = {};
    if (prf.enabled !== undefined)
      out.clientExtensionResults.prf.enabled = prf.enabled;
    if (prf.results) {
      out.clientExtensionResults.prf.results = {};
      for (const key of ["first", "second"])
        if (prf.results[key])
          out.clientExtensionResults.prf.results[key] = toBase64url(prf.results[key]);
    }
  }
  return out;
}
function passkeyNameGuess(userAgent) {
  const system = /iPhone/.test(userAgent) ? "iPhone" : /iPad/.test(userAgent) ? "iPad" : /Android/.test(userAgent) ? "Android" : /Windows/.test(userAgent) ? "Windows" : /Macintosh|Mac OS X/.test(userAgent) ? "Mac" : /Linux|X11/.test(userAgent) ? "Linux" : "";
  const browser = /Edg\//.test(userAgent) ? "Edge" : /Firefox\/|FxiOS\//.test(userAgent) ? "Firefox" : /Chrome\/|CriOS\//.test(userAgent) ? "Chrome" : /Safari\//.test(userAgent) ? "Safari" : "";
  if (system && browser)
    return `${system} · ${browser}`;
  return system || "This device";
}
const BASE64URL_32 = /^[A-Za-z0-9_-]{43}$/;
const BASE64URL_16 = /^[A-Za-z0-9_-]{22}$/;
const HANDOFF_HASH = /^#passkey-handoff\?challenge=([A-Za-z0-9_-]{43})&state=([A-Za-z0-9_-]{22})$/;
const HANDOFF_CALLBACK = "agentio-companion://passkey";
const APP_SIGN_IN_FAILED = "The AgentIO app could not sign in with a passkey.";
const APP_ERROR_MAX = 200;
function parseHandoffHash(hash) {
  const match = typeof hash === "string" ? HANDOFF_HASH.exec(hash) : null;
  return match ? { challenge: match[1], state: match[2] } : null;
}
function handoffCallback(result, state) {
  if (!result || typeof result !== "object" || typeof state !== "string" || !BASE64URL_16.test(state))
    return null;
  const keys = Object.keys(result);
  if (keys.length !== 1)
    return null;
  const { code, error } = result;
  if (keys[0] === "code" && typeof code === "string" && BASE64URL_32.test(code))
    return `${HANDOFF_CALLBACK}?code=${code}&state=${state}`;
  if (keys[0] === "error" && error === "cancelled")
    return `${HANDOFF_CALLBACK}?error=cancelled&state=${state}`;
  return null;
}
function parseBridgeReply(reply) {
  const failed = { error: APP_SIGN_IN_FAILED };
  if (typeof reply !== "string")
    return failed;
  let body;
  try {
    body = JSON.parse(reply);
  } catch {
    return failed;
  }
  if (!body || typeof body !== "object" || Array.isArray(body))
    return failed;
  const keys = Object.keys(body).sort().join(",");
  const { code, verifier, cancelled, error } = body;
  if (keys === "code,verifier" && typeof code === "string" && BASE64URL_32.test(code) && typeof verifier === "string" && BASE64URL_32.test(verifier)) {
    return { code, verifier };
  }
  if (keys === "cancelled" && cancelled === true)
    return { cancelled: true };
  if (keys === "error" && typeof error === "string" && error.trim() && error.trim().length <= APP_ERROR_MAX)
    return { error: error.trim() };
  return failed;
}
