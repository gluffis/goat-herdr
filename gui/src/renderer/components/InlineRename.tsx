import { useRef, useState } from "react";

import { renamedLabel } from "../rename";

/**
 * A text field that replaces a label while it is renamed. Enter or leaving the
 * field saves, Escape cancels. Events stay inside the field so the row under
 * it does not also react (focus, close, open a menu).
 */
export function InlineRename({
  value,
  label,
  onCommit,
  onDone,
}: {
  value: string;
  label: string;
  onCommit: (label: string) => void;
  onDone: () => void;
}) {
  const [text, setText] = useState(value);
  const finished = useRef(false);
  const finish = (save: boolean) => {
    if (finished.current) return;
    finished.current = true;
    const next = save ? renamedLabel(text, value) : null;
    if (next !== null) onCommit(next);
    onDone();
  };
  const stop = (event: { stopPropagation: () => void }) => event.stopPropagation();
  return (
    <input
      className="rename"
      aria-label={label}
      value={text}
      autoFocus
      spellCheck={false}
      onFocus={(event) => event.currentTarget.select()}
      onChange={(event) => setText(event.target.value)}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === "Enter") finish(true);
        else if (event.key === "Escape") finish(false);
      }}
      onBlur={() => finish(true)}
      onClick={stop}
      onDoubleClick={stop}
      onMouseDown={stop}
      onAuxClick={stop}
    />
  );
}
