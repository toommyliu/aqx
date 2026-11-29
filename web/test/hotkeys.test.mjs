import assert from "node:assert/strict";
import test from "node:test";
import { setImmediate } from "node:timers/promises";

test("physical shortcut labels follow the keyboard layout", async () => {
  let letter = "z";
  const keyboard = Object.assign(new EventTarget(), {
    getLayoutMap: async () => new Map([["KeyY", letter]]),
  });
  globalThis.matchMedia = () => ({ matches: true });
  Object.assign(navigator, { keyboard });
  const { ariaShortcut, formatShortcut } = await import("../src/hotkeys.ts");

  assert.equal(formatShortcut("[KeyY]"), "Z");
  assert.equal(ariaShortcut("Alt+[KeyY]"), "Alt+Z");

  letter = "y";
  keyboard.dispatchEvent(new Event("layoutchange"));
  await setImmediate();
  assert.equal(formatShortcut("[KeyY]"), "Y");
  assert.equal(ariaShortcut("Alt+[KeyY]"), "Alt+Y");
});
