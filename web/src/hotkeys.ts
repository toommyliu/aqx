import { ALL_KEYS, type DisplayHotkey, PUNCTUATION_CODE_MAP, formatForDisplay, normalizeKeyName, parseHotkey } from "@tanstack/hotkeys";
import { defineAppHotkeys } from "@tanstack/solid-hotkeys";
import { createResource, createRoot } from "solid-js";

const account = "Accounts";
const app = "App";

export const appHotkeys = defineAppHotkeys({
  "account.login": { hotkey: "I", meta: { name: "Log in, then run the script", group: account } },
  "account.loginOnly": { hotkey: null, meta: { name: "Log in without running the script", group: account } },
  "account.run": { hotkey: "O", meta: { name: "Pick a script and run it", group: account } },
  "account.stop": { hotkey: "S", meta: { name: "Stop the script", group: account } },
  "account.pause": { hotkey: "P", meta: { name: "Pause or resume the script", group: account } },
  "account.restart": { hotkey: null, meta: { name: "Restart the script", group: account } },
  "account.options": { hotkey: null, meta: { name: "Edit the script's options or args", group: account } },
  "account.server": { hotkey: null, meta: { name: "Switch server", group: account } },
  "account.logout": { hotkey: null, meta: { name: "Log out", group: account } },
  "account.record": { hotkey: null, meta: { name: "Start or stop recording packets", group: account } },
  "account.next": { hotkey: "J", meta: { name: "Next account", group: account } },
  "account.previous": { hotkey: "K", meta: { name: "Previous account", group: account } },
  "account.previousTab": { hotkey: "H", meta: { name: "Previous account tab", group: account } },
  "account.nextTab": { hotkey: "L", meta: { name: "Next account tab", group: account } },
  "account.overview": { hotkey: "V", meta: { name: "Switch between the overview and the last account", group: account } },
  "account.mark": { hotkey: "X", meta: { name: "Tick or untick the account", group: account } },
  "account.markAll": { hotkey: "Mod+A", meta: { name: "Select every account, or none", group: account } },
  "search.focus": { hotkey: "/", meta: { name: "Search the log or list", group: app } },
  "app.back": { hotkey: "Escape", meta: { name: "Clear the search, then leave select mode", group: app } },
  "app.keys": { hotkey: "?", meta: { name: "Keys", group: app } },
});

export const inBrowserTab = matchMedia("(display-mode: browser)").matches;

const browser: Navigator & {
  keyboard?: Partial<Pick<EventTarget, "addEventListener">> & { getLayoutMap?: () => Promise<ReadonlyMap<string, string>> };
} = navigator;

export const keyboardLayout = createRoot(() => {
  const keyboard = browser.keyboard;
  const [layout, { refetch }] = createResource(() => keyboard?.getLayoutMap?.().catch(() => undefined));
  const refresh = () => void refetch();
  if (keyboard?.addEventListener) keyboard.addEventListener("layoutchange", refresh);
  else if (keyboard?.getLayoutMap) window.addEventListener("focus", refresh);
  return layout;
});

export function formatShortcut(hotkey: DisplayHotkey): string {
  return formatForDisplay(hotkey, { layoutMap: keyboardLayout() });
}

const namedKeys: ReadonlySet<string> = ALL_KEYS;

export function ariaShortcut(hotkey: string | undefined): string | undefined {
  if (!hotkey) return;
  const { code, key, modifiers } = parseHotkey(hotkey);
  let label = key;
  if (code !== undefined) {
    const mapped = keyboardLayout()?.get(code);
    if (mapped) label = normalizeKeyName(mapped);
    else if (namedKeys.has(code)) label = code;
    else if (Object.hasOwn(PUNCTUATION_CODE_MAP, code)) label = PUNCTUATION_CODE_MAP[code];
    else label = /^(?:Key|Digit)([A-Z0-9])$/.exec(code)?.[1];
  }
  if (label) return [...modifiers, label === "+" ? "Plus" : label].join("+");
}

export const fixedKeys: ReadonlySet<string> = new Set(
  Object.entries(appHotkeys)
    .filter(([, key]) => key.meta?.group === app)
    .map(([id]) => id),
);

declare module "@tanstack/solid-hotkeys" {
  interface Register {
    appHotkeys: typeof appHotkeys;
  }
}
