/** Runs an admin operation, then refreshes the page and reports the result. */
export type Act = (
  op: string,
  payload?: Record<string, unknown>,
  display?: boolean,
) => Promise<void>;
