import { expect, it } from "vitest";
import { followsLink } from "./link-click";

const at = (clientX: number, clientY: number, detail = 1) =>
  ({ clientX, clientY, detail }) as MouseEvent;

it("follows a link by a click, not by a drag that ends on it or by the second of two", () => {
  expect(followsLink(at(50, 50), at(50, 50))).toBe(true);
  expect(followsLink(at(50, 50), at(52, 49))).toBe(true);
  expect(followsLink(at(50, 50), at(50, 58))).toBe(false);
  expect(followsLink(at(50, 50), at(50, 50, 2))).toBe(false);
  expect(followsLink(null, at(50, 50, 0))).toBe(true);
});
