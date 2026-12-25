export const defaultApplication = "default";

/** The application last chosen in this browser. */
export function savedApplication() {
  return localStorage.getItem("application_id") || defaultApplication;
}
