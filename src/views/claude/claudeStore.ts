import { useSyncExternalStore } from "react";
import { tauriInvoke } from "@/ipc/invoke";

export interface ChatMessage { id: number; role: "user" | "claude" | "tool" | "error"; text: string }
/** Claude Code's own short names, each for the newest model of its kind. "" is the user's Claude Code default. */
export const MODELS = [["", "Default"], ["opus", "Opus"], ["sonnet", "Sonnet"], ["haiku", "Haiku"], ["fable", "Fable"]] as const;
export type Model = (typeof MODELS)[number][0];
export interface ChatState { messages: ChatMessage[]; busy: boolean; session: string | null; allowEdits: boolean; model: Model }

/** The parts of Claude Code's stream-json lines the panel reads. */
export interface ClaudeEvent {
  type: string;
  subtype?: string;
  session_id?: string;
  is_error?: boolean;
  result?: string;
  event?: { type: string; delta?: { type: string; text?: string }; content_block?: { type: string; name?: string } };
}

// Outside React, so closing the panel neither stops an answer nor loses the chat.
const MODEL_KEY = "claude-model";
function savedModel(): Model {
  try {
    const saved = localStorage.getItem(MODEL_KEY);
    return MODELS.find(([id]) => id === saved)?.[0] ?? "";
  } catch { return ""; }
}
let state: ChatState = { messages: [], busy: false, session: null, allowEdits: false, model: savedModel() };
let next = 1;
let listening: Promise<unknown> | null = null;
const watchers = new Set<() => void>();

function set(patch: Partial<ChatState>) {
  state = { ...state, ...patch };
  watchers.forEach(watch => watch());
}
function push(role: ChatMessage["role"], text: string) {
  set({ messages: [...state.messages, { id: next++, role, text }] });
}

export function toolLabel(name: string): string {
  return name.replace(/^mcp__rbxport__/, "").replace(/_/g, " ");
}

export function receive(message: ClaudeEvent) {
  if (message.session_id && message.session_id !== state.session) set({ session: message.session_id });
  const event = message.event;
  if (message.type === "stream_event" && event) {
    if (event.type === "content_block_start" && event.content_block?.type === "text") push("claude", "");
    if (event.type === "content_block_start" && event.content_block?.type === "tool_use") push("tool", toolLabel(event.content_block.name ?? "tool"));
    if (event.type === "content_block_delta" && event.delta?.type === "text_delta") {
      const last = state.messages[state.messages.length - 1];
      if (last?.role !== "claude") push("claude", event.delta.text ?? "");
      else set({ messages: [...state.messages.slice(0, -1), { ...last, text: last.text + (event.delta.text ?? "") }] });
    }
  } else if (message.type === "result" && message.is_error) {
    push("error", message.result || "Claude could not finish this answer.");
  }
}

async function finish(done: { ok: boolean; error: string }) {
  const last = state.messages[state.messages.length - 1];
  if (!done.ok && state.busy && last?.role !== "error") push("error", done.error || "Claude stopped unexpectedly.");
  set({ busy: false });
  if (!state.allowEdits) return;
  // The MCP server writes to the database itself, so the window has to re-read it.
  try { await (await tauriInvoke())("reload_library"); }
  catch (error) { push("error", `The library view could not be refreshed: ${String(error)}`); }
}

function listen() {
  listening ??= import("@tauri-apps/api/event").then(({ listen: on }) => Promise.all([
    on<ClaudeEvent>("claude:event", event => receive(event.payload)),
    on<{ ok: boolean; error: string }>("claude:done", event => { void finish(event.payload); }),
  ]));
  return listening;
}

export async function send(text: string, context: string) {
  if (state.busy || !text.trim()) return;
  push("user", text.trim());
  set({ busy: true });
  try {
    await listen();
    await (await tauriInvoke())("claude_send", {
      prompt: context ? `${text.trim()}\n\n[${context}]` : text.trim(),
      session: state.session, allowEdits: state.allowEdits, model: state.model || null,
    });
  } catch (error) {
    push("error", error instanceof Error ? error.message : String(error));
    set({ busy: false });
  }
}

export async function stop() {
  push("error", "Stopped.");
  await (await tauriInvoke())("claude_stop");
}
export function clear() { if (!state.busy) set({ messages: [], session: null }); }
export function setAllowEdits(allowEdits: boolean) { if (!state.busy) set({ allowEdits }); }
export function setModel(value: string) {
  const model = MODELS.find(([id]) => id === value)?.[0];
  if (state.busy || model === undefined) return;
  set({ model });
  try { localStorage.setItem(MODEL_KEY, model); } catch { /* Storage refused: the choice lasts until the app closes. */ }
}
export function useChat(): ChatState {
  return useSyncExternalStore(watch => { watchers.add(watch); return () => { watchers.delete(watch); }; }, () => state);
}
