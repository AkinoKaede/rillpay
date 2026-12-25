export class ServiceError extends Error {}

export function retryPaymentRead(failures: number, error: Error) {
  return failures < 2 && error instanceof ServiceError;
}

export async function api<T = Record<string, string>>(
  action: string,
  data: unknown = {},
): Promise<T> {
  const response = await fetch(
    action.startsWith("/") ? action : "/api/admin/v1/" + action,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(data),
    },
  );
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as {
      error?: string;
    } | null;
    const error = body?.error ?? "Service Unavailable";
    if (response.status >= 500) throw new ServiceError(error);
    if (error === "UNAUTHORIZED" && action === "overview") location.reload();
    throw Error(error);
  }
  return response.json() as Promise<T>;
}
