/** Why a transfer is held for review, by API code. Translate before showing. */
export const reviewReasons: Record<string, string> = {
  unknown_asset: "Unknown Token",
  asset_disabled: "Asset Not Allowed",
  unpriced: "Awaiting Rate",
  asset_mismatch: "Asset Mismatch",
  before_registration: "Before Registration",
  late: "Arrived Late",
};
