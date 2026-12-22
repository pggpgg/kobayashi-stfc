import { ChevronDown } from "lucide-react";
import { type ChangeEvent, useEffect, useRef, useState } from "react";
import { useProfile } from "../contexts/ProfileContext";
import {
  createProfile,
  deleteProfile,
  exportProfilesBackup,
  formatApiError,
  importProfilesBackup,
} from "../lib/api";

/** Derive initials from profile name (e.g. "Main" -> "M", "Alt Account" -> "AA"). */
function initials(name: string): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return "?";
  if (words.length === 1) return words[0].slice(0, 2).toUpperCase();
  return (words[0][0] + words[words.length - 1][0]).toUpperCase();
}

export default function ProfileSwitcher() {
  const { activeProfileId, setActiveProfileId, profiles, refreshProfiles } =
    useProfile();
  const [open, setOpen] = useState(false);
  const [showAdd, setShowAdd] = useState(false);
  const [newName, setNewName] = useState("");
  const [creating, setCreating] = useState(false);
  const [createError, setCreateError] = useState<string | null>(null);
  const [deleteConfirm, setDeleteConfirm] = useState<{
    id: string;
    name: string;
  } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [exportingBackup, setExportingBackup] = useState(false);
  const [restoreFile, setRestoreFile] = useState<File | null>(null);
  const [restoring, setRestoring] = useState(false);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const dropdownRef = useRef<HTMLDivElement>(null);

  const activeProfile = profiles.find((p) => p.id === activeProfileId);

  useEffect(() => {
    const handleClickOutside = (e: MouseEvent) => {
      if (
        dropdownRef.current &&
        !dropdownRef.current.contains(e.target as Node)
      ) {
        setOpen(false);
        setShowAdd(false);
      }
    };
    document.addEventListener("mousedown", handleClickOutside);
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !open || restoring || deleting) return;
      if (deleteConfirm) {
        setDeleteConfirm(null);
        return;
      }
      if (restoreFile) {
        setRestoreFile(null);
        return;
      }
      setOpen(false);
      setShowAdd(false);
      trigger.current?.focus();
    };
    document.addEventListener("keydown", closeOnEscape);
    return () => {
      document.removeEventListener("mousedown", handleClickOutside);
      document.removeEventListener("keydown", closeOnEscape);
    };
  }, [open, restoring, deleting, restoreFile, deleteConfirm]);

  const handleAddProfile = async () => {
    if (!newName.trim()) return;
    setCreateError(null);
    setCreating(true);
    try {
      const created = await createProfile({ name: newName.trim() });
      await refreshProfiles();
      setActiveProfileId(created.id);
      setNewName("");
      setShowAdd(false);
    } catch (e) {
      setCreateError(
        e instanceof Error ? e.message : "Failed to create profile",
      );
    } finally {
      setCreating(false);
    }
  };

  const handleExportBackup = async () => {
    setCreateError(null);
    setExportingBackup(true);
    try {
      const blob = await exportProfilesBackup();
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `kobayashi-profiles-${new Date().toISOString().slice(0, 19).replace(/[:-]/g, "")}.zip`;
      a.click();
      URL.revokeObjectURL(url);
      setOpen(false);
    } catch (e) {
      setCreateError(formatApiError(e));
    } finally {
      setExportingBackup(false);
    }
  };

  const handleRestorePicked = () => {
    setCreateError(null);
    fileInputRef.current?.click();
  };

  const handleRestoreFileChange = (e: ChangeEvent<HTMLInputElement>) => {
    const f = e.target.files?.[0];
    e.target.value = "";
    if (f) setRestoreFile(f);
  };

  const handleConfirmRestore = async () => {
    if (!restoreFile) return;
    setRestoring(true);
    setCreateError(null);
    try {
      await importProfilesBackup(restoreFile);
      await refreshProfiles();
      setRestoreFile(null);
      setOpen(false);
    } catch (e) {
      setCreateError(formatApiError(e));
    } finally {
      setRestoring(false);
    }
  };

  const handleDeleteProfile = async () => {
    if (!deleteConfirm) return;
    setDeleting(true);
    try {
      await deleteProfile(deleteConfirm.id);
      await refreshProfiles();
      if (activeProfileId === deleteConfirm.id) {
        const remaining = profiles.filter((p) => p.id !== deleteConfirm.id);
        setActiveProfileId(remaining[0]?.id ?? "");
      }
      setDeleteConfirm(null);
      setOpen(false);
    } catch (e) {
      setCreateError(
        e instanceof Error ? e.message : "Failed to delete profile",
      );
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div ref={dropdownRef} style={{ position: "relative" }}>
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        title={activeProfile?.name ?? "Switch profile"}
        ref={trigger}
        aria-expanded={open}
        aria-label={`Switch profile, ${activeProfile?.name ?? "no profile selected"}`}
        className="profile-trigger"
      >
        <span
          className="profile-avatar"
          aria-hidden="true"
          data-initials={activeProfile ? initials(activeProfile.name) : "?"}
        />
        <span className="profile-name">{activeProfile?.name ?? "Profile"}</span>
        <ChevronDown size={15} aria-hidden="true" />
      </button>

      {open && (
        <div
          style={{
            position: "absolute",
            top: "100%",
            right: 0,
            marginTop: 4,
            width: "min(18rem, calc(100vw - 2rem))",
            maxHeight: "min(30rem, 70dvh)",
            overflowY: "auto",
            overflowWrap: "anywhere",
            background: "var(--surface)",
            border: "1px solid var(--border)",
            borderRadius: 8,
            boxShadow: "0 4px 12px rgba(0,0,0,0.15)",
            zIndex: 1000,
            padding: 4,
          }}
        >
          {profiles.map((p) => (
            <div
              key={p.id}
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                borderRadius: 4,
                background:
                  p.id === activeProfileId ? "var(--accent)" : "transparent",
              }}
            >
              <button
                type="button"
                onClick={() => {
                  setActiveProfileId(p.id);
                  setOpen(false);
                }}
                style={{
                  flex: 1,
                  padding: "0.5rem 0.75rem",
                  textAlign: "left",
                  background: "transparent",
                  color: p.id === activeProfileId ? "var(--bg)" : "var(--text)",
                  border: "none",
                  cursor: "pointer",
                  fontSize: "0.9rem",
                }}
              >
                <span
                  aria-hidden="true"
                  style={{ fontWeight: 600, marginRight: 6 }}
                >
                  {initials(p.name)}
                </span>
                {p.name}
              </button>
              {profiles.length > 1 && (
                <button
                  type="button"
                  onClick={() => setDeleteConfirm({ id: p.id, name: p.name })}
                  title={`Delete ${p.name}`}
                  style={{
                    padding: "0.25rem 0.5rem",
                    background: "transparent",
                    color:
                      p.id === activeProfileId
                        ? "var(--bg)"
                        : "var(--text-muted)",
                    border: "none",
                    cursor: "pointer",
                    fontSize: "0.8rem",
                    opacity: 0.7,
                  }}
                >
                  ×
                </button>
              )}
            </div>
          ))}

          {showAdd ? (
            <div
              style={{
                padding: 8,
                borderTop: "1px solid var(--border)",
                marginTop: 4,
              }}
            >
              <input
                type="text"
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                placeholder="Profile name"
                autoFocus
                onKeyDown={(e) => {
                  if (e.key === "Enter") handleAddProfile();
                  if (e.key === "Escape") setShowAdd(false);
                }}
                style={{
                  width: "100%",
                  padding: "0.4rem",
                  marginBottom: 6,
                  background: "var(--bg)",
                  border: "1px solid var(--border)",
                  borderRadius: 4,
                  color: "var(--text)",
                }}
              />
              {createError && (
                <div
                  style={{
                    fontSize: "0.8rem",
                    color: "var(--error)",
                    marginBottom: 4,
                  }}
                >
                  {createError}
                </div>
              )}
              <div style={{ display: "flex", gap: 4 }}>
                <button
                  type="button"
                  onClick={handleAddProfile}
                  disabled={creating || !newName.trim()}
                  style={{
                    padding: "0.35rem 0.6rem",
                    background: "var(--accent)",
                    border: "none",
                    borderRadius: 4,
                    color: "var(--bg)",
                    fontSize: "0.85rem",
                    cursor: creating ? "not-allowed" : "pointer",
                  }}
                >
                  {creating ? "Creating…" : "Add"}
                </button>
                <button
                  type="button"
                  onClick={() => setShowAdd(false)}
                  style={{
                    padding: "0.35rem 0.6rem",
                    background: "var(--border)",
                    border: "none",
                    borderRadius: 4,
                    color: "var(--text)",
                    fontSize: "0.85rem",
                    cursor: "pointer",
                  }}
                >
                  Cancel
                </button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => setShowAdd(true)}
              style={{
                display: "block",
                width: "100%",
                padding: "0.5rem 0.75rem",
                textAlign: "left",
                background: "transparent",
                color: "var(--text-muted)",
                border: "none",
                borderRadius: 4,
                cursor: "pointer",
                fontSize: "0.85rem",
                marginTop: 2,
              }}
            >
              + Add profile
            </button>
          )}

          <div
            style={{
              borderTop: "1px solid var(--border)",
              marginTop: 8,
              paddingTop: 8,
            }}
          >
            <div
              style={{
                fontSize: "0.75rem",
                color: "var(--text-muted)",
                marginBottom: 6,
                paddingLeft: 4,
              }}
            >
              Backup
            </div>
            <input
              ref={fileInputRef}
              type="file"
              accept=".zip,application/zip"
              style={{ display: "none" }}
              aria-hidden
              onChange={handleRestoreFileChange}
            />
            <button
              type="button"
              onClick={handleExportBackup}
              disabled={exportingBackup}
              title="Download a zip of all profiles (roster, research, presets, …)"
              style={{
                display: "block",
                width: "100%",
                padding: "0.45rem 0.75rem",
                textAlign: "left",
                background: "transparent",
                color: "var(--text)",
                border: "none",
                borderRadius: 4,
                cursor: exportingBackup ? "not-allowed" : "pointer",
                fontSize: "0.85rem",
              }}
            >
              {exportingBackup ? "Exporting…" : "Export backup (zip)…"}
            </button>
            <button
              type="button"
              onClick={handleRestorePicked}
              disabled={restoring}
              title="Add profiles from a backup ZIP and replace only matching profile IDs"
              style={{
                display: "block",
                width: "100%",
                padding: "0.45rem 0.75rem",
                textAlign: "left",
                background: "transparent",
                color: "var(--text)",
                border: "none",
                borderRadius: 4,
                cursor: restoring ? "not-allowed" : "pointer",
                fontSize: "0.85rem",
              }}
            >
              Restore from backup…
            </button>
          </div>
          {createError && !showAdd && !restoreFile && (
            <div
              style={{
                fontSize: "0.75rem",
                color: "var(--error)",
                marginTop: 8,
                padding: "4px 8px",
              }}
            >
              {createError}
            </div>
          )}
        </div>
      )}

      {restoreFile && (
        <div
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(0,0,0,0.5)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            zIndex: 2000,
          }}
          onClick={() => !restoring && setRestoreFile(null)}
        >
          <div
            style={{
              background: "var(--surface)",
              padding: "1.5rem",
              borderRadius: 8,
              border: "1px solid var(--border)",
              width: "min(28rem, 90vw)",
              overflowWrap: "anywhere",
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <p style={{ margin: "0 0 1rem", fontWeight: 600 }}>
              Restore from backup?
            </p>
            <p
              style={{
                margin: "0 0 1rem",
                fontSize: "0.9rem",
                color: "var(--text-muted)",
              }}
            >
              This adds new profiles from <strong>{restoreFile.name}</strong>.
              Profiles with matching IDs will be replaced, including their files
              and sync tokens. All other profiles will stay unchanged.
            </p>
            <p style={{ fontSize: "0.9rem", color: "var(--text-muted)" }}>
              The server saves a copy of your current profiles in{" "}
              <code style={{ fontSize: "0.85em" }}>
                profiles.before_restore
              </code>{" "}
              or a numbered copy.
            </p>
            {createError && (
              <p role="alert" style={{ color: "var(--error)" }}>
                {createError}
              </p>
            )}
            <div
              style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}
            >
              <button
                type="button"
                onClick={() => setRestoreFile(null)}
                disabled={restoring}
                style={{
                  padding: "0.5rem 1rem",
                  background: "var(--border)",
                  border: "none",
                  borderRadius: 6,
                  color: "var(--text)",
                  cursor: restoring ? "not-allowed" : "pointer",
                }}
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={handleConfirmRestore}
                disabled={restoring}
                style={{
                  padding: "0.5rem 1rem",
                  background: "var(--error)",
                  border: "none",
                  borderRadius: 6,
                  color: "white",
                  cursor: restoring ? "not-allowed" : "pointer",
                }}
              >
                {restoring ? "Restoring…" : "Restore"}
              </button>
            </div>
          </div>
        </div>
      )}

      {deleteConfirm && (
        <div
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(0,0,0,0.5)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            zIndex: 2000,
          }}
          onClick={() => !deleting && setDeleteConfirm(null)}
        >
          <div
            style={{
              background: "var(--surface)",
              padding: "1.5rem",
              borderRadius: 8,
              border: "1px solid var(--border)",
              minWidth: 280,
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <p style={{ margin: "0 0 1rem", fontWeight: 600 }}>
              Delete profile &quot;{deleteConfirm.name}&quot;?
            </p>
            <p
              style={{
                margin: "0 0 1rem",
                fontSize: "0.9rem",
                color: "var(--text-muted)",
              }}
            >
              This will permanently delete all roster, research, buildings,
              ships, and presets for this profile. This cannot be undone.
            </p>
            <div
              style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}
            >
              <button
                type="button"
                onClick={() => setDeleteConfirm(null)}
                disabled={deleting}
                style={{
                  padding: "0.5rem 1rem",
                  background: "var(--border)",
                  border: "none",
                  borderRadius: 6,
                  color: "var(--text)",
                  cursor: deleting ? "not-allowed" : "pointer",
                }}
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={handleDeleteProfile}
                disabled={deleting}
                style={{
                  padding: "0.5rem 1rem",
                  background: "var(--error)",
                  border: "none",
                  borderRadius: 6,
                  color: "white",
                  cursor: deleting ? "not-allowed" : "pointer",
                }}
              >
                {deleting ? "Deleting…" : "Delete"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
