// Signs the files of a release with this app's key in Infisical KMS (#7590). The same script is in
// project-trucks and world-explorer; only the block below differs.
//
//   node scripts/sign-update.mjs public-key               print the public key for src-tauri/update-key.pub
//   node scripts/sign-update.mjs check                    can this job sign, and with the app's key?
//   node scripts/sign-update.mjs sign <version> <file>... write <file>.sig next to each file
//
// Runs in the Release workflow only: Infisical takes GitHub's short-lived identity token, and only from
// this repo's "release" environment (v* tags only). The private key never leaves Infisical, and no key
// or password is stored on GitHub.
import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { basename } from "node:path";
import { pathToFileURL } from "node:url";

const APP = "project-trucks";
const KEY_FILE = "src-tauri/update-key.pub";
const ALGORITHM = "ED25519";

/** The audience Infisical expects, so a token made for another service is of no use here. */
const AUDIENCE = `${APP}-update-signing`;

export const appPublicKey = () =>
  readFileSync(new URL(`../${KEY_FILE}`, import.meta.url), "utf8").trim();

/**
 * What gets signed; the app builds the same text. Name and version are part of it, so an old file
 * can't be offered again as a newer version with a signature that is real.
 */
export const releaseMessage = ({ name, version, sha256 }) =>
  Buffer.from(`${APP} release file\nname=${name}\nversion=${version}\nsha256=${sha256}\n`);

export function isValidSignature(file, signature, publicKey) {
  const key = createPublicKey({
    key: Buffer.from(publicKey, "base64"),
    format: "der",
    type: "spki",
  });
  const digest = ALGORITHM === "ED25519" ? null : "sha256";
  return verify(digest, releaseMessage(file), key, Buffer.from(signature, "base64"));
}

export function configFrom(env = process.env) {
  const config = {
    url: env.INFISICAL_URL,
    keyId: env.INFISICAL_KEY_ID,
    identityId: env.INFISICAL_IDENTITY_ID,
    tokenUrl: env.ACTIONS_ID_TOKEN_REQUEST_URL,
    tokenRequestToken: env.ACTIONS_ID_TOKEN_REQUEST_TOKEN,
  };
  for (const [name, value] of Object.entries(config)) {
    if (!value) {
      throw new Error(`No ${name}: check the "release" environment and id-token: write`);
    }
  }
  return config;
}

/** Errors name the step and the status only: a response body could repeat what was sent. */
async function request(step, url, { body, token }, fetchImpl) {
  if (new URL(url).protocol !== "https:") throw new Error(`${step}: only over https`);
  const res = await fetchImpl(url, {
    method: body ? "POST" : "GET",
    headers: {
      ...(body ? { "Content-Type": "application/json" } : {}),
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
    // A redirect would take the credentials to another address.
    redirect: "error",
    signal: AbortSignal.timeout(30_000),
  });
  if (!res.ok) throw new Error(`${step}: HTTP ${res.status}`);
  return res.json();
}

async function login(config, fetchImpl) {
  const tokenUrl = new URL(config.tokenUrl);
  tokenUrl.searchParams.set("audience", AUDIENCE);
  const github = await request(
    "GitHub identity token",
    tokenUrl.href,
    { token: config.tokenRequestToken },
    fetchImpl,
  );
  const { accessToken } = await request(
    "Infisical sign-in",
    new URL("/api/v1/auth/oidc-auth/login", config.url).href,
    { body: { identityId: config.identityId, jwt: github.value } },
    fetchImpl,
  );
  return accessToken;
}

const keyUrl = (config, action) =>
  new URL(`/api/v1/kms/keys/${encodeURIComponent(config.keyId)}/${action}`, config.url).href;

export async function fetchPublicKey(config, fetchImpl = fetch) {
  const token = await login(config, fetchImpl);
  const url = keyUrl(config, "public-key");
  return (await request("Infisical public key", url, { token }, fetchImpl)).publicKey;
}

/** The signature as Base64, already checked against the public key the app ships with. */
export async function signFile(
  config,
  { path, version },
  fetchImpl = fetch,
  publicKey = appPublicKey(),
) {
  const sha256 = createHash("sha256").update(readFileSync(path)).digest("hex");
  const file = { name: basename(path), version, sha256 };
  const token = await login(config, fetchImpl);
  const { signature } = await request(
    "Infisical signing",
    keyUrl(config, "sign"),
    {
      token,
      body: { data: releaseMessage(file).toString("base64"), signingAlgorithm: ALGORITHM },
    },
    fetchImpl,
  );
  if (!isValidSignature(file, signature, publicKey)) {
    throw new Error("The signature doesn't match the app's key: installed apps would refuse this");
  }
  return signature;
}

async function main([command, version, ...paths]) {
  if (command === "public-key") {
    console.log(await fetchPublicKey(configFrom()));
  } else if (command === "check") {
    // Signs this script as version 0.0.0, which no app would take as an update.
    await signFile(configFrom(), { path: process.argv[1], version: "0.0.0" });
    console.log("Infisical can sign, and the key is the one in the app.");
  } else if (command === "sign" && /^\d+\.\d+\.\d+$/.test(version ?? "") && paths.length > 0) {
    for (const path of paths) {
      if (!basename(path).includes(version)) throw new Error(`${path} isn't version ${version}`);
      writeFileSync(`${path}.sig`, `${await signFile(configFrom(), { path, version })}\n`);
      console.log(`Signed ${basename(path)}`);
    }
  } else {
    throw new Error("Usage: sign-update.mjs public-key | check | sign <version> <file>...");
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main(process.argv.slice(2)).catch((err) => {
    console.error(err.message);
    process.exit(1);
  });
}
