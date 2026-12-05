import { env } from "cloudflare:workers";
import { expect, it } from "vitest";
import worker from "../src/index";
import { isLive, licenceById, licenceByKey } from "../src/licences";

const SECRET = "hub-test-secret";
const hubEnv: any = { ...env, HUB_SECRET: SECRET };
const now = () => Math.floor(Date.now() / 1000);
const USER = "a0ef0389-1111-4222-8333-944445555666";

async function sign(body: string, t = now(), secret = SECRET) {
  const k = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const mac = [...new Uint8Array(await crypto.subtle.sign("HMAC", k, new TextEncoder().encode(`${t}.${body}`)))].map((b) => b.toString(16).padStart(2, "0")).join("");
  return `t=${t},v1=${mac}`;
}
const body = (until: number, user = USER) =>
  JSON.stringify({ hub_user: user, email: "Ali@Example.com", product: "bubbletranslate", entitlements: ["pro"], until, ref: "sub-1" });
const call = async (b: string, sig?: string, e: any = hubEnv) =>
  worker.fetch(new Request("https://api.bubbletranslate.app/v1/hub/entitlement", { method: "POST", body: b, headers: { "x-hub-signature": sig ?? (await sign(b)) } }), e);

it("refuses calls that are not signed by the Hub, or are stale, or ask for something else", async () => {
  const b = body(now() + 86400, "b0ef0389-1111-4222-8333-944445555666");
  expect((await call(b, await sign(b, now(), "wrong"))).status).toBe(401);
  expect((await call(b, await sign(b, now() - 301))).status).toBe(401);
  expect((await call(b, "")).status).toBe(401);
  expect((await call(b, undefined, env)).status).toBe(401); // no HUB_SECRET set
  const day = JSON.stringify({ hub_user: USER, entitlements: ["day"], until: now() + 60 });
  expect((await call(day)).status).toBe(400);
});

it("one licence per Hub customer: the key once, renewals move its end, a refund stops it at once", async () => {
  const first: any = await (await call(body(now() + 32 * 86400))).json();
  expect(first.licence_key).toMatch(/^BT(-[23456789A-HJKMNP-Z]{5}){3}$/);
  const lic = (await licenceByKey(hubEnv, first.licence_key))!;
  expect([lic.id, lic.provider, lic.plan, lic.cycle, lic.seat_limit, lic.email]).toEqual([`hub_${USER}`, "hub", "pro", "all-access", 3, "ali@example.com"]);
  expect(isLive(lic)).toBe(true);

  // A repeat (the Hub retrying) and a renewal: no second key, the same licence, the new end.
  const again: any = await (await call(body(now() + 32 * 86400))).json();
  expect(again.licence_key).toBeUndefined();
  const renewed = now() + 400 * 86400;
  expect(await (await call(body(renewed))).json()).toEqual({ expires_at: renewed });
  expect((await licenceById(hubEnv, lic.id))!.expires_at).toBe(renewed);
  expect((await licenceByKey(hubEnv, first.licence_key))!.id).toBe(lic.id);

  // Cancelled at the end of the period, or refunded: the Hub sends "now", and the app stops being Pro.
  await call(body(now()));
  const ended = (await licenceById(hubEnv, lic.id))!;
  expect(ended.status).toBe("cancelled");
  expect(isLive(ended)).toBe(false);
});
