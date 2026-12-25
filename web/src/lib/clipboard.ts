import { toast } from "sonner";
import { t } from "@/i18n";
import { report } from "./errors";

export const shorten = (s: string) => s.slice(0, 8) + "…" + s.slice(-6);
export async function copy(value: string) {
  try {
    await navigator.clipboard.writeText(value);
    toast.success(t("Copied"));
    return true;
  } catch (error) {
    report(error);
    return false;
  }
}
