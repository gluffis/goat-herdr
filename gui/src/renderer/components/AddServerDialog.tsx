import { useEffect, useRef, useState, type FormEvent } from "react";

import { herdr } from "../api";

export function AddServerDialog({ onClose }: { onClose: () => void }) {
  const [target, setTarget] = useState("");
  const [label, setLabel] = useState("");
  const [session, setSession] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const targetRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    targetRef.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onClose]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!target.trim()) return;
    setBusy(true);
    setError(null);
    try {
      await herdr().addServer({ target, label: label || undefined, session: session || undefined });
      onClose();
    } catch (failure) {
      const message = failure instanceof Error ? failure.message : String(failure);
      // Electron prefixes IPC rejections with the channel name.
      setError(message.replace(/^Error invoking remote method '[^']+': (Error: )?/, ""));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="modal-backdrop" onMouseDown={(event) => event.target === event.currentTarget && !busy && onClose()}>
      <form className="modal" onSubmit={submit} aria-labelledby="add-server-title">
        <h2 id="add-server-title">Add server</h2>
        <p className="hint">
          Connects over SSH to a machine with goat-herdr installed. Uses your OpenSSH config, keys and ssh-agent;
          the host key must already be in known_hosts.
        </p>
        <label>
          SSH target
          <input
            ref={targetRef}
            value={target}
            onChange={(event) => setTarget(event.target.value)}
            placeholder="user@host or ssh config alias"
            required
            disabled={busy}
          />
        </label>
        <label>
          Label <span className="optional">optional</span>
          <input value={label} onChange={(event) => setLabel(event.target.value)} placeholder="defaults to the host" disabled={busy} />
        </label>
        <label>
          Remote session <span className="optional">optional</span>
          <input value={session} onChange={(event) => setSession(event.target.value)} placeholder="default" disabled={busy} />
        </label>
        {error && (
          <p className="form-error" role="alert">
            {error}
          </p>
        )}
        <div className="modal-actions">
          <button type="button" onClick={onClose} disabled={busy}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={busy || !target.trim()}>
            {busy ? "Connecting…" : "Add server"}
          </button>
        </div>
      </form>
    </div>
  );
}
