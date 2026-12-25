/** The statuses each list can be filtered by, as the server's value and its label. */
export const listStatus: Record<string, Record<string, string>> = {
  Orders: {
    open: "Open",
    paid: "Paid",
    expired: "Expired",
    closed: "Closed",
  },
  Deposits: {
    open: "Active",
    accumulating: "Accumulating",
    closed: "Closed",
  },
  Payments: {
    confirmed: "Confirmed",
    attention: "Needs Attention",
    review: "Review",
    ignored: "Ignored",
  },
  "Webhook Deliveries": {
    pending: "Queued",
    running: "Sending",
    retry: "Retry Scheduled",
    succeeded: "Delivered",
    dead: "Attempts Exhausted",
  },
};

/** Ignores a status the page cannot filter by, such as one from an old link. */
export function supportedStatus(page: string, status?: string) {
  return status && Object.hasOwn(listStatus[page] ?? {}, status)
    ? status
    : undefined;
}
