import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ProfileProvider } from "../contexts/ProfileContext";
import ProfileSwitcher from "./ProfileSwitcher";

vi.mock("../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/api")>();
  return {
    ...actual,
    fetchProfiles: vi.fn(),
    createProfile: vi.fn(),
    deleteProfile: vi.fn(),
    importProfilesBackup: vi.fn(),
  };
});

import * as api from "../lib/api";

describe("ProfileSwitcher", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    vi.mocked(api.fetchProfiles).mockResolvedValue({
      profiles: [
        { id: "a", name: "Alpha", sync_token: "t1" },
        { id: "b", name: "Beta", sync_token: "t2" },
      ],
      default_id: "a",
    });
    vi.mocked(api.createProfile).mockResolvedValue({
      id: "new",
      name: "Gamma",
      sync_token: "t3",
    });
    vi.mocked(api.deleteProfile).mockResolvedValue(undefined);
  });

  function renderSwitcher() {
    return render(
      <ProfileProvider>
        <ProfileSwitcher />
      </ProfileProvider>,
    );
  }

  it("opens menu and switches active profile", async () => {
    renderSwitcher();

    await waitFor(() => {
      expect(screen.getByTitle("Alpha")).toBeTruthy();
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Switch profile, Alpha" }),
    );

    await waitFor(() => {
      expect(screen.getByRole("button", { name: "BE Beta" })).toBeTruthy();
    });

    fireEvent.click(screen.getByRole("button", { name: "BE Beta" }));

    await waitFor(() => {
      expect(localStorage.getItem("kobayashi_active_profile")).toBe("b");
    });
  });

  async function chooseBackup() {
    const { container } = renderSwitcher();
    fireEvent.click(await screen.findByTitle("Alpha"));
    fireEvent.click(
      screen.getByRole("button", { name: "Restore from backup…" }),
    );
    const file = new File(["zip"], "pilot.zip", { type: "application/zip" });
    const input = container.querySelector('input[type="file"]');
    if (!input) throw new Error("Missing restore file input");
    fireEvent.change(input, { target: { files: [file] } });
    return file;
  }

  it("shows a rejected restore in the dialog and keeps the current profiles", async () => {
    await chooseBackup();
    vi.mocked(api.importProfilesBackup).mockRejectedValueOnce(
      new Error("Invalid backup"),
    );
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    expect((await screen.findByRole("alert")).textContent).toBe(
      "Invalid backup",
    );
    expect(screen.getByText("pilot.zip")).toBeTruthy();
    expect(api.fetchProfiles).toHaveBeenCalledTimes(1);
  });

  it("explains ID matching and keeps the active profile after restore", async () => {
    const file = await chooseBackup();
    expect(screen.getByText("pilot.zip")).toBeTruthy();
    expect(
      screen.getByText(/Profiles with matching IDs/).textContent,
    ).toContain("All other profiles will stay unchanged.");
    expect(api.importProfilesBackup).not.toHaveBeenCalled();

    vi.mocked(api.fetchProfiles).mockResolvedValue({
      profiles: [
        { id: "a", name: "Alpha", sync_token: "t1" },
        { id: "b", name: "Restored", sync_token: "t3" },
        { id: "c", name: "Pilot", sync_token: "t4" },
      ],
      default_id: "a",
    });
    fireEvent.click(screen.getByRole("button", { name: "Restore" }));
    await waitFor(() => expect(screen.queryByText("pilot.zip")).toBeNull());
    expect(api.importProfilesBackup).toHaveBeenCalledWith(file);
    fireEvent.click(screen.getByTitle("Alpha"));
    expect(screen.getByRole("button", { name: "RE Restored" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "PI Pilot" })).toBeTruthy();
  });

  it("creates a profile from add flow", async () => {
    renderSwitcher();

    await waitFor(() => {
      expect(screen.getByTitle("Alpha")).toBeTruthy();
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Switch profile, Alpha" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "+ Add profile" }));

    fireEvent.change(screen.getByPlaceholderText("Profile name"), {
      target: { value: "Gamma" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));

    await waitFor(() => {
      expect(api.createProfile).toHaveBeenCalledWith({ name: "Gamma" });
    });

    await waitFor(() => {
      expect(localStorage.getItem("kobayashi_active_profile")).toBe("new");
    });
  });
});
