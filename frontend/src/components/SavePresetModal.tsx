import { Bookmark } from "lucide-react";
import { createPortal } from "react-dom";
import "./SavePresetModal.css";
import { useEffect, useId, useRef } from "react";
import { useModalFocusTrap } from "../lib/useModalFocusTrap";

export interface SavePresetModalProps {
  open: boolean;
  savePresetName: string;
  onSavePresetNameChange: (v: string) => void;
  savingPreset: boolean;
  error?: string | null;
  onSave: () => void;
  onClose: () => void;
}

export default function SavePresetModal({
  open,
  savePresetName,
  onSavePresetNameChange,
  savingPreset,
  error,
  onSave,
  onClose,
}: SavePresetModalProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  useModalFocusTrap(open, panelRef);

  useEffect(() => {
    if (!open) return;
    const onDocKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.key === "Escape" && !savingPreset) {
        e.preventDefault();
        onClose();
      }
    };
    document.addEventListener("keydown", onDocKeyDown);
    return () => document.removeEventListener("keydown", onDocKeyDown);
  }, [open, savingPreset, onClose]);

  if (!open) return null;

  return createPortal(
    <div
      role="presentation"
      className="preset-shade"
      onClick={() => !savingPreset && onClose()}
    >
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        tabIndex={-1}
        className="preset-dialog"
        onClick={(e) => e.stopPropagation()}
      >
        <h2 id={titleId}>
          <Bookmark size={19} />
          Save preset
        </h2>
        <p>
          Save the current ship, target and crew to this profile’s Results
          Library.
        </p>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (!savingPreset) onSave();
          }}
        >
          <label>
            Preset name
            <input
              type="text"
              value={savePresetName}
              onChange={(e) => onSavePresetNameChange(e.target.value)}
              readOnly={savingPreset}
              placeholder="Unnamed"
              autoComplete="off"
            />
          </label>
          {error && <p role="alert">{error}</p>}
          <div>
            <button type="button" onClick={onClose} disabled={savingPreset}>
              Cancel
            </button>
            <button type="submit" disabled={savingPreset}>
              {savingPreset ? "Saving…" : "Save"}
            </button>
          </div>
        </form>
      </div>
    </div>,
    document.body,
  );
}
