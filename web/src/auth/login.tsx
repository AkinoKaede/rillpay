import { Turnstile, type TurnstileInstance } from "@marsidev/react-turnstile";
import { useState, useRef } from "react";
import {
  Fingerprint,
  ArrowUpRight,
  ShieldCheck,
  Wallet,
  Layers,
  LoaderCircle,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Language } from "@/components/language";
import { Logo } from "@/components/logo";
import { ThemeToggle } from "@/components/theme-toggle";
import { msg, t } from "@/i18n";
import { report } from "@/lib/errors";
import { useTheme } from "@/lib/theme";
import { useTitle } from "@/lib/use-title";
import { USERNAME_PATTERN } from "@/lib/validation";
import { passkey, passwordLogin } from "./sign-in";

export function Login({
  initial,
  live,
  siteKey,
  onAuthenticated,
}: {
  initial: boolean;
  live: boolean;
  siteKey?: string;
  onAuthenticated: () => Promise<void>;
}) {
  const widget = useRef<TurnstileInstance>(null);
  const { resolved } = useTheme();
  const [captcha, complete] = useState("");
  const invite = new URLSearchParams(location.search).get("invite");
  const register = initial || !!invite;
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [mfa, setMfa] = useState(false);
  const title = register ? "Create Account" : "Sign In";
  useTitle([t(title)]);
  async function login(data?: FormData) {
    setBusy(true);
    const username = name.trim();
    try {
      if (data)
        await passwordLogin(
          username,
          data.get("password") as string,
          ((data.get("code") as string | null) ?? "").trim(),
          register,
          invite,
          captcha,
        );
      else await passkey(username, captcha);
      await onAuthenticated();
    } catch (e) {
      complete("");
      widget.current?.reset();
      if (e instanceof Error && e.message === "TOTP_REQUIRED") setMfa(true);
      else report(e);
    } finally {
      setBusy(false);
    }
  }
  return (
    <main className="auth">
      <div className="art">
        <Logo />
        <div className="orbit">
          <span>
            <Layers />
          </span>
          <span>
            <Wallet />
          </span>
          <span>
            <ArrowUpRight />
          </span>
          <span>
            <ShieldCheck />
          </span>
          <div className="core">
            <Logo />
          </div>
        </div>
        {!live && <small>{t("Local Testnet")}</small>}
      </div>
      <section>
        <header>
          <Logo />
          <div className="actions">
            <ThemeToggle />
            <Language />
          </div>
        </header>
        <div className="login">
          <h1>{t(title)}</h1>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void login(new FormData(e.currentTarget));
            }}
          >
            <label>
              {t("Username")}
              <Input
                autoFocus
                autoComplete="username webauthn"
                maxLength={64}
                spellCheck={false}
                value={name}
                onChange={(e) => {
                  setName(e.target.value);
                  if (mfa) setMfa(false);
                }}
                required
                pattern={USERNAME_PATTERN}
              />
            </label>
            <label>
              {t("Password")}
              <Input
                name="password"
                autoComplete={register ? "new-password" : "current-password"}
                type="password"
                required
                minLength={register ? 12 : 1}
                placeholder={register ? t("At Least 12 Characters") : ""}
              />
            </label>
            {mfa && (
              <label>
                {msg.twoFactorAuthentication}
                <Input
                  name="code"
                  inputMode="numeric"
                  autoFocus
                  autoComplete="one-time-code"
                  required
                />
              </label>
            )}
            {siteKey && (
              <Turnstile
                siteKey={siteKey}
                ref={widget}
                options={{
                  action: "admin_login",
                  size: "flexible",
                  theme: resolved,
                }}
                onSuccess={complete}
                onExpire={() => complete("")}
                onError={() => complete("")}
              />
            )}
            <Button disabled={busy || (!!siteKey && !captcha)} size="lg">
              {busy && <LoaderCircle className="animate-spin" />}
              {t(title)}
            </Button>
            {!register && (
              <Button
                type="button"
                variant="outline"
                size="lg"
                disabled={busy || (!!siteKey && !captcha)}
                onClick={() => login()}
              >
                <Fingerprint />
                {msg.signInWithPasskey}
              </Button>
            )}
          </form>
        </div>
      </section>
    </main>
  );
}
