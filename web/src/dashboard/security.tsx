import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { browserSupportsWebAuthn } from "@simplewebauthn/browser";
import {
  Fingerprint,
  KeyRound,
  LoaderCircle,
  Plus,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { QRCodeSVG } from "qrcode.react";
import { toast } from "sonner";
import { addPasskey, changePassword } from "@/auth/sign-in";
import { Copy } from "@/components/address";
import { ErrorState } from "@/components/error-state";
import { Field, Submit } from "@/components/form";
import { Confirm, Modal } from "@/components/modal";
import { Button } from "@/components/ui/button";
import { LoadingRows } from "@/components/loading";
import { date, t } from "@/i18n";
import { api } from "@/lib/api";
import { report } from "@/lib/errors";
import type { User } from "@/lib/types";
import { NON_BLANK_PATTERN, TOTP_PATTERN } from "@/lib/validation";

type Passkey = {
  id: string;
  name: string | null;
  created: string | null;
  used: string | null;
  synced: boolean;
};
type Status = { totp: boolean; passkeys: Passkey[]; limit: number };
type Setup = { nonce: string; options: string };

const title = (key: Passkey) => key.name ?? t("Unnamed Passkey");
function history(key: Passkey) {
  const used = key.used
    ? t("Last Used: {date}", { date: date(key.used) })
    : t("Not Used Yet");
  return (
    <small className="flex flex-wrap gap-x-4">
      {key.created && (
        <span>{t("Added: {date}", { date: date(key.created) })}</span>
      )}
      <span>{used}</span>
    </small>
  );
}
function CodeField({ autoFocus }: { autoFocus?: boolean }) {
  return (
    <Field
      name="code"
      label="Verification Code"
      inputMode="numeric"
      autoComplete="one-time-code"
      maxLength={6}
      pattern={TOTP_PATTERN}
      autoFocus={autoFocus}
      className="font-mono tabular-nums"
    />
  );
}

export function Security({ user }: { user: User }) {
  const [setup, setSetup] = useState<Setup>();
  const [starting, setStarting] = useState(false);
  const [dialog, setDialog] = useState("");
  const [removing, setRemoving] = useState<Passkey>();
  const { name } = user;
  const query = useQuery({
    queryKey: ["security", name],
    queryFn: () => api<Status>("auth-security", { name }),
  });
  const status = query.data;
  if (!status)
    return query.error ? (
      <ErrorState error={query.error} retry={() => query.refetch()} />
    ) : (
      <LoadingRows />
    );

  // Closes the open form only after the change is saved and shown.
  async function save(change: Promise<unknown>, done: string) {
    try {
      await change;
      await query.refetch();
      setSetup(undefined);
      setDialog("");
      setRemoving(undefined);
      toast.success(t(done));
    } catch (error) {
      report(error);
    }
  }
  async function start() {
    setStarting(true);
    try {
      setSetup(await api<Setup>("auth-totp", { name }));
    } catch (error) {
      report(error);
    } finally {
      setStarting(false);
    }
  }
  const supported = browserSupportsWebAuthn();
  const full = status.passkeys.length >= status.limit;
  const secret =
    setup && (new URL(setup.options).searchParams.get("secret") ?? "");

  return (
    <div className="security">
      <section className="panel">
        <div className="pair">
          <h2>
            <KeyRound />
            {t("Password")}
          </h2>
          <Button
            variant="outline"
            size="sm"
            onClick={() => setDialog("Change Password")}
          >
            {t("Change Password")}
          </Button>
        </div>
        <p>
          {t(
            "Changing your password signs you out on every other device. Passkeys keep working.",
          )}
        </p>
      </section>

      <section className="panel">
        <div className="pair">
          <h2>
            <ShieldCheck />
            {t("Authenticator App")}
          </h2>
          <div className="actions">
            <span
              className="badge"
              data-status={status.totp ? "healthy" : undefined}
            >
              {t(status.totp ? "Enabled" : "Not Set Up")}
            </span>
            {status.totp ? (
              <Button
                variant="outline"
                size="sm"
                onClick={() => setDialog("Disable Authenticator App")}
              >
                {t("Disable")}
              </Button>
            ) : (
              !setup && (
                <Button size="sm" disabled={starting} onClick={start}>
                  {starting && <LoaderCircle className="animate-spin" />}
                  {t("Configure")}
                </Button>
              )
            )}
          </div>
        </div>
        {!setup && (
          <p>
            {t("Asks for a 6-digit code when you sign in with a password.")}
          </p>
        )}
        {setup && secret && (
          <div className="totp-setup">
            <p>
              {t(
                "Scan this QR code with an authenticator app, or enter the key manually.",
              )}
            </p>
            <div className="qr">
              <QRCodeSVG
                value={setup.options}
                size={176}
                marginSize={2}
                fgColor="#171717"
              />
            </div>
            <div className="grid min-w-0 gap-5">
              <div className="grid gap-2">
                <small>{t("Setup Key")}</small>
                <div className="address">
                  <code>{secret}</code>
                  <Copy text={secret} />
                </div>
              </div>
              <Submit
                label="Confirm"
                close={() => setSetup(undefined)}
                action={({ code }) =>
                  save(
                    api("auth-totp-finish", {
                      name,
                      nonce: setup.nonce,
                      code: code.trim(),
                    }),
                    "Authenticator App Enabled",
                  )
                }
              >
                <CodeField autoFocus />
              </Submit>
            </div>
          </div>
        )}
      </section>

      <section className="panel">
        <div className="pair">
          <h2>
            <Fingerprint />
            {t("Passkeys")}
          </h2>
          <Button
            variant="outline"
            size="sm"
            disabled={!supported || full}
            onClick={() => setDialog("Add Passkey")}
          >
            <Plus />
            {t("Add")}
          </Button>
        </div>
        <p>
          {t(
            !supported
              ? "This browser does not support passkeys."
              : full
                ? "You have reached the passkey limit. Delete one to add another."
                : "Sign in with your fingerprint, face or security key instead of a password.",
          )}
        </p>
        {status.passkeys.length > 0 && (
          <ul className="passkeys">
            {status.passkeys.map((key) => (
              <li key={key.id}>
                <div>
                  <b>{title(key)}</b>
                  {key.synced && <span className="badge">{t("Synced")}</span>}
                  {history(key)}
                </div>
                <Button
                  variant="ghost"
                  size="icon"
                  title={t("Delete")}
                  aria-label={t("Delete {name}", { name: title(key) })}
                  onClick={() => setRemoving(key)}
                >
                  <Trash2 />
                </Button>
              </li>
            ))}
          </ul>
        )}
      </section>

      {dialog && (
        <Modal title={dialog} close={() => setDialog("")}>
          {dialog === "Change Password" ? (
            <Submit
              label="Change Password"
              close={() => setDialog("")}
              action={({ current, replacement, confirmation, code }) =>
                save(
                  replacement === confirmation
                    ? changePassword(name, current, replacement, code?.trim())
                    : Promise.reject(Error("PASSWORD_MISMATCH")),
                  "Password Changed",
                )
              }
            >
              {/* Tells password managers which saved login to update. */}
              <input
                hidden
                readOnly
                name="username"
                autoComplete="username"
                value={name}
              />
              <Field
                name="current"
                label="Current Password"
                type="password"
                autoComplete="current-password"
              />
              <Field
                name="replacement"
                label="New Password"
                type="password"
                autoComplete="new-password"
                minLength={12}
                placeholder={t("At Least 12 Characters")}
              />
              <Field
                name="confirmation"
                label="Confirm New Password"
                type="password"
                autoComplete="new-password"
              />
              {status.totp && <CodeField />}
            </Submit>
          ) : dialog === "Add Passkey" ? (
            <Submit
              label="Continue"
              close={() => setDialog("")}
              action={({ label }) => {
                const trimmed = label.trim();
                return save(
                  trimmed
                    ? addPasskey(name, trimmed)
                    : Promise.reject(Error("INVALID_PASSKEY_NAME")),
                  "Passkey Added",
                );
              }}
            >
              <Field
                name="label"
                label="Passkey Name"
                maxLength={64}
                pattern={NON_BLANK_PATTERN}
                placeholder={t("Example: MacBook or YubiKey")}
              />
            </Submit>
          ) : (
            <Submit
              label="Disable"
              destructive
              close={() => setDialog("")}
              action={({ code }) =>
                save(
                  api("auth-totp-disable", { name, code: code.trim() }),
                  "Authenticator App Disabled",
                )
              }
            >
              <p>
                {t(
                  "Enter a current code to confirm. After this, your password alone signs you in.",
                )}
              </p>
              <CodeField />
            </Submit>
          )}
        </Modal>
      )}
      {removing && (
        <Modal title="Delete Passkey" close={() => setRemoving(undefined)}>
          <Confirm
            destructive
            label="Delete"
            close={() => setRemoving(undefined)}
            action={() =>
              save(
                api("auth-remove-passkey", { name, id: removing.id }),
                "Passkey Deleted",
              )
            }
          >
            <b className="[overflow-wrap:anywhere]">{title(removing)}</b>
            <p>{t("This passkey will no longer sign you in.")}</p>
          </Confirm>
        </Modal>
      )}
    </div>
  );
}
