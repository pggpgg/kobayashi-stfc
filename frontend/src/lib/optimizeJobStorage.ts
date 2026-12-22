/** Session-only persistence so a page refresh can reattach to an in-flight async optimize job. */

const STORAGE_KEY = "kobayashi_active_optimize_job_v1";

export interface PersistedOptimizeJob {
  jobId: string;
  profileId: string;
  /** The result echoes sims and strategy but omits the submitted candidate cap. */
  maxCandidates: number | null;
  /** Client clock when the user submitted the job, including time in the queue. */
  submittedAt: number | null;
}

export function persistOptimizeJob(
  jobId: string,
  profileId: string | null,
  maxCandidates: number | null,
  submittedAt: number | null = Date.now(),
): void {
  try {
    sessionStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({
        jobId,
        profileId: profileId ?? "",
        maxCandidates,
        submittedAt,
      }),
    );
  } catch {
    /* quota / private mode */
  }
}

export function clearPersistedOptimizeJob(): void {
  try {
    sessionStorage.removeItem(STORAGE_KEY);
  } catch {
    /* ignore */
  }
}

export function readPersistedOptimizeJob(): PersistedOptimizeJob | null {
  try {
    const raw = sessionStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const o = JSON.parse(raw) as Partial<PersistedOptimizeJob>;
    if (typeof o.jobId !== "string" || !o.jobId.trim()) return null;
    return {
      jobId: o.jobId.trim(),
      submittedAt:
        typeof o.submittedAt === "number" &&
        Number.isSafeInteger(o.submittedAt) &&
        o.submittedAt > 0 &&
        o.submittedAt <= Date.now()
          ? o.submittedAt
          : null,
      profileId: typeof o.profileId === "string" ? o.profileId : "",
      maxCandidates:
        typeof o.maxCandidates === "number" &&
        Number.isSafeInteger(o.maxCandidates) &&
        o.maxCandidates > 0
          ? o.maxCandidates
          : null,
    };
  } catch {
    return null;
  }
}

export function profileMatchesPersisted(
  activeProfileId: string | null,
  persistedProfileId: string,
): boolean {
  return (activeProfileId ?? "") === persistedProfileId;
}
