import {
  startAuthentication,
  startRegistration,
} from "@simplewebauthn/browser";
import { api } from "@/lib/api";

type Challenge<T> = { nonce: string; options: T };

export async function passkey(name: string, captcha: string) {
  const identity = name ? { name } : {};
  const { nonce, options } = await api<
    Challenge<Parameters<typeof startAuthentication>[0]["optionsJSON"]>
  >("auth-passkey", { ...identity, captcha });
  const credential = await startAuthentication({ optionsJSON: options });
  await api("auth-passkey-finish", { ...identity, nonce, credential });
}

export async function addPasskey(name: string, label: string) {
  const { nonce, options } = await api<
    Challenge<Parameters<typeof startRegistration>[0]["optionsJSON"]>
  >("auth-add", { name, label });
  const credential = await startRegistration({ optionsJSON: options });
  await api("auth-add-finish", { name, nonce, credential });
}

export async function changePassword(
  name: string,
  current: string,
  replacement: string,
  code?: string,
) {
  const { client, ready } = await import("@serenity-kit/opaque");
  await ready;
  const login = client.startLogin({ password: current });
  const registration = client.startRegistration({ password: replacement });
  const { nonce, options } = await api<
    Challenge<{ login: string; registration: string }>
  >("auth-password", {
    name,
    message: login.startLoginRequest,
    registration: registration.registrationRequest,
  });
  const proof = client.finishLogin({
    password: current,
    clientLoginState: login.clientLoginState,
    loginResponse: options.login,
  });
  if (!proof) throw Error("INCORRECT_PASSWORD");
  const { registrationRecord } = client.finishRegistration({
    password: replacement,
    registrationResponse: options.registration,
    clientRegistrationState: registration.clientRegistrationState,
  });
  await api("auth-password-finish", {
    name,
    nonce,
    message: proof.finishLoginRequest,
    record: registrationRecord,
    code,
  });
}

export async function passwordLogin(
  name: string,
  password: string,
  code: string,
  register: boolean,
  invite: string | null,
  captcha: string,
) {
  let grant: string | undefined;
  const { client, ready } = await import("@serenity-kit/opaque");
  await ready;
  if (register) {
    const { registrationRequest, clientRegistrationState } =
      client.startRegistration({ password });
    const reply = await api("auth-register", {
      name,
      invite,
      captcha,
      message: registrationRequest,
    });
    const { registrationRecord } = client.finishRegistration({
      password,
      registrationResponse: reply.options,
      clientRegistrationState,
    });
    grant = (
      await api("auth-register-finish", {
        name,
        invite,
        nonce: reply.nonce,
        message: registrationRecord,
      })
    ).nonce;
    history.replaceState(null, "", "/");
  }
  const { startLoginRequest, clientLoginState } = client.startLogin({
    password,
  });
  const reply = await api("auth-login", {
    name,
    captcha,
    grant,
    message: startLoginRequest,
  });
  const finish = client.finishLogin({
    password,
    clientLoginState,
    loginResponse: reply.options,
  });
  if (!finish) throw Error("LOGIN_FAILED");
  await api("auth-login-finish", {
    name,
    message: finish.finishLoginRequest,
    nonce: reply.nonce,
    code,
  });
}

export async function opaqueAdminRegister(
  payload: Record<string, unknown>,
  password: string,
) {
  const { client, ready } = await import("@serenity-kit/opaque");
  await ready;
  const { registrationRequest, clientRegistrationState } =
    client.startRegistration({ password });
  const reply = await api<Challenge<string>>("user-register", {
    ...payload,
    message: registrationRequest,
  });
  const { registrationRecord } = client.finishRegistration({
    password,
    registrationResponse: reply.options,
    clientRegistrationState,
  });
  await api("user-register-finish", {
    nonce: reply.nonce,
    message: registrationRecord,
  });
}
