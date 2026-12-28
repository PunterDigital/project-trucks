// node --test scripts/sign-update.test.mjs
import assert from "node:assert/strict";
import { createPublicKey, generateKeyPairSync, sign } from "node:crypto";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
  appPublicKey,
  configFrom,
  fetchPublicKey,
  isValidSignature,
  signFile,
} from "./sign-update.mjs";

const newKey = () => generateKeyPairSync("ed25519");
const ours = newKey();
const spki = (pair) =>
  pair.publicKey.export({ type: "spki", format: "der" }).toString("base64");
const config = configFrom({
  INFISICAL_URL: "https://kms.example",
  INFISICAL_KEY_ID: "key-1",
  INFISICAL_IDENTITY_ID: "identity-1",
  ACTIONS_ID_TOKEN_REQUEST_URL: "https://github.example/token?api-version=2",
  ACTIONS_ID_TOKEN_REQUEST_TOKEN: "job",
});

/** GitHub's token endpoint and Infisical's, signing with a real key. */
const servers = (pair) => async (url, init) => {
  const { pathname, search, host } = new URL(url);
  const body = init.body ? JSON.parse(init.body) : null;
  if (host === "github.example") {
    assert.equal(search, "?api-version=2&audience=project-trucks-update-signing");
    assert.equal(init.headers.Authorization, "Bearer job");
    return Response.json({ value: "github-jwt" });
  }
  if (pathname === "/api/v1/auth/oidc-auth/login") {
    assert.deepEqual(body, { identityId: "identity-1", jwt: "github-jwt" });
    return Response.json({ accessToken: "token" });
  }
  assert.equal(init.headers.Authorization, "Bearer token");
  if (pathname.endsWith("/key-1/public-key")) return Response.json({ publicKey: spki(pair) });
  assert.equal(pathname, "/api/v1/kms/keys/key-1/sign");
  assert.equal(body.signingAlgorithm, "ED25519");
  const signature = sign(null, Buffer.from(body.data, "base64"), pair.privateKey);
  return Response.json({ signature: signature.toString("base64") });
};

const path = join(mkdtempSync(join(tmpdir(), "sign-")), "app-1.2.3.bin");
writeFileSync(path, "hello");
const sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

test("the key in the app is the right kind", () => {
  const key = createPublicKey({
    key: Buffer.from(appPublicKey(), "base64"),
    format: "der",
    type: "spki",
  });
  assert.equal(key.asymmetricKeyType, ours.publicKey.asymmetricKeyType);
});

test("signs a file under its own name, version and hash", async () => {
  const signature = await signFile(config, { path, version: "1.2.3" }, servers(ours), spki(ours));
  const file = { name: "app-1.2.3.bin", version: "1.2.3", sha256 };
  assert.equal(isValidSignature(file, signature, spki(ours)), true);
  assert.equal(isValidSignature({ ...file, version: "1.2.4" }, signature, spki(ours)), false);
  assert.equal(isValidSignature({ ...file, name: "other.bin" }, signature, spki(ours)), false);
  assert.equal(await fetchPublicKey(config, servers(ours)), spki(ours));
});

test("stops when Infisical's key isn't the one in the app", async () => {
  await assert.rejects(
    signFile(config, { path, version: "1.2.3" }, servers(newKey()), spki(ours)),
    /doesn't match/,
  );
});

test("errors never show what was sent, and http is refused", async () => {
  const refused = async (url, init) =>
    new URL(url).host === "github.example"
      ? servers(ours)(url, init)
      : new Response("github-jwt was wrong", { status: 403 });
  await assert.rejects(fetchPublicKey(config, refused), { message: "Infisical sign-in: HTTP 403" });
  const http = { ...config, url: "http://kms.example" };
  await assert.rejects(fetchPublicKey(http, servers(ours)), /https/);
  assert.throws(() => configFrom({}), /environment/);
});
