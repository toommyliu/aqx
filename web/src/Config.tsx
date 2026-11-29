import { createDebouncedValue } from "@tanstack/solid-pacer";
import { createMutation, createQuery, useQueryClient } from "@tanstack/solid-query";
import { For, Index, Match, Show, Switch, createEffect, createMemo, createSignal, createUniqueId, on, onCleanup, onMount } from "solid-js";
import { createStore, produce, reconcile, unwrap } from "solid-js/store";
import { type ConfigStart, persisted, session, setDialog } from "./store";
import { ScriptPicker } from "./Dialogs";
import { Icon, Modal, anchor, arrows, clock, serverList } from "./ui";
import {
  type ConfigFile,
  type ConfigSchema,
  type DeclaredArg,
  type EditedAccount,
  type Fields,
  type JsonValue,
  type SchemaProperty,
  type SkuaOption,
  api,
} from "./wire";

const saved = () =>
  `Saved at ${clock(Date.now()).slice(0, 5)}.${session()?.kind === "running" ? " Restart the session to apply it to online accounts." : ""}`;

const configTab = persisted<"accounts" | "defaults" | "toml">("aqx-config-tab", ["accounts", "defaults", "toml"], "accounts");

const ACCOUNT_KEYS = ["user", "password", "name", "script", "args", "schedule", "gear"];
const IDENTITY = new Set(ACCOUNT_KEYS);

const ORDER = [
  "server",
  "auto_start",
  "auto_run",
  "auto_relogin",
  "relogin_delay",
  "relogin_attempts",
  "relogin_every",
  "restart_on_error",
  "resume",
  "stall_after",
  "on_stall",
  "room",
  "client_version",
];

const LABELS: Record<string, string> = {
  server: "Server",
  auto_start: "Log in at session start",
  auto_run: "Run the script on login",
  auto_relogin: "Relogin after a drop or kick",
  relogin_delay: "First relogin wait",
  relogin_attempts: "Relogin tries",
  relogin_every: "Relogin every",
  restart_on_error: "Restart the script on error",
  resume: "Resume after down or a crash",
  stall_after: "Stalled after",
  on_stall: "When stalled",
  room: "Room",
  client_version: "Client version",
};

type Kind = "server" | "bool" | "choice" | "duration" | "int" | "text";
type Setting = { key: string; label: string; help: string; kind: Kind; pattern: string | undefined };

type ArgKind = "text" | "number" | "bool";
type Arg = { key: string; value: string; kind: ArgKind };
type Schedule = { at: string; days: string[]; tz: string; relogin: boolean; script: string; args: Arg[] };
type ScheduleDraft = Schedule & { read: Fields | null };
type AccountDraft = {
  id: string;
  from: number | null;
  user: string;
  name: string;
  script: string;
  password: string;
  hasPassword: boolean;
  args: Arg[];
  schedules: ScheduleDraft[];
  overrides: Record<string, string>;
  removed: boolean;
};
type Draft = { defaults: Record<string, string>; accounts: AccountDraft[] };
type Problem = { id: string; account: string | null; message: string };
type Known = Pick<DeclaredArg, "name" | "optional">;

function kindOf(key: string, p: SchemaProperty): Kind {
  if (key === "server") return "server";
  if (p.anyOf?.some((a) => a.$ref?.endsWith("/OnStall"))) return "choice";
  if (p.pattern) return "duration";
  const types = Array.isArray(p.type) ? p.type : [p.type];
  if (types.includes("boolean")) return "bool";
  if (types.includes("integer")) return "int";
  return "text";
}

const rank = (key: string) => (ORDER.includes(key) ? ORDER.indexOf(key) : ORDER.length);

function settingsOf(props: Record<string, SchemaProperty>): Setting[] {
  return Object.entries(props)
    .filter(([key]) => !IDENTITY.has(key))
    .sort(([a], [b]) => rank(a) - rank(b))
    .map(([key, p]) => ({ key, label: LABELS[key] ?? key, help: p.description ?? "", kind: kindOf(key, p), pattern: p.pattern }));
}

const text = (v: JsonValue | undefined) => (v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));

const strings = (fields: Fields, keep: (key: string) => boolean) =>
  Object.fromEntries(Object.entries(fields).filter(([k]) => keep(k)).map(([k, v]) => [k, text(v)]));

function argsOf(v: JsonValue | undefined): Arg[] {
  if (!v || typeof v !== "object" || Array.isArray(v)) return [];
  return Object.entries(v).map(([key, value]) => ({
    key,
    value: String(value),
    kind: typeof value === "boolean" ? "bool" : typeof value === "number" ? "number" : "text",
  }));
}

const DAYS = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

const dayOf = (text: string) => {
  const t = text.trim().toLowerCase();
  return DAYS.findIndex((d) => t === d.toLowerCase() || t === d.slice(0, 3).toLowerCase());
};

const TIME = /^(\d{1,2})(?::(\d{2}))?\s*([ap]m)?$/;

function isTime(raw: string): boolean {
  const [, hour, minute, half] = TIME.exec(raw.trim().toLowerCase()) ?? [];
  if (hour === undefined || Number(minute ?? 0) > 59) return false;
  return half ? Number(hour) >= 1 && Number(hour) <= 12 : minute !== undefined && Number(hour) < 24;
}

const isFields = (v: JsonValue): v is Fields => typeof v === "object" && !Array.isArray(v);

const scheduleOf = (f: Fields): Schedule => ({
  at: text(f.at),
  days: Array.isArray(f.days) ? f.days.map(text) : [],
  tz: text(f.tz),
  relogin: f.relogin === true,
  script: text(f.script),
  args: argsOf(f.args),
});

const schedulesOf = (v: JsonValue | undefined): ScheduleDraft[] =>
  Array.isArray(v) ? v.filter(isFields).map((read) => ({ ...scheduleOf(read), read: structuredClone(unwrap(read)) })) : [];

function draftOf(file: ConfigFile): Draft {
  return {
    defaults: strings(file.form.defaults, (k) => !IDENTITY.has(k)),
    accounts: file.form.accounts.map((a, i) => ({
      id: `a${i}`,
      from: i,
      user: text(a.fields.user),
      name: text(a.fields.name),
      script: text(a.fields.script),
      password: "",
      hasPassword: a.hasPassword,
      args: argsOf(a.fields.args),
      schedules: schedulesOf(a.fields.schedule),
      overrides: strings(a.fields, (k) => !IDENTITY.has(k)),
      removed: false,
    })),
  };
}

const blank = (id: string): AccountDraft => ({
  id,
  from: null,
  user: "",
  name: "",
  script: "",
  password: "",
  hasPassword: false,
  args: [],
  schedules: [],
  overrides: {},
  removed: false,
});

const label = (a: AccountDraft) => a.name || a.user || "New account";

function fieldsOf(values: Record<string, string>, kinds: Map<string, Kind>): Fields {
  const out: Fields = {};
  for (const [key, raw] of Object.entries(values)) {
    const v = raw.trim();
    if (v === "") continue;
    const kind = kinds.get(key);
    out[key] = kind === "bool" ? v === "true" : kind === "int" ? Number(v) : v;
  }
  return out;
}

const argValue = (a: Arg): JsonValue => (a.kind === "bool" ? a.value === "true" : a.kind === "number" ? Number(a.value) : a.value);

function setArgs(fields: Fields, args: Arg[]) {
  const named = args.filter((r) => r.key.trim());
  if (named.length > 0) fields.args = Object.fromEntries(named.map((r) => [r.key.trim(), argValue(r)]));
}

function scheduleFields({ read, ...edited }: ScheduleDraft): Fields {
  if (read && canonical(edited) === canonical(scheduleOf(read))) return read;
  const fields: Fields = { at: edited.at.trim() };
  if (edited.relogin) fields.relogin = true;
  if (edited.script.trim()) fields.script = edited.script.trim();
  const picked = new Set(edited.days.map(dayOf));
  if (picked.size > 0 && picked.size < DAYS.length) fields.days = edited.days;
  if (edited.tz.trim()) fields.tz = edited.tz.trim();
  if (edited.script.trim()) setArgs(fields, edited.args);
  return fields;
}

function accountOf(a: AccountDraft, kinds: Map<string, Kind>): EditedAccount {
  const fields = fieldsOf({ ...a.overrides, user: a.user, name: a.name, script: a.script }, kinds);
  setArgs(fields, a.args);
  if (a.schedules.length > 0) fields.schedule = a.schedules.map(scheduleFields);
  return { from: a.from, fields, password: a.password || null };
}

const isSkua = (script: string) => script.trim().toLowerCase().endsWith(".cs");

const argName = (script: string, key: string) => (isSkua(script) ? key.trim().replace(/^Options:/, "") : key.trim());

const optionKey = (o: SkuaOption) => (o.group === "Options" ? o.name : `${o.group}:${o.name}`);

function problemsOf(
  draft: Draft,
  defaults: Setting[],
  account: Setting[],
  declared: Record<string, Known[]>,
): Problem[] {
  const out: Problem[] = [];
  const check = (id: string, owner: string | null, raw: string, s: Setting, required: boolean) => {
    const v = raw.trim();
    if (!v) {
      if (required) out.push({ id, account: owner, message: "Pick a value or remove this override" });
    } else if (s.kind === "int" && !/^\d+$/.test(v)) {
      out.push({ id, account: owner, message: "Use a whole number" });
    } else if (s.kind === "duration" && s.pattern && !new RegExp(s.pattern).test(v)) {
      out.push({ id, account: owner, message: "Use a length like 5s, 90s, 5m or 1h" });
    }
  };
  const checkArgs = (at: string, owner: string, script: string, args: Arg[]) => {
    const known = declared[script.trim()];
    args.forEach((r, i) => {
      const key = argName(script, r.key);
      const arg = known?.find((d) => d.name === key);
      if (!key && r.value.trim()) out.push({ id: `${at}-arg${i}-key`, account: owner, message: "Name this arg" });
      else if (known && key && !arg && !isSkua(script))
        out.push({
          id: `${at}-arg${i}-key`,
          account: owner,
          message: known.length > 0 ? `The script has no arg named ${key}` : "The script takes no args",
        });
      if (r.kind === "number" && !(r.value.trim() && Number.isFinite(Number(r.value))))
        out.push({ id: arg ? `${at}-argd-${key}` : `${at}-arg${i}-value`, account: owner, message: "Use a number" });
    });
    for (const d of known ?? [])
      if (!d.optional && !args.some((r) => argName(script, r.key) === d.name && r.value.trim()))
        out.push({ id: `${at}-argd-${d.name}`, account: owner, message: "The script needs this" });
  };
  for (const s of defaults) check(`defaults-${s.key}`, null, draft.defaults[s.key] ?? "", s, false);
  for (const a of draft.accounts) {
    if (a.removed) continue;
    const at = `acct-${a.id}`;
    if (!a.user.trim()) out.push({ id: `${at}-user`, account: a.id, message: "Every account needs a username" });
    if (!a.password && !a.hasPassword) out.push({ id: `${at}-password`, account: a.id, message: "A new account needs a password" });
    checkArgs(at, a.id, a.script, a.args);
    for (const s of account) {
      const raw = a.overrides[s.key];
      if (s.key === "server" && !draft.defaults.server?.trim()) {
        if (!raw?.trim()) out.push({ id: `${at}-server`, account: a.id, message: "Pick a server here or in Defaults" });
      } else if (raw !== undefined) check(`${at}-${s.key}`, a.id, raw, s, true);
    }
    a.schedules.forEach((s, i) => {
      const id = `${at}-sched${i}`;
      if (!isTime(s.at)) out.push({ id: `${id}-at`, account: a.id, message: "Use a time like 21:00 or 9pm" });
      if (!s.script.trim() && !s.relogin)
        out.push({ id: `${id}-script`, account: a.id, message: "Pick a script to run, or log out and back in" });
      checkArgs(id, a.id, s.script, s.args);
    });
  }
  return out;
}

const canonical = (value: unknown) =>
  JSON.stringify(value, (_, v: unknown) =>
    v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => a.localeCompare(b))) : v,
  );

const storedOf = (draft: Draft) => new Map(draft.accounts.map((a) => [a.id, canonical(a)]));

const shown = (v: string) => (v === "true" ? "yes" : v === "false" ? "no" : v);

export function Config(props: { start: ConfigStart }) {
  const client = useQueryClient();
  const file = createQuery(() => ({ queryKey: ["config"], queryFn: api.config, staleTime: 0 }));
  const [tab, setTab] = configTab;
  if (props.start.kind !== "list") setTab("accounts");
  const close = () => setDialog(null);
  const [formDirty, setFormDirty] = createSignal(false);
  const [tomlDirty, setTomlDirty] = createSignal(false);
  const [confirming, setConfirming] = createSignal(false);
  let keep: HTMLButtonElement | undefined;
  const canClose = () => {
    if (!formDirty() && !tomlDirty()) return true;
    setConfirming(true);
    queueMicrotask(() => keep?.focus());
    return false;
  };
  const requestClose = () => {
    if (canClose()) close();
  };
  const saved = (next: ConfigFile) => {
    client.setQueryData(["config"], next);
  };
  const tabs = [
    { id: "accounts", label: "Accounts" },
    { id: "defaults", label: "Defaults" },
    { id: "toml", label: "Raw" },
  ] as const;
  return (
    <Modal title="aqx.toml" onClose={close} canClose={canClose} lightDismiss={false} wide tall>
      <Show when={confirming()}>
        <div class="confirm" role="alert">
          <span class="grow">You have unsaved changes.</span>
          <button type="button" ref={keep} onClick={() => setConfirming(false)}>
            Keep editing
          </button>
          <button type="button" class="danger" onClick={close}>
            Discard
          </button>
        </div>
      </Show>
      <div class="tabs" role="tablist" aria-label="Config">
        <For each={tabs}>
          {(t) => (
            <button
              type="button"
              role="tab"
              id={`config-${t.id}`}
              aria-selected={tab() === t.id}
              tabindex={tab() === t.id ? 0 : -1}
              onClick={() => setTab(t.id)}
              onKeyDown={(e) => {
                const at = tabs.findIndex((x) => x.id === tab());
                const by = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
                const next = tabs[(at + by + tabs.length) % tabs.length];
                if (!by || !next) return;
                e.preventDefault();
                setTab(next.id);
                document.getElementById(`config-${next.id}`)?.focus();
              }}
            >
              {t.label}
            </button>
          )}
        </For>
      </div>
      <Switch fallback={<p class="muted">Loading aqx.toml…</p>}>
        <Match when={file.error}>
          <p class="error">{file.error?.message}</p>
        </Match>
        <Match when={file.data}>
          {(f) => (
            <>
              <div hidden={tab() === "toml"}>
                <FormEditor
                  file={f()}
                  start={props.start}
                  tab={tab() === "defaults" ? "defaults" : "accounts"}
                  onSaved={saved}
                  onClose={requestClose}
                  onDirty={setFormDirty}
                />
              </div>
              <div hidden={tab() !== "toml"}>
                <Toml file={f()} onSaved={saved} onClose={requestClose} onDirty={setTomlDirty} />
              </div>
            </>
          )}
        </Match>
      </Switch>
    </Modal>
  );
}

function FormEditor(props: {
  file: ConfigFile;
  start: ConfigStart;
  tab: "accounts" | "defaults";
  onSaved: (file: ConfigFile) => void;
  onClose: () => void;
  onDirty: (dirty: boolean) => void;
}) {
  const [, setTab] = configTab;
  const schema = (): ConfigSchema => props.file.schema;
  const defaultSettings = createMemo(() => settingsOf(schema().Settings.properties));
  const accountSettings = createMemo(() => settingsOf(schema().AccountConfig.properties));
  const kinds = createMemo(() => new Map([...defaultSettings(), ...accountSettings()].map((s) => [s.key, s.kind])));
  let version = props.file.version;
  let fresh = 0;
  const opened = draftOf(props.file);
  if (props.start.kind === "new") opened.accounts.push(blank(`new${fresh++}`));
  const start = props.start;
  const initial =
    start.kind === "new"
      ? opened.accounts.at(-1)?.id
      : start.kind === "account"
        ? opened.accounts.find((a) => a.user.toLowerCase() === start.user.toLowerCase())?.id
        : undefined;
  const [current, setCurrent] = createSignal(initial ?? opened.accounts[0]?.id ?? "");
  const [base, setBase] = createSignal(canonical(opened));
  const [stored, setStored] = createSignal(storedOf(opened));
  const [draft, setDraft] = createStore<Draft>(structuredClone(opened));
  const [tried, setTried] = createSignal(false);
  const [status, setStatus] = createSignal("");
  const [error, setError] = createSignal("");
  const dirty = createMemo(() => canonical(draft) !== base());
  const [declared, setDeclared] = createStore<Record<string, Known[]>>({});
  const problems = createMemo(() => problemsOf(draft, defaultSettings(), accountSettings(), declared));
  const problemAt = createMemo(() => {
    const map = new Map<string, string>();
    if (tried()) for (const p of problems()) if (!map.has(p.id)) map.set(p.id, p.message);
    return map;
  });
  const reset = (file: ConfigFile) => {
    version = file.version;
    const next = draftOf(file);
    setBase(canonical(next));
    setStored(storedOf(next));
    setDraft(reconcile(next));
    setTried(false);
  };
  createEffect(() => props.onDirty(dirty()));
  createEffect(
    on(
      () => props.file.version,
      (next) => {
        if (next === version || dirty()) return;
        reset(props.file);
      },
      { defer: true },
    ),
  );
  createEffect(
    on(
      dirty,
      (now) => {
        if (now) setStatus("");
      },
      { defer: true },
    ),
  );
  const save = createMutation(() => ({
    mutationFn: (form: { defaults: Fields; accounts: EditedAccount[] }) => api.saveConfig(version, { form }),
    onSuccess: (next) => {
      const at = draft.accounts.findIndex((a) => a.id === current());
      const kept = draft.accounts.slice(0, Math.max(0, at)).filter((a) => !a.removed).length;
      version = next.version;
      props.onSaved(next);
      reset(next);
      setCurrent(draft.accounts[Math.min(kept, draft.accounts.length - 1)]?.id ?? "");
      setStatus(saved());
    },
    onError: (e: Error) => setError(e.message),
  }));
  const submit = () => {
    setTried(true);
    const first = problems()[0];
    if (first) {
      if (first.account === null) setTab("defaults");
      else {
        setTab("accounts");
        setCurrent(first.account);
      }
      queueMicrotask(() => document.getElementById(first.id)?.focus());
      return;
    }
    setError("");
    save.mutate({ defaults: fieldsOf(draft.defaults, kinds()), accounts: draft.accounts.filter((a) => !a.removed).map((a) => accountOf(a, kinds())) });
  };
  const client = useQueryClient();
  const reload = async () => {
    await client.refetchQueries({ queryKey: ["config"] });
    reset(props.file);
    setError("");
    setStatus("Reloaded aqx.toml. Make your change again.");
  };
  const editing = () => draft.accounts.find((a) => a.id === current());
  const edited = (a: AccountDraft) => !a.removed && canonical(a) !== stored().get(a.id);
  const edit = (id: string, fn: (a: AccountDraft) => void) => setDraft("accounts", (a) => a.id === id, produce(fn));
  const focusUser = () => queueMicrotask(() => document.getElementById(`acct-${current()}-user`)?.focus());
  const add = () => {
    const account = blank(`new${fresh++}`);
    setDraft("accounts", draft.accounts.length, account);
    setCurrent(account.id);
    focusUser();
  };
  onMount(() => {
    if (props.start.kind === "new") focusUser();
  });
  const remove = (account: AccountDraft) => {
    if (account.from !== null) {
      edit(account.id, (a) => void (a.removed = true));
      queueMicrotask(() => document.getElementById(`acct-${account.id}-keep`)?.focus());
      return;
    }
    const at = draft.accounts.findIndex((a) => a.id === account.id);
    setDraft("accounts", (all) => all.filter((a) => a.id !== account.id));
    setCurrent(draft.accounts[Math.min(at, draft.accounts.length - 1)]?.id ?? "");
  };
  const keep = (id: string) => {
    edit(id, (a) => void (a.removed = false));
    queueMicrotask(() => document.getElementById(`acct-${id}-remove`)?.focus());
  };
  const statusText = () => {
    const n = tried() ? problems().length : 0;
    if (n > 0) return `${n} field${n === 1 ? " needs" : "s need"} fixing before you can save.`;
    return status() || (dirty() ? "Unsaved changes" : "");
  };
  return (
    <form
      class="config-form"
      novalidate
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <Show when={props.tab === "accounts"}>
        <div class="split">
          <div class="split-list">
            <ul class="entries" aria-label="Accounts in aqx.toml">
              <For each={draft.accounts}>
                {(a) => (
                  <li>
                    <button
                      type="button"
                      class="entry"
                      classList={{ removed: a.removed }}
                      aria-current={current() === a.id ? "true" : undefined}
                      onClick={() => setCurrent(a.id)}
                    >
                      <span class="ellipsis">{label(a)}</span>
                      <Show when={a.removed}>
                        <span class="visually-hidden"> (removed)</span>
                      </Show>
                      <Show when={edited(a)}>
                        <span class="edited">
                          <span class="visually-hidden">(unsaved changes)</span>
                        </span>
                      </Show>
                    </button>
                  </li>
                )}
              </For>
            </ul>
            <button type="button" class="ghost" onClick={add}>
              <Icon name="add" />
              Add account
            </button>
          </div>
          <Show when={editing()} keyed fallback={<p class="muted">No accounts yet.</p>}>
            {(account) => (
              <Show
                when={!account.removed}
                fallback={
                  <section class="editor" aria-labelledby={`acct-${account.id}-heading`}>
                    <div class="editor-head">
                      <h3 id={`acct-${account.id}-heading`} class="grow ellipsis">
                        {label(account)}
                      </h3>
                      <button type="button" id={`acct-${account.id}-keep`} class="ghost" onClick={() => keep(account.id)}>
                        Keep account
                      </button>
                    </div>
                    <p class="muted">Saving removes this account from aqx.toml.</p>
                  </section>
                }
              >
                <AccountEditor
                  account={account}
                  file={props.file}
                  settings={accountSettings()}
                  defaults={draft.defaults}
                  onStall={schema().OnStall.oneOf}
                  problem={(id) => problemAt().get(id)}
                  edit={(fn) => edit(account.id, fn)}
                  onRemove={() => remove(account)}
                  onDeclared={(script, args) => setDeclared(script, args)}
                />
              </Show>
            )}
          </Show>
        </div>
      </Show>
      <Show when={props.tab === "defaults"}>
        <div class="pane">
          <p class="muted small">Every account uses these unless it overrides them.</p>
          <div class="settings-list">
            <For each={defaultSettings()}>
              {(s) => (
                <SettingRow
                  setting={s}
                  id={`defaults-${s.key}`}
                  value={draft.defaults[s.key] ?? ""}
                  unset="Unset"
                  required={s.key === "server" && draft.accounts.some((a) => !a.removed && !a.overrides.server?.trim())}
                  placeholder={s.key === "client_version" ? props.file.clientVersion : undefined}
                  onStall={schema().OnStall.oneOf}
                  error={problemAt().get(`defaults-${s.key}`)}
                  onChange={(v) => setDraft("defaults", s.key, v)}
                />
              )}
            </For>
          </div>
        </div>
      </Show>
      <div class="dialog-foot sticky">
        <Show when={error()}>
          <p class="error" role="alert">
            {error()}
          </p>
        </Show>
        <p class="muted small grow ellipsis" role="status" title={statusText()}>
          {statusText()}
        </p>
        <button type="button" onClick={() => props.onClose()}>
          Close
        </button>
        <Show when={error().includes("changed since you opened it")}>
          <button type="button" onClick={() => void reload()}>
            Reload
          </button>
        </Show>
        <button type="submit" class="primary" disabled={save.isPending || !dirty()}>
          {save.isPending ? "Saving…" : "Save"}
        </button>
      </div>
    </form>
  );
}

function AccountEditor(props: {
  account: AccountDraft;
  file: ConfigFile;
  settings: Setting[];
  defaults: Record<string, string>;
  onStall: { const: string; description: string }[];
  problem: (id: string) => string | undefined;
  edit: (fn: (a: AccountDraft) => void) => void;
  onRemove: () => void;
  onDeclared: (script: string, args: Known[]) => void;
}) {
  const at = () => `acct-${props.account.id}`;
  const heading = createUniqueId();
  const overridesHeading = createUniqueId();
  const schedulesHeading = createUniqueId();
  const argsLabel = createUniqueId();
  const pinned = (key: string) => key === "server" && !props.defaults.server?.trim();
  const overridden = () => props.settings.filter((s) => props.account.overrides[s.key] !== undefined || pinned(s.key));
  const available = () => props.settings.filter((s) => props.account.overrides[s.key] === undefined && !pinned(s.key));
  const title = () => label(props.account);
  const override = (key: string) => {
    props.edit((a) => {
      a.overrides[key] = "";
    });
    queueMicrotask(() => document.getElementById(`${at()}-${key}`)?.focus());
  };
  const [choosing, setChoosing] = createSignal<{ field: string; set: (script: string) => void } | null>(null);
  const home = () => props.file.path.slice(0, props.file.path.lastIndexOf("/"));
  const back = () => {
    const field = choosing()?.field;
    setChoosing(null);
    if (field) queueMicrotask(() => document.getElementById(field)?.focus());
  };
  const choose = (field: string, set: (script: string) => void) => {
    setChoosing({ field, set });
    requestAnimationFrame(() => {
      const picker = document.querySelector(".script-chooser");
      if (picker && !picker.contains(document.activeElement))
        picker.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus();
    });
  };
  const editSchedule = (i: number, fn: (s: ScheduleDraft) => void) =>
    props.edit((a) => {
      const s = a.schedules[i];
      if (s) fn(s);
    });
  const addSchedule = () => {
    const n = props.account.schedules.length;
    props.edit((a) => void a.schedules.push({ at: "", days: [], tz: "", relogin: false, script: "", args: [], read: null }));
    queueMicrotask(() => document.getElementById(`${at()}-sched${n}-at`)?.focus());
  };
  const removeSchedule = (i: number) => {
    props.edit((a) => void a.schedules.splice(i, 1));
    queueMicrotask(() => document.getElementById(`${at()}-sched-add`)?.focus());
  };
  return (
    <Show
      when={!choosing()}
      fallback={
        <section
          class="editor script-chooser"
          aria-labelledby={heading}
          onKeyDown={(e) => {
            if (e.key !== "Escape" || e.defaultPrevented) return;
            e.preventDefault();
            back();
          }}
        >
          <div class="editor-head">
            <button type="button" class="ghost" onClick={back}>
              <Icon name="back" />
              {title()}
            </button>
            <h3 id={heading} class="grow ellipsis">
              Choose a script
            </h3>
          </div>
          <ScriptPicker
            pick={{
              options: false,
              onPick: (path) => {
                choosing()?.set(path.startsWith(`${home()}/`) ? path.slice(home().length + 1) : path);
                back();
              },
            }}
          />
        </section>
      }
    >
      <section class="editor" aria-labelledby={heading}>
        <div class="editor-head">
          <h3 id={heading} class="grow ellipsis">
            {title()}
          </h3>
          <button type="button" id={`${at()}-remove`} class="ghost danger" onClick={() => props.onRemove()}>
            Remove account
          </button>
        </div>
        <div class="identity">
          <label class="label" for={`${at()}-user`}>
            Username
            <Required />
          </label>
          <TextInput
            id={`${at()}-user`}
            required
            value={props.account.user}
            error={props.problem(`${at()}-user`)}
            autocomplete="username"
            onInput={(v) => props.edit((a) => void (a.user = v))}
          />
          <label class="label" for={`${at()}-password`}>
            Password
            <Show when={!props.account.hasPassword}>
              <Required />
            </Show>
          </label>
          <TextInput
            id={`${at()}-password`}
            type="password"
            required={!props.account.hasPassword}
            value={props.account.password}
            placeholder={props.account.hasPassword ? "Leave empty to keep the saved one" : ""}
            error={props.problem(`${at()}-password`)}
            autocomplete="new-password"
            onInput={(v) => props.edit((a) => void (a.password = v))}
          />
          <label class="label" for={`${at()}-name`}>
            Display name
          </label>
          <TextInput
            id={`${at()}-name`}
            value={props.account.name}
            placeholder="Same as the username"
            onInput={(v) => props.edit((a) => void (a.name = v))}
          />
          <label class="label" for={`${at()}-script`}>
            Script
          </label>
          <ScriptField
            id={`${at()}-script`}
            value={props.account.script}
            onChange={(v) => props.edit((a) => void (a.script = v))}
            onChoose={() => choose(`${at()}-script`, (script) => props.edit((a) => void (a.script = script)))}
          />
          <span class="label" id={argsLabel}>
            {isSkua(props.account.script) ? "Script options" : "Script args"}
          </span>
          <Args
            id={at()}
            labelledBy={argsLabel}
            script={props.account.script}
            args={props.account.args}
            problem={props.problem}
            edit={(fn) => props.edit((a) => fn(a.args))}
            onDeclared={props.onDeclared}
          />
        </div>
        <section class="overrides" aria-labelledby={overridesHeading}>
          <div class="overrides-head">
            <div class="grow">
              <h4 id={overridesHeading}>Overrides</h4>
              <p class="muted small">
                {overridden().length === 0
                  ? "None. This account uses Defaults for every setting."
                  : "Settings this account sets itself. The rest come from Defaults."}
              </p>
            </div>
            <Show when={available().length > 0}>
              <OverrideMenu settings={available()} onPick={override} />
            </Show>
          </div>
          <Show when={overridden().length > 0}>
            <div class="settings-list">
              <For each={overridden()}>
                {(s) => (
                  <SettingRow
                    setting={s}
                    id={`${at()}-${s.key}`}
                    value={props.account.overrides[s.key] ?? ""}
                    unset={null}
                    required={pinned(s.key)}
                    inherited={props.defaults[s.key]}
                    onStall={props.onStall}
                    error={props.problem(`${at()}-${s.key}`)}
                    onChange={(v) => props.edit((a) => void (a.overrides[s.key] = v))}
                    onRemove={pinned(s.key) ? undefined : () => props.edit((a) => void delete a.overrides[s.key])}
                  />
                )}
              </For>
            </div>
          </Show>
        </section>
        <section class="overrides" aria-labelledby={schedulesHeading}>
          <div class="overrides-head">
            <div class="grow">
              <h4 id={schedulesHeading}>Schedules</h4>
              <p class="muted small">
                {props.account.schedules.length === 0
                  ? "None. Add one to run a script at a set time."
                  : "aqx runs these while the session runs, and logs the account in for them."}
              </p>
            </div>
            <button type="button" id={`${at()}-sched-add`} class="ghost add" onClick={addSchedule}>
              <Icon name="add" />
              Add schedule
            </button>
          </div>
          <Index each={props.account.schedules}>
            {(schedule, i) => (
              <ScheduleEditor
                id={`${at()}-sched${i}`}
                n={i + 1}
                schedule={schedule()}
                problem={props.problem}
                edit={(fn) => editSchedule(i, fn)}
                onRemove={() => removeSchedule(i)}
                onChoose={() =>
                  choose(`${at()}-sched${i}-script`, (script) => editSchedule(i, (s) => void (s.script = script)))
                }
                onDeclared={props.onDeclared}
              />
            )}
          </Index>
        </section>
      </section>
    </Show>
  );
}

function ScheduleEditor(props: {
  id: string;
  n: number;
  schedule: ScheduleDraft;
  problem: (id: string) => string | undefined;
  edit: (fn: (s: ScheduleDraft) => void) => void;
  onRemove: () => void;
  onChoose: () => void;
  onDeclared: (script: string, args: Known[]) => void;
}) {
  const picked = createMemo(() => new Set(props.schedule.days.map(dayOf)));
  const toggle = (day: number) =>
    props.edit((s) => {
      const next = new Set(s.days.map(dayOf));
      if (!next.delete(day)) next.add(day);
      s.days = DAYS.filter((_, d) => next.has(d)).map((d) => d.slice(0, 3).toLowerCase());
    });
  return (
    <div class="identity schedule" role="group" aria-label={`Schedule ${props.n}`}>
      <label class="label" for={`${props.id}-at`}>
        Time
        <Required />
      </label>
      <TextInput
        id={`${props.id}-at`}
        required
        value={props.schedule.at}
        placeholder="21:00 or 9pm"
        error={props.problem(`${props.id}-at`)}
        onInput={(v) => props.edit((s) => void (s.at = v))}
      />
      <span class="label" id={`${props.id}-days`}>
        Days
      </span>
      <div class="row days" role="group" aria-labelledby={`${props.id}-days`}>
        <For each={DAYS}>
          {(day, d) => (
            <button type="button" class="toggle" aria-pressed={picked().has(d())} onClick={() => toggle(d())}>
              {day.slice(0, 3)}
            </button>
          )}
        </For>
        <Show when={picked().size === 0}>
          <span class="muted small">Every day</span>
        </Show>
      </div>
      <label class="label" for={`${props.id}-tz`}>
        Time zone
      </label>
      <TextInput
        id={`${props.id}-tz`}
        value={props.schedule.tz}
        placeholder="This machine's time zone"
        onInput={(v) => props.edit((s) => void (s.tz = v))}
      />
      <span class="label">Relogin</span>
      <label class="check">
        <input
          id={`${props.id}-relogin`}
          type="checkbox"
          checked={props.schedule.relogin}
          onChange={(e) => props.edit((s) => void (s.relogin = e.currentTarget.checked))}
        />
        Log out and back in first
      </label>
      <label class="label" for={`${props.id}-script`}>
        Script
        <Show when={!props.schedule.relogin}>
          <Required />
        </Show>
      </label>
      <ScriptField
        id={`${props.id}-script`}
        required={!props.schedule.relogin}
        value={props.schedule.script}
        error={props.problem(`${props.id}-script`)}
        onChange={(v) => props.edit((s) => void (s.script = v))}
        onChoose={() => props.onChoose()}
      />
      <span class="label" id={`${props.id}-args`}>
        {isSkua(props.schedule.script) ? "Script options" : "Script args"}
      </span>
      <Args
        id={props.id}
        labelledBy={`${props.id}-args`}
        script={props.schedule.script}
        args={props.schedule.args}
        problem={props.problem}
        edit={(fn) => props.edit((s) => fn(s.args))}
        onDeclared={props.onDeclared}
      />
      <button type="button" id={`${props.id}-remove`} class="ghost danger remove" onClick={() => props.onRemove()}>
        Remove schedule
      </button>
    </div>
  );
}

function SettingRow(props: {
  setting: Setting;
  id: string;
  value: string;
  unset: string | null;
  required?: boolean;
  placeholder?: string;
  inherited?: string | undefined;
  onStall: { const: string; description: string }[];
  error: string | undefined;
  onChange: (v: string) => void;
  onRemove?: () => void;
}) {
  const label = `${props.id}-label`;
  const help = `${props.id}-help`;
  const err = `${props.id}-error`;
  const described = () => [help, props.error ? err : ""].filter(Boolean).join(" ");
  const choices = (): [string, string, string?][] => {
    const unset: [string, string][] = props.unset === null ? [] : [["", props.unset]];
    if (props.setting.kind === "bool")
      return [
        ...unset,
        ["true", "Yes"],
        ["false", "No"],
      ];
    return [...unset, ...props.onStall.map((c): [string, string, string] => [c.const, c.const, c.description])];
  };
  return (
    <div class="setting">
      <div class="setting-text">
        <Show
          when={props.setting.kind === "bool" || props.setting.kind === "choice"}
          fallback={
            <label id={label} for={props.id}>
              {props.setting.label}
              <Show when={props.required}>
                <Required />
              </Show>
            </label>
          }
        >
          <span id={label}>
            {props.setting.label}
            <Show when={props.required}>
              <Required />
            </Show>
          </span>
        </Show>
        <p id={help} class="muted small">
          {props.setting.help}
          <Show when={props.inherited}>{(v) => <> Defaults tab: {shown(v())}.</>}</Show>
        </p>
      </div>
      <div class="setting-control row">
        <Switch>
          <Match when={props.setting.kind === "server"}>
            <ServerSelect
              id={props.id}
              value={props.value}
              unset={props.unset === null ? "Pick a server" : "None"}
              required={!!props.required}
              describedBy={described()}
              invalid={!!props.error}
              onChange={props.onChange}
            />
          </Match>
          <Match when={props.setting.kind === "bool" || props.setting.kind === "choice"}>
            <Segments
              id={props.id}
              value={props.value}
              choices={choices()}
              labelledBy={label}
              describedBy={described()}
              invalid={!!props.error}
              onChange={props.onChange}
            />
          </Match>
          <Match when={true}>
            <input
              id={props.id}
              type="text"
              classList={{ short: props.setting.kind !== "text" || props.setting.key === "client_version" }}
              inputmode={props.setting.kind === "int" ? "numeric" : "text"}
              spellcheck={false}
              autocapitalize="off"
              autocorrect="off"
              autocomplete="off"
              placeholder={props.placeholder}
              value={props.value}
              aria-invalid={props.error ? "true" : undefined}
              aria-describedby={described()}
              onInput={(e) => props.onChange(e.currentTarget.value)}
            />
          </Match>
        </Switch>
        <Show when={props.onRemove}>
          {(remove) => (
            <button
              type="button"
              class="icon-button"
              aria-label={`Stop overriding ${props.setting.label.toLowerCase()}`}
              data-tip="Use the default"
              onClick={() => remove()()}
            >
              <Icon name="close" />
            </button>
          )}
        </Show>
      </div>
      <Show when={props.error}>
        <p id={err} class="error small">
          {props.error}
        </p>
      </Show>
    </div>
  );
}

function Required() {
  return (
    <span class="required-mark" aria-hidden="true">
      *
    </span>
  );
}

const firstSentence = (text: string) => text.split(/(?<=\.)\s/)[0] ?? text;

function OverrideMenu(props: { settings: Setting[]; onPick: (key: string) => void }) {
  let button!: HTMLButtonElement;
  let menu!: HTMLDivElement;
  let release: (() => void) | undefined;
  onCleanup(() => release?.());
  const id = createUniqueId();
  return (
    <>
      <button type="button" class="ghost add" popovertarget={id} aria-haspopup="true" ref={button}>
        <Icon name="add" />
        Override a setting
      </button>
      <div
        id={id}
        class="menu settings-menu"
        popover
        ref={menu}
        on:beforetoggle={(e: ToggleEvent) => {
          release?.();
          release = e.newState === "open" ? anchor(button, menu) : undefined;
        }}
        on:toggle={(e: ToggleEvent) => {
          if (e.newState === "open") requestAnimationFrame(() => menu.querySelector("button")?.focus());
        }}
        onKeyDown={(e) => arrows(e, menu, "button")}
      >
        <For each={props.settings}>
          {(s) => (
            <button
              type="button"
              onClick={() => {
                menu.hidePopover();
                props.onPick(s.key);
              }}
            >
              {s.label}
              <span class="muted small">{firstSentence(s.help)}</span>
            </button>
          )}
        </For>
      </div>
    </>
  );
}

function Segments(props: {
  id: string;
  value: string;
  choices: [string, string, string?][];
  labelledBy: string;
  describedBy?: string;
  invalid: boolean;
  onChange: (v: string) => void;
}) {
  return (
    <div
      class="segments"
      role="radiogroup"
      aria-labelledby={props.labelledBy}
      aria-describedby={props.describedBy}
      aria-invalid={props.invalid ? "true" : undefined}
    >
      <For each={props.choices}>
        {([value, label, title], i) => (
          <label class="segment" title={title}>
            <input
              type="radio"
              id={i() === 0 ? props.id : undefined}
              name={props.id}
              value={value}
              checked={props.value === value}
              onChange={() => props.onChange(value)}
            />
            {label}
          </label>
        )}
      </For>
    </div>
  );
}

function TextInput(props: {
  id: string;
  value: string;
  onInput: (value: string) => void;
  error?: string | undefined;
  required?: boolean;
  type?: "text" | "password";
  placeholder?: string;
  autocomplete?: string;
}) {
  const err = `${props.id}-error`;
  const [revealed, setRevealed] = createSignal(false);
  return (
    <div class="control">
      <div class="input-group">
        <input
          id={props.id}
          type={props.type === "password" && !revealed() ? "password" : "text"}
          spellcheck={false}
          autocapitalize="off"
          autocorrect="off"
          autocomplete={props.autocomplete ?? "off"}
          placeholder={props.placeholder}
          value={props.value}
          aria-required={props.required ? "true" : undefined}
          aria-invalid={props.error ? "true" : undefined}
          aria-describedby={props.error ? err : undefined}
          onInput={(e) => props.onInput(e.currentTarget.value)}
        />
        <Show when={props.type === "password"}>
          <button
            type="button"
            class="icon-button"
            aria-label={revealed() ? "Hide the password" : "Show the password"}
            aria-pressed={revealed()}
            data-tip={revealed() ? "Hide" : "Show"}
            onClick={() => setRevealed(!revealed())}
          >
            <Icon name={revealed() ? "hide" : "show"} />
          </button>
        </Show>
      </div>
      <Show when={props.error}>
        <p id={err} class="error small">
          {props.error}
        </p>
      </Show>
    </div>
  );
}

const argKind = (d: DeclaredArg): ArgKind => (d.kind === "number" ? "number" : d.kind === "boolean" ? "bool" : "text");

const hintOf = (d: DeclaredArg) =>
  [
    d.kind === "list" ? "a JSON list" : d.kind === "map" ? "a JSON object" : d.kind === "number" ? "a number" : "",
    d.optional ? (d.default ? `default ${d.default}` : "optional") : "",
  ]
    .filter(Boolean)
    .join(", ");

function Args(props: {
  id: string;
  labelledBy: string;
  script: string;
  args: Arg[];
  problem: (id: string) => string | undefined;
  edit: (fn: (args: Arg[]) => void) => void;
  onDeclared: (script: string, args: Known[]) => void;
}) {
  const [script] = createDebouncedValue(() => props.script.trim(), { wait: 300 });
  const skua = () => script() !== "" && isSkua(script());
  const asked = createQuery(() => ({
    queryKey: ["declared", script()],
    queryFn: () => api.args(script(), []),
    enabled: script() !== "" && !skua(),
    retry: false,
    staleTime: 30_000,
  }));
  const pane = createQuery(() => ({
    queryKey: ["skuaScriptOptions", script()],
    queryFn: () => api.skuaScriptOptions(script()),
    enabled: skua(),
    retry: false,
    staleTime: 30_000,
  }));
  const declared = () => (script() && !skua() && asked.data ? asked.data.args : null);
  const options = () => {
    const p = skua() ? pane.data : undefined;
    return p && "options" in p ? p.options.filter((o) => o.name.trim()) : null;
  };
  const known = (): Known[] | null =>
    options()?.map((o) => ({ name: optionKey(o), optional: true })) ?? declared();
  const failed = () => {
    if (!script()) return undefined;
    if (!skua()) return asked.error?.message;
    const p = pane.data;
    return pane.error?.message ?? (p && "error" in p ? p.error : undefined);
  };
  createEffect(() => {
    const k = known();
    if (k) props.onDeclared(script(), k);
  });
  const names = () => new Set((known() ?? []).map((d) => d.name));
  const rowOf = (name: string) => props.args.find((r) => argName(script(), r.key) === name);
  const valueOf = (name: string) => rowOf(name)?.value ?? "";
  const answer = (name: string, kind: ArgKind, v: string | null) =>
    props.edit((args) => {
      const at = args.findIndex((r) => argName(script(), r.key) === name);
      const row = args[at];
      if (v === null) {
        if (row) args.splice(at, 1);
        return;
      }
      if (row) {
        row.value = v;
        row.kind = kind;
      } else args.push({ key: name, value: v, kind });
    });
  const set = (i: number, fn: (arg: Arg) => void) =>
    props.edit((args) => {
      const arg = args[i];
      if (arg) fn(arg);
    });
  return (
    <div class="control args" role="group" aria-labelledby={props.labelledBy}>
      <For each={declared() ?? []}>
        {(d) => {
          const id = `${props.id}-argd-${d.name}`;
          const error = () => props.problem(id);
          return (
            <div class="arg declared">
              <label id={`${id}-label`} for={id}>
                <code>{d.name}</code>
                <Show when={!d.optional}>
                  <Required />
                </Show>
              </label>
              <Show
                when={d.kind === "boolean"}
                fallback={
                  <input
                    id={id}
                    type="text"
                    placeholder={hintOf(d)}
                    inputmode={d.kind === "number" ? "decimal" : "text"}
                    spellcheck={false}
                    autocapitalize="off"
                    autocorrect="off"
                    autocomplete="off"
                    value={valueOf(d.name)}
                    aria-required={d.optional ? undefined : "true"}
                    aria-invalid={error() ? "true" : undefined}
                    onInput={(e) => answer(d.name, argKind(d), e.currentTarget.value || null)}
                  />
                }
              >
                <Segments
                  id={id}
                  value={valueOf(d.name)}
                  choices={[
                    ...(d.optional ? [["", d.default ? `Default (${shown(d.default)})` : "Default"] as [string, string]] : []),
                    ["true", "Yes"],
                    ["false", "No"],
                  ]}
                  labelledBy={`${id}-label`}
                  invalid={!!error()}
                  onChange={(v) => answer(d.name, argKind(d), v || null)}
                />
              </Show>
              <Show when={error()}>{(message) => <p class="error small">{message()}</p>}</Show>
            </div>
          );
        }}
      </For>
      <For each={options() ?? []}>
        {(o) => {
          const key = optionKey(o);
          const id = `${props.id}-argd-${key}`;
          const error = () => props.problem(id);
          const kind: ArgKind = o.kind === "bool" ? "bool" : o.kind === "number" ? "number" : "text";
          const current = o.kind === "bool" ? (o.value ?? o.default ?? "").toLowerCase() : (o.value ?? o.default ?? "");
          const unset = current ? `Shared (${shown(current)})` : "Shared";
          const value = () => (o.kind === "bool" ? valueOf(key).toLowerCase() : valueOf(key));
          return (
            <div class="arg declared">
              <label id={`${id}-label`} for={id}>
                {o.label || o.name}
              </label>
              <Switch>
                <Match when={o.kind === "bool"}>
                  <Segments
                    id={id}
                    value={value()}
                    choices={[
                      ["", unset],
                      ["true", "Yes"],
                      ["false", "No"],
                    ]}
                    labelledBy={`${id}-label`}
                    invalid={!!error()}
                    onChange={(v) => answer(key, kind, v || null)}
                  />
                </Match>
                <Match when={o.kind === "choice"}>
                  <select id={id} value={value()} onChange={(e) => answer(key, kind, e.currentTarget.value || null)}>
                    <option value="">{unset}</option>
                    <For each={o.choices}>{(c) => <option value={c}>{c}</option>}</For>
                  </select>
                </Match>
                <Match when={o.kind === "number" || o.kind === "text"}>
                  <input
                    id={id}
                    type="text"
                    placeholder={o.kind === "text" && rowOf(key) ? "" : unset}
                    inputmode={o.kind === "number" ? "decimal" : "text"}
                    spellcheck={false}
                    autocapitalize="off"
                    autocorrect="off"
                    autocomplete="off"
                    value={value()}
                    aria-invalid={error() ? "true" : undefined}
                    onInput={(e) => answer(key, kind, o.kind === "text" ? e.currentTarget.value : e.currentTarget.value || null)}
                  />
                  <Show when={o.kind === "text" && rowOf(key)}>
                    <button
                      type="button"
                      class="icon-button"
                      aria-label={`Use the shared ${o.label || o.name}`}
                      onClick={() => answer(key, kind, null)}
                    >
                      <Icon name="close" />
                    </button>
                  </Show>
                </Match>
              </Switch>
              <Show when={o.description}>
                <p class="muted small">{o.description}</p>
              </Show>
              <Show when={error()}>{(message) => <p class="error small">{message()}</p>}</Show>
            </div>
          );
        }}
      </For>
      <Index each={props.args}>
        {(arg, i) => (
          <Show when={!names().has(argName(script(), arg().key))}>
            {(() => {
                const id = `${props.id}-arg${i}`;
                const keyError = () => props.problem(`${id}-key`);
                const valueError = () => props.problem(`${id}-value`);
                return (
                  <div class="arg">
                    <input
                      id={`${id}-key`}
                      type="text"
                      aria-label={`Arg ${i + 1} name`}
                      placeholder="name"
                      spellcheck={false}
                      autocapitalize="off"
                      autocorrect="off"
                      autocomplete="off"
                      value={arg().key}
                      aria-invalid={keyError() ? "true" : undefined}
                      onInput={(e) => {
                        const v = e.currentTarget.value;
                        set(i, (r) => void (r.key = v));
                      }}
                    />
                    <select
                      aria-label={`Arg ${i + 1} type`}
                      value={arg().kind}
                      onChange={(e) => {
                        const kind = e.currentTarget.value as ArgKind;
                        set(i, (r) => {
                          r.kind = kind;
                          if (kind === "bool") r.value = r.value === "true" ? "true" : "false";
                        });
                      }}
                    >
                      <option value="text">text</option>
                      <option value="number">number</option>
                      <option value="bool">yes/no</option>
                    </select>
                    <Show
                      when={arg().kind === "bool"}
                      fallback={
                        <input
                          id={`${id}-value`}
                          type="text"
                          aria-label={`Arg ${i + 1} value`}
                          placeholder="value"
                          inputmode={arg().kind === "number" ? "decimal" : "text"}
                          spellcheck={false}
                          autocapitalize="off"
                          autocorrect="off"
                          autocomplete="off"
                          value={arg().value}
                          aria-invalid={valueError() ? "true" : undefined}
                          onInput={(e) => {
                            const v = e.currentTarget.value;
                            set(i, (r) => void (r.value = v));
                          }}
                        />
                      }
                    >
                      <Segments
                        id={`${id}-value`}
                        value={arg().value}
                        choices={[
                          ["true", "Yes"],
                          ["false", "No"],
                        ]}
                        labelledBy={`${id}-key`}
                        invalid={false}
                        onChange={(v) => set(i, (r) => void (r.value = v))}
                      />
                    </Show>
                    <button
                      type="button"
                      class="icon-button"
                      aria-label={`Remove arg ${i + 1}`}
                      onClick={() => props.edit((args) => void args.splice(i, 1))}
                    >
                      <Icon name="close" />
                    </button>
                    <Show when={keyError() ?? valueError()}>{(message) => <p class="error small">{message()}</p>}</Show>
                  </div>
                );
            })()}
          </Show>
        )}
      </Index>
      <Show when={known()?.length === 0 && props.args.length === 0}>
        <p class="muted small">{skua() ? "This script has no options." : "This script takes no args."}</p>
      </Show>
      <Show when={skua() && pane.isPending && !failed()}>
        <p class="muted small" aria-live="polite">Loading the options…</p>
      </Show>
      <Show when={failed()}>{(e) => <p class="muted small">{e()}</p>}</Show>
      <Show when={known() === null}>
        <button
          type="button"
          class="ghost add"
          onClick={() => {
            props.edit((args) => void args.push({ key: "", value: "", kind: "text" }));
            queueMicrotask(() => document.getElementById(`${props.id}-arg${props.args.length - 1}-key`)?.focus());
          }}
        >
          <Icon name="add" />
          Add arg
        </button>
      </Show>
    </div>
  );
}

function Toml(props: {
  file: ConfigFile;
  onSaved: (file: ConfigFile) => void;
  onClose: () => void;
  onDirty: (dirty: boolean) => void;
}) {
  const [text, setText] = createSignal(props.file.text);
  const [status, setStatus] = createSignal("");
  const [base, setBase] = createSignal(props.file);
  createEffect(() => props.onDirty(text() !== base().text));
  createEffect(
    on(
      () => props.file,
      (file) => {
        if (text() !== base().text) return;
        setText(file.text);
        setBase(file);
      },
      { defer: true },
    ),
  );
  onCleanup(() => props.onDirty(false));
  const rawStatus = () => status() || (text() !== base().text ? "Unsaved changes" : props.file.path);
  const save = createMutation(() => ({
    mutationFn: (now: string) => api.saveConfig(base().version, { text: now }),
    onSuccess: (next) => {
      setBase(next);
      setText(next.text);
      props.onSaved(next);
      setStatus(saved());
    },
  }));
  return (
    <form
      class="config-form"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate(text());
      }}
    >
      <div class="raw">
        <label for="config-text" class="visually-hidden">
          aqx.toml
        </label>
        <textarea
          id="config-text"
          class="code"
          spellcheck={false}
          autocapitalize="off"
          autocorrect="off"
          autocomplete="off"
          rows={24}
          value={text()}
          aria-invalid={save.error ? "true" : undefined}
          aria-describedby={save.error ? "config-error" : undefined}
          onInput={(e) => {
            setText(e.currentTarget.value);
            setStatus("");
          }}
          onKeyDown={(e) => {
            if (e.key === "s" && (e.metaKey || e.ctrlKey)) {
              e.preventDefault();
              e.currentTarget.form?.requestSubmit();
            }
          }}
        />
        <Reference schema={props.file.schema} />
      </div>
      <div class="dialog-foot sticky">
        <Show when={save.error}>
          <p id="config-error" class="error" role="alert">
            {save.error?.message}
          </p>
        </Show>
        <p class="muted small grow ellipsis" role="status" title={rawStatus()}>
          {rawStatus()}
        </p>
        <button type="button" onClick={() => props.onClose()}>
          Close
        </button>
        <button type="submit" class="primary" disabled={save.isPending || text() === base().text}>
          {save.isPending ? "Saving…" : "Save"}
        </button>
      </div>
    </form>
  );
}

function typeOf(p: SchemaProperty, onStall: { const: string }[]): string {
  if (p.anyOf?.some((a) => a.$ref?.endsWith("/OnStall"))) return onStall.map((c) => `"${c.const}"`).join(" | ");
  if (p.pattern) return "duration";
  const types = Array.isArray(p.type) ? p.type : [p.type];
  if (types.includes("boolean")) return "true | false";
  if (types.includes("integer")) return "integer";
  if (types.includes("object")) return "table";
  if (types.includes("array")) return "list of tables";
  return "string";
}

const listed = (words: string[]) =>
  words.length < 2 ? (words[0] ?? "") : `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;

function Reference(props: { schema: ConfigSchema }) {
  const heading = createUniqueId();
  const onStall = () => props.schema.OnStall.oneOf;
  const defaults = () => Object.entries(props.schema.Settings.properties).sort(([a], [b]) => rank(a) - rank(b));
  const account = () =>
    ACCOUNT_KEYS.flatMap((key): [string, SchemaProperty][] => {
      const p = props.schema.AccountConfig.properties[key];
      return p ? [[key, p]] : [];
    });
  const required = () => props.schema.AccountConfig.required ?? [];
  const defaultsOnly = () => Object.keys(props.schema.Settings.properties).filter((k) => !(k in props.schema.AccountConfig.properties));
  const entries = (list: [string, SchemaProperty][], must: string[]) => (
    <dl>
      <For each={list}>
        {([key, p]) => (
          <>
            <dt>
              <code>{key}</code>
              <span class="muted small">{typeOf(p, onStall())}</span>
              <Show when={must.includes(key)}>
                <span class="small required">required</span>
              </Show>
            </dt>
            <dd class="muted small">{p.description}</dd>
          </>
        )}
      </For>
    </dl>
  );
  return (
    <aside class="reference" aria-labelledby={heading}>
      <h3 id={heading} class="visually-hidden">
        Keys aqx.toml takes
      </h3>
      <section>
        <h4>
          <code>[defaults]</code>
        </h4>
        <p class="muted small">Every account uses these unless it sets its own.</p>
        {entries(defaults(), [])}
      </section>
      <section>
        <h4>
          <code>[[account]]</code>
        </h4>
        <p class="muted small">
          One table per account. It takes these keys, plus any <code>[defaults]</code> key
          <Show when={defaultsOnly().length > 0}> except {listed(defaultsOnly())}</Show>.
        </p>
        {entries(account(), required())}
      </section>
    </aside>
  );
}

function ScriptField(props: {
  id: string;
  value: string;
  required?: boolean;
  error?: string | undefined;
  onChange: (v: string) => void;
  onChoose: () => void;
}) {
  const err = `${props.id}-error`;
  return (
    <div class="control">
      <div class="row">
        <input
          id={props.id}
          class="grow"
          type="text"
          spellcheck={false}
          autocapitalize="off"
          autocorrect="off"
          autocomplete="off"
          placeholder={props.required ? undefined : "No script"}
          value={props.value}
          aria-required={props.required ? "true" : undefined}
          aria-invalid={props.error ? "true" : undefined}
          aria-describedby={props.error ? err : undefined}
          onInput={(e) => props.onChange(e.currentTarget.value)}
        />
        <button type="button" onClick={() => props.onChoose()}>
          Choose…
        </button>
        <Show when={props.value && !props.required}>
          <button type="button" class="icon-button" aria-label="No script" data-tip="No script" onClick={() => props.onChange("")}>
            <Icon name="close" />
          </button>
        </Show>
      </div>
      <Show when={props.error}>
        <p id={err} class="error small">
          {props.error}
        </p>
      </Show>
    </div>
  );
}

function ServerSelect(props: {
  id: string;
  value: string;
  unset: string;
  required: boolean;
  describedBy: string;
  invalid: boolean;
  onChange: (v: string) => void;
}) {
  const servers = serverList();
  const match = () => (servers.data ?? []).find((s) => s.name.toLowerCase() === props.value.toLowerCase());
  return (
    <select
      id={props.id}
      aria-required={props.required ? "true" : undefined}
      aria-describedby={props.describedBy}
      aria-invalid={props.invalid ? "true" : undefined}
      onChange={(e) => props.onChange(e.currentTarget.value)}
    >
      <option value="" selected={props.value === ""}>
        {servers.isPending ? "Loading the servers…" : servers.error ? "Couldn't list the servers" : props.unset}
      </option>
      <Show when={props.value && !match()}>
        <option value={props.value} selected>
          {props.value}
        </option>
      </Show>
      <For each={servers.data ?? []}>
        {(s) => (
          <option value={s.name} selected={s === match()}>
            {s.name} · {s.players}/{s.capacity}
            {s.members ? " · members" : ""}
            {s.online ? "" : " · offline"}
          </option>
        )}
      </For>
    </select>
  );
}
