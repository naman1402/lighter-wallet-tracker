export class ApiError extends Error {
  /** 0 when no answer came from the tracker itself. */
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** Calls the tracker through the same-origin proxy. Empty answers resolve to undefined. */
export async function request<T = void>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`/api${path}`, { cache: "no-store", ...init }).catch((cause) => {
    if (init?.signal?.aborted) throw cause;
    throw new ApiError(0, "The dashboard server is not reachable.");
  });
  const body = await response.text();
  if (response.ok) return (body ? JSON.parse(body) : undefined) as T;
  let message: unknown;
  try {
    message = JSON.parse(body).error;
  } catch {
    // The proxy answers in plain text when it cannot reach the tracker.
  }
  if (typeof message === "string") throw new ApiError(response.status, message);
  throw new ApiError(0, "The tracker API is not reachable.");
}

export const messageOf = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));
