// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
type Handler = (event: { payload: unknown }) => void;
const held = vi.hoisted(() => {
  const on: Record<string, Handler> = {};
  return { invoke: vi.fn(), on };
});
vi.mock("@/ipc/invoke", () => ({ tauriInvoke: () => Promise.resolve(held.invoke) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: Handler) => {
    held.on[name] = handler;
    return Promise.resolve(() => undefined);
  },
}));
import { ClaudePanel } from "./ClaudePanel";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.createElement("div"); document.body.append(host); root = createRoot(host); Element.prototype.scrollIntoView = vi.fn(); held.invoke.mockReset().mockResolvedValue(undefined); });
afterEach(() => { act(() => root.unmount()); host.remove(); });
const flush = () => act(async () => { await new Promise(r => setTimeout(r, 0)); });
const emit = (name: string, payload: unknown) => act(async () => { held.on[name]?.({ payload }); await Promise.resolve(); });

const type = (value: string) => act(() => {
  const box = host.querySelector("textarea")!;
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, value);
  box.dispatchEvent(new Event("input", { bubbles: true }));
});

const kept = new Map<string, string>();
vi.stubGlobal("localStorage", { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => { kept.set(key, value); } });

it("sends the selection, streams the answer, resumes, and reloads only when edits are allowed", async () => {
  act(() => root.render(<ClaudePanel selection={["11", "22"]} playlist="Breaks" />));
  type("Which key?");
  act(() => { host.querySelector("textarea")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  await flush();
  expect(held.invoke).toHaveBeenCalledWith("claude_send", { prompt: expect.stringContaining("11, 22"), session: null, allowEdits: false, model: null });
  const id = "0b6dae26-0e37-47ea-ae1d-c9bb7a6f00e1";
  await emit("claude:event", { type: "stream_event", session_id: id, event: { type: "content_block_start", content_block: { type: "tool_use", name: "mcp__rbxport__database_search" } } });
  await emit("claude:event", { type: "stream_event", event: { type: "content_block_start", content_block: { type: "text" } } });
  await emit("claude:event", { type: "stream_event", event: { type: "content_block_delta", delta: { type: "text_delta", text: "Both are **6A**" } } });
  await emit("claude:done", { ok: true, error: "" });
  expect(host.textContent).toContain("database search");
  expect(host.querySelector("[role=log] strong")?.textContent).toBe("6A");
  expect(held.invoke).not.toHaveBeenCalledWith("reload_library");

  act(() => host.querySelector<HTMLInputElement>("input[type=checkbox]")!.click());
  const picker = host.querySelector("select")!;
  act(() => { picker.value = "sonnet"; picker.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(kept.get("claude-model")).toBe("sonnet");
  type("Yes");
  act(() => host.querySelector<HTMLButtonElement>("button[type=submit]")!.click());
  await flush();
  expect(held.invoke).toHaveBeenLastCalledWith("claude_send", expect.objectContaining({ session: id, allowEdits: true, model: "sonnet" }));
  await emit("claude:done", { ok: false, error: "Not logged in" });
  await flush();
  expect(host.textContent).toContain("Not logged in");
  expect(held.invoke).toHaveBeenLastCalledWith("reload_library");
});
