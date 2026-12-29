import { Fragment, useEffect, useRef, useState, type ReactNode } from "react";
import { clear, MODELS, send, setAllowEdits, setModel, stop, useChat } from "./claudeStore";
import styles from "./ClaudePanel.module.css";

/** Bold and code only; everything else is shown as Claude wrote it. */
function rich(text: string): ReactNode {
  return text.split(/(\*\*[^*\n]+\*\*|`[^`\n]+`)/g).map((part, index) =>
    part.startsWith("**") && part.length > 4 ? <strong key={index}>{part.slice(2, -2)}</strong>
      : part.startsWith("`") && part.length > 2 ? <code key={index}>{part.slice(1, -1)}</code>
        : <Fragment key={index}>{part}</Fragment>);
}

export function ClaudePanel({ selection, playlist }: { selection: readonly string[]; playlist: string | null }) {
  const { messages, busy, allowEdits, model } = useChat();
  const [draft, setDraft] = useState("");
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => { end.current?.scrollIntoView({ block: "end" }); }, [messages, busy]);

  const submit = () => {
    if (busy || !draft.trim()) return;
    const ids = selection.slice(0, 200);
    const context = [
      playlist ? `Open in the browser: ${JSON.stringify(playlist)}` : "",
      ids.length ? `Selected tracks: ${selection.length}. Database IDs: ${ids.join(", ")}${selection.length > ids.length ? " (first 200)" : ""}` : "No tracks selected",
    ].filter(Boolean).join(". ");
    setDraft("");
    void send(draft, context);
  };

  return (
    <aside className={styles.panel} aria-label="Claude" onKeyDown={event => event.stopPropagation()}>
      <header className={styles.header}>
        <strong>Claude</strong>
        <select aria-label="Claude model" title="Applies from your next message. Default uses your Claude Code setting."
          value={model} disabled={busy} onChange={event => setModel(event.target.value)}>
          {MODELS.map(([id, name]) => <option key={id} value={id}>{name}</option>)}
        </select>
        <button type="button" onClick={clear} disabled={busy || messages.length === 0}>New chat</button>
      </header>
      <div className={styles.messages} role="log" aria-live="polite">
        {messages.length === 0 ? <p className={styles.empty}>Ask about your library, or select tracks and say what to do with them.</p> : null}
        {messages.map(message => message.text ? <div key={message.id} className={styles[message.role]}>{message.role === "claude" ? rich(message.text) : message.text}</div> : null)}
        {busy ? <div className={styles.tool} role="status">Working…</div> : null}
        <div ref={end} />
      </div>
      <form className={styles.form} onSubmit={event => { event.preventDefault(); submit(); }}>
        <textarea aria-label="Message Claude" placeholder="Message Claude" rows={3} value={draft}
          onChange={event => setDraft(event.target.value)}
          onKeyDown={event => {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); submit(); }
          }} />
        <div className={styles.actions}>
          <label title="Off: Claude can only read and preview changes."><input type="checkbox" checked={allowEdits} disabled={busy}
            onChange={event => setAllowEdits(event.target.checked)} />Allow edits</label>
          <span className={styles.count}>{selection.length ? `${selection.length} selected` : ""}</span>
          {busy ? <button type="button" onClick={() => { void stop(); }}>Stop</button>
            : <button type="submit" disabled={!draft.trim()}>Send</button>}
        </div>
      </form>
    </aside>
  );
}
