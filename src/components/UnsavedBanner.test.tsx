import { expect, test } from "vitest";

import { unsavedMessage } from "./UnsavedBanner";

test("no warning when everything is saved", () => {
  expect(unsavedMessage({ deliveries: 0, other: 0 })).toBeNull();
});

test("a waiting delivery comes before anything else that is waiting", () => {
  expect(unsavedMessage({ deliveries: 1, other: 2 })).toMatch(
    /^Your finished delivery isn't saved yet\..*Keep the app open/,
  );
  expect(unsavedMessage({ deliveries: 3, other: 0 })).toMatch(
    /^3 finished deliveries aren't saved yet\./,
  );
  expect(unsavedMessage({ deliveries: 0, other: 1 })).toMatch(/^Your last drive isn't saved yet\./);
});
